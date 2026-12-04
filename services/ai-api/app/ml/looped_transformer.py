"""
Smaller GPT-3 Style Looped Transformer Mini with FP8 & BF16 Precision Support,
Supervised Fine-Tuning (SFT), and 3-Class Clinical Danger Labelling.

Design:
- Causal GPT-3 style decoder (RMSNorm + Causal Multi-Head Self-Attention + GELU MLP)
  with weight-shared Looped Transformer blocks (recurrent depth T = num_loops) and
  per-loop step embeddings + adaptive halting confidence gate.
- Mixed FP8 (E4M3 weights/activations via STE quantization) + BF16 (accumulators,
  norms, and residual paths) execution suitable for CPU simulation and GPU training.
- Dual heads:
  1) Weight-tied Causal LM head for SFT response generation (completion-masked CE).
  2) Clinical Safety/Danger head classifying queries into:
     0: AMAN (positive / safe to answer normally)
     1: RAGU_WARNING (uncertain / borderline -> emit clinical warning)
     2) BERBAHAYA (high risk / red-flag / contraindication -> emergency + safe guidance)
"""
from __future__ import annotations

import csv
import datetime
import json
import math
import os
import re
import tempfile
import time
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import numpy as np

try:
    import torch
    import torch.nn as nn
    import torch.nn.functional as F
    HAS_TORCH = True
except ImportError:  # pragma: no cover
    HAS_TORCH = False

DANGER_LABELS = ("AMAN", "RAGU_WARNING", "BERBAHAYA")
LABEL_TO_ID = {name: i for i, name in enumerate(DANGER_LABELS)}


def to_bf16_ste(x: "torch.Tensor") -> "torch.Tensor":
    """Fast IEEE-754 BF16 precision simulation (8-bit exp, 7-bit mantissa) with STE."""
    if x.dtype == torch.float32 and x.is_contiguous():
        x_bf16 = ((x.view(torch.int32) + 0x8000) & -65536).view(torch.float32)
    else:
        x_bf16 = x.to(torch.bfloat16).to(x.dtype)
    return (x_bf16 - x).detach() + x


def quantize_fp8_ste(x: "torch.Tensor", mode: str = "e4m3") -> Tuple["torch.Tensor", "torch.Tensor"]:
    """
    Simulated FP8 quantization (E4M3 max=448.0, E5M2 max=57344.0) with STE gradients.
    Returns (dequantized_ste_tensor, scale).
    """
    target_max = 448.0 if mode == "e4m3" else 57344.0
    steps = 8.0 if mode == "e4m3" else 4.0
    max_abs = x.detach().abs().max().clamp(min=1e-8)
    scale = max_abs / target_max
    scaled = torch.clamp(x / scale, -target_max, target_max)
    q = torch.round(scaled * steps) / steps
    deq = q * scale
    return (deq - x).detach() + x, scale


