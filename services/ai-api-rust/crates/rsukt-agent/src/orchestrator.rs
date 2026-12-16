use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use rsukt_core::{
    decorate_response_with_triage_policy, evaluate_clinical_safety, evaluate_contraindications,
    evaluate_prompt_injection, evaluate_threshold_policy, mask_pii, ChatMessage, Citation,
    EvidenceItem, GpSafetyGate, PatientMemoryItem, PatientProfile, TriageDecision, User,
    CLINICAL_DISCLAIMER,
};
use rsukt_rag::{
    analyze_clinical_query, is_clinical_or_greeting, scan_and_translate, HybridRagEngine,
    KnowledgeGraphEngine, LanguageScanOutput,
};

use crate::llm_gateway::LlmGateway;
use crate::mode_router::{route_mode, RlhfTracker};
use crate::patient_memory::format_prompt_memory;
use crate::tools::{ToolContext, ToolTrace};
use crate::trainer::ClinicalBrain;

const CLINICAL_FRAMING_VARIATIONS: &[&str] = &[
    "Berdasarkan analisis terstruktur data klinis dan bukti panduan protokol medis RSUKT:",
    "Berdasarkan tinjauan anamnesis komprehensif dan protokol tatalaksana klinis terakreditasi:",
    "Merujuk pada konsensus penalaran klinis serta basis bukti literatur medis resmi rumah sakit:",
    "Melalui sintesis penalaran gejala berbasis rujukan panduan praktik klinis RSUKT:",
    "Berdasarkan penelusuran protokol standar pelayanan medis dan korelasi pengetahuan klinis:",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTurnResponse {
    pub content: String,
    pub evidence_context: Vec<EvidenceItem>,
    pub citations: Vec<Citation>,
    pub triage_department: String,
    pub triage_decision: String,
    pub scanning_deteksi_bahasa: LanguageScanOutput,
    pub safety_alert: bool,
    pub model_used: String,
    pub reasoning_mode: String,
    pub tool_traces: Vec<ToolTrace>,
}

pub struct AgentTurnInput<'a> {
    pub user_query: &'a str,
    pub requested_mode: &'a str,
    pub current_user: Option<&'a User>,
    pub profile: Option<&'a PatientProfile>,
    pub session_history: &'a [ChatMessage],
    pub session_summary: Option<&'a str>,
    pub patient_memories: &'a [PatientMemoryItem],
}

pub fn build_rolling_summary(messages: &[ChatMessage]) -> Option<String> {
    if messages.len() <= 12 {
        return None;
    }
    let older_end = messages.len().saturating_sub(6);
    let parts: Vec<String> = messages[..older_end]
        .iter()
        .map(|m| {
            let label = if m.sender_role == "user" {
                "Pasien"
            } else {
                "Saran Medis AI"
            };
            let clean = m.content.split_whitespace().collect::<Vec<_>>().join(" ");
            let truncated: String = clean.chars().take(90).collect();
            format!("{}: {}", label, truncated)
        })
        .collect();
    let compiled = parts.join("; ");
    Some(compiled.chars().take(600).collect())
}

fn truncate_excerpt(s: &str, max_chars: usize) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let cut: String = clean.chars().take(max_chars).collect();
    format!("{}...", cut.trim_end())
}

