use boatmem_protocol::{Result, error};
use serde::Deserialize;
use std::time::Duration;

pub const DEFAULT_EMBED_BATCH_SIZE: usize = 32;
pub const DEFAULT_EMBED_TIMEOUT_MS: u64 = 5_000;
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct EmbeddingClient {
    url: String,
    model: String,
    api_key: Option<String>,
    provider: String,
    deployment_epoch: String,
    dimension: Option<usize>,
    batch_size: usize,
    agent: ureq::Agent,
}

#[derive(Deserialize)]
struct Response {
    model: Option<String>,
    data: Vec<Embedding>,
}

#[derive(Deserialize)]
struct Embedding {
    index: usize,
    embedding: Vec<f64>,
}

impl EmbeddingClient {
    /// Accept an OpenAI base URL or a complete embeddings endpoint.
    pub fn new(
        url: &str,
        model: String,
        api_key: Option<String>,
        batch_size: usize,
        timeout_ms: u64,
    ) -> Result<Self> {
        let url = url.trim_end_matches('/');
        let url = if url.ends_with("/embeddings") {
            url.to_owned()
        } else if url.ends_with("/v1") {
            format!("{url}/embeddings")
        } else {
            format!("{url}/v1/embeddings")
        };
        let uri = url
            .parse::<ureq::http::Uri>()
            .map_err(|_| error("EMBED_CONFIG", "invalid embeddings URL"))?;
        if !matches!(uri.scheme_str(), Some("http" | "https"))
            || uri.host().is_none()
            || uri.query().is_some()
            || uri
                .authority()
                .is_some_and(|value| value.as_str().contains('@'))
            || model.trim().is_empty()
            || batch_size == 0
            || timeout_ms == 0
        {
            return Err(error(
                "EMBED_CONFIG",
                "invalid embeddings client configuration",
            ));
        }
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(timeout_ms)))
            .max_redirects(0)
            .proxy(None)
            .build()
            .into();
        Ok(Self {
            url,
            model,
            api_key,
            batch_size,
            provider: "openai-compatible".into(),
            deployment_epoch: String::new(),
            dimension: None,
            agent,
        })
    }

    pub fn with_dimension(mut self, dim: Option<usize>) -> Result<Self> {
        if dim == Some(0) {
            return Err(error("EMBED_CONFIG", "dimension must be positive"));
        }
        self.dimension = dim;
        Ok(self)
    }
    pub(crate) fn dimension(&self) -> Option<usize> {
        self.dimension
    }
    pub fn with_provider(mut self, provider: String) -> Self {
        self.provider = provider;
        self
    }
    pub fn with_deployment_epoch(mut self, epoch: String) -> Self {
        self.deployment_epoch = epoch;
        self
    }
    pub(crate) fn profile(&self, dimension: usize) -> Result<String> {
        use boatmem_protocol::{canonical, sha256};
        Ok(sha256(&canonical(&(
            &self.provider,
            &self.model,
            &self.deployment_epoch,
            dimension,
            "paragraph-utf8-900-150-v1",
            "unit-l2-f32-le-v1",
        ))?))
    }
    pub(crate) fn model(&self) -> &str {
        &self.model
    }

    pub(crate) fn batch_size(&self) -> usize {
        self.batch_size
    }

    pub(crate) fn embed(&self, texts: &[&str], dimension: Option<usize>) -> Result<Vec<Vec<f32>>> {
        let mut request = self
            .agent
            .post(&self.url)
            .header("Content-Type", "application/json");
        let mut payload = serde_json::json!({"model":self.model,"input":texts});
        if let Some(dim) = self.dimension {
            payload["dimensions"] = dim.into();
        }
        let payload = payload.to_string();
        if let Some(key) = &self.api_key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let mut response = request.send(payload.as_bytes()).map_err(|err| match err {
            ureq::Error::StatusCode(status) => error("EMBED_HTTP", format!("HTTP status {status}")),
            ureq::Error::Timeout(_) => error("EMBED_TIMEOUT", "embedding request timed out"),
            _ => error("EMBED_UNAVAILABLE", "embedding request failed"),
        })?;
        if !response.status().is_success() {
            return Err(error(
                "EMBED_HTTP",
                format!("HTTP status {}", response.status().as_u16()),
            ));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|err| match err {
                ureq::Error::Timeout(_) => error("EMBED_TIMEOUT", "embedding response timed out"),
                _ => error("EMBED_RESPONSE", "invalid embedding response body"),
            })?;
        self.parse_response(&body, texts.len(), dimension.or(self.dimension))
    }

    fn parse_response(
        &self,
        body: &[u8],
        count: usize,
        dimension: Option<usize>,
    ) -> Result<Vec<Vec<f32>>> {
        let response: Response = serde_json::from_slice(body)
            .map_err(|_| error("EMBED_RESPONSE", "invalid embedding response JSON"))?;
        if response.model.as_ref().is_some_and(|m| m != &self.model) {
            return Err(error("EMBED_MODEL", "embedding response model differs"));
        }
        if response.data.len() != count {
            return Err(error("EMBED_RESPONSE", "embedding count differs"));
        }
        let mut ordered = vec![None; count];
        for row in response.data {
            let slot = ordered
                .get_mut(row.index)
                .filter(|slot| slot.is_none())
                .ok_or_else(|| error("EMBED_RESPONSE", "invalid or duplicate embedding index"))?;
            *slot = Some(row.embedding);
        }
        let dimension = dimension.or_else(|| Some(ordered.first()?.as_ref()?.len()));
        ordered
            .into_iter()
            .map(|row| {
                let vector =
                    row.ok_or_else(|| error("EMBED_RESPONSE", "missing embedding index"))?;
                normalize(vector, dimension)
            })
            .collect()
    }
}

