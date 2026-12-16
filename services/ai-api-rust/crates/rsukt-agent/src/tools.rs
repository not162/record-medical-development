use rsukt_core::PatientMemoryItem;
use rsukt_rag::{HybridRagEngine, KnowledgeGraphEngine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "search_medical_knowledge",
                "description": "Mengambil protokol dan pengetahuan medis umum terverifikasi dari dataset yang telah disetujui (APPROVED).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Pertanyaan atau istilah medis klinis" },
                        "top_k": { "type": "integer", "description": "Jumlah potongan bukti dokumen (1-5)", "default": 3 }
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "search_semantic_dataset",
                "description": "Melakukan pencarian semantik hibrida (BM25 + 384d cosine + RRF) dengan filter spesialisasi medis tertentu.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Pertanyaan klinis spesifik" },
                        "department": { "type": "string", "description": "Departemen spesialisasi (Kardiologi, Pulmonologi, Endokrinologi, Gastroenterologi)" }
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "get_authorized_record_history",
                "description": "Mengambil riwayat percakapan atau catatan memori klinis masa lalu milik pengguna yang terautentikasi dan berwenang.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query_context": { "type": "string", "description": "Konteks topik riwayat" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "get_approved_model_result",
                "description": "Mengambil ringkasan stratifikasi model klinis terverifikasi yang aktif di RSUKT.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "model_version": { "type": "string" },
                        "input_reference": { "type": "string" }
                    },
                    "required": ["model_version", "input_reference"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "compare_clinical_documents",
                "description": "Membandingkan dua atau lebih dokumen panduan klinis yang telah disetujui.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "document_ids": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["document_ids"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "get_source_citation",
                "description": "Mengambil metadata sumber terverifikasi lengkap untuk chunk_id atau doc_id tertentu.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "chunk_id": { "type": "string" }
                    },
                    "required": ["chunk_id"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "traverse_knowledge_graph",
                "description": "Menelusuri relasi Knowledge Graph medis (kontraindikasi obat, manifestasi gejala, pedoman klinis, spesialisasi).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "entity_query": { "type": "string", "description": "Entitas penyakit, obat, atau gejala" }
                    },
                    "required": ["entity_query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "assess_cardiovascular_risk",
                "description": "Menghitung estimasi stratifikasi risiko kardiovaskular pasien berdasarkan profil biometrik.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "age": { "type": "integer" },
                        "blood_pressure_systolic": { "type": "integer" },
                        "blood_pressure_diastolic": { "type": "integer" },
                        "cholesterol_level": { "type": "integer" },
                        "fasting_blood_sugar": { "type": "integer" },
                        "smoking_status": { "type": "string", "enum": ["Yes", "No"] }
                    },
                    "required": ["age"]
                }
            }
        }),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolTrace {
    pub tool_name: String,
    pub arguments: Value,
    pub result_preview: String,
}

pub struct ToolContext<'a> {
    pub rag: &'a HybridRagEngine,
    pub graph: &'a KnowledgeGraphEngine,
    pub user_memories: &'a [PatientMemoryItem],
    pub is_authenticated: bool,
}

