use once_cell::sync::Lazy;
use regex::Regex;
use rsukt_core::{mask_pii, PatientMemoryItem};

#[derive(Debug, Clone)]
pub struct ExtractedMemoryCandidate {
    pub category: &'static str,
    pub memory_key: String,
    pub content: String,
}

struct RuleSpec {
    key: &'static str,
    category: &'static str,
    pattern: &'static str,
    summary: &'static str,
}

const CONDITION_SPECS: &[RuleSpec] = &[
    RuleSpec {
        key: "keluhan:nyeri_dada",
        category: "keluhan",
        pattern: r"(?i)\bnyeri dada\b|\bdada ditekan\b|\bdada sakit\b",
        summary: "Pernah mengeluhkan nyeri dada",
    },
    RuleSpec {
        key: "keluhan:sesak_asma",
        category: "riwayat",
        pattern: r"(?i)\b(asma|sesak napas|mengi)\b",
        summary: "Memiliki keluhan/riwayat asma atau sesak napas",
    },
    RuleSpec {
        key: "keluhan:demam",
        category: "keluhan",
        pattern: r"(?i)\b(demam|meriang|panas tinggi)\b",
        summary: "Pernah mengalami keluhan demam",
    },
    RuleSpec {
        key: "keluhan:lambung_gerd",
        category: "keluhan",
        pattern: r"(?i)\b(maag|gerd|ulu hati|asam lambung|mual|perut perih)\b",
        summary: "Memiliki keluhan lambung / maag / asam lambung",
    },
    RuleSpec {
        key: "riwayat:hipertensi",
        category: "riwayat",
        pattern: r"(?i)\b(hipertensi|darah tinggi|tensi tinggi)\b",
        summary: "Catatan terkait tekanan darah tinggi / hipertensi",
    },
    RuleSpec {
        key: "riwayat:diabetes",
        category: "riwayat",
        pattern: r"(?i)\b(diabetes|gula darah|kencing manis|gds)\b",
        summary: "Catatan terkait kadar gula darah / diabetes",
    },
    RuleSpec {
        key: "riwayat:kehamilan",
        category: "riwayat",
        pattern: r"(?i)\b(sedang hamil|ibu hamil|hamil)\b",
        summary: "Kondisi khusus: sedang hamil",
    },
    RuleSpec {
        key: "obat:parasetamol",
        category: "obat",
        pattern: r"(?i)\bparaset?amol\b",
        summary: "Menyebut konsumsi/pertanyaan obat Parasetamol",
    },
    RuleSpec {
        key: "obat:ibuprofen",
        category: "obat",
        pattern: r"(?i)\bibuprofen\b",
        summary: "Menyebut konsumsi/pertanyaan Ibuprofen",
    },
    RuleSpec {
        key: "obat:aspirin",
        category: "obat",
        pattern: r"(?i)\baspirin\b",
        summary: "Menyebut konsumsi/pertanyaan Aspirin",
    },
    RuleSpec {
        key: "obat:propranolol",
        category: "obat",
        pattern: r"(?i)\b(propranolol|beta[\s-]*blocker|penyekat beta)\b",
        summary: "Menanyakan/terkait penyekat beta (Propranolol)",
    },
    RuleSpec {
        key: "obat:salbutamol",
        category: "obat",
        pattern: r"(?i)\b(salbutamol|ventolin|inhaler)\b",
        summary: "Menggunakan/menyebut inhaler/Salbutamol",
    },
];

static COMPILED_SPECS: Lazy<Vec<(&'static RuleSpec, Regex)>> = Lazy::new(|| {
    CONDITION_SPECS
        .iter()
        .map(|s| (s, Regex::new(s.pattern).unwrap()))
        .collect()
});

static ALLERGY_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\balergi\s+([a-z0-9\s\-]{2,40})").unwrap());

pub fn extract_memories_from_turn(user_query: &str, triage_dept: &str) -> Vec<ExtractedMemoryCandidate> {
    let safe_q = mask_pii(user_query);
    let mut out = Vec::new();
    for (spec, rx) in COMPILED_SPECS.iter() {
        if rx.is_match(&safe_q) {
            out.push(ExtractedMemoryCandidate {
                category: spec.category,
                memory_key: spec.key.to_string(),
                content: format!("{} (Poli terkait: {})", spec.summary, triage_dept),
            });
        }
    }
    if let Some(caps) = ALLERGY_RE.captures(&safe_q) {
        if let Some(m) = caps.get(1) {
            let item = m.as_str().trim().to_lowercase();
            if !item.is_empty() {
                out.push(ExtractedMemoryCandidate {
                    category: "alergi",
                    memory_key: format!("alergi:{}", item.replace(' ', "_")),
                    content: format!("Riwayat alergi: {}", item),
                });
            }
        }
    }
    out
}

pub fn format_prompt_memory(memories: &[PatientMemoryItem], max_items: usize) -> String {
    memories
        .iter()
        .filter(|m| m.is_active)
        .take(max_items)
        .map(|m| format!("- [{}] {}", m.category.to_uppercase(), m.content))
        .collect::<Vec<_>>()
        .join("\n")
}
