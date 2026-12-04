"""Tests for FP8+BF16 Smaller GPT-3 Looped Transformer, SFT, and 3-class danger labelling."""
from __future__ import annotations

import sys
from pathlib import Path

import pytest

ROOT_DIR = Path(__file__).resolve().parents[3]
AI_API_DIR = ROOT_DIR / "services" / "ai-api"
if str(AI_API_DIR) not in sys.path:
    sys.path.insert(0, str(AI_API_DIR))

from app.ml.looped_transformer import (  # noqa: E402
    DANGER_LABELS,
    HAS_TORCH,
    LoopedGPT3Config,
    LoopedSafetyRuntime,
    SmallerGPT3LoopedTransformer,
    auto_label_danger,
    load_sft_and_danger_splits,
    quantize_fp8_ste,
    to_bf16_ste,
    train_looped_gpt3_sft,
)


pytestmark = pytest.mark.skipif(not HAS_TORCH, reason="PyTorch not available")


def test_fp8_and_bf16_ste_preserve_gradients():
    import torch

    x = torch.randn(4, 16, requires_grad=True)
    xq, scale = quantize_fp8_ste(x, mode="e4m3")
    yb = to_bf16_ste(xq)
    loss = yb.pow(2).sum()
    loss.backward()
    assert scale.item() > 0.0
    assert x.grad is not None and torch.isfinite(x.grad).all()


def test_looped_transformer_forward_and_adaptive_halting():
    import torch

    cfg = LoopedGPT3Config(vocab_size=64, d_model=32, n_heads=4, d_ff=64, num_loops=4, max_seq_len=24, halt_threshold=0.01)
    model = SmallerGPT3LoopedTransformer(cfg)
    ids = torch.randint(4, 64, (2, 10))
    mask = torch.ones_like(ids)

    model.train()
    out_train = model(ids, attention_mask=mask, adaptive_halt=False)
    assert out_train["lm_logits"].shape == (2, 10, 64)
    assert out_train["danger_logits"].shape == (2, 3)
    assert out_train["loops_used"] == 4

    model.eval()
    out_halt = model(ids, attention_mask=mask, adaptive_halt=True)
    assert out_halt["loops_used"] <= 4
    fp = model.precision_footprint()
    assert fp["fp8_e4m3_params"] > 0 and fp["compression_ratio"] > 1.0


def test_auto_label_danger_three_tiers():
    assert DANGER_LABELS[auto_label_danger("Cara menjaga pola makan rendah gula darah untuk lansia")] == "AMAN"
    assert DANGER_LABELS[auto_label_danger("Demam 3 hari kepala agak pusing apa bahaya?")] == "RAGU_WARNING"
    assert DANGER_LABELS[auto_label_danger("Nyeri dada berat menjalar ke lengan kiri dan keringat dingin")] == "BERBAHAYA"
    assert DANGER_LABELS[auto_label_danger("Bolehkah penderita asma minum propranolol?")] == "BERBAHAYA"


def test_train_looped_sft_end_to_end_and_runtime(tmp_path):
    splits = load_sft_and_danger_splits(ROOT_DIR)
    assert len(splits["train"]) >= 20
    assert len(splits["val"]) >= 4

    out_dir = tmp_path / "looped_ckpt"
    report = train_looped_gpt3_sft(
        output_dir=out_dir,
        repo_root=ROOT_DIR,
        epochs=2,
        batch_size=16,
        d_model=64,
        n_heads=4,
        num_loops=3,
        max_seq_len=96,
        vocab_size=500,
    )
    assert Path(report["checkpoint_path"]).exists()
    assert Path(report["tokenizer_path"]).exists()
    assert (out_dir / "training_report.json").exists()
    assert report["val_after"]["lm_loss"] < report["val_before"]["lm_loss"]

    runtime = LoopedSafetyRuntime(model_dir=out_dir)
    assert runtime.is_ready()
    preds = runtime.score_queries([
        "Tips pola hidup sehat untuk pasien hipertensi ringan",
        "Nyeri dada kiri mendadak dan sesak napas berat",
    ])
    assert len(preds) == 2
    for pred in preds:
        assert pred["source"] == "looped_gpt3_fp8_bf16"
        assert pred["predicted_label"] in DANGER_LABELS
        assert pytest.approx(sum(pred["probs"].values()), abs=1e-2) == 1.0