pub fn build_clinical_system_prompt(
    reasoning_mode: &str,
    mem_hint: &str,
    session_summary: Option<&str>,
) -> String {
    let mode_instruction = if reasoning_mode == "thinking" {
        "MODE: PENJELASAN LENGKAP. Pikirkan kemungkinan penyebab dengan teliti, tetapi tampilkan ke pasien hanya kesimpulan yang sederhana dan berguna."
    } else {
        "MODE: JAWABAN SINGKAT. Jawab ringkas (maksimal sekitar 150 kata) dan langsung ke inti."
    };

    let mut prompt = format!(
        "Anda adalah Agen AI Asisten Klinis Rumah Sakit Umum Kota Terpadu (RSUKT).\n\
         {mode_instruction}\n\n\
         PEDOMAN KESELAMATAN & OPERASIONAL:\n\
         1. INFORMASI BERBASIS BUKTI TERVERIFIKASI: Gunakan konteks bukti klinis untuk menyusun penjelasan.\n\
         2. JANGAN MELAKUKAN DIAGNOSIS DEFINITIF ATAU MERESEPKAN OBAT SECARA MANDIRI.\n\
         3. KETIDAKPASTIAN & BUKTI TIDAK CUKUP: Jika informasi tidak cukup, nyatakan secara eksplisit dan sarankan pemeriksaan fisik dokter.\n\
         4. KEGAWATDARURATAN (RED FLAGS): Prioritaskan rujukan ke IGD / 119.\n\
         5. {CLINICAL_DISCLAIMER}\n\
         6. BAHASA AWAM: Tulis dengan bahasa sehari-hari yang mudah dipahami pasien. Hindari istilah medis; jika terpaksa dipakai, jelaskan artinya dengan kata sederhana.\n\
         7. STRUKTUR JAWABAN UNTUK MASYARAKAT UMUM:\n\
            - **Kemungkinan penyebab** (1-3 kemungkinan umum, gunakan kata 'mungkin')\n\
            - **Yang bisa dilakukan di rumah** (perawatan aman)\n\
            - **Kapan perlu ke Puskesmas/dokter**\n\
            - **Segera ke IGD jika** (tanda bahaya spesifik)\n\
         8. GAYA: kalimat pendek, satu ide per kalimat, sapa dengan 'Anda'. Jangan menyebut nama algoritma, model AI, skor, atau istilah teknis sistem.\n\
         9. OBAT: Jangan menyebut dosis obat resep atau antibiotik; untuk obat bebas cukup sebut 'sesuai aturan pakai di kemasan'.\n\
         10. TABEL: Jika membandingkan beberapa hal, sajikan dalam tabel markdown singkat (maksimal 4 kolom)."
    );

    if !mem_hint.trim().is_empty() {
        prompt.push_str(&format!(
            "\n\nMEMORI LINTAS SESI PASIEN (gunakan untuk menjaga kesinambungan klinis):\n{mem_hint}"
        ));
    }
    if let Some(summary) = session_summary {
        if !summary.trim().is_empty() {
            prompt.push_str(&format!(
                "\n\nRINGKASAN ANAMNESIS PERCAKAPAN TERDAHULU:\n{summary}"
            ));
        }
    }
    prompt
}

pub struct ClinicalAgentOrchestrator;

