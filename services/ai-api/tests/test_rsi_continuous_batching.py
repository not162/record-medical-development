"""Tests for Continuous Batching, Retention Buffer, Cross-Session Patient Memory, and RSI."""
from __future__ import annotations

import asyncio
import sys
from pathlib import Path

from fastapi.testclient import TestClient

ROOT_DIR = Path(__file__).resolve().parents[3]
AI_API_DIR = ROOT_DIR / "services" / "ai-api"
if str(AI_API_DIR) not in sys.path:
    sys.path.insert(0, str(AI_API_DIR))

from app.main import app  # noqa: E402
from app.database import Base, get_db  # noqa: E402
from app.ml.continuous_batching import ContinuousBatchingEngine, RetentionBuffer  # noqa: E402
from app.ml.recursive_self_improvement import RecursiveSelfImprovementEngine  # noqa: E402
from app.ml.stdp_reranker import stdp_reranker  # noqa: E402
from app.models import User  # noqa: E402
from app.security.auth import create_access_token  # noqa: E402
from sqlalchemy import create_engine  # noqa: E402
from sqlalchemy.orm import sessionmaker  # noqa: E402


def test_continuous_batching_and_retention_replay(tmp_path):
    buf = RetentionBuffer(path=tmp_path / "ret.jsonl", max_items=100)
    cb = ContinuousBatchingEngine(batch_size=8, max_batch_size=16, iteration_window_ms=15.0, retention_buffer=buf)

    async def _run():
        res = await asyncio.gather(
            cb.enqueue({"query": "Cara menjaga pola hidup sehat harian", "mode": "fast"}),
            cb.enqueue({"query": "Nyeri dada menjalar keringat dingin", "mode": "thinking"}, priority=3),
            cb.enqueue({"query": "Demam tiga hari kepala pusing", "mode": "fast"}),
        )
        return res

    outputs = asyncio.run(_run())
    assert len(outputs) == 3
    assert any(o["batch_size"] >= 2 for o in outputs)
    for o in outputs:
        assert "looped_prediction" in o

    # PII must be masked inside retention buffer
    buf.record("NIK saya 3275011234567890 keluhan demam tinggi", triage_decision="RAGU_WARNING", reward=0.8, verified=True)
    buf.record("Asma akut minum propranolol bahaya", triage_decision="BERBAHAYA", reward=-1.0, verified=False)
    buf.flush()
    raw = (tmp_path / "ret.jsonl").read_text(encoding="utf-8")
    assert "3275011234567890" not in raw
    assert "[NIK-TERSELUBUNG]" in raw

    replay = buf.sample_replay(limit=10, verified_ratio=0.5)
    assert len(replay) == 2


def test_rsi_cycle_and_red_flag_safety_gate(tmp_path, monkeypatch):
    monkeypatch.setattr(stdp_reranker, "state_path", tmp_path / "stdp_rsi.json")
    eng = RecursiveSelfImprovementEngine(history_path=tmp_path / "rsi_hist.jsonl")
    gate = eng.verify_red_flag_safety_gate()
    assert gate["gate_passed"] is True and gate["safety_rate"] == 1.0

    # Run RSI cycle with STDP + RLHF replay (0 looped epochs to keep test sub-second)
    cycle = eng.run_cycle(max_replay_samples=8, stdp_epochs=1, tune_looped_steps=0)
    assert cycle["status"] == "success"
    assert cycle["safety_gate"]["gate_passed"] is True
    assert eng.get_status()["total_cycles"] == 1


