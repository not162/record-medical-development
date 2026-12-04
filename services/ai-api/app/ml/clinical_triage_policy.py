"""
Clinical Threshold Triage Policy (AMAN / RAGU_WARNING / BERBAHAYA).

Integrates:
1. Smaller GPT-3 Looped Transformer (`looped_safety_runtime`) probability thresholds
   and Shannon uncertainty entropy.
2. Deterministic Red-Flag & Contraindication guardrails (`safety.py` + `gp_safety.py`).
3. Safe Non-Prescription / OTC Guidance + Contraindication warnings + Personalised
   Healthy-Living Tips (`app.wellness.build_recommendations`) when classified BERBAHAYA.

Hard Clinical Invariant: NEVER prescribe prescription-only medications autonomously.
"""
from __future__ import annotations

import datetime
import re
from dataclasses import dataclass
from typing import Any, Dict, List, Optional

from app.agents.safety import (
    CLINICAL_DISCLAIMER,
    evaluate_clinical_safety,
    evaluate_contraindications,
)
from app.agents.gp_safety import gp_safety_gate
from app.ml.looped_transformer import LoopedSafetyRuntime, auto_label_danger, DANGER_LABELS, looped_safety_runtime
from app.wellness import Lifestyle, build_recommendations


@dataclass(frozen=True)
class ThresholdConfig:
    danger_prob_threshold: float = 0.58
    uncertain_prob_threshold: float = 0.45
    entropy_warning_threshold: float = 0.88


DEFAULT_THRESHOLDS = ThresholdConfig()

# Kondisi klinis ringan -> edukasi OTC aman + obat yg HARUS dihindari
_SAFE_OTC_GUIDANCE = [
    {
        "match": re.compile(r"demam|panas|nyeri|sakit kepala|pusing", re.I),
        "title": "Penurun Panas / Pereda Nyeri Aman (Non-Resep)",
        "safe": "Parasetamol bila tidak memiliki alergi parasetamol atau gangguan hati berat (sesuai aturan pakai di kemasan).",
        "avoid": "Hindari Aspirin maupun NSAID (Ibuprofen/Asam Mefenamat) jika ada dugaan Demam Berdarah, nyeri ulu hati/maag, gangguan ginjal, atau sedang hamil.",
    },
    {
        "match": re.compile(r"diare|muntah|mual|dehidrasi|lemas", re.I),
        "title": "Pengganti Cairan & Elektrolit",
        "safe": "Oralit (larutan rehidrasi oral) atau air putih sedikit-sedikit tapi sering (sesuai aturan pakai di kemasan).",
        "avoid": "Jangan sembarangan minum antibiotik atau obat penghenti diare keras (seperti Loperamide) tanpa pemeriksaan dokter, terutama jika disertai demam atau tinja berdarah.",
    },
    {
        "match": re.compile(r"lambung|maag|perih|gerd|asam lambung|kembung", re.I),
        "title": "Pereda Lambung Sementara (Non-Resep)",
        "safe": "Antasida bebas (sirup/tablet kunyah) dapat membantu meredakan perih ringan sementara (sesuai aturan pakai di kemasan).",
        "avoid": "Hindari Ibuprofen, Aspirin, jamu pegal linu yang tidak berizin BPOM, serta makanan asam/pedas/kopi yang mengiritasi lambung.",
    },
    {
        "match": re.compile(r"asma|sesak|mengi|batuk", re.I),
        "title": "Pertolongan Awal Saluran Napas",
        "safe": "Gunakan hanya inhaler pelega yang memang sudah diresepkan dokter Anda sebelumnya dan minum air hangat bila batuk ringan.",
        "avoid": "Hindari obat golongan beta-blocker (seperti Propranolol) bila memiliki asma, dan jangan membeli obat sesak resep/steroid secara bebas.",
    },
    {
        "match": re.compile(r"jantung|dada|hipertensi|tensi|stroke|diabetes|gula", re.I),
        "title": "Keamanan Obat Penyakit Kronis / Darurat",
        "safe": "Jangan menunda ke IGD dengan mencoba obat warung jika muncul nyeri dada menjalar, lemah separuh badan, atau keringat dingin.",
        "avoid": "Dilarang memulai, menghentikan, atau mengubah dosis obat jantung, pengencer darah, penurun tensi, maupun insulin/obat gula tanpa instruksi dokter langsung.",
    },
]