pub fn execute_tool(name: &str, args: &Value, ctx: &ToolContext<'_>) -> Value {
    match name {
        "search_medical_knowledge" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("");
            let top_k = args
                .get("top_k")
                .and_then(Value::as_u64)
                .unwrap_or(3)
                .clamp(1, 5) as usize;
            let res = ctx.rag.retrieve(query, top_k, "PUBLIC", None);
            json!({
                "backend": res.backend,
                "results": res.evidence_context
            })
        }
        "search_semantic_dataset" => {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("");
            let dept = args.get("department").and_then(Value::as_str);
            let res = ctx.rag.retrieve(query, 3, "PUBLIC", dept);
            json!({
                "department_filter": dept,
                "results": res.evidence_context
            })
        }
        "get_authorized_record_history" => {
            if !ctx.is_authenticated {
                return json!({
                    "authorized": false,
                    "message": "Mode tamu bersifat ephemeral dan tidak menyimpan riwayat pasien."
                });
            }
            let q = args
                .get("query_context")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let filtered: Vec<&PatientMemoryItem> = ctx
                .user_memories
                .iter()
                .filter(|m| m.is_active && (q.is_empty() || m.content.to_lowercase().contains(&q)))
                .take(8)
                .collect();
            json!({
                "authorized": true,
                "memories": filtered
            })
        }
        "get_approved_model_result" => {
            let model = args
                .get("model_version")
                .and_then(Value::as_str)
                .unwrap_or("cardio-rust-v2");
            let input_ref = args
                .get("input_reference")
                .and_then(Value::as_str)
                .unwrap_or("");
            json!({
                "model_version": model,
                "status": "APPROVED_RUST_INFERENCE",
                "input_reference": input_ref,
                "note": "Inferensi native Rust aktif untuk mendukung keputusan edukatif klinis."
            })
        }
        "compare_clinical_documents" => {
            let ids = args
                .get("document_ids")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let docs: Vec<Value> = ids
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|id| ctx.rag.get_chunk_by_id(id))
                .map(|r| {
                    json!({
                        "chunk_id": r.id,
                        "doc_id": r.dataset_id,
                        "department": r.annotation_label,
                        "excerpt": r.content_text
                    })
                })
                .collect();
            json!({ "compared_documents": docs })
        }
        "get_source_citation" => {
            let cid = args.get("chunk_id").and_then(Value::as_str).unwrap_or("");
            if let Some(r) = ctx.rag.get_chunk_by_id(cid) {
                json!({
                    "valid": true,
                    "chunk_id": r.id,
                    "doc_id": r.dataset_id,
                    "department": r.annotation_label,
                    "source_file": r.source_file,
                    "source_version": r.source_version,
                    "checksum": r.checksum,
                    "approval_status": r.approval_status,
                    "content_excerpt": r.content_text
                })
            } else {
                json!({
                    "valid": false,
                    "error": "Sitasi dokumen tidak ditemukan atau belum disetujui."
                })
            }
        }
        "traverse_knowledge_graph" => {
            let eq = args
                .get("entity_query")
                .and_then(Value::as_str)
                .unwrap_or("");
            let trav = ctx.graph.traverse(eq, 2);
            json!(trav)
        }
        "assess_cardiovascular_risk" => {
            let age = args.get("age").and_then(Value::as_i64).unwrap_or(40);
            let sbp = args
                .get("blood_pressure_systolic")
                .and_then(Value::as_i64)
                .unwrap_or(120);
            let chol = args
                .get("cholesterol_level")
                .and_then(Value::as_i64)
                .unwrap_or(190);
            let fbs = args
                .get("fasting_blood_sugar")
                .and_then(Value::as_i64)
                .unwrap_or(95);
            let smoker = args
                .get("smoking_status")
                .and_then(Value::as_str)
                .map(|s| s.eq_ignore_ascii_case("yes"))
                .unwrap_or(false);

            let mut score = 0.08_f64;
            if age >= 55 {
                score += 0.22;
            } else if age >= 45 {
                score += 0.12;
            }
            if sbp >= 160 {
                score += 0.28;
            } else if sbp >= 140 {
                score += 0.16;
            }
            if chol >= 240 {
                score += 0.18;
            } else if chol >= 200 {
                score += 0.08;
            }
            if fbs >= 126 {
                score += 0.14;
            }
            if smoker {
                score += 0.18;
            }
            let prob = score.clamp(0.05, 0.96);
            let tier = if prob >= 0.60 {
                "TINGGI"
            } else if prob >= 0.35 {
                "SEDANG"
            } else {
                "RENDAH"
            };
            json!({
                "model": "rust-cardio-risk-v2.0",
                "risk_score": (prob * 1000.0).round() / 1000.0,
                "risk_category": tier,
                "recommendation": "Gunakan hasil ini hanya sebagai edukasi; evaluasi langsung ke Poli Jantung atau Penyakit Dalam diperlukan untuk pemeriksaan EKG dan profil lipid lengkap."
            })
        }
        _ => json!({ "error": format!("Tool '{}' tidak dikenali", name) }),
    }
}
