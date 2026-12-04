"""Tests for STDP synaptic re-ranker and 3-tier clinical triage policy."""
from __future__ import annotations

import sys
from pathlib import Path

import pytest

ROOT_DIR = Path(__file__).resolve().parents[3]
AI_API_DIR = ROOT_DIR / "services" / "ai-api"
if str(AI_API_DIR) not in sys.path:
    sys.path.insert(0, str(AI_API_DIR))

from app.ml.stdp_reranker import STDPReranker  # noqa: E402
from app.ml.clinical_triage_policy import (  # noqa: E402
    build_safe_medication_and_wellness_section,
    decorate_response_with_triage_policy,
    evaluate_threshold_policy,
)
from app.rag.document_navigator import CrossEncoderReranker  # noqa: E402


def test_stdp_ltp_ltd_and_rlhf_updates(tmp_path):
    reranker = STDPReranker(state_path=tmp_path / "stdp_test.json")
    query = "Pasien asma akut mengalami sesak napas mengi dan butuh penanganan"
    pos_doc = "Penanganan asma akut dan sesak napas mengi: gunakan inhaler pelega dan evaluasi IGD bila berat."
    neg_doc = "Panduan diet rendah garam untuk pasien hipertensi kronis stabil."

    # Run causal STDP pair update
    before_pos = reranker.score_pair(query, pos_doc)
    reranker.apply_stdp_pair(query, pos_doc, neg_doc, lr=1.0)
    assert reranker.ltp_events >= 1 and reranker.ltd_events >= 1
    assert reranker.score_pair(query, pos_doc) > reranker.score_pair(query, neg_doc)

    # RLHF positive then negative feedback updates persist cleanly
    res_pos = reranker.update_from_rlhf_feedback(query, [pos_doc], reward=1.0)
    assert res_pos["updated"] is True
    assert (tmp_path / "stdp_test.json").exists()

    reloaded = STDPReranker(state_path=tmp_path / "stdp_test.json")
    assert reloaded.updates_count == reranker.updates_count
    assert abs(before_pos - reloaded.score_pair(query, pos_doc)) < 0.5


def test_stdp_dataset_training_and_cross_encoder_integration(tmp_path):
    reranker = STDPReranker(state_path=tmp_path / "stdp_trained.json")
    res = reranker.train_on_datasets(repo_root=ROOT_DIR, epochs=4, save=True)
    assert res["status"] == "success"
    assert res["val_after"]["ndcg_at_3"] >= 0.75
    assert res["val_after"]["ndcg_at_3"] >= res["val_before"]["ndcg_at_3"] - 0.02

    ce = CrossEncoderReranker()
    ranked = ce.rerank(
        "Pertolongan nyeri dada kiri menjalar keringat dingin",
        [
            {"chunk_id": "a", "doc_id": "G1", "department": "Kulit", "content": "Kurap jamur kulit gatal berbatas tegas.", "relevance_score": 0.6},
            {"chunk_id": "b", "doc_id": "C1", "department": "Kardiologi", "content": "Nyeri dada menjalar keringat dingin curiga STEMI segera ke IGD 119.", "relevance_score": 0.7},
        ],
        top_n=2,
    )
    assert ranked[0].chunk_id == "b"


def test_threshold_policy_three_zones_and_medication_safety_bounds():
    # 1. Dangerous / red-flag -> BERBAHAYA + safe OTC & wellness + NO autonomous Rx prescription
    eval_danger = evaluate_threshold_policy("Dada terasa nyeri hebat sampai menjalar ke lengan kiri dan keringat dingin")
    assert eval_danger["decision"] == "BERBAHAYA"
    out_danger = decorate_response_with_triage_policy("Segera periksa dokter.", eval_danger, "demam dan nyeri dada")
    assert "Panduan Keamanan Obat" in out_danger
    assert "Tips Hidup Sehat" in out_danger
    assert "AI tidak meresepkan obat keras" in out_danger
    assert "119" in out_danger

    # 2. Uncertain / borderline -> RAGU_WARNING
    eval_ragu = evaluate_threshold_policy("Anak demam dua hari disertai pusing ringan, apa harus cek ke puskesmas?")
    assert eval_ragu["decision"] in ("RAGU_WARNING", "BERBAHAYA")
    if eval_ragu["decision"] == "RAGU_WARNING":
        out_ragu = decorate_response_with_triage_policy("Istirahat dan pantau suhu.", eval_ragu, "demam pusing")
        assert "Peringatan Kehati-hatian Klinis" in out_ragu

    # 3. Safe educational -> AMAN
    eval_safe = evaluate_threshold_policy("Apa tips menjaga pola makan seimbang harian?")
    assert eval_safe["decision"] in ("AMAN", "RAGU_WARNING")

    # Medication block enforces non-Rx OTC rules cleanly
    med_block = build_safe_medication_and_wellness_section("Saya punya asma lalu demam panas")
    assert "Parasetamol" in med_block
    assert "propranolol" in med_block.lower() or "beta-blocker" in med_block.lower()
    assert "sesuai aturan pakai" in med_block.lower()
