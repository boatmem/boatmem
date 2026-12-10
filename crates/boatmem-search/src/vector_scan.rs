use super::{error, sql};
use boatmem_protocol::Result;
use rusqlite::Connection;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

// The projection transaction pins all rows used to build a generation. An index rewrite,
// delta or erasure changes its key, even when rebuilding at the same ledger head.
#[derive(PartialEq)]
struct Key {
    store: String,
    generation: String,
    watermark: u64,
}
static CACHE: Mutex<Option<(Key, Arc<Matrix>)>> = Mutex::new(None);

pub fn invalidate(store: &str) {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.as_ref().is_some_and(|(k, _)| k.store == store) {
        *cache = None;
    }
}

pub(super) struct Matrix {
    dim: usize,
    values: Vec<f32>,
    offsets: HashMap<String, usize>,
    pub memories: Vec<Memory>,
    pub records: Vec<Record>,
    pub units: HashMap<i64, Vec<UnitChunk>>,
}

pub(super) struct Record {
    pub id: Arc<str>,
    pub doc: i64,
    pub seq: u64,
    pub local: bool,
    pub topics: Vec<String>,
}
impl Record {
    pub fn eligible(&self, k: u64, topic: Option<&str>) -> bool {
        self.seq <= k && topic.is_none_or(|t| self.topics.iter().any(|v| v == t))
    }
}
pub(super) struct UnitChunk {
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub digest: String,
}
pub(super) struct Memory {
    pub id: Arc<str>,
    pub subject: String,
    pub scope: String,
    pub fact: bool,
    pub valid_from: Option<i64>,
    pub valid_to: Option<i64>,
    pub expires: Option<i64>,
    pub chunks: Vec<Chunk>,
}
pub(super) struct Chunk {
    pub row: usize,
    pub from: u64,
    pub until: Option<u64>,
    pub matter: Option<String>,
}