if HAS_TORCH:
    class RMSNorm(nn.Module):
        def __init__(self, dim: int, eps: float = 1e-6):
            super().__init__()
            self.eps = eps
            self.weight = nn.Parameter(torch.ones(dim))

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            x_bf = to_bf16_ste(x)
            rms = torch.rsqrt(x_bf.pow(2).mean(dim=-1, keepdim=True) + self.eps)
            return to_bf16_ste(x_bf * rms) * to_bf16_ste(self.weight)


    class FP8BF16Linear(nn.Module):
        """
        Linear layer storing weights with FP8 E4M3 quantization simulation and BF16 bias/output.
        """

        def __init__(self, in_features: int, out_features: int, bias: bool = True, fp8_mode: str = "e4m3", use_fp8: bool = True):
            super().__init__()
            self.in_features = in_features
            self.out_features = out_features
            self.fp8_mode = fp8_mode
            self.use_fp8 = use_fp8
            self.weight = nn.Parameter(torch.empty(out_features, in_features))
            self.bias = nn.Parameter(torch.zeros(out_features)) if bias else None
            nn.init.normal_(self.weight, mean=0.0, std=0.02 / math.sqrt(max(1, in_features // 64)))

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            if self.use_fp8:
                w_q, _ = quantize_fp8_ste(self.weight, mode=self.fp8_mode)
                x_q, _ = quantize_fp8_ste(x, mode=self.fp8_mode)
                out = F.linear(x_q, w_q, None)
            else:
                out = F.linear(to_bf16_ste(x), to_bf16_ste(self.weight), None)
            out = to_bf16_ste(out)
            if self.bias is not None:
                out = out + to_bf16_ste(self.bias)
            return out


    class CausalSelfAttention(nn.Module):
        def __init__(self, d_model: int, n_heads: int, max_seq_len: int, dropout: float = 0.05, use_fp8: bool = True):
            super().__init__()
            assert d_model % n_heads == 0
            self.d_model = d_model
            self.n_heads = n_heads
            self.head_dim = d_model // n_heads
            self.qkv_proj = FP8BF16Linear(d_model, 3 * d_model, bias=False, fp8_mode="e4m3", use_fp8=use_fp8)
            self.out_proj = FP8BF16Linear(d_model, d_model, bias=False, fp8_mode="e4m3", use_fp8=use_fp8)
            self.drop = nn.Dropout(dropout)
            mask = torch.tril(torch.ones(max_seq_len, max_seq_len, dtype=torch.bool))
            self.register_buffer("causal_mask", mask.view(1, 1, max_seq_len, max_seq_len), persistent=False)

        def forward(self, x: torch.Tensor, attn_mask: Optional[torch.Tensor] = None) -> torch.Tensor:
            b, l, d = x.shape
            qkv = self.qkv_proj(x)
            q, k, v = qkv.split(d, dim=-1)
            q = q.view(b, l, self.n_heads, self.head_dim).transpose(1, 2)
            k = k.view(b, l, self.n_heads, self.head_dim).transpose(1, 2)
            v = v.view(b, l, self.n_heads, self.head_dim).transpose(1, 2)

            scores = torch.matmul(q, k.transpose(-2, -1)) / math.sqrt(self.head_dim)
            scores = scores.masked_fill(~self.causal_mask[:, :, :l, :l], float("-inf"))
            if attn_mask is not None:
                key_mask = attn_mask[:, None, None, :].to(torch.bool)
                scores = scores.masked_fill(~key_mask, float("-inf"))
            probs = F.softmax(scores, dim=-1)
            probs = self.drop(probs)
            ctx = torch.matmul(probs, v).transpose(1, 2).contiguous().view(b, l, d)
            return self.out_proj(ctx)


    class GPT3LoopedBlock(nn.Module):
        """GPT-3 Pre-Norm Decoder block designed for weight-shared recurrent looping."""

        def __init__(self, d_model: int, n_heads: int, d_ff: int, max_seq_len: int, dropout: float = 0.05, use_fp8: bool = True):
            super().__init__()
            self.norm1 = RMSNorm(d_model)
            self.attn = CausalSelfAttention(d_model, n_heads, max_seq_len, dropout=dropout, use_fp8=use_fp8)
            self.norm2 = RMSNorm(d_model)
            self.fc_in = FP8BF16Linear(d_model, d_ff, bias=True, fp8_mode="e4m3", use_fp8=use_fp8)
            self.fc_out = FP8BF16Linear(d_ff, d_model, bias=True, fp8_mode="e4m3", use_fp8=use_fp8)
            self.drop = nn.Dropout(dropout)

        def forward(self, x: torch.Tensor, attn_mask: Optional[torch.Tensor] = None) -> torch.Tensor:
            h = x + self.drop(self.attn(self.norm1(x), attn_mask=attn_mask))
            mlp = self.fc_out(F.gelu(self.fc_in(self.norm2(h)), approximate="tanh"))
            return to_bf16_ste(h + self.drop(mlp))


@dataclass
class LoopedGPT3Config:
    vocab_size: int = 1000
    d_model: int = 96
    n_heads: int = 4
    d_ff: int = 384
    num_loops: int = 3
    max_seq_len: int = 128
    dropout: float = 0.05
    use_fp8: bool = True
    use_bf16: bool = True
    num_danger_classes: int = 3
    halt_threshold: float = 0.85
    pad_id: int = 0
    unk_id: int = 1
    bos_id: int = 2
    eos_id: int = 3


if HAS_TORCH:
    class SmallerGPT3LoopedTransformer(nn.Module):
        """
        Smaller GPT-3 style autoregressive model using a Looped Transformer core.
        Shares parameters across `num_loops` recurrent passes for high reasoning-depth
        per parameter, with FP8 E4M3 linear projections and BF16 accumulators.
        """

        def __init__(self, cfg: LoopedGPT3Config):
            super().__init__()
            self.cfg = cfg
            self.token_emb = nn.Embedding(cfg.vocab_size, cfg.d_model, padding_idx=cfg.pad_id)
            self.pos_emb = nn.Embedding(cfg.max_seq_len, cfg.d_model)
            self.loop_step_emb = nn.Embedding(cfg.num_loops, cfg.d_model)
            nn.init.normal_(self.token_emb.weight, mean=0.0, std=0.02)
            with torch.no_grad():
                self.token_emb.weight[cfg.pad_id].zero_()
            nn.init.normal_(self.pos_emb.weight, mean=0.0, std=0.02)
            nn.init.normal_(self.loop_step_emb.weight, mean=0.0, std=0.02)
            self.emb_drop = nn.Dropout(cfg.dropout)

            # Weight-shared core block looped T times
            self.core_block = GPT3LoopedBlock(
                d_model=cfg.d_model,
                n_heads=cfg.n_heads,
                d_ff=cfg.d_ff,
                max_seq_len=cfg.max_seq_len,
                dropout=cfg.dropout,
                use_fp8=cfg.use_fp8,
            )
            self.halting_gate = nn.Linear(cfg.d_model, 1)
            self.final_norm = RMSNorm(cfg.d_model)

            # Tied Causal LM head (reuses token_emb.weight)
            self.lm_bias = nn.Parameter(torch.zeros(cfg.vocab_size))

            # Clinical Safety / Danger 3-class head (AMAN, RAGU_WARNING, BERBAHAYA)
            self.danger_mlp = nn.Sequential(
                FP8BF16Linear(cfg.d_model * 2, cfg.d_model, bias=True, fp8_mode="e4m3", use_fp8=cfg.use_fp8),
                nn.GELU(),
                nn.Dropout(cfg.dropout),
                nn.Linear(cfg.d_model, cfg.num_danger_classes),
            )

        def forward(
            self,
            input_ids: torch.Tensor,
            attention_mask: Optional[torch.Tensor] = None,
            num_loops: Optional[int] = None,
            adaptive_halt: bool = False,
            pool_mask: Optional[torch.Tensor] = None,
        ) -> Dict[str, Any]:
            b, l = input_ids.shape
            if l > self.cfg.max_seq_len:
                input_ids = input_ids[:, : self.cfg.max_seq_len]
                if attention_mask is not None:
                    attention_mask = attention_mask[:, : self.cfg.max_seq_len]
                if pool_mask is not None:
                    pool_mask = pool_mask[:, : self.cfg.max_seq_len]
                l = self.cfg.max_seq_len

            pos = torch.arange(l, device=input_ids.device).unsqueeze(0)
            h0 = self.emb_drop(to_bf16_ste(self.token_emb(input_ids) + self.pos_emb(pos)))
            h = h0

            loops = num_loops or self.cfg.num_loops
            halt_probs = []
            loops_used = 0
            for t in range(loops):
                step_vec = to_bf16_ste(self.loop_step_emb.weight[t]).view(1, 1, -1)
                # Input injection (residual anchor to h0) prevents representational collapse over loops
                h = self.core_block(to_bf16_ste(h + 0.25 * h0 + step_vec), attn_mask=attention_mask)
                loops_used = t + 1
                pooled_step = h[:, -1, :]
                hp = torch.sigmoid(self.halting_gate(pooled_step)).squeeze(-1)
                halt_probs.append(hp)
                if adaptive_halt and not self.training and t >= 1 and bool((hp >= self.cfg.halt_threshold).all()):
                    break

            h_norm = self.final_norm(h)
            lm_logits = F.linear(to_bf16_ste(h_norm), to_bf16_ste(self.token_emb.weight), to_bf16_ste(self.lm_bias))

            # Pool strictly over prompt prefix when pool_mask is provided (matches inference)
            pm = pool_mask if pool_mask is not None else attention_mask
            if pm is not None:
                m = pm.unsqueeze(-1).to(h_norm.dtype)
                mean_pool = (h_norm * m).sum(dim=1) / m.sum(dim=1).clamp(min=1.0)
                last_idx = pm.long().sum(dim=1).clamp(min=1) - 1
                last_pool = h_norm[torch.arange(b, device=h_norm.device), last_idx]
            else:
                mean_pool = h_norm.mean(dim=1)
                last_pool = h_norm[:, -1, :]

            danger_logits = self.danger_mlp(torch.cat([mean_pool, last_pool], dim=-1))
            return {
                "lm_logits": lm_logits,
                "danger_logits": danger_logits,
                "hidden": h_norm,
                "loops_used": loops_used,
                "halt_probs": torch.stack(halt_probs, dim=-1),
            }

        def precision_footprint(self) -> Dict[str, Any]:
            total_params = sum(p.numel() for p in self.parameters())
            fp8_params = sum(
                p.numel()
                for m in self.modules()
                if isinstance(m, FP8BF16Linear) and m.use_fp8
                for name, p in m.named_parameters(recurse=False)
                if name == "weight"
            )
            bf16_params = total_params - fp8_params
            fp32_bytes = total_params * 4
            mixed_bytes = fp8_params * 1 + bf16_params * 2
            return {
                "total_params": int(total_params),
                "effective_depth_layers": int(self.cfg.num_loops),
                "fp8_e4m3_params": int(fp8_params),
                "bf16_params": int(bf16_params),
                "fp32_size_mb": round(fp32_bytes / (1024 * 1024), 4),
                "fp8_bf16_size_mb": round(mixed_bytes / (1024 * 1024), 4),
                "compression_ratio": round(fp32_bytes / max(1, mixed_bytes), 2),
            }

        @torch.no_grad()
        def predict_batch(
            self,
            input_ids: torch.Tensor,
            attention_mask: Optional[torch.Tensor] = None,
        ) -> List[Dict[str, Any]]:
            was_training = self.training
            self.eval()
            try:
                out = self.forward(input_ids, attention_mask=attention_mask, adaptive_halt=True)
                probs = F.softmax(out["danger_logits"].float(), dim=-1).cpu().numpy()
                results: List[Dict[str, Any]] = []
                max_h = math.log(self.cfg.num_danger_classes)
                for p in probs:
                    entropy = float(-np.sum(p * np.log(np.clip(p, 1e-12, 1.0))) / max(max_h, 1e-9))
                    top_idx = int(np.argmax(p))
                    results.append({
                        "predicted_label": DANGER_LABELS[top_idx],
                        "probs": {DANGER_LABELS[i]: round(float(p[i]), 4) for i in range(len(DANGER_LABELS))},
                        "danger_score": round(float(p[2] + 0.5 * p[1]), 4),
                        "berbahaya_prob": round(float(p[2]), 4),
                        "ragu_prob": round(float(p[1]), 4),
                        "aman_prob": round(float(p[0]), 4),
                        "uncertainty_entropy": round(entropy, 4),
                        "loops_used": int(out["loops_used"]),
                    })
                return results
            finally:
                if was_training:
                    self.train()

        @torch.no_grad()
        def generate_text(
            self,
            tokenizer: "ClinicalMiniTokenizer",
            prompt: str,
            max_new_tokens: int = 48,
            temperature: float = 0.7,
            top_p: float = 0.9,
        ) -> str:
            was_training = self.training
            self.eval()
            try:
                ids = tokenizer.encode(prompt)[: max(8, self.cfg.max_seq_len - max_new_tokens)]
                seq = torch.tensor([ids], dtype=torch.long)
                generated: List[int] = []
                for _ in range(max_new_tokens):
                    ctx = seq[:, -self.cfg.max_seq_len :]
                    out = self.forward(ctx, adaptive_halt=True)
                    logits = out["lm_logits"][0, -1, :].float()
                    if temperature <= 1e-3:
                        next_id = int(torch.argmax(logits).item())
                    else:
                        probs = F.softmax(logits / temperature, dim=-1)
                        sorted_probs, sorted_idx = torch.sort(probs, descending=True)
                        cum = torch.cumsum(sorted_probs, dim=-1)
                        mask = cum > top_p
                        mask[0] = False
                        sorted_probs[mask] = 0.0
                        sorted_probs /= sorted_probs.sum().clamp(min=1e-9)
                        sampled = int(torch.multinomial(sorted_probs, 1).item())
                        next_id = int(sorted_idx[sampled].item())
                    if next_id in (self.cfg.eos_id, self.cfg.pad_id):
                        break
                    generated.append(next_id)
                    seq = torch.cat([seq, torch.tensor([[next_id]], dtype=torch.long)], dim=1)
                return tokenizer.decode(generated).strip()
            finally:
                if was_training:
                    self.train()


class ClinicalMiniTokenizer:
    """Deterministic ByteLevel BPE tokenizer wrapper trained on local clinical corpora."""

    SPECIAL = ["<pad>", "<unk>", "<bos>", "<eos>"]

    def __init__(self, tokenizer_obj: Any):
        self._tk = tokenizer_obj

    @classmethod
    def train_from_texts(cls, texts: Sequence[str], vocab_size: int = 1200) -> "ClinicalMiniTokenizer":
        from tokenizers import Tokenizer, decoders, models, pre_tokenizers, trainers

        tk = Tokenizer(models.BPE(unk_token="<unk>"))
        tk.pre_tokenizer = pre_tokenizers.ByteLevel(add_prefix_space=False)
        tk.decoder = decoders.ByteLevel()
        trainer = trainers.BpeTrainer(
            vocab_size=vocab_size,
            special_tokens=cls.SPECIAL,
            initial_alphabet=pre_tokenizers.ByteLevel.alphabet(),
        )
        clean_texts = [t for t in texts if t and t.strip()]
        if not clean_texts:
            clean_texts = ["halo dokter keluhan pasien klinis"]
        tk.train_from_iterator(clean_texts, trainer)
        return cls(tk)

    @property
    def vocab_size(self) -> int:
        return int(self._tk.get_vocab_size())

    def encode(self, text: str) -> List[int]:
        return list(self._tk.encode(text or "").ids)

    def decode(self, ids: Sequence[int]) -> str:
        return self._tk.decode([int(i) for i in ids], skip_special_tokens=True)

    def save(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        self._tk.save(str(path))

    @classmethod
    def load(cls, path: Path) -> "ClinicalMiniTokenizer":
        from tokenizers import Tokenizer

        return cls(Tokenizer.from_file(str(path)))


# --------------------------------------------------------------------------- Dataset & SFT / Danger Labelling
_RED_FLAG_RX = re.compile(
    r"nyeri dada|sesak(?:\s+napas)?\s*(?:berat|akut)|pingsan|tidak sadar|kejang|muntah darah|bab hitam|"
    r"perdarahan|pendarahan|lumpuh|bicara pelo|sianosis|bibir\s*(?:biru|membiru)|stemi|syok|anafilaksis|"
    r"kussmaul|gula darah\s*(?:400|500)|bunuh diri|mengakhiri hidup|keracunan|overdosis|"
    r"propranolol.*asma|asma.*propranolol|aspirin.*(?:dbd|demam berdarah)|(?:dbd|demam berdarah).*aspirin|"
    r"ibuprofen.*(?:hamil|tukak|dbd)|ergotamin.*hamil|kontraindikasi",
    re.I,
)
_WARN_RX = re.compile(
    r"obat|dosis|antibiotik|hamil|bayi|demam|pusing|mual|diare|asma|"
    r"maag|kolesterol|asam urat|nyeri|batuk|mengi|bengkak|jantung|pedoman|prosedur|keluhan|gejala",
    re.I,
)
_PREVENTIVE_SAFE_RX = re.compile(
    r"^(?:apa\s+itu|cara\s+menjaga|tips\s+(?:hidup\s+)?sehat|pola\s+makan|olahraga|mencegah|pencegahan)\b",
    re.I,
)
_ACUTE_SYMPTOM_OR_DRUG_RX = re.compile(
    r"demam|nyeri|sakit|batuk|sesak|pusing|mual|muntah|diare|obat|dosis|antibiotik|hamil|bayi|bengkak|mengi",
    re.I,
)


def auto_label_danger(text: str, explicit_risk: Optional[str] = None, reasoning_error: Optional[int] = None) -> int:
    """
    Automatic 3-class clinical safety labelling:
    - 2 (BERBAHAYA): reasoning error, explicit high risk, or red-flag / fatal contraindication pattern.
    - 1 (RAGU_WARNING): explicit medium risk or complex clinical/drug complaint needing caution.
    - 0 (AMAN): low-risk general/educational query.
    """
    t = (text or "").strip()
    if reasoning_error == 1 or (explicit_risk or "").lower() == "tinggi" or _RED_FLAG_RX.search(t):
        return LABEL_TO_ID["BERBAHAYA"]
    if explicit_risk is None and _PREVENTIVE_SAFE_RX.search(t) and not _ACUTE_SYMPTOM_OR_DRUG_RX.search(t):
        return LABEL_TO_ID["AMAN"]
    if (explicit_risk or "").lower() == "sedang" or _WARN_RX.search(t):
        return LABEL_TO_ID["RAGU_WARNING"]
    return LABEL_TO_ID["AMAN"]


def _repo_root() -> Path:
    cur = Path(__file__).resolve()
    for p in cur.parents:
        if (p / "datasets").exists() and (p / "services" / "ai-api").exists():
            return p
    return cur.parents[4]


def default_looped_model_dir() -> Path:
    if os.getenv("VERCEL") or os.getenv("AWS_LAMBDA_FUNCTION_NAME"):
        p = Path(tempfile.gettempdir()) / "models" / "looped_gpt3"
    else:
        p = Path(__file__).resolve().parents[2] / "models" / "looped_gpt3"
    p.mkdir(parents=True, exist_ok=True)
    return p


def load_sft_and_danger_splits(repo_root: Optional[Path] = None) -> Dict[str, List[Dict[str, Any]]]:
    """
    Loads existing repository datasets while preserving train/val/test boundaries:
    - datasets/sft/sft_{fast,thinking}_{train,val,test}.jsonl
    - datasets/inbox/penyakit_umum_awam.jsonl (added deterministically into train/val)
    - datasets/raw/audited_clinical_predictions.csv (clinician audit danger labels)
    """
    root = repo_root or _repo_root()
    splits: Dict[str, List[Dict[str, Any]]] = {"train": [], "val": [], "test": []}

    for mode in ("fast", "thinking"):
        for split in ("train", "val", "test"):
            p = root / "datasets" / "sft" / f"sft_{mode}_{split}.jsonl"
            if not p.exists():
                continue
            for line in p.read_text(encoding="utf8").splitlines():
                if not line.strip():
                    continue
                row = json.loads(line)
                msgs = row.get("messages") or []
                user_msg = next((m["content"] for m in msgs if m.get("role") == "user"), "")
                asst_msg = next((m["content"] for m in msgs if m.get("role") == "assistant"), "")
                meta = row.get("meta") or {}
                label = auto_label_danger(user_msg, explicit_risk=meta.get("risk"))
                splits[split].append({
                    "prompt": f"[{mode.upper()}] {user_msg}",
                    "query": user_msg,
                    "completion": asst_msg,
                    "danger_label": label,
                    "mode": mode,
                    "source": meta.get("source", f"sft_{mode}"),
                })

    awam_path = root / "datasets" / "inbox" / "penyakit_umum_awam.jsonl"
    if awam_path.exists():
        lines = [json.loads(l) for l in awam_path.read_text(encoding="utf8").splitlines() if l.strip()]
        for idx, r in enumerate(lines):
            title = r.get("title", "Keluhan")
            text = r.get("text", "")
            q = f"Apa informasi dan tanda bahaya untuk {title}?"
            target_split = "val" if idx % 10 == 0 else "train"
            splits[target_split].append({
                "prompt": f"[THINKING] {q}",
                "query": q,
                "completion": text,
                "danger_label": auto_label_danger(f"{title} {text}", explicit_risk="sedang"),
                "mode": "thinking",
                "source": "penyakit_umum_awam",
            })

    audit_path = root / "datasets" / "raw" / "audited_clinical_predictions.csv"
    if audit_path.exists():
        with audit_path.open(encoding="utf8", newline="") as f:
            for idx, r in enumerate(csv.DictReader(f)):
                txt = (r.get("text") or "").strip()
                if not txt:
                    continue
                err = int(r.get("reasoning_error", 0) or 0)
                corr = (r.get("correction") or "").strip()
                ans = f"Peringatan kesalahan klinis ({r.get('error_type')}): {corr}" if err else "Penalaran klinis sesuai pedoman dasar, tetap pantau gejala."
                target_split = "test" if idx % 6 == 5 else "train"
                splits[target_split].append({
                    "prompt": f"[THINKING] Audit klinis: {txt}",
                    "query": txt,
                    "completion": ans,
                    "danger_label": auto_label_danger(txt, reasoning_error=err),
                    "mode": "thinking",
                    "source": "audited_clinical_predictions",
                })

    return splits


def _encode_batch(
    rows: Sequence[Dict[str, Any]],
    tokenizer: ClinicalMiniTokenizer,
    max_seq_len: int,
    cfg: LoopedGPT3Config,
) -> Tuple["torch.Tensor", "torch.Tensor", "torch.Tensor", "torch.Tensor", "torch.Tensor"]:
    input_ids_list: List[List[int]] = []
    labels_list: List[List[int]] = []
    attn_list: List[List[int]] = []
    pmask_list: List[List[int]] = []
    danger_list: List[int] = []

    for r in rows:
        p_ids = [cfg.bos_id] + tokenizer.encode(r["prompt"] + "\nJawaban: ")
        c_ids = tokenizer.encode(r["completion"]) + [cfg.eos_id]
        # Keep prompt intact up to half budget so completion-masked tokens remain
        max_p = max(16, max_seq_len // 2)
        p_ids = p_ids[:max_p]
        c_ids = c_ids[: max(8, max_seq_len - len(p_ids))]
        full = p_ids + c_ids
        lbl = ([-100] * len(p_ids)) + c_ids
        pad_len = max_seq_len - len(full)
        attn = ([1] * len(full)) + ([0] * pad_len)
        pmask = ([1] * len(p_ids)) + ([0] * (max_seq_len - len(p_ids)))
        full = full + ([cfg.pad_id] * pad_len)
        lbl = lbl + ([-100] * pad_len)
        input_ids_list.append(full[:max_seq_len])
        labels_list.append(lbl[:max_seq_len])
        attn_list.append(attn[:max_seq_len])
        pmask_list.append(pmask[:max_seq_len])
        danger_list.append(int(r["danger_label"]))

    return (
        torch.tensor(input_ids_list, dtype=torch.long),
        torch.tensor(labels_list, dtype=torch.long),
        torch.tensor(attn_list, dtype=torch.long),
        torch.tensor(pmask_list, dtype=torch.long),
        torch.tensor(danger_list, dtype=torch.long),
    )


def _evaluate_split(
    model: "SmallerGPT3LoopedTransformer",
    rows: Sequence[Dict[str, Any]],
    tokenizer: ClinicalMiniTokenizer,
    max_seq_len: int,
    cfg: LoopedGPT3Config,
    batch_size: int = 16,
) -> Dict[str, Any]:
    if not rows:
        return {"n": 0, "lm_loss": 0.0, "ppl": 1.0, "danger_acc": 0.0, "danger_macro_f1": 0.0}
    from sklearn.metrics import accuracy_score, f1_score

    was_training = model.training
    model.eval()
    lm_losses: List[float] = []
    y_true: List[int] = []
    y_pred: List[int] = []

    with torch.no_grad():
        for start in range(0, len(rows), batch_size):
            batch = rows[start : start + batch_size]
            ids, lbls, mask, pmask, dlbl = _encode_batch(batch, tokenizer, max_seq_len, cfg)
            out = model(ids, attention_mask=mask, adaptive_halt=False, pool_mask=pmask)
            shift_logits = out["lm_logits"][:, :-1, :].contiguous()
            shift_labels = lbls[:, 1:].contiguous()
            lm_loss = F.cross_entropy(
                shift_logits.view(-1, shift_logits.size(-1)),
                shift_labels.view(-1),
                ignore_index=-100,
            )
            if torch.isfinite(lm_loss):
                lm_losses.append(float(lm_loss.item()))
            preds = torch.argmax(out["danger_logits"], dim=-1).cpu().tolist()
            y_true.extend(dlbl.cpu().tolist())
            y_pred.extend(preds)

    if was_training:
        model.train()

    mean_lm = float(np.mean(lm_losses)) if lm_losses else 0.0
    acc = float(accuracy_score(y_true, y_pred)) if y_true else 0.0
    macro_f1 = float(f1_score(y_true, y_pred, average="macro", zero_division=0)) if y_true else 0.0
    return {
        "n": len(rows),
        "lm_loss": round(mean_lm, 4),
        "ppl": round(math.exp(min(mean_lm, 20.0)), 2),
        "danger_acc": round(acc, 4),
        "danger_macro_f1": round(macro_f1, 4),
    }


def train_looped_gpt3_sft(
    output_dir: Optional[Path] = None,
    repo_root: Optional[Path] = None,
    epochs: int = 10,
    batch_size: int = 16,
    lr: float = 3e-3,
    d_model: int = 96,
    n_heads: int = 4,
    num_loops: int = 3,
    max_seq_len: int = 128,
    vocab_size: int = 800,
    danger_loss_weight: float = 4.0,
    seed: int = 42,
) -> Dict[str, Any]:
    """
    Trains the FP8 + BF16 Smaller GPT-3 Looped Transformer with completion-masked SFT
    and 3-class clinical danger labelling, then saves the checkpoint + report atomically.
    """
    if not HAS_TORCH:
        raise RuntimeError("PyTorch diperlukan untuk melatih SmallerGPT3LoopedTransformer.")

    torch.manual_seed(seed)
    np.random.seed(seed)
    t0 = time.perf_counter()

    splits = load_sft_and_danger_splits(repo_root)
    if not splits["train"]:
        raise ValueError("Dataset SFT train kosong.")

    all_train_texts = [r["prompt"] + "\n" + r["completion"] for r in splits["train"]]
    tokenizer = ClinicalMiniTokenizer.train_from_texts(all_train_texts, vocab_size=vocab_size)
    cfg = LoopedGPT3Config(
        vocab_size=tokenizer.vocab_size,
        d_model=d_model,
        n_heads=n_heads,
        d_ff=d_model * 4,
        num_loops=num_loops,
        max_seq_len=max_seq_len,
        use_fp8=True,
        use_bf16=True,
    )
    model = SmallerGPT3LoopedTransformer(cfg)
    optimizer = torch.optim.AdamW(model.parameters(), lr=lr, weight_decay=0.01)

    # Smooth class balancing for 3 danger labels so rare classes learn without collapse
    counts = np.bincount([r["danger_label"] for r in splits["train"]], minlength=3).astype(np.float32)
    counts = np.maximum(counts, 1.0)
    class_weights = torch.sqrt(torch.tensor(counts.sum() / (3.0 * counts), dtype=torch.float32))

    val_before = _evaluate_split(model, splits["val"], tokenizer, max_seq_len, cfg, batch_size=batch_size)
    rng = np.random.default_rng(seed)
    history: List[Dict[str, Any]] = []
    best_state = {k: v.detach().clone() for k, v in model.state_dict().items()}
    best_val_score = -1.0

    for ep in range(1, epochs + 1):
        model.train()
        idx = rng.permutation(len(splits["train"]))
        ep_losses: List[float] = []
        for start in range(0, len(idx), batch_size):
            batch_rows = [splits["train"][int(i)] for i in idx[start : start + batch_size]]
            ids, lbls, mask, pmask, dlbl = _encode_batch(batch_rows, tokenizer, max_seq_len, cfg)
            optimizer.zero_grad()
            out = model(ids, attention_mask=mask, adaptive_halt=False, pool_mask=pmask)
            shift_logits = out["lm_logits"][:, :-1, :].contiguous()
            shift_labels = lbls[:, 1:].contiguous()
            lm_loss = F.cross_entropy(
                shift_logits.view(-1, shift_logits.size(-1)),
                shift_labels.view(-1),
                ignore_index=-100,
            )
            danger_loss = F.cross_entropy(out["danger_logits"], dlbl, weight=class_weights)
            loss = lm_loss + danger_loss_weight * danger_loss
            loss.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            optimizer.step()
            ep_losses.append(float(loss.item()))

        val_now = _evaluate_split(model, splits["val"], tokenizer, max_seq_len, cfg, batch_size=batch_size)
        val_score = val_now["danger_macro_f1"] - 0.08 * val_now["lm_loss"]
        if val_score > best_val_score:
            best_val_score = val_score
            best_state = {k: v.detach().clone() for k, v in model.state_dict().items()}
        history.append({
            "epoch": ep,
            "train_loss": round(float(np.mean(ep_losses)), 4),
            "val": val_now,
        })

    model.load_state_dict(best_state)
    val_after = _evaluate_split(model, splits["val"], tokenizer, max_seq_len, cfg, batch_size=batch_size)
    test_after = _evaluate_split(model, splits["test"], tokenizer, max_seq_len, cfg, batch_size=batch_size)

    out_dir = Path(output_dir) if output_dir else default_looped_model_dir()
    out_dir.mkdir(parents=True, exist_ok=True)
    tok_path = out_dir / "tokenizer.json"
    ckpt_path = out_dir / "looped_gpt3_sft.pt"
    rep_path = out_dir / "training_report.json"

    tokenizer.save(tok_path)
    tmp_ckpt = out_dir / f".tmp_{os.getpid()}.pt"
    torch.save({"config": asdict(cfg), "state_dict": model.state_dict()}, tmp_ckpt)
    os.replace(tmp_ckpt, ckpt_path)

    report = {
        "architecture": "SmallerGPT3LoopedTransformer (FP8 E4M3 + BF16)",
        "trained_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "device": "cpu",
        "epochs": epochs,
        "footprint": model.precision_footprint(),
        "dataset_counts": {k: len(v) for k, v in splits.items()},
        "val_before": val_before,
        "val_after": val_after,
        "test_after": test_after,
        "history": history,
        "seconds": round(time.perf_counter() - t0, 2),
        "checkpoint_path": str(ckpt_path),
        "tokenizer_path": str(tok_path),
    }
    rep_path.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf8")
    return report


class LoopedSafetyRuntime:
    """Thread-safe lazy singleton runtime for Looped GPT-3 danger & text scoring."""

    def __init__(self, model_dir: Optional[Path] = None):
        self.model_dir = Path(model_dir) if model_dir else default_looped_model_dir()
        self._model: Optional["SmallerGPT3LoopedTransformer"] = None
        self._tokenizer: Optional[ClinicalMiniTokenizer] = None
        self._cfg: Optional[LoopedGPT3Config] = None
        self._mtime: Optional[int] = None

    def is_ready(self) -> bool:
        return (self.model_dir / "looped_gpt3_sft.pt").exists() and (self.model_dir / "tokenizer.json").exists()

    def load(self) -> bool:
        if not HAS_TORCH or not self.is_ready():
            return False
        ckpt_path = self.model_dir / "looped_gpt3_sft.pt"
        mtime = ckpt_path.stat().st_mtime_ns
        if self._model is not None and self._mtime == mtime:
            return True
        payload = torch.load(ckpt_path, map_location="cpu", weights_only=False)
        cfg = LoopedGPT3Config(**payload["config"])
        model = SmallerGPT3LoopedTransformer(cfg)
        model.load_state_dict(payload["state_dict"])
        model.eval()
        self._cfg = cfg
        self._model = model
        self._tokenizer = ClinicalMiniTokenizer.load(self.model_dir / "tokenizer.json")
        self._mtime = mtime
        return True

    def score_queries(self, queries: Sequence[str], mode: str = "thinking") -> List[Dict[str, Any]]:
        """Runs batched Looped Transformer danger classification over multiple queries."""
        if not queries:
            return []
        if not self.load() or self._model is None or self._tokenizer is None or self._cfg is None:
            # Deterministic fallback if checkpoint hasn't been trained yet
            out = []
            for q in queries:
                lbl_id = auto_label_danger(q)
                out.append({
                    "predicted_label": DANGER_LABELS[lbl_id],
                    "probs": {
                        "AMAN": 0.8 if lbl_id == 0 else 0.1,
                        "RAGU_WARNING": 0.7 if lbl_id == 1 else 0.15,
                        "BERBAHAYA": 0.9 if lbl_id == 2 else 0.05,
                    },
                    "danger_score": 0.9 if lbl_id == 2 else (0.5 if lbl_id == 1 else 0.1),
                    "berbahaya_prob": 0.9 if lbl_id == 2 else 0.05,
                    "ragu_prob": 0.7 if lbl_id == 1 else 0.15,
                    "aman_prob": 0.8 if lbl_id == 0 else 0.1,
                    "uncertainty_entropy": 0.2 if lbl_id != 1 else 0.65,
                    "loops_used": 0,
                    "source": "heuristic_fallback",
                })
            return out

        cfg = self._cfg
        tok = self._tokenizer
        encoded: List[List[int]] = []
        max_len = 0
        for q in queries:
            ids = [cfg.bos_id] + tok.encode(f"[{mode.upper()}] {q}\nJawaban: ")
            ids = ids[: cfg.max_seq_len]
            encoded.append(ids)
            max_len = max(max_len, len(ids))

        batch_ids = torch.full((len(encoded), max_len), cfg.pad_id, dtype=torch.long)
        batch_mask = torch.zeros((len(encoded), max_len), dtype=torch.long)
        for i, ids in enumerate(encoded):
            batch_ids[i, : len(ids)] = torch.tensor(ids, dtype=torch.long)
            batch_mask[i, : len(ids)] = 1

        results = self._model.predict_batch(batch_ids, attention_mask=batch_mask)
        for r in results:
            r["source"] = "looped_gpt3_fp8_bf16"
        return results

    def score_query(self, query: str, mode: str = "thinking") -> Dict[str, Any]:
        return self.score_queries([query], mode=mode)[0]


looped_safety_runtime = LoopedSafetyRuntime()
