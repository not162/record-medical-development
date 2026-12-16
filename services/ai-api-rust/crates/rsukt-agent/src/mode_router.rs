use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

static RED_FLAG_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)nyeri dada|sesak napas berat|sesak berat|pingsan|tidak sadar|penurunan kesadaran|kejang|perdarahan|pendarahan|muntah darah|batuk darah|bab hitam|lumpuh|bicara pelo|mati rasa|menjalar|keringat dingin|diaforesis|syok|henti jantung|gigitan ular|bunuh diri|kecelakaan|igd|darurat|sianosis|tidak bisa napas|stridor|anafilaksis|preeklamsia berat",
    )
    .unwrap()
});

static DRUG_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)obat|salbutamol|ventolin|aspirin|metformin|insulin|amlodipin|captopril|nitrat|warfarin|antibiotik|ibuprofen|paracetamol|parasetamol|kontraindikasi|interaksi|dosis|nebulizer|statin|beta.?blocker|propranolol",
    )
    .unwrap()
});

static GRAPH_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)pedoman|guideline|prosedur|kontraindikasi|interaksi|dianjurkan|rekomendasi|berkaitan dengan penyakit",
    )
    .unwrap()
});

static SYMPTOM_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)nyeri|demam|batuk|sesak|mual|muntah|pusing|lemas|lemah|haus|sering buang air|berdebar|diare|sakit kepala|gatal|bengkak|cemas|sulit tidur|kembung|perih|mengi|keringat|menggigil|lelah|kesemutan",
    )
    .unwrap()
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeRouteDecision {
    pub mode: String,
    pub confidence: f64,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RlhfTracker {
    pub fast_ema: f64,
    pub thinking_ema: f64,
    pub fast_count: u64,
    pub thinking_count: u64,
}

impl RlhfTracker {
    pub fn router_bias_thinking(&self) -> f64 {
        (self.thinking_ema - self.fast_ema).clamp(-0.35, 0.35)
    }

    pub fn record_feedback(&mut self, mode: &str, positive: bool) {
        let signal = if positive { 1.0 } else { -1.0 };
        let alpha = 0.15;
        if mode == "thinking" {
            self.thinking_ema = self.thinking_ema * (1.0 - alpha) + signal * alpha;
            self.thinking_count += 1;
        } else {
            self.fast_ema = self.fast_ema * (1.0 - alpha) + signal * alpha;
            self.fast_count += 1;
        }
    }

    pub fn preferred_style_label(&self) -> &'static str {
        let bias = self.router_bias_thinking();
        if bias > 0.1 {
            "Penjelasan Lengkap (Thinking)"
        } else if bias < -0.1 {
            "Ringkas Cepat (Fast)"
        } else {
            "Adaptif Seimbang"
        }
    }
}

fn uniq_hits(rx: &Regex, text: &str) -> usize {
    rx.find_iter(text)
        .map(|m| m.as_str().to_lowercase())
        .collect::<HashSet<_>>()
        .len()
}

pub fn route_mode(text: &str, rlhf_bias_thinking: f64) -> ModeRouteDecision {
    let rf = uniq_hits(&RED_FLAG_RE, text);
    if rf > 0 {
        return ModeRouteDecision {
            mode: "thinking".to_string(),
            confidence: 1.0,
            reasons: vec!["ada tanda bahaya (aturan keselamatan)".to_string()],
        };
    }

    let syms = uniq_hits(&SYMPTOM_RE, text);
    let drugs = uniq_hits(&DRUG_RE, text);
    let graphs = uniq_hits(&GRAPH_RE, text);
    let mut reasons = Vec::new();
    if syms >= 3 {
        reasons.push("keluhan lebih dari satu".to_string());
    }
    if drugs > 0 || graphs > 0 {
        reasons.push("menyangkut obat/pedoman/relasi graf".to_string());
    }

    if !reasons.is_empty() || rlhf_bias_thinking > 0.18 {
        if reasons.is_empty() {
            reasons.push("preferensi RLHF mengarah ke penjelasan lengkap".to_string());
        }
        ModeRouteDecision {
            mode: "thinking".to_string(),
            confidence: 0.78,
            reasons,
        }
    } else {
        ModeRouteDecision {
            mode: "fast".to_string(),
            confidence: 0.74,
            reasons: vec!["pertanyaan sederhana".to_string()],
        }
    }
}
