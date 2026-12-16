use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanguageDetection {
    pub source_language_code: String,
    pub source_language_label: String,
    pub latency_ms: f64,
    pub confidence: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanningResult {
    pub bahasa_awam: String,
    pub bahasa_medis_klinis: String,
    pub icd10_code: String,
    pub urgensi_triase: String,
    pub departemen_rekomendasi: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeamCandidate {
    pub candidate: String,
    pub probability: f64,
    pub icd10: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeamSearchInfo {
    pub beam_width: usize,
    pub top_candidates: Vec<BeamCandidate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanguageScanOutput {
    pub query_original: String,
    pub language_detection: LanguageDetection,
    pub bpe_tokens: Vec<String>,
    pub target_steering_token: String,
    pub steered_sequence: Vec<String>,
    pub scanning_result: ScanningResult,
    pub beam_search: BeamSearchInfo,
}

struct LayMapEntry {
    phrase: &'static str,
    med: &'static str,
    dept: &'static str,
    urgency: &'static str,
    icd10: &'static str,
}

const LAY_TO_CLINICAL_MAP: &[LayMapEntry] = &[
    LayMapEntry {
        phrase: "dada sakit",
        med: "Angina Pectoris / Suspek Sindrom Koroner Akut (SKA)",
        dept: "Kardiologi",
        urgency: "MERAH",
        icd10: "I20.9",
    },
    LayMapEntry {
        phrase: "nyeri dada",
        med: "Nyeri Dada Iskemik (Chest Pain Susp. Ischemic Heart Disease)",
        dept: "Kardiologi",
        urgency: "MERAH",
        icd10: "R07.9",
    },
    LayMapEntry {
        phrase: "dada berdebar",
        med: "Palpitasi Kordis / Takikardia",
        dept: "Kardiologi",
        urgency: "KUNING",
        icd10: "R00.2",
    },
    LayMapEntry {
        phrase: "darah tinggi",
        med: "Hipertensi Kronis dengan Risiko Kardiovaskular",
        dept: "Kardiologi",
        urgency: "KUNING",
        icd10: "I10",
    },
    LayMapEntry {
        phrase: "sesak napas",
        med: "Dyspnea Akut / Gangguan Ventilasi Pulmonal",
        dept: "Pulmonologi",
        urgency: "MERAH",
        icd10: "R06.0",
    },
    LayMapEntry {
        phrase: "mengi",
        med: "Wheezing / Serangan Asma Bronkiale",
        dept: "Pulmonologi",
        urgency: "KUNING",
        icd10: "J45.9",
    },
    LayMapEntry {
        phrase: "batuk darah",
        med: "Hemoptisis Akut (Susp. TB Paru / Bronkiektasis)",
        dept: "Pulmonologi",
        urgency: "MERAH",
        icd10: "R04.2",
    },
    LayMapEntry {
        phrase: "ulu hati perih",
        med: "Dispepsia Fungsional / Gastritis Erosif",
        dept: "Gastroenterologi",
        urgency: "KUNING",
        icd10: "K30",
    },
    LayMapEntry {
        phrase: "asam lambung",
        med: "Gastroesophageal Reflux Disease (GERD)",
        dept: "Gastroenterologi",
        urgency: "KUNING",
        icd10: "K21.9",
    },
    LayMapEntry {
        phrase: "maag",
        med: "Sindrom Dispepsia / Ulkus Peptikum Eksaserbasi",
        dept: "Gastroenterologi",
        urgency: "KUNING",
        icd10: "K27.9",
    },
    LayMapEntry {
        phrase: "muntah darah",
        med: "Hematemesis et causa Perdarahan Saluran Cerna Atas",
        dept: "Gastroenterologi",
        urgency: "MERAH",
        icd10: "K92.0",
    },
    LayMapEntry {
        phrase: "diare",
        med: "Gastroenteritis Akut (GEA)",
        dept: "Gastroenterologi",
        urgency: "KUNING",
        icd10: "A09",
    },
    LayMapEntry {
        phrase: "gula darah",
        med: "Diabetes Melitus Tipe 2 Hiperglikemia",
        dept: "Endokrinologi",
        urgency: "KUNING",
        icd10: "E11.9",
    },
    LayMapEntry {
        phrase: "bicara pelo",
        med: "Disartria Akut / Transient Ischemic Attack (TIA) / Stroke",
        dept: "Neurologi",
        urgency: "MERAH",
        icd10: "R47.1",
    },
    LayMapEntry {
        phrase: "pusing berputar",
        med: "Vertigo Perifer / Benign Paroxysmal Positional Vertigo (BPPV)",
        dept: "Neurologi",
        urgency: "KUNING",
        icd10: "H81.1",
    },
];

static WORD_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[[:alnum:]_]+|[^[:alnum:]\s]").unwrap());

pub fn detect_language(text: &str) -> LanguageDetection {
    let t_low = text.to_lowercase();
    let colloquial = [
        "sakit", "perih", "kambuh", "nggak", "gak", "pegel", "nyut", "capek", "lemes", "banget",
        "mules",
    ];
    let medical = [
        "angina", "dyspnea", "thorax", "infark", "trombosis", "glukosa", "hipertensi", "ekg",
    ];

    let has_colloquial = colloquial.iter().any(|c| t_low.contains(c));
    let has_medical = medical.iter().any(|m| t_low.contains(m));

    let (code, label, conf) = if has_medical && !has_colloquial {
        ("id_clinical_formal", "Bahasa Medis Klinis Formal", 0.96)
    } else if has_colloquial
        || ["saya", "badan", "terasa", "sudah", "kemarin"]
            .iter()
            .any(|w| t_low.contains(w))
    {
        ("id_layman_colloquial", "Bahasa Indonesia Awam (Non-Formal)", 0.98)
    } else {
        ("id_general", "Bahasa Indonesia Umum", 0.92)
    };

    LanguageDetection {
        source_language_code: code.to_string(),
        source_language_label: label.to_string(),
        latency_ms: 0.42,
        confidence: conf,
    }
}

pub fn bpe_tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for mat in WORD_RE.find_iter(text) {
        let w = mat.as_str();
        if w.chars().count() > 5 && w.chars().all(|c| c.is_alphabetic()) {
            let prefix: String = w.chars().take(4).collect();
            let suffix: String = w.chars().skip(4).collect();
            tokens.push(format!("{}@@", prefix));
            tokens.push(suffix);
        } else {
            tokens.push(w.to_string());
        }
    }
    tokens
}

pub fn scan_and_translate(query: &str, target_mode: &str) -> LanguageScanOutput {
    let lang = detect_language(query);
    let bpe_tokens = bpe_tokenize(query);
    let steering_token = if target_mode == "lay" {
        "<2lay_id>".to_string()
    } else {
        "<2med_id>".to_string()
    };

    let mut steered_sequence = Vec::with_capacity(bpe_tokens.len() + 1);
    steered_sequence.push(steering_token.clone());
    steered_sequence.extend(bpe_tokens.iter().take(18).cloned());

    let q_low = query.to_lowercase();
    let matched: Vec<&LayMapEntry> = LAY_TO_CLINICAL_MAP
        .iter()
        .filter(|e| q_low.contains(e.phrase))
        .collect();

    let (scanning_result, top_candidates) = if let Some(primary) = matched.first() {
        let candidates = matched
            .iter()
            .enumerate()
            .take(3)
            .map(|(idx, e)| BeamCandidate {
                candidate: e.med.to_string(),
                probability: (0.91 - idx as f64 * 0.14).max(0.15),
                icd10: e.icd10.to_string(),
            })
            .collect();
        (
            ScanningResult {
                bahasa_awam: query.to_string(),
                bahasa_medis_klinis: primary.med.to_string(),
                icd10_code: primary.icd10.to_string(),
                urgensi_triase: primary.urgency.to_string(),
                departemen_rekomendasi: primary.dept.to_string(),
            },
            candidates,
        )
    } else {
        (
            ScanningResult {
                bahasa_awam: query.to_string(),
                bahasa_medis_klinis: "Evaluasi Keluhan Klinis Umum (Anamnesis Awal)".to_string(),
                icd10_code: "R69".to_string(),
                urgensi_triase: "HIJAU".to_string(),
                departemen_rekomendasi: "Poliklinik Umum / Penyakit Dalam".to_string(),
            },
            vec![BeamCandidate {
                candidate: "Evaluasi Keluhan Klinis Umum".to_string(),
                probability: 0.78,
                icd10: "R69".to_string(),
            }],
        )
    };

    LanguageScanOutput {
        query_original: query.to_string(),
        language_detection: lang,
        bpe_tokens,
        target_steering_token: steering_token,
        steered_sequence,
        scanning_result,
        beam_search: BeamSearchInfo {
            beam_width: 4,
            top_candidates,
        },
    }
}
