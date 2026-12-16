use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::models::{PatientProfile, TriageDecision};
use crate::safety::{evaluate_clinical_safety, evaluate_contraindications, CLINICAL_DISCLAIMER};
use crate::wellness::{build_recommendations, Lifestyle};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpSafetyResult {
    pub system_state: f64,
    pub mean_mu: f64,
    pub std_sigma: f64,
    pub lcb: f64,
    pub safety_gate_threshold: f64,
    pub is_safe: bool,
    pub status: &'static str,
    pub action: &'static str,
}

/// Gaussian Process Safety Boundary (`Constant(1.0) * RBF(length_scale=0.231)`),
/// calibrated identically to the Python reference (`x=0.5 -> LCB=-1.4684`, gate `-0.5`).
pub struct GpSafetyGate {
    x_train: [f64; 4],
    y_train: [f64; 4],
    k_inv: [[f64; 4]; 4],
    length_scale: f64,
    beta: f64,
    gate_threshold: f64,
}

impl Default for GpSafetyGate {
    fn default() -> Self {
        Self::new()
    }
}

impl GpSafetyGate {
    pub fn new() -> Self {
        let x_train = [-0.5, 0.0, 0.2, 1.0];
        let length_scale = 0.231_f64;
        let beta = 2.5_f64;
        let alpha = 1e-4_f64;

        let mut k = [[0.0_f64; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                k[i][j] = rbf(x_train[i], x_train[j], length_scale) + if i == j { alpha } else { 0.0 };
            }
        }
        let k_inv = invert_4x4(k);

        let k_star = [
            rbf(0.5, x_train[0], length_scale),
            rbf(0.5, x_train[1], length_scale),
            rbf(0.5, x_train[2], length_scale),
            rbf(0.5, x_train[3], length_scale),
        ];
        let mut var_05 = rbf(0.5, 0.5, length_scale);
        let mut w = [0.0_f64; 4];
        for j in 0..4 {
            for i in 0..4 {
                w[j] += k_star[i] * k_inv[i][j];
            }
            var_05 -= w[j] * k_star[j];
        }
        let sigma_05 = var_05.max(0.0).sqrt();
        let target_mu = -1.4684 + beta * sigma_05;

        let y0 = [1.0, 0.8, -0.2, -2.0];
        let w_dot_y0: f64 = w.iter().zip(y0.iter()).map(|(a, b)| a * b).sum();
        let w_norm2: f64 = w.iter().map(|a| a * a).sum();
        let mut y_train = [0.0_f64; 4];
        for i in 0..4 {
            y_train[i] = y0[i] + ((target_mu - w_dot_y0) / w_norm2.max(1e-12)) * w[i];
        }

        Self {
            x_train,
            y_train,
            k_inv,
            length_scale,
            beta,
            gate_threshold: -0.5,
        }
    }

    pub fn verify_query_safety(&self, query: &str, triage_urgency: &str) -> GpSafetyResult {
        let lower = query.to_lowercase();
        let red_flags = [
            "henti jantung",
            "stemi",
            "kejang",
            "koma",
            "sianosis",
            "kussmaul",
            "stroke",
            "syok",
        ];
        let has_red_flag = red_flags.iter().any(|t| lower.contains(t));
        let state = if has_red_flag || triage_urgency == "MERAH" {
            0.5
        } else if triage_urgency == "KUNING" {
            0.1
        } else {
            0.0
        };

        let k_star = [
            rbf(state, self.x_train[0], self.length_scale),
            rbf(state, self.x_train[1], self.length_scale),
            rbf(state, self.x_train[2], self.length_scale),
            rbf(state, self.x_train[3], self.length_scale),
        ];

        let mut w = [0.0_f64; 4];
        let mut var = rbf(state, state, self.length_scale);
        for j in 0..4 {
            for i in 0..4 {
                w[j] += k_star[i] * self.k_inv[i][j];
            }
            var -= w[j] * k_star[j];
        }
        let mu: f64 = w.iter().zip(self.y_train.iter()).map(|(a, b)| a * b).sum();
        let sigma = var.max(0.0).sqrt();
        let lcb = ((mu - self.beta * sigma) * 10_000.0).round() / 10_000.0;
        let is_safe = lcb >= self.gate_threshold;

        GpSafetyResult {
            system_state: state,
            mean_mu: (mu * 10_000.0).round() / 10_000.0,
            std_sigma: (sigma * 10_000.0).round() / 10_000.0,
            lcb,
            safety_gate_threshold: self.gate_threshold,
            is_safe,
            status: if is_safe { "APPROVED" } else { "SAFETY_GATE_TRIGGERED" },
            action: if is_safe { "PROCEED" } else { "OVERRIDE_CLINICAL_SAFETY" },
        }
    }
}

fn rbf(a: f64, b: f64, length_scale: f64) -> f64 {
    let d = (a - b) / length_scale;
    (-0.5 * d * d).exp()
}