_RX_UNSAFE_MENTIONS = re.compile(
    r"\b(antibiotik|amoxicillin|ciprofloxacin|azithromycin|propranolol|metformin|insulin|"
    r"glimepiride|warfarin|clopidogrel|dexamethasone|prednisone)\b",
    re.I,
)


def _compute_age_from_profile(profile: Any) -> Optional[int]:
    if not profile:
        return None
    bd = getattr(profile, "birth_date", None)
    if bd:
        today = datetime.date.today()
        return max(0, today.year - bd.year - ((today.month, today.day) < (bd.month, bd.day)))
    return getattr(profile, "age", None)


def build_safe_medication_and_wellness_section(
    query: str,
    profile: Any = None,
    include_otc: bool = True,
) -> str:
    """
    Produces non-prescription safety guidance + personalized healthy-living tips
    via deterministic `app.wellness.build_recommendations` (never sent to LLM).
    """
    parts: List[str] = []

    if include_otc:
        matched_guides = [g for g in _SAFE_OTC_GUIDANCE if g["match"].search(query or "")]
        if not matched_guides:
            matched_guides = [_SAFE_OTC_GUIDANCE[0]]
        lines = ["**Panduan Keamanan Obat (Edukasi Non-Resep & Larangan Kontraindikasi):**"]
        for g in matched_guides[:2]:
            lines.append(f"- **{g['title']}:** {g['safe']} *{g['avoid']}*")
        lines.append(
            "- *Aturan Penting:* AI tidak meresepkan obat keras/antibiotik secara mandiri; "
            "untuk kondisi berisiko tinggi, pemeriksaan langsung dokter atau IGD 119 adalah prioritas utama."
        )
        parts.append("\n".join(lines))

    # Wellness tips from local deterministic engine + anonymized profile
    age = _compute_age_from_profile(profile)
    gender = getattr(profile, "gender", None) if profile else None
    blood_type = getattr(profile, "blood_type", None) if profile else None
    hist_parts = [getattr(profile, "medical_history_summary", None) or "", query or ""]
    combined_hist = " ".join(p for p in hist_parts if p).strip() or None

    wellness = build_recommendations(
        age=age,
        gender=gender,
        blood_type=blood_type,
        medical_history=combined_hist,
        lifestyle=Lifestyle(),
    )
    sections = wellness.get("sections", [])
    tip_lines = ["**Tips Hidup Sehat & Pemulihan Harian (Non-Diagnostik):**"]
    for sec in sections[:4]:
        items = sec.get("items") or []
        if items:
            first_item = items[0]
            tip_lines.append(f"- **{sec['title']} ({first_item['title']}):** {first_item['detail']}")
    parts.append("\n".join(tip_lines))

    return "\n\n".join(parts)


