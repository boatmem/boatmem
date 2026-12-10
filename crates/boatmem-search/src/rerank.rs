use boatmem_protocol::{Result, error};
use serde::Deserialize;
use std::time::Duration;

pub const DEFAULT_RERANK_TOP_N: usize = 32;
pub const MAX_RERANK_TOP_N: usize = 64;
pub const DEFAULT_RERANK_TIMEOUT_MS: u64 = 10_000;
pub const MAX_RERANK_DOC_BYTES: usize = 2_048;
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct RerankClient {
    url: String,
    model: String,
    api_key: Option<String>,
    top_n: usize,
    agent: ureq::Agent,
}

#[derive(Deserialize)]
struct Response {
    model: Option<String>,
    results: Vec<RerankRow>,
}

#[derive(Deserialize)]
struct RerankRow {
    index: usize,
    relevance_score: f64,
}

impl RerankClient {
    /// Accept a base URL or a complete `/v1/rerank` (or `/rerank`) endpoint.
    pub fn new(
        url: &str,
        model: String,
        api_key: Option<String>,
        top_n: usize,
        timeout_ms: u64,
    ) -> Result<Self> {
        let raw = url.trim();
        if raw.contains('#') || raw.contains('?') {
            return Err(error(
                "RERANK_CONFIG",
                "rerank URL must not contain query or fragment",
            ));
        }
        let url = raw.trim_end_matches('/');
        let url = if url.ends_with("/rerank") {
            url.to_owned()
        } else if url.ends_with("/v1") {
            format!("{url}/rerank")
        } else {
            format!("{url}/v1/rerank")
        };
        let uri = url
            .parse::<ureq::http::Uri>()
            .map_err(|_| error("RERANK_CONFIG", "invalid rerank URL"))?;
        let Some(host) = uri.host() else {
            return Err(error("RERANK_CONFIG", "rerank URL requires a host"));
        };
        let is_loopback = host.eq_ignore_ascii_case("localhost")
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        let scheme_ok = match uri.scheme_str() {
            Some("https") => true,
            Some("http") => is_loopback,
            _ => false,
        };
        if !scheme_ok
            || uri.query().is_some()
            || uri
                .authority()
                .is_some_and(|value| value.as_str().contains('@'))
            || model.trim().is_empty()
            || !(1..=MAX_RERANK_TOP_N).contains(&top_n)
            || timeout_ms == 0
        {
            return Err(error(
                "RERANK_CONFIG",
                "invalid rerank client configuration",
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
            top_n,
            agent,
        })
    }

    pub fn top_n(&self) -> usize {
        self.top_n
    }

    pub fn rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f64>> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }
        let mut request = self
            .agent
            .post(&self.url)
            .header("Content-Type", "application/json");
        let payload = serde_json::json!({
            "model": self.model,
            "query": query,
            "documents": documents,
            "top_n": documents.len(),
        })
        .to_string();
        if let Some(key) = &self.api_key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let mut response = request.send(payload.as_bytes()).map_err(|err| match err {
            ureq::Error::StatusCode(status) => {
                error("RERANK_HTTP", format!("HTTP status {status}"))
            }
            ureq::Error::Timeout(_) => error("RERANK_TIMEOUT", "rerank request timed out"),
            _ => error("RERANK_UNAVAILABLE", "rerank request failed"),
        })?;
        if !response.status().is_success() {
            return Err(error(
                "RERANK_HTTP",
                format!("HTTP status {}", response.status().as_u16()),
            ));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|err| match err {
                ureq::Error::Timeout(_) => error("RERANK_TIMEOUT", "rerank response timed out"),
                _ => error("RERANK_RESPONSE", "invalid rerank response body"),
            })?;
        let response: Response = serde_json::from_slice(&body)
            .map_err(|_| error("RERANK_RESPONSE", "invalid rerank response JSON"))?;
        if response.model.as_ref().is_some_and(|m| m != &self.model) {
            return Err(error("RERANK_MODEL", "rerank response model differs"));
        }
        let mut ordered = vec![None; documents.len()];
        for row in response.results {
            if !row.relevance_score.is_finite() {
                return Err(error("RERANK_RESPONSE", "non-finite rerank score"));
            }
            let slot = ordered
                .get_mut(row.index)
                .filter(|slot| slot.is_none())
                .ok_or_else(|| error("RERANK_RESPONSE", "invalid or duplicate rerank index"))?;
            *slot = Some(row.relevance_score);
        }
        ordered
            .into_iter()
            .map(|score| score.ok_or_else(|| error("RERANK_RESPONSE", "missing rerank index")))
            .collect()
    }
}

pub fn rerank_doc_text(title: Option<&str>, excerpt: &str) -> String {
    let raw = match title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) if !excerpt.trim().is_empty() => format!("{title}\n{excerpt}"),
        Some(title) => title.to_owned(),
        None => excerpt.to_owned(),
    };
    let end = raw.floor_char_boundary(MAX_RERANK_DOC_BYTES.min(raw.len()));
    raw[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_rerank_client_config() {
        assert!(RerankClient::new("http://127.0.0.1:19345", "m".into(), None, 32, 5_000).is_ok());
        assert!(RerankClient::new("http://localhost:19345", "m".into(), None, 32, 5_000).is_ok());
        assert!(RerankClient::new("http://[::1]:19345", "m".into(), None, 32, 5_000).is_ok());
        assert!(
            RerankClient::new("https://rerank.example.com", "m".into(), None, 32, 5_000).is_ok()
        );
        assert!(
            RerankClient::new("http://rerank.example.com", "m".into(), None, 32, 5_000).is_err()
        );
        assert!(
            RerankClient::new(
                "https://rerank.example.com/service#frag",
                "m".into(),
                None,
                32,
                5_000
            )
            .is_err()
        );
        assert!(
            RerankClient::new("http://user@127.0.0.1:19345", "m".into(), None, 32, 5_000).is_err()
        );
        assert!(
            RerankClient::new("http://127.0.0.1:19345?x=1", "m".into(), None, 32, 5_000).is_err()
        );
        assert!(RerankClient::new("http://127.0.0.1:19345", "".into(), None, 32, 5_000).is_err());
        assert!(RerankClient::new("http://127.0.0.1:19345", "m".into(), None, 0, 5_000).is_err());
        assert!(RerankClient::new("http://127.0.0.1:19345", "m".into(), None, 65, 5_000).is_err());
    }

    #[test]
    fn truncates_multibyte_doc_text_on_char_boundary() {
        let long = "中".repeat(1000);
        let text = rerank_doc_text(Some("标题"), &long);
        assert!(text.len() <= MAX_RERANK_DOC_BYTES);
        assert!(text.starts_with("标题\n"));
    }
}