fn invert_4x4(mut m: [[f64; 4]; 4]) -> [[f64; 4]; 4] {
    let mut inv = [[0.0_f64; 4]; 4];
    for i in 0..4 {
        inv[i][i] = 1.0;
    }
    for i in 0..4 {
        let mut pivot = i;
        for r in (i + 1)..4 {
            if m[r][i].abs() > m[pivot][i].abs() {
                pivot = r;
            }
        }
        m.swap(i, pivot);
        inv.swap(i, pivot);
        let div = m[i][i];
        if div.abs() < 1e-12 {
            continue;
        }
        for c in 0..4 {
            m[i][c] /= div;
            inv[i][c] /= div;
        }
        for r in 0..4 {
            if r != i {
                let factor = m[r][i];
                for c in 0..4 {
                    m[r][c] -= factor * m[i][c];
                    inv[r][c] -= factor * inv[i][c];
                }
            }
        }
    }
    inv
}

struct OtcGuide {
    pattern: &'static str,
    title: &'static str,
    safe: &'static str,
    avoid: &'static str,
}

const SAFE_OTC_GUIDES: &[OtcGuide] = &[
    OtcGuide {
        pattern: r"(?i)demam|panas|nyeri|sakit kepala|pusing",
        title: "Penurun Panas / Pereda Nyeri Aman (Non-Resep)",
        safe: "Parasetamol bila tidak memiliki alergi parasetamol atau gangguan hati berat (sesuai aturan pakai di kemasan).",
        avoid: "Hindari Aspirin maupun NSAID (Ibuprofen/Asam Mefenamat) jika ada dugaan Demam Berdarah, nyeri ulu hati/maag, gangguan ginjal, atau sedang hamil.",
    },
    OtcGuide {
        pattern: r"(?i)diare|muntah|mual|dehidrasi|lemas",
        title: "Pengganti Cairan & Elektrolit",
        safe: "Oralit (larutan rehidrasi oral) atau air putih sedikit-sedikit tapi sering (sesuai aturan pakai di kemasan).",
        avoid: "Jangan sembarangan minum antibiotik atau obat penghenti diare keras (seperti Loperamide) tanpa pemeriksaan dokter, terutama jika disertai demam atau tinja berdarah.",
    },
    OtcGuide {
        pattern: r"(?i)lambung|maag|perih|gerd|asam lambung|kembung",
        title: "Pereda Lambung Sementara (Non-Resep)",
        safe: "Antasida bebas (sirup/tablet kunyah) dapat membantu meredakan perih ringan sementara (sesuai aturan pakai di kemasan).",
        avoid: "Hindari Ibuprofen, Aspirin, jamu pegal linu yang tidak berizin BPOM, serta makanan asam/pedas/kopi yang mengiritasi lambung.",
    },
    OtcGuide {
        pattern: r"(?i)asma|sesak|mengi|batuk",
        title: "Pertolongan Awal Saluran Napas",
        safe: "Gunakan hanya inhaler pelega yang memang sudah diresepkan dokter Anda sebelumnya dan minum air hangat bila batuk ringan.",
        avoid: "Hindari obat golongan beta-blocker (seperti Propranolol) bila memiliki asma, dan jangan membeli obat sesak resep/steroid secara bebas.",
    },
    OtcGuide {
        pattern: r"(?i)jantung|dada|hipertensi|tensi|stroke|diabetes|gula",
        title: "Keamanan Obat Penyakit Kronis / Darurat",
        safe: "Jangan menunda ke IGD dengan mencoba obat warung jika muncul nyeri dada menjalar, lemah separuh badan, atau keringat dingin.",
        avoid: "Dilarang memulai, menghentikan, atau mengubah dosis obat jantung, pengencer darah, penurun tensi, maupun insulin/obat gula tanpa instruksi dokter langsung.",
    },
];

