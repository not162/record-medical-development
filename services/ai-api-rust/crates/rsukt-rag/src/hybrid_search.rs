use once_cell::sync::Lazy;
use regex::Regex;
use rsukt_core::{DatasetRecord, EvidenceItem};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

use crate::query_analysis::{analyze_clinical_query, RAG_STOPWORDS};

const RAW_KB_JSON: &str = include_str!("../../../datasets/kb_chunks.json");
const RRF_K: f64 = 60.0;
const EMBED_DIM: usize = 384;

#[derive(Debug, Deserialize)]
struct RawKbChunk {
    chunk_id: String,
    doc_id: String,
    department: String,
    text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StdpWeights {
    pub weights: [f64; 8],
    pub updates_count: u64,
}

impl Default for StdpWeights {
    fn default() -> Self {
        Self {
            weights: [1.20, 1.05, 0.90, 0.55, 0.70, 0.45, 0.65, 0.40],
            updates_count: 0,
        }
    }
}

impl StdpWeights {
    pub fn apply_rlhf(&mut self, positive: bool) {
        let lr = if positive { 0.04 } else { -0.02 };
        for w in &mut self.weights {
            *w = (*w + lr).clamp(0.10, 3.00);
        }
        self.updates_count += 1;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagRetrieveResult {
    pub evidence_context: Vec<EvidenceItem>,
    pub backend: String,
    pub detected_department: String,
    pub total_approved_chunks: usize,
}

static TOKEN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[a-z0-9]+").unwrap());

pub fn tokenize_terms(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    TOKEN_RE
        .find_iter(&lower)
        .map(|m| m.as_str())
        .filter(|t| t.len() > 1 && !RAG_STOPWORDS.contains(t))
        .map(str::to_string)
        .collect()
}

/// Deterministic 384-d signed character-trigram + word projection vector (L2 normalized).
pub fn encode_384d(text: &str) -> Vec<f32> {
    let mut vec = vec![0.0_f32; EMBED_DIM];
    let clean = text
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let bytes = clean.as_bytes();
    if bytes.len() >= 3 {
        for win in bytes.windows(3) {
            let mut hasher = Sha256::new();
            hasher.update(win);
            let digest = hasher.finalize();
            let h = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
            let idx = (h as usize) % EMBED_DIM;
            let sign = if ((h >> 8) & 1) == 0 { 1.0 } else { -1.0 };
            vec[idx] += sign;
        }
    }
    for tok in tokenize_terms(&clean) {
        let mut hasher = Sha256::new();
        hasher.update(tok.as_bytes());
        let digest = hasher.finalize();
        let h = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
        let idx = (h as usize) % EMBED_DIM;
        let sign = if ((h >> 9) & 1) == 0 { 1.5 } else { -1.5 };
        vec[idx] += sign;
    }
    let norm = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-8 {
        for v in &mut vec {
            *v /= norm;
        }
    }
    vec
}

fn cosine_sim(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (*x as f64) * (*y as f64))
        .sum()
}

#[derive(Debug, Clone)]
struct IndexedChunk {
    record: DatasetRecord,
    tokens: Vec<String>,
    term_freq: HashMap<String, usize>,
    embedding: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct HybridRagEngine {
    chunks: Vec<IndexedChunk>,
    doc_freq: HashMap<String, usize>,
    avg_doc_len: f64,
    pub stdp: StdpWeights,
}

impl HybridRagEngine {
    pub fn load_bundled() -> Self {
        let raw_chunks: Vec<RawKbChunk> = serde_json::from_str(RAW_KB_JSON).unwrap_or_default();
        let now = chrono::Utc::now();
        let records = raw_chunks
            .into_iter()
            .map(|c| {
                let mut h = Sha256::new();
                h.update(c.text.as_bytes());
                let checksum = format!("{:x}", h.finalize());
                DatasetRecord {
                    id: c.chunk_id,
                    dataset_id: c.doc_id,
                    source_file: "kb_chunks.json".to_string(),
                    source_format: "JSON".to_string(),
                    source_version: "2.0.0".to_string(),
                    content_text: c.text,
                    annotation_label: Some(c.department),
                    access_scope: "PUBLIC".to_string(),
                    checksum,
                    approval_status: "APPROVED".to_string(),
                    created_at: now,
                }
            })
            .collect();
        Self::from_records(records)
    }

    pub fn from_records(records: Vec<DatasetRecord>) -> Self {
        let mut engine = Self {
            chunks: Vec::new(),
            doc_freq: HashMap::new(),
            avg_doc_len: 1.0,
            stdp: StdpWeights::default(),
        };
        engine.rebuild(records);
        engine
    }

    pub fn rebuild(&mut self, records: Vec<DatasetRecord>) {
        self.chunks.clear();
        self.doc_freq.clear();
        let mut total_len = 0usize;

        for rec in records.into_iter().filter(|r| r.approval_status == "APPROVED") {
            let tokens = tokenize_terms(&rec.content_text);
            total_len += tokens.len();
            let mut tf = HashMap::new();
            let mut seen = HashSet::new();
            for t in &tokens {
                *tf.entry(t.clone()).or_insert(0) += 1;
                if seen.insert(t.clone()) {
                    *self.doc_freq.entry(t.clone()).or_insert(0) += 1;
                }
            }
            let embedding = encode_384d(&rec.content_text);
            self.chunks.push(IndexedChunk {
                record: rec,
                tokens,
                term_freq: tf,
                embedding,
            });
        }

        self.avg_doc_len = if self.chunks.is_empty() {
            1.0
        } else {
            (total_len as f64 / self.chunks.len() as f64).max(1.0)
        };
    }