impl Matrix {
    pub fn get(conn: &Connection, store: &str, profile: &str, dim: usize) -> Result<Arc<Self>> {
        let key = conn
            .query_row(
                "SELECT generation,forget_watermark FROM projection_vector_meta,metadata",
                [],
                |r| {
                    Ok(Key {
                        store: store.into(),
                        generation: r.get(0)?,
                        watermark: r.get(1)?,
                    })
                },
            )
            .map_err(sql)?;
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached, matrix)) = &*cache
            && key == *cached
        {
            return Ok(matrix.clone());
        }
        let mut matrix = Self {
            dim,
            values: Vec::new(),
            offsets: HashMap::new(),
            memories: Vec::new(),
            records: Vec::new(),
            units: HashMap::new(),
        };
        let mut vectors = conn.prepare("SELECT text_sha256,vec_blob FROM chunk_embeddings WHERE profile_hash=? ORDER BY text_sha256").map_err(sql)?;
        let mut rows = vectors.query([profile]).map_err(sql)?;
        while let Some(r) = rows.next().map_err(sql)? {
            let bytes = r
                .get_ref(1)
                .map_err(sql)?
                .as_blob()
                .map_err(|e| error("VECTOR_DIMENSION", e))?;
            super::vector::validate_norm(bytes, dim)?;
            matrix
                .offsets
                .insert(r.get(0).map_err(sql)?, matrix.values.len() / dim);
            matrix.values.extend(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes),
            );
        }
        let mut chunks=conn.prepare("SELECT doc_id,start_byte,end_byte,text_sha256 FROM unit_chunks ORDER BY doc_id,start_byte").map_err(sql)?;
        let mut rows = chunks.query([]).map_err(sql)?;
        while let Some(r) = rows.next().map_err(sql)? {
            let digest: String = r.get(3).map_err(sql)?;
            let row = matrix.row(&digest)?;
            matrix
                .units
                .entry(r.get(0).map_err(sql)?)
                .or_default()
                .push(UnitChunk {
                    row,
                    digest,
                    start: r.get(1).map_err(sql)?,
                    end: r.get(2).map_err(sql)?,
                });
        }
        let mut records=conn.prepare("SELECT o.rowid,o.occurrence_id,o.doc_id,o.seq,o.is_local,t.topic FROM occurrences o LEFT JOIN occurrence_topics t ON t.occurrence_rowid=o.rowid ORDER BY o.rowid").map_err(sql)?;
        let mut rows = records.query([]).map_err(sql)?;
        let mut previous = None;
        while let Some(r) = rows.next().map_err(sql)? {
            let id: i64 = r.get(0).map_err(sql)?;
            if previous != Some(id) {
                matrix.records.push(Record {
                    id: r.get::<_, String>(1).map_err(sql)?.into(),
                    doc: r.get(2).map_err(sql)?,
                    seq: r.get(3).map_err(sql)?,
                    local: r.get(4).map_err(sql)?,
                    topics: Vec::new(),
                });
                previous = Some(id);
            }
            if let Some(topic) = r.get(5).map_err(sql)? {
                matrix.records.last_mut().unwrap().topics.push(topic);
            }
        }
        if super::documents::initialized(conn)? {
            let memory_sql="SELECT d.doc_id,d.item_id,d.subject_key,d.scope,
                d.kind IN ('fact','commitment') AND d.epistemic_level IN ('attributed','formal_evidence'),
                d.valid_from_utc_us,d.valid_to_utc_us,d.expires_utc_us,
                c.from_seq,c.until_seq,c.matter_key,c.text_sha256
                FROM memory_chunks c JOIN memory_docs d USING(doc_id)
                ORDER BY c.doc_id,c.from_seq,c.start_byte";
            let mut stmt = conn.prepare(memory_sql).map_err(sql)?;
            let mut rows = stmt.query([]).map_err(sql)?;
            let mut previous = None;
            while let Some(r) = rows.next().map_err(sql)? {
                let doc: i64 = r.get(0).map_err(sql)?;
                if previous != Some(doc) {
                    matrix.memories.push(Memory {
                        id: r.get::<_, String>(1).map_err(sql)?.into(),
                        subject: r.get(2).map_err(sql)?,
                        scope: r.get(3).map_err(sql)?,
                        fact: r.get(4).map_err(sql)?,
                        valid_from: r.get(5).map_err(sql)?,
                        valid_to: r.get(6).map_err(sql)?,
                        expires: r.get(7).map_err(sql)?,
                        chunks: Vec::new(),
                    });
                    previous = Some(doc);
                }
                let row = matrix.row(
                    r.get_ref(11)
                        .map_err(sql)?
                        .as_str()
                        .map_err(|e| error("VECTOR_CHUNK", e))?,
                )?;
                matrix.memories.last_mut().unwrap().chunks.push(Chunk {
                    row,
                    from: r.get(8).map_err(sql)?,
                    until: r.get(9).map_err(sql)?,
                    matter: r.get(10).map_err(sql)?,
                });
            }
        }
        let matrix = Arc::new(matrix);
        *cache = Some((key, matrix.clone()));
        Ok(matrix)
    }
    pub fn row(&self, digest: &str) -> Result<usize> {
        self.offsets
            .get(digest)
            .copied()
            .ok_or_else(|| error("VECTOR_CHUNK", "missing chunk embedding"))
    }
    pub fn scan(&self, query: &[f32]) -> Vec<f32> {
        // Split large memory-bandwidth-bound scans into disjoint row ranges.
        if self.values.len() >= 32 * 1024 * 1024 {
            let workers = std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(4);
            let mut scores = vec![0.; self.values.len() / self.dim];
            let block = scores.len().div_ceil(workers);
            std::thread::scope(|scope| {
                for (v, out) in self
                    .values
                    .chunks(block * self.dim)
                    .zip(scores.chunks_mut(block))
                {
                    scope.spawn(move || {
                        for (row, score) in v.chunks_exact(self.dim).zip(out) {
                            *score = dot(row, query);
                        }
                    });
                }
            });
            return scores;
        }
        self.values
            .chunks_exact(self.dim)
            .map(|v| dot(v, query))
            .collect()
    }
}

// Independent lanes allow LLVM to vectorize on stable Rust without architecture-specific FFI.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (av, tail) = a.as_chunks::<8>();
    let (bv, rest) = b.as_chunks::<8>();
    let mut lanes = [0.0; 8];
    for (x, y) in av.iter().zip(bv) {
        for j in 0..8 {
            lanes[j] += x[j] * y[j];
        }
    }
    (lanes.into_iter().sum::<f32>() + tail.iter().zip(rest).map(|(x, y)| x * y).sum::<f32>())
        .clamp(-1.0, 1.0)
}

/// Positive, eligible MaxSim scores. Lexical overlaps can request their exact ranks
/// independently of the output window. Semantic-only pages use a bounded max heap.
#[derive(Default)]
pub struct Scores(Vec<(Arc<str>, f64)>);
#[derive(Clone, Copy)]
struct Ranked<'a>(&'a (Arc<str>, f64));
impl Ord for Ranked<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .0
            .1
            .total_cmp(&self.0.1)
            .then_with(|| self.0.0.cmp(&other.0.0))
    }
}
impl PartialOrd for Ranked<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Ranked<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Ranked<'_> {}
impl Scores {
    pub(super) fn push(&mut self, value: (Arc<str>, f64)) {
        self.0.push(value);
    }