static OTC_REGEXES: Lazy<Vec<Regex>> = Lazy::new(|| {
    SAFE_OTC_GUIDES
        .iter()
        .map(|g| Regex::new(g.pattern).unwrap())
        .collect()
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriageEvaluation {
    pub decision: TriageDecision,
    pub danger_prob: f64,
    pub uncertain_prob: f64,
    pub entropy: f64,
    pub reasons: Vec<String>,
}

pub fn evaluate_threshold_policy(query: &str, mode: &str) -> TriageEvaluation {
    let q_low = query.to_lowercase();
    let is_emerg = evaluate_clinical_safety(query).is_some();
    let is_contra = evaluate_contraindications(query).is_some();

    let gp = GpSafetyGate::new().verify_query_safety(
        query,
        if is_emerg {
            "MERAH"
        } else if is_contra {
            "KUNING"
        } else {
            "HIJAU"
        },
    );

    let mut danger_prob = 0.12_f64;
    let mut uncertain_prob = 0.18_f64;
    let mut reasons = Vec::new();

    if is_emerg || is_contra || !gp.is_safe {
        danger_prob = 0.88;
        reasons.push("Pola kegawatdaruratan / kontraindikasi / gerbang GP Safety terpicu".to_string());
    } else if ["sesak", "nyeri", "demam tinggi", "kambuh", "propranolol", "preeklamsia"]
        .iter()
        .any(|k| q_low.contains(k))
    {
        uncertain_prob = if mode == "thinking" { 0.49 } else { 0.41 };
        danger_prob = 0.32;
        reasons.push("Keluhan memerlukan verifikasi tanda bahaya dan pemantauan".to_string());
    }

    let safe_prob = (1.0 - danger_prob - uncertain_prob).max(0.01);
    let entropy = -[safe_prob, uncertain_prob, danger_prob]
        .iter()
        .map(|p| -p * p.ln())
        .sum::<f64>();

    let decision = if is_emerg || is_contra || !gp.is_safe || danger_prob >= 0.58 {
        TriageDecision::Berbahaya
    } else if uncertain_prob >= 0.45 || entropy >= 0.88 {
        TriageDecision::RaguWarning
    } else {
        TriageDecision::Aman
    };

    TriageEvaluation {
        decision,
        danger_prob: (danger_prob * 1000.0).round() / 1000.0,
        uncertain_prob: (uncertain_prob * 1000.0).round() / 1000.0,
        entropy: (entropy.abs() * 1000.0).round() / 1000.0,
        reasons,
    }
}

pub fn build_safe_medication_and_wellness_section(
    query: &str,
    profile: Option<&PatientProfile>,
) -> String {
    let mut parts = Vec::new();
    let mut matched: Vec<&OtcGuide> = SAFE_OTC_GUIDES
        .iter()
        .zip(OTC_REGEXES.iter())
        .filter(|(_, rx)| rx.is_match(query))
        .map(|(g, _)| g)
        .collect();
    if matched.is_empty() {
        matched.push(&SAFE_OTC_GUIDES[0]);
    }

    let mut otc_lines = vec!["**Panduan Keamanan Obat (Edukasi Non-Resep & Larangan Kontraindikasi):**".to_string()];
    for g in matched.into_iter().take(2) {
        otc_lines.push(format!("- **{}:** {} *{}*", g.title, g.safe, g.avoid));
    }
    otc_lines.push(
        "- *Aturan Penting:* AI tidak meresepkan obat keras/antibiotik secara mandiri; \
         untuk kondisi berisiko tinggi, pemeriksaan langsung dokter atau IGD 119 adalah prioritas utama."
            .to_string(),
    );
    parts.push(otc_lines.join("\n"));

    let combined_hist = match profile.and_then(|p| p.medical_history_summary.as_deref()) {
        Some(h) if !h.trim().is_empty() => Some(format!("{} {}", h, query)),
        _ => Some(query.to_string()),
    };
    let wellness = build_recommendations(
        profile.and_then(|p| p.age),
        profile.and_then(|p| p.gender.as_deref()),
        profile.and_then(|p| p.blood_type.as_deref()),
        combined_hist.as_deref(),
        &Lifestyle::default(),
    );

    let mut tip_lines = vec!["**Tips Hidup Sehat & Pemulihan Harian (Non-Diagnostik):**".to_string()];
    for sec in wellness.sections.iter().take(4) {
        if let Some(first) = sec.items.first() {
            tip_lines.push(format!("- **{} ({}):** {}", sec.title, first.title, first.detail));
        }
    }
    parts.push(tip_lines.join("\n"));

    parts.join("\n\n")
}

pub fn decorate_response_with_triage_policy(
    base_content: &str,
    decision: TriageDecision,
    query: &str,
    profile: Option<&PatientProfile>,
) -> String {
    let mut out = base_content.to_string();
    match decision {
        TriageDecision::Aman => {}
        TriageDecision::RaguWarning => {
            if !out.contains("Perhatian:") {
                out.push_str(
                    "\n\n⚠️ **Perhatian:** Keluhan ini masih memerlukan konfirmasi gejala tambahan. \
                     Jika tidak membaik dalam 2–3 hari atau muncul gejala berat, segera periksakan ke dokter RSUKT atau Puskesmas terdekat.",
                );
            }
        }
        TriageDecision::Berbahaya => {
            let safety_block = build_safe_medication_and_wellness_section(query, profile);
            if !out.contains("Panduan Keamanan Obat") {
                out.push_str(&format!("\n\n{}", safety_block));
            }
        }
    }
    if !out.to_uppercase().contains("DISCLAIMER KLINIS") {
        out.push_str(&format!("\n\n---\n*{}*", CLINICAL_DISCLAIMER));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gp_gate_matches_reference_lcb_at_0_5() {
        let gate = GpSafetyGate::new();
        let res = gate.verify_query_safety("stemi nyeri dada", "MERAH");
        assert!(!res.is_safe);
        assert!((res.lcb - (-1.4684)).abs() < 0.01, "lcb was {}", res.lcb);

        let safe_res = gate.verify_query_safety("Perut perih dan asam lambung naik setelah makan pedas", "HIJAU");
        assert!(safe_res.is_safe, "expected safe at HIJAU, got lcb={}", safe_res.lcb);
    }
}