fn normalize(vector: Vec<f64>, dimension: Option<usize>) -> Result<Vec<f32>> {
    if vector.is_empty() || dimension.is_some_and(|expected| expected != vector.len()) {
        return Err(error("EMBED_DIMENSION", "embedding dimension mismatch"));
    }
    if vector.iter().any(|value| !value.is_finite()) {
        return Err(error(
            "EMBED_VECTOR",
            "embedding contains a non-finite value",
        ));
    }
    let scale = vector.iter().map(|value| value.abs()).fold(0.0, f64::max);
    if scale == 0.0 {
        return Err(error("EMBED_VECTOR", "embedding has zero norm"));
    }
    // Scale first so the sum of squares handles even very large or tiny finite inputs.
    let norm = vector
        .iter()
        .map(|value| (value / scale).powi(2))
        .sum::<f64>()
        .sqrt();
    Ok(vector
        .into_iter()
        .map(|value| (value / scale / norm) as f32)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_tracks_semantics_across_endpoint_changes() {
        let client = |url| EmbeddingClient::new(url, "model".into(), None, 32, 5000).unwrap();
        let a = client("http://127.0.0.1:5001");
        let b = client("http://localhost:5999");
        assert_eq!(a.profile(3).unwrap(), b.profile(3).unwrap());
        assert_ne!(a.profile(3).unwrap(), b.profile(4).unwrap());
        assert_ne!(
            a.profile(3).unwrap(),
            b.clone().with_provider("other".into()).profile(3).unwrap()
        );
        assert_ne!(
            a.profile(3).unwrap(),
            b.with_deployment_epoch("v2".into()).profile(3).unwrap()
        );
    }
    #[test]
    fn response_requires_complete_permutation_and_finite_equal_dimensions() {
        let c = EmbeddingClient::new("http://localhost:1", "m".into(), None, 32, 5000).unwrap();
        let parse = |data| {
            c.parse_response(
                &serde_json::json!({"data":data}).to_string().into_bytes(),
                2,
                Some(2),
            )
        };
        let row = |i, v| serde_json::json!({"index":i,"embedding":v});
        let a = row(0, vec![1., 0.]);
        let b = row(1, vec![0., 1.]);
        assert_eq!(
            parse(vec![b.clone(), a.clone()]).unwrap(),
            [vec![1., 0.], vec![0., 1.]]
        );
        for malformed in [
            vec![a.clone()],
            vec![a.clone(), a.clone()],
            vec![b.clone(), row(2, vec![1., 0.])],
            vec![a.clone(), b.clone(), b],
            vec![a, row(1, vec![1.])],
        ] {
            assert!(parse(malformed).is_err());
        }
        for number in ["NaN", "Infinity", "1e400"] {
            let json = format!(r#"{{"data":[{{"index":0,"embedding":[{number}]}}]}}"#);
            assert!(c.parse_response(json.as_bytes(), 1, Some(1)).is_err());
        }
    }
    #[test]
    fn normalization_rejects_invalid_vectors_and_handles_extreme_scales() {
        for scale in [1e-300, 1.0, 1e300] {
            assert_eq!(
                normalize(vec![3.0 * scale, 4.0 * scale], Some(2)).unwrap(),
                [0.6, 0.8]
            );
        }
        for vector in [
            vec![0.0, 0.0],
            vec![f64::NAN, 1.0],
            vec![f64::INFINITY, 1.0],
        ] {
            assert_eq!(normalize(vector, Some(2)).unwrap_err().code, "EMBED_VECTOR");
        }
        assert_eq!(
            normalize(vec![1.0], Some(2)).unwrap_err().code,
            "EMBED_DIMENSION"
        );
    }
}