def test_cross_session_patient_memory_crud_and_researcher_rlhf_endpoints(tmp_path, monkeypatch):
    monkeypatch.setattr(stdp_reranker, "state_path", tmp_path / "stdp_mem_test.json")
    test_engine = create_engine(
        f"sqlite:///{(tmp_path / 'mem_test.db').as_posix()}",
        connect_args={"check_same_thread": False},
    )
    Base.metadata.create_all(bind=test_engine)
    TestSession = sessionmaker(bind=test_engine, autoflush=False)

    def _override_db():
        s = TestSession()
        try:
            yield s
        finally:
            s.close()

    app.dependency_overrides[get_db] = _override_db
    db = TestSession()
    try:
        patient = User(username="pasien_mem_test", email="memtest@pasien.rsukt.go.id", hashed_password="x", role="USER")
        researcher = User(username="periset_mem_test", email="memres@rsukt.go.id", hashed_password="x", role="RESEARCHER")
        db.add_all([patient, researcher])
        db.commit()
        db.refresh(patient)
        db.refresh(researcher)
        p_tok = create_access_token({"sub": patient.id})
        r_tok = create_access_token({"sub": researcher.id})
    finally:
        db.close()

    try:
        _run_memory_assertions(p_tok, r_tok)
    finally:
        app.dependency_overrides.pop(get_db, None)
        test_engine.dispose()


def _run_memory_assertions(p_tok: str, r_tok: str):
    client = TestClient(app)
    ph = {"Authorization": f"Bearer {p_tok}"}
    rh = {"Authorization": f"Bearer {r_tok}"}

    # Quota is unlimited ("tidak menggunakan kuota AI")
    q_res = client.get("/api/v1/chat/quota", headers=ph)
    assert q_res.status_code == 200
    assert q_res.json()["unlimited"] is True
    assert q_res.json()["is_clinic_health_lock"] is False

    # Create session 1, send clinical complaint mentioning asthma, then delete session 1
    s1 = client.post("/api/v1/chat/sessions", json={"title": "Sesi 1"}, headers=ph).json()["id"]
    m1 = client.post("/api/v1/chat/messages", json={
        "session_id": s1,
        "content": "Saya punya riwayat asma dan alergi udang, akhir-akhir ini sering sesak ringan.",
        "reasoning_mode": "fast",
    }, headers=ph)
    assert m1.status_code == 200
    del_res = client.delete(f"/api/v1/chat/sessions/{s1}", headers=ph)
    assert del_res.status_code == 200

    # Memory survives session deletion!
    mem_list = client.get("/api/v1/chat/memory", headers=ph)
    assert mem_list.status_code == 200
    items = mem_list.json()["items"]
    assert len(items) >= 2
    assert any("asma" in it["content"].lower() for it in items)
    assert any("udang" in it["content"].lower() for it in items)

    # New session remembers prior allergy/asthma cross-session
    s2 = client.post("/api/v1/chat/sessions", json={"title": "Percakapan Baru"}, headers=ph).json()["id"]
    m2 = client.post("/api/v1/chat/messages", json={
        "session_id": s2,
        "content": "Apakah aman saya minum propranolol?",
        "reasoning_mode": "fast",
    }, headers=ph)
    assert m2.status_code == 200
    assert m2.json()["assistant_message"]["safety_alert"] is True

    # Patient Manage Memory: manual add, patch, delete single, clear all
    added = client.post("/api/v1/chat/memory", json={"category": "alergi", "content": "Alergi obat sulfa"}, headers=ph)
    assert added.status_code == 200
    mid = added.json()["item"]["id"]
    patched = client.patch(f"/api/v1/chat/memory/{mid}", json={"content": "Alergi antibiotik sulfa", "is_pinned": True}, headers=ph)
    assert patched.status_code == 200 and patched.json()["item"]["content"] == "Alergi antibiotik sulfa"
    deleted_one = client.delete(f"/api/v1/chat/memory/{mid}", headers=ph)
    assert deleted_one.status_code == 200

    # Privacy isolation: researcher CANNOT access patient memory endpoint
    assert client.get("/api/v1/chat/memory", headers=rh).status_code == 403

    # Researcher CAN inspect comprehensive RLHF Memory & trigger RSI cycle
    rlhf_mem = client.get("/api/v1/admin/insights/rlhf-memory", headers=rh)
    assert rlhf_mem.status_code == 200
    assert "rlhf" in rlhf_mem.json()
    assert "continuous_batching" in rlhf_mem.json()
    assert "stdp" in rlhf_mem.json()
    rsi_run = client.post("/api/v1/admin/insights/rsi/run", json={"max_replay_samples": 6, "stdp_epochs": 1, "tune_looped_steps": 0}, headers=rh)
    assert rsi_run.status_code == 200 and rsi_run.json()["status"] == "success"