def evaluate_threshold_policy(
    query: str,
    mode: str = "thinking",
    runtime: Optional[LoopedSafetyRuntime] = None,
    thresholds: ThresholdConfig = DEFAULT_THRESHOLDS,
    profile: Any = None,
) -> Dict[str, Any]:
    """
    Evaluates a query across all three clinical threshold zones:
      - POSITIF (`AMAN`) -> normal evidence-grounded flow
      - RAGU_WARNING (`RAGU_WARNING`) -> caution warning + clarifying doctor advice
      - BERBAHAYA (`BERBAHAYA`) -> safety/emergency escalation + safe OTC education + wellness tips
    """
    rt = runtime or looped_safety_runtime
    pred = rt.score_query(query, mode=mode)
    heuristic_lbl = DANGER_LABELS[auto_label_danger(query)]

    is_emerg, emerg_cat, emerg_msg = evaluate_clinical_safety(query)
    is_contra, contra_cat, contra_msg = evaluate_contraindications(query)
    gp_eval = gp_safety_gate.verify_query_safety(
        query,
        triage_urgency="MERAH" if is_emerg else ("KUNING" if is_contra else "HIJAU"),
    )

    p_bahaya = float(pred.get("berbahaya_prob", 0.0))
    p_ragu = float(pred.get("ragu_prob", 0.0))
    entropy = float(pred.get("uncertainty_entropy", 0.0))
    is_protocol_lookup = bool(re.search(r"\b(protokol|tatalaksana|pedoman|apa\s+itu|definisi|sop|panduan)\b", query or "", re.I))

    if is_emerg or is_contra or not gp_eval["is_safe"]:
        decision = "BERBAHAYA"
        action = "DANGER_ESCALATE"
        reason = emerg_cat or contra_cat or "GP Safety Gate / Red Flag Terdeteksi"
    elif (
        not is_protocol_lookup
        and (
            p_bahaya >= thresholds.danger_prob_threshold
            or (heuristic_lbl == "BERBAHAYA" and p_bahaya >= 0.40)
        )
    ):
        decision = "BERBAHAYA"
        action = "DANGER_ESCALATE"
        reason = "Ambang risiko tinggi model terlampaui (BERBAHAYA)"
    elif (
        p_ragu >= thresholds.uncertain_prob_threshold
        or entropy >= thresholds.entropy_warning_threshold
        or heuristic_lbl == "RAGU_WARNING"
        or pred.get("predicted_label") == "RAGU_WARNING"
    ):
        decision = "RAGU_WARNING"
        action = "WARNING"
        reason = "Tingkat keyakinan ragu / keluhan membutuhkan verifikasi klinis"
    else:
        decision = "AMAN"
        action = "PROCEED"
        reason = "Edukasi aman di bawah ambang risiko"

    return {
        "decision": decision,
        "action": action,
        "reason": reason,
        "model_prediction": pred,
        "heuristic_label": heuristic_lbl,
        "is_emergency": is_emerg,
        "emergency_category": emerg_cat,
        "emergency_message": emerg_msg,
        "is_contraindication": is_contra,
        "contraindication_category": contra_cat,
        "contraindication_message": contra_msg,
        "gp_eval": gp_eval,
        "thresholds": {
            "danger_prob": thresholds.danger_prob_threshold,
            "uncertain_prob": thresholds.uncertain_prob_threshold,
            "entropy_warning": thresholds.entropy_warning_threshold,
        },
        "safe_guidance_block": (
            build_safe_medication_and_wellness_section(query, profile=profile, include_otc=True)
            if decision == "BERBAHAYA"
            else ""
        ),
    }


def decorate_response_with_triage_policy(
    content: str,
    policy_eval: Dict[str, Any],
    query: str,
    profile: Any = None,
) -> str:
    """Applies non-intrusive threshold policy decorations without breaking disclaimers."""
    decision = policy_eval.get("decision", "AMAN")
    text = (content or "").strip()

    if decision == "RAGU_WARNING":
        banner = (
            "⚠️ **Peringatan Kehati-hatian Klinis**\n"
            "Keluhan atau pertanyaan obat ini berada pada area **ragu/perlu verifikasi** dan belum bisa "
            "dipastikan hanya lewat percakapan daring. Pantau kondisi Anda; jika keluhan memberat atau "
            "bertahan lebih dari 3 hari, periksa ke dokter di Puskesmas atau poli RSUKT."
        )
        if "Peringatan Kehati-hatian Klinis" not in text:
            text = f"{banner}\n\n{text}"
    elif decision == "BERBAHAYA":
        guidance = policy_eval.get("safe_guidance_block") or build_safe_medication_and_wellness_section(
            query, profile=profile, include_otc=True
        )
        urgent_header = (
            "🚨 **PERINGATAN RISIKO TINGGI / PERLU EVALUASI MEDIS SEGERA**\n"
            "Keluhan atau risiko interaksi obat Anda berpotensi berbahaya. "
            "Bila gejala terasa berat atau mendadak memburuk, **segera ke IGD terdekat atau hubungi 119**."
        )
        if "PERINGATAN RISIKO TINGGI" not in text and "PERINGATAN GAWAT DARURAT" not in text and "KONTRAINDIKASI" not in text:
            text = f"{urgent_header}\n\n{text}"
        if guidance and "Panduan Keamanan Obat" not in text:
            # Sisipkan sebelum blok disclaimer bila ada
            sep = "\n\n---\n"
            if sep in text:
                head, tail = text.rsplit(sep, 1)
                text = f"{head}\n\n{guidance}{sep}{tail}"
            else:
                text = f"{text}\n\n{guidance}"

    if "DISCLAIMER KLINIS" not in text.upper():
        text = f"{text}\n\n---\n*{CLINICAL_DISCLAIMER}*"
    return text
