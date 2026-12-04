import sys
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from app.agents import clinical_agent as clinical_agent_module  # noqa: E402


def test_failed_gp_gate_stops_before_retrieval_or_generation(monkeypatch):
    agent = clinical_agent_module.ClinicalAgent()
    monkeypatch.setattr(clinical_agent_module, "evaluate_prompt_injection", lambda query: (False, ""))
    monkeypatch.setattr(clinical_agent_module.language_scanner, "scan_and_translate", lambda *a, **k: {})
    monkeypatch.setattr(clinical_agent_module, "evaluate_clinical_safety", lambda query: (False, "", ""))
    monkeypatch.setattr(clinical_agent_module, "evaluate_contraindications", lambda query: (False, "", ""))
    monkeypatch.setattr(
        clinical_agent_module.gp_safety_gate,
        "verify_query_safety",
        lambda *a, **k: {"is_safe": False, "lcb": -0.6, "safety_gate_threshold": -0.5},
    )
    monkeypatch.setattr(
        clinical_agent_module.hybrid_rag_engine,
        "retrieve",
        Mock(side_effect=AssertionError("retrieval must not run after gate rejection")),
    )
    monkeypatch.setattr(
        agent,
        "_get_groq_client",
        Mock(side_effect=AssertionError("generation must not run after gate rejection")),
    )

    db = Mock()
    db.query.return_value.filter.return_value.first.return_value = None
    result = agent.process_message("keluhan belum jelas", "session-1", None, db)

    assert result["safety_alert"] is True
    assert result["model_used"] == "safety-gp-gate"
    assert "tidak akan memberi saran medis atau obat" in result["content"]