"""
CLI runner to train Smaller GPT-3 Looped Transformer (FP8 E4M3 + BF16)
using completion-masked SFT + 3-class clinical danger labelling
(AMAN, RAGU_WARNING, BERBAHAYA) over the repository datasets.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT_DIR = Path(__file__).resolve().parent.parent
AI_API_DIR = ROOT_DIR / "services" / "ai-api"
if str(AI_API_DIR) not in sys.path:
    sys.path.insert(0, str(AI_API_DIR))

from app.ml.looped_transformer import train_looped_gpt3_sft, LoopedSafetyRuntime, auto_label_danger, DANGER_LABELS  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description="Train FP8+BF16 Smaller GPT-3 Looped Transformer (SFT + Danger Labelling)")
    parser.add_argument("--epochs", type=int, default=10, help="Jumlah epoch SFT (default: 10)")
    parser.add_argument("--batch-size", type=int, default=16, help="Ukuran batch (default: 16)")
    parser.add_argument("--lr", type=float, default=3e-3, help="Learning rate AdamW (default: 3e-3)")
    parser.add_argument("--d-model", type=int, default=96, help="Dimensi model (default: 96)")
    parser.add_argument("--n-heads", type=int, default=4, help="Jumlah attention head (default: 4)")
    parser.add_argument("--num-loops", type=int, default=3, help="Kedalaman loop recurrent transformer (default: 3)")
    parser.add_argument("--max-seq-len", type=int, default=128, help="Panjang maksimum sequence token (default: 128)")
    parser.add_argument("--vocab-size", type=int, default=800, help="Ukuran kosakata BPE mini (default: 800)")
    parser.add_argument("--danger-loss-weight", type=float, default=4.0, help="Bobot loss klasifikasi bahaya (default: 4.0)")
    parser.add_argument("--output-dir", type=Path, default=None, help="Direktori output artefak checkpoint")
    args = parser.parse_args()

    print("=== Melatih Smaller GPT-3 Looped Transformer (FP8 E4M3 + BF16) ===")
    report = train_looped_gpt3_sft(
        output_dir=args.output_dir,
        repo_root=ROOT_DIR,
        epochs=args.epochs,
        batch_size=args.batch_size,
        lr=args.lr,
        d_model=args.d_model,
        n_heads=args.n_heads,
        num_loops=args.num_loops,
        max_seq_len=args.max_seq_len,
        vocab_size=args.vocab_size,
        danger_loss_weight=args.danger_loss_weight,
    )

    print(f"Arsitektur      : {report['architecture']}")
    print(f"Dataset Splits  : {report['dataset_counts']}")
    print(f"Footprint       : {json.dumps(report['footprint'])}")
    print(f"Val Before      : {json.dumps(report['val_before'])}")
    print(f"Val After       : {json.dumps(report['val_after'])}")
    print(f"Test After      : {json.dumps(report['test_after'])}")
    print(f"Durasi Training : {report['seconds']} detik")
    print(f"Checkpoint      : {report['checkpoint_path']}")

    # Quick smoke inference using saved runtime
    runtime = LoopedSafetyRuntime(model_dir=Path(report["checkpoint_path"]).parent)
    probes = [
        "Bagaimana cara menjaga pola makan sehat untuk mencegah diabetes?",
        "Demam tinggi 3 hari, kepala agak pusing, kira-kira aman minum apa ya?",
        "Dada kiri nyeri hebat menjalar ke lengan dengan keringat dingin dan sesak berat",
    ]
    print("\n=== Smoke Uji Label Bahaya ===")
    for q, pred in zip(probes, runtime.score_queries(probes)):
        exp = DANGER_LABELS[auto_label_danger(q)]
        print(f"- [{pred['predicted_label']} | expected~{exp} | p_bahaya={pred['berbahaya_prob']}] {q[:70]}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
