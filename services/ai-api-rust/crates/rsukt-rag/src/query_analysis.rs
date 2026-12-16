use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryAnalysis {
    pub original_query: String,
    pub normalized_query: String,
    pub tokens_count: usize,
    pub detected_specialties: Vec<String>,
    pub primary_department: String,
    pub detected_keywords: Vec<String>,
    pub has_negation: bool,
    pub negation_terms: Vec<String>,
    pub classified_intent: String,
}

pub const CLINICAL_KEYWORDS: &[(&str, &[&str])] = &[
    (
        "Kardiologi",
        &[
            "jantung", "dada", "debar", "koroner", "ekg", "hipertensi", "tensi", "infark",
            "stemi", "nstemi", "angina",
        ],
    ),
    (
        "Pulmonologi",
        &[
            "paru", "asma", "sesak", "mengi", "wheezing", "batuk", "dahak", "ppok", "saturasi",
            "spo2", "bronkus",
        ],
    ),
    (
        "Endokrinologi",
        &[
            "gula", "diabetes", "gds", "insulin", "ketoasidosis", "kad", "kencing manis",
            "pankreas",
        ],
    ),
    (
        "Gastroenterologi",
        &[
            "lambung", "maag", "ulu hati", "mual", "muntah", "diare", "gerd", "epigastrium",
            "asam lambung", "kembung", "perih",
        ],
    ),
    (
        "Trauma/Bedah",
        &[
            "luka", "patah", "darah", "robek", "fraktur", "kecelakaan", "jahit", "debridement",
            "tetanus",
        ],
    ),
    (
        "Psikiatri",
        &[
            "cemas", "panik", "depresi", "tidur", "stres", "halusinasi", "gelisah", "takut mati",
        ],
    ),
];

const NEGATION_TERMS: &[&str] = &[
    "tidak",
    "tanpa",
    "bukan",
    "jangan",
    "dilarang",
    "kontraindikasi",
    "hindari",
];

pub static RAG_STOPWORDS: Lazy<HashSet<&'static str>> = Lazy::new(|| {
    [
        "yang", "di", "dan", "dari", "ke", "ini", "itu", "untuk", "pada", "adalah", "dengan",
        "atau", "oleh", "dalam", "sebagai", "dapat", "tersebut", "juga", "karena", "akan",
        "bagaimana", "cara", "apa", "apakah", "mengapa", "kapan", "dimana", "siapa", "berapa",
        "saya", "anda", "kami", "kita", "tolong", "mohon", "bisa", "ada", "jika", "bila",
        "kalau", "serta", "tentang", "mengenai",
    ]
    .into_iter()
    .collect()
});

static HEALTH_OR_GREETING_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(halo|hai|selamat|terima kasih|sehat|kesehatan|sakit|nyeri|demam|batuk|pilek|pusing|mual|muntah|diare|sesak|napas|obat|dokter|penyakit|klinik|klinis|medis|pasien|puskesmas|bpjs|igd|rsukt|tidur|stres|cemas|makan|olahraga|minum|vitamin|imun|vaksin|infeksi|alergi|hamil|anak|lansia|darah|tensi|gula|asam|kolesterol|berat|tinggi|jantung|paru|lambung|kulit|mata|telinga|gigi|tulang|otot|sendi|kanker|tumor|ginjal|hati|saraf|gejala|keluhan|periksa|diagnos\w*|resep|terapi|protokol|riwayat|kardio\w*|diabetes|hipertensi|asma|stemi|gerd|stroke)\b",
    )
    .unwrap()
});

pub fn analyze_clinical_query(query: &str) -> QueryAnalysis {
    let clean_q = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let q_low = clean_q.to_lowercase();
    let tokens: Vec<&str> = q_low.split_whitespace().collect();

    let mut detected_specialties = Vec::new();
    let mut detected_keywords = Vec::new();

    for (dept, kw_list) in CLINICAL_KEYWORDS {
        let mut found = Vec::new();
        for kw in *kw_list {
            if q_low.contains(kw) {
                found.push((*kw).to_string());
            }
        }
        if !found.is_empty() {
            detected_specialties.push((*dept).to_string());
            detected_keywords.extend(found);
        }
    }

    let negation_terms: Vec<String> = tokens
        .iter()
        .filter(|t| NEGATION_TERMS.contains(&t.trim_matches(|c: char| !c.is_alphanumeric())))
        .map(|s| (*s).to_string())
        .collect();

    let intent = if ["dosis", "resep", "obat", "minum", "terapi", "diberikan", "propranolol", "antibiotik"]
        .iter()
        .any(|w| q_low.contains(w))
    {
        "MEDICATION_INQUIRY"
    } else if ["protokol", "sop", "pedoman", "tatalaksana", "panduan"]
        .iter()
        .any(|w| q_low.contains(w))
    {
        "PROTOCOL_GUIDELINE"
    } else if [
        "riwayat saya",
        "rekam medis",
        "pribadi",
        "saya pernah",
        "profil saya",
        "data saya",
    ]
    .iter()
    .any(|w| q_low.contains(w))
    {
        "PERSONAL_HISTORY"
    } else {
        "SYMPTOM_CHECK"
    };

    let primary_department = detected_specialties
        .first()
        .cloned()
        .unwrap_or_else(|| "Umum".to_string());

    QueryAnalysis {
        original_query: query.to_string(),
        normalized_query: clean_q,
        tokens_count: tokens.len(),
        detected_specialties,
        primary_department,
        detected_keywords,
        has_negation: !negation_terms.is_empty(),
        negation_terms,
        classified_intent: intent.to_string(),
    }
}

pub fn is_clinical_or_greeting(query: &str) -> bool {
    HEALTH_OR_GREETING_RE.is_match(query)
}