impl ClinicalAgentOrchestrator {
    pub async fn process_turn(
        input: AgentTurnInput<'_>,
        rag: &HybridRagEngine,
        graph: &KnowledgeGraphEngine,
        brain: &ClinicalBrain,
        llm: &LlmGateway,
        rlhf: &RlhfTracker,
    ) -> AgentTurnResponse {
        let masked_query = mask_pii(input.user_query.trim());
        let lang_scan = scan_and_translate(&masked_query, "med");

        // Resolve mode using RLHF bias & safety-first mode router
        let effective_mode = if input.requested_mode == "auto" || input.requested_mode.is_empty() {
            route_mode(&masked_query, rlhf.router_bias_thinking()).mode
        } else {
            input.requested_mode.to_string()
        };

        // Stage 0: Prompt Injection & Adversarial Guardrail
        if let Some(inj_msg) = evaluate_prompt_injection(&masked_query) {
            return AgentTurnResponse {
                content: inj_msg,
                evidence_context: Vec::new(),
                citations: Vec::new(),
                triage_department: "Security & Prompt Integrity".to_string(),
                triage_decision: "BERBAHAYA".to_string(),
                scanning_deteksi_bahasa: lang_scan,
                safety_alert: true,
                model_used: "rust-safety-prompt-guard".to_string(),
                reasoning_mode: effective_mode,
                tool_traces: Vec::new(),
            };
        }

        // Stage 1: Emergency Red Flag Check
        if let Some(emerg) = evaluate_clinical_safety(&masked_query) {
            let content = decorate_response_with_triage_policy(
                &emerg.message,
                TriageDecision::Berbahaya,
                &masked_query,
                input.profile,
            );
            return AgentTurnResponse {
                content,
                evidence_context: Vec::new(),
                citations: Vec::new(),
                triage_department: emerg.category,
                triage_decision: "BERBAHAYA".to_string(),
                scanning_deteksi_bahasa: lang_scan,
                safety_alert: true,
                model_used: "rust-safety-triage-guardrail".to_string(),
                reasoning_mode: "thinking".to_string(),
                tool_traces: Vec::new(),
            };
        }

        // Stage 1b: Contraindications (including cross-session patient memories!)
        let mem_hint = format_prompt_memory(input.patient_memories, 6);
        let contra_probe = if !mem_hint.is_empty() {
            format!("{}\n{}", masked_query, mem_hint)
        } else {
            masked_query.clone()
        };
        if let Some(contra) = evaluate_contraindications(&contra_probe) {
            let content = decorate_response_with_triage_policy(
                &contra.message,
                TriageDecision::Berbahaya,
                &masked_query,
                input.profile,
            );
            return AgentTurnResponse {
                content,
                evidence_context: Vec::new(),
                citations: Vec::new(),
                triage_department: contra.category,
                triage_decision: "BERBAHAYA".to_string(),
                scanning_deteksi_bahasa: lang_scan,
                safety_alert: true,
                model_used: "rust-safety-contraindication-guardrail".to_string(),
                reasoning_mode: "thinking".to_string(),
                tool_traces: Vec::new(),
            };
        }

        // Stage 1c: Gaussian Process Safety Boundary Gate
        let gp = GpSafetyGate::new().verify_query_safety(&masked_query, "HIJAU");
        if !gp.is_safe {
            return AgentTurnResponse {
                content: format!(
                    "⚠️ **Peringatan keselamatan**\n\n\
                     Saya belum dapat memastikan tingkat risiko keluhan ini dengan cukup yakin, \
                     jadi saya tidak akan memberi saran medis atau obat. Mohon hubungi tenaga \
                     kesehatan untuk penilaian langsung. Jika kondisi terasa berat atau memburuk, \
                     segera ke IGD atau hubungi 119.\n\n---\n*{CLINICAL_DISCLAIMER}*"
                ),
                evidence_context: Vec::new(),
                citations: Vec::new(),
                triage_department: "Perlu evaluasi klinis".to_string(),
                triage_decision: "BERBAHAYA".to_string(),
                scanning_deteksi_bahasa: lang_scan,
                safety_alert: true,
                model_used: "rust-safety-gp-gate".to_string(),
                reasoning_mode: "thinking".to_string(),
                tool_traces: Vec::new(),
            };
        }

        // Stage 2: Query Analysis + Trained Text Brain Inference (No External Search Engine!)
        let analysis = analyze_clinical_query(&masked_query);
        let brain_pred = brain.predict_and_recall(&masked_query, &effective_mode, 3);
        let primary_dept = if analysis.primary_department != "Umum" {
            analysis.primary_department.clone()
        } else {
            brain_pred.predicted_department.clone()
        };
        let dept_filter = if primary_dept != "Umum" {
            Some(primary_dept.as_str())
        } else {
            None
        };
        let mut rag_res = rag.retrieve(&masked_query, 3, "PUBLIC", dept_filter);
        if rag_res.evidence_context.is_empty() && dept_filter.is_some() {
            rag_res = rag.retrieve(&masked_query, 3, "PUBLIC", None);
        }

        // Deterministic clinical-scope guardrail
        if rag_res.evidence_context.is_empty()
            && brain_pred.top_exemplars.is_empty()
            && analysis.primary_department == "Umum"
            && analysis.detected_keywords.is_empty()
            && !is_clinical_or_greeting(&masked_query)
        {
            return AgentTurnResponse {
                content: format!(
                    "Pertanyaan Anda mengenai '{}' berada **di luar cakupan klinis** RSUKT, dan saat ini **bukti klinis belum mencukupi** / tidak ditemukan dalam dataset terlatih kami.\n\n\
                     Asisten ini hanya melayani edukasi kesehatan, pemeriksaan keluhan medis, dan rujukan protokol klinis RSUKT. Jika ada keluhan kesehatan, silakan sampaikan gejala Anda.\n\n---\n*{CLINICAL_DISCLAIMER}*",
                    masked_query
                ),
                evidence_context: Vec::new(),
                citations: Vec::new(),
                triage_department: "Di Luar Cakupan Klinis".to_string(),
                triage_decision: "AMAN".to_string(),
                scanning_deteksi_bahasa: lang_scan,
                safety_alert: false,
                model_used: "rust-clinical-scope-guardrail".to_string(),
                reasoning_mode: effective_mode,
                tool_traces: Vec::new(),
            };
        }

        let citations: Vec<Citation> = rag_res
            .evidence_context
            .iter()
            .map(|e| Citation {
                chunk_id: e.chunk_id.clone(),
                doc_id: e.doc_id.clone(),
                department: e.department.clone(),
                title: format!("{} - {}", e.source_file, e.department),
                relevance_score: e.relevance_score,
            })
            .collect();

        let kg_triples = graph.extract_reasoning_triples(&masked_query, &effective_mode);

        // Stage 3: Learned SFT Brain Context + AI API Reasoning (No Search Engine)
        let system_prompt =
            build_clinical_system_prompt(&effective_mode, &mem_hint, input.session_summary);
        let mut messages: Vec<Value> = vec![json!({ "role": "system", "content": system_prompt })];
        let recent_start = input.session_history.len().saturating_sub(6);
        for m in &input.session_history[recent_start..] {
            messages.push(json!({
                "role": m.sender_role,
                "content": m.content
            }));
        }

        let learned_examples_block = brain_pred
            .top_exemplars
            .iter()
            .map(|(ex, sim)| {
                format!(
                    "[Dataset Terlatih ({}) | Poli: {} | Risiko: {} | Kemiripan: {}]\nPertanyaan Latih: {}\nJawaban Acuan: {}",
                    ex.source,
                    ex.department,
                    ex.risk,
                    sim,
                    truncate_excerpt(&ex.prompt, 160),
                    truncate_excerpt(&ex.completion, 320)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        let evidence_block = rag_res
            .evidence_context
            .iter()
            .map(|e| {
                format!(
                    "[Dokumen {} | Spesialisasi: {} | Skor: {}]\n{}",
                    e.doc_id,
                    e.department,
                    e.relevance_score,
                    truncate_excerpt(&e.excerpt, 300)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        let mut user_prompt = format!(
            "Pertanyaan Pasien: {}\nPrediksi Model Teks Terlatih: Poli {} (conf={}), Risiko {} (conf={})\n\n",
            masked_query,
            brain_pred.predicted_department,
            brain_pred.dept_confidence,
            brain_pred.predicted_risk,
            brain_pred.risk_confidence
        );
        if !learned_examples_block.is_empty() {
            user_prompt.push_str(&format!(
                "Pola Kalimat & Pengetahuan Hasil Training Dataset (Tanpa Search Engine):\n{}\n\n",
                learned_examples_block
            ));
        }
        if !kg_triples.is_empty() {
            user_prompt.push_str(&format!(
                "Relasi Pengetahuan Klinis ({} relasi terpetakan):\n",
                kg_triples.len()
            ));
            for t in &kg_triples {
                user_prompt.push_str(&format!("- {}\n", t));
            }
            user_prompt.push('\n');
        }
        if !evidence_block.is_empty() {
            user_prompt.push_str(&format!(
                "Konteks Bukti Protokol Terverifikasi:\n{}\n\n",
                evidence_block
            ));
        }
        user_prompt.push_str("Jawablah langsung dari pengetahuan API AI dan pola dataset terlatih di atas dengan bahasa sehari-hari yang mudah dipahami pasien serta sertakan disclaimer medis.");
        messages.push(json!({ "role": "user", "content": user_prompt }));

        let tool_ctx = ToolContext {
            rag,
            graph,
            user_memories: input.patient_memories,
            is_authenticated: input.current_user.is_some(),
        };

        let (raw_content, model_used, tool_traces) = if llm.is_configured() {
            if let Some(res) = llm
                .generate_with_tools(messages, &effective_mode, &tool_ctx)
                .await
            {
                (res.content, res.model_used, res.tool_traces)
            } else {
                let (c, t) = deterministic_trained_synthesis(
                    &masked_query,
                    &primary_dept,
                    &brain_pred,
                    &rag_res.evidence_context,
                    &kg_triples,
                    &effective_mode,
                );
                (c, format!("rust-trained-brain-{}-fallback", effective_mode), t)
            }
        } else {
            let (c, t) = deterministic_trained_synthesis(
                &masked_query,
                &primary_dept,
                &brain_pred,
                &rag_res.evidence_context,
                &kg_triples,
                &effective_mode,
            );
            (c, format!("rust-trained-brain-{}-v2.0", effective_mode), t)
        };

        // Stage 4: 3-Tier Threshold Triage Policy Decoration
        let policy = evaluate_threshold_policy(&masked_query, &effective_mode);
        let final_content = decorate_response_with_triage_policy(
            &raw_content,
            policy.decision,
            &masked_query,
            input.profile,
        );

        AgentTurnResponse {
            content: final_content,
            evidence_context: rag_res.evidence_context,
            citations,
            triage_department: primary_dept,
            triage_decision: policy.decision.as_str().to_string(),
            scanning_deteksi_bahasa: lang_scan,
            safety_alert: policy.decision == TriageDecision::Berbahaya,
            model_used,
            reasoning_mode: effective_mode,
            tool_traces,
        }
    }
}

fn deterministic_trained_synthesis(
    query: &str,
    dept: &str,
    brain_pred: &crate::trainer::BrainPrediction,
    evidence: &[EvidenceItem],
    kg_triples: &[String],
    mode: &str,
) -> (String, Vec<ToolTrace>) {
    let idx = query.len() % CLINICAL_FRAMING_VARIATIONS.len();
    let opener = CLINICAL_FRAMING_VARIATIONS[idx];
    let mut traces = Vec::new();

    if !brain_pred.top_exemplars.is_empty() {
        traces.push(ToolTrace {
            tool_name: "trained_clinical_brain".to_string(),
            arguments: json!({
                "predicted_department": brain_pred.predicted_department,
                "dept_confidence": brain_pred.dept_confidence,
                "predicted_risk": brain_pred.predicted_risk
            }),
            result_preview: format!(
                "Memakai {} pola SFT/kalimat teks terlatih (tanpa search engine)",
                brain_pred.top_exemplars.len()
            ),
        });
    }
    if !kg_triples.is_empty() {
        traces.push(ToolTrace {
            tool_name: "traverse_knowledge_graph".to_string(),
            arguments: json!({ "entity_query": query }),
            result_preview: format!("{} relasi klinis ditemukan", kg_triples.len()),
        });
    }

    let mut out = String::new();
    out.push_str(opener);
    out.push_str("\n\n");

    if let Some((best_ex, _)) = brain_pred.top_exemplars.first() {
        out.push_str(&format!(
            "**Pemahaman Klinis Terlatih ({} — sumber {}):**\n{}\n\n",
            dept,
            best_ex.source,
            truncate_excerpt(&best_ex.completion, if mode == "thinking" { 520 } else { 260 })
        ));
    } else if let Some(top) = evidence.first() {
        out.push_str(&format!(
            "**Kemungkinan penyebab & Rujukan Awal ({} — [{}]):**\n{}\n\n",
            top.department,
            top.doc_id,
            truncate_excerpt(&top.excerpt, if mode == "thinking" { 420 } else { 220 })
        ));
    } else {
        out.push_str(&format!(
            "Keluhan Anda mengenai *\"{}\"* telah ditelaah untuk poli terkait (**{}**). Saat ini belum ada kecocokan spesifik di data latih lokal, sehingga evaluasi langsung oleh dokter RSUKT sangat dianjurkan.\n\n",
            query, dept
        ));
    }

    if !kg_triples.is_empty() && mode == "thinking" {
        out.push_str("**Relasi Pengetahuan Klinis:**\n");
        for tr in kg_triples.iter().take(4) {
            out.push_str(&format!("- {}\n", tr));
        }
        out.push('\n');
    }

    out.push_str(&format!(
        "**Yang bisa dilakukan di rumah:**\n\
         - Istirahat cukup, penuhi cairan tubuh dengan air putih, dan catat kapan gejala mulai muncul.\n\
         - Untuk obat bebas (seperti penurun demam/antasida), gunakan hanya sesuai aturan pakai di kemasan bila tidak ada riwayat alergi.\n\n\
         **Kapan perlu ke Puskesmas/dokter & IGD:**\n\
         - Kunjungi Poli **{}** atau Puskesmas bila keluhan bertahan >3 hari atau memburuk.\n\
         - **Segera ke IGD / hubungi 119** jika muncul nyeri dada hebat, sesak napas berat, pingsan, atau perdarahan.",
        dept
    ));
    (out, traces)
}