    pub fn total_chunks(&self) -> usize {
        self.chunks.len()
    }

    pub fn get_chunk_by_id(&self, chunk_id: &str) -> Option<&DatasetRecord> {
        self.chunks
            .iter()
            .find(|c| c.record.id == chunk_id || c.record.dataset_id == chunk_id)
            .map(|c| &c.record)
    }

    pub fn retrieve(
        &self,
        query: &str,
        top_k: usize,
        access_scope: &str,
        department_filter: Option<&str>,
    ) -> RagRetrieveResult {
        let analysis = analyze_clinical_query(query);
        let q_tokens = tokenize_terms(query);
        let q_vec = encode_384d(query);
        let n_docs = self.chunks.len() as f64;
        let k1 = 1.5_f64;
        let b = 0.75_f64;

        let mut sparse_scored: Vec<(usize, f64)> = Vec::new();
        let mut dense_scored: Vec<(usize, f64)> = Vec::new();

        for (idx, chunk) in self.chunks.iter().enumerate() {
            if chunk.record.approval_status != "APPROVED" {
                continue;
            }
            if chunk.record.access_scope != "PUBLIC" && chunk.record.access_scope != access_scope {
                continue;
            }
            if let Some(df_filter) = department_filter {
                let dept = chunk.record.annotation_label.as_deref().unwrap_or("");
                if !dept.to_lowercase().contains(&df_filter.to_lowercase()) {
                    continue;
                }
            }

            let dl = chunk.tokens.len() as f64;
            let mut bm25 = 0.0_f64;
            for qt in &q_tokens {
                if let Some(&tf) = chunk.term_freq.get(qt) {
                    let df = *self.doc_freq.get(qt).unwrap_or(&0) as f64;
                    let idf = ((n_docs - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.0);
                    let tf_f = tf as f64;
                    bm25 += idf * ((tf_f * (k1 + 1.0)) / (tf_f + k1 * (1.0 - b + b * (dl / self.avg_doc_len))));
                }
            }
            if bm25 > 0.0 {
                sparse_scored.push((idx, bm25));
            }
            let cos = cosine_sim(&q_vec, &chunk.embedding);
            dense_scored.push((idx, cos));
        }

        sparse_scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        dense_scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut rrf: HashMap<usize, f64> = HashMap::new();
        for (rank, (idx, _)) in sparse_scored.iter().enumerate() {
            *rrf.entry(*idx).or_insert(0.0) += 1.0 / (RRF_K + (rank + 1) as f64);
        }
        for (rank, (idx, _)) in dense_scored.iter().enumerate() {
            *rrf.entry(*idx).or_insert(0.0) += 1.0 / (RRF_K + (rank + 1) as f64);
        }

        // STDP lightweight re-ranking bonus
        let q_set: HashSet<&str> = q_tokens.iter().map(String::as_str).collect();
        let mut ranked: Vec<(usize, f64)> = rrf
            .into_iter()
            .map(|(idx, base_rrf)| {
                let c = &self.chunks[idx];
                let d_set: HashSet<&str> = c.tokens.iter().map(String::as_str).collect();
                let inter = q_set.intersection(&d_set).count() as f64;
                let union = q_set.union(&d_set).count().max(1) as f64;
                let jaccard = inter / union;
                let dept_match = if c
                    .record
                    .annotation_label
                    .as_deref()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(&analysis.primary_department)
                {
                    1.0
                } else {
                    0.0
                };
                let stdp_score = base_rrf
                    + 0.01 * (self.stdp.weights[0] * jaccard + self.stdp.weights[2] * dept_match);
                (idx, stdp_score)
            })
            .collect();

        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        // Require at least minimal overlap or decent dense cosine when department wasn't matched
        let evidence_context = ranked
            .into_iter()
            .filter(|(idx, _)| {
                let c = &self.chunks[*idx];
                let cos = cosine_sim(&q_vec, &c.embedding);
                let has_lex = q_tokens.iter().any(|t| c.term_freq.contains_key(t));
                has_lex || cos >= 0.16
            })
            .take(top_k)
            .map(|(idx, score)| {
                let rec = &self.chunks[idx].record;
                EvidenceItem {
                    chunk_id: rec.id.clone(),
                    doc_id: rec.dataset_id.clone(),
                    source_file: rec.source_file.clone(),
                    source_version: rec.source_version.clone(),
                    department: rec.annotation_label.clone().unwrap_or_else(|| "Umum".into()),
                    relevance_score: (score * 10_000.0).round() / 10_000.0,
                    approval_status: rec.access_scope.clone(),
                    excerpt: rec.content_text.clone(),
                }
            })
            .collect();

        RagRetrieveResult {
            evidence_context,
            backend: "rust-hybrid (BM25 + 384d-cosine + RRF + STDP)".to_string(),
            detected_department: analysis.primary_department,
            total_approved_chunks: self.chunks.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_bundled_kb_and_retrieves_cardio() {
        let rag = HybridRagEngine::load_bundled();
        assert!(rag.total_chunks() >= 5);
        let res = rag.retrieve("nyeri dada menjalar lengan kiri", 3, "PUBLIC", None);
        assert!(!res.evidence_context.is_empty());
        assert_eq!(res.evidence_context[0].doc_id, "KB-CARD-001");
    }
}