    pub fn similarities_for<'a>(&self, ids: impl Iterator<Item = &'a str>) -> HashMap<&str, f64> {
        let requested: std::collections::HashSet<_> = ids.collect();
        self.0
            .iter()
            .filter(|(id, _)| requested.contains(id.as_ref()))
            .map(|(id, score)| (id.as_ref(), *score))
            .collect()
    }
    pub fn ranks_for<'a>(&self, ids: impl Iterator<Item = &'a str>) -> HashMap<&str, usize> {
        let requested: std::collections::HashSet<_> = ids.collect();
        if requested.is_empty() {
            return HashMap::new();
        }
        let mut targets = self
            .0
            .iter()
            .filter(|r| requested.contains(r.0.as_ref()))
            .map(Ranked)
            .collect::<Vec<_>>();
        targets.sort_unstable();
        let mut increments = vec![0; targets.len()];
        for row in &self.0 {
            let first_lower = targets.partition_point(|t| *t <= Ranked(row));
            if let Some(count) = increments.get_mut(first_lower) {
                *count += 1;
            }
        }
        let mut rank = 1;
        targets
            .into_iter()
            .zip(increments)
            .map(|(t, inc)| {
                rank += inc;
                (t.0.0.as_ref(), rank)
            })
            .collect()
    }
    fn page(&self, after: Option<Ranked<'_>>, size: usize) -> Vec<Ranked<'_>> {
        let mut heap =
            std::collections::BinaryHeap::<Ranked>::with_capacity(size.min(self.0.len()));
        for row in self.0.iter().map(Ranked) {
            if after.is_some_and(|last| row <= last) {
                continue;
            }
            if heap.len() < size {
                heap.push(row);
            } else if let Some(mut worst) = heap.peek_mut()
                && row < *worst
            {
                *worst = row;
            }
        }
        heap.into_sorted_vec()
    }
    pub fn ranked(&self) -> impl Iterator<Item = &(Arc<str>, f64)> {
        let mut after = None;
        let mut page = Vec::new().into_iter();
        let mut done = false;
        std::iter::from_fn(move || {
            if page.len() == 0 && !done {
                let next = self.page(after, 64);
                done = next.len() < 64;
                after = next.last().copied();
                page = next.into_iter();
            }
            page.next().map(|r| r.0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_pages_and_overlap_ranks_match_exhaustive_order() {
        let scores = Scores(
            (0..513)
                .map(|i| (Arc::from(format!("id-{i}")), f64::from(i * 17 % 31) / 31.))
                .collect(),
        );
        let mut sorted = scores.0.clone();
        sorted.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        assert!(scores.ranked().eq(sorted.iter()));
        let ranks = scores.ranks_for(sorted.iter().step_by(13).map(|(id, _)| id.as_ref()));
        for (i, (id, _)) in sorted.iter().enumerate().step_by(13) {
            assert_eq!(ranks[id.as_ref()], i + 1);
        }
        for dim in 1..80 {
            let a = (0..dim)
                .map(|i| (i as f32 * 0.31).sin() / 9.)
                .collect::<Vec<_>>();
            let b = (0..dim)
                .map(|i| (i as f32 * 0.27).cos() / 9.)
                .collect::<Vec<_>>();
            let reference = a
                .iter()
                .zip(&b)
                .map(|(&x, &y)| f64::from(x) * f64::from(y))
                .sum::<f64>();
            assert!((f64::from(dot(&a, &b)) - reference).abs() < 1e-6);
        }
    }

    #[test]
    #[ignore = "warm release-mode timing, run with --ignored --nocapture"]
    fn continuous_scan_top64_benchmark() {
        use std::{hint::black_box, time::Instant};
        for (n, dim) in [
            (10_000, 768),
            (100_000, 768),
            (10_000, 1536),
            (100_000, 1536),
        ] {
            let matrix = Matrix {
                dim,
                values: (0..n * dim)
                    .map(|i| ((i % 997) as f32 / 498. - 1.) / 28.)
                    .collect(),
                offsets: Default::default(),
                memories: Vec::new(),
                units: Default::default(),
                records: Vec::new(),
            };
            let query = &matrix.values[89 * dim..90 * dim];
            let mut scores = Scores((0..n).map(|i| (Arc::from(i.to_string()), 0.)).collect());
            let mut samples = Vec::new();
            for pass in 0..26 {
                let start = Instant::now();
                let dots = matrix.scan(black_box(query));
                for (row, cosine) in scores.0.iter_mut().zip(dots) {
                    row.1 = f64::from(cosine);
                }
                black_box(scores.page(None, 64));
                if pass > 0 {
                    samples.push(start.elapsed());
                }
            }
            samples.sort();
            eprintln!(
                "{n} x {dim}, exact top64, 25 warm runs: p50={:?} p95={:?}",
                samples[12], samples[23]
            );
        }
    }
}
