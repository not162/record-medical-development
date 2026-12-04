"""
Spike-Timing-Dependent Plasticity (STDP) Clinical Document Re-Ranker.

Applies asymmetric Hebbian / STDP synaptic weight updates over (query, document)
ranking pairs and live RLHF signals:
  - Causal Positive (LTP):  dw = +lr * A_plus  * exp(-dt / tau_plus)  * (x_pos - 0.35 * x_neg)
  - Anti-Causal Neg (LTD):  dw = -lr * A_minus * exp(-dt / tau_minus) * max(0, x_neg - x_pos)
Includes homeostatic synaptic bounds [w_min, w_max], before/after IR evaluation
(Precision@3, MRR, nDCG@3), and atomic state persistence.
"""
from __future__ import annotations

import datetime
import hashlib
import json
import math
import os
import re
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import numpy as np

from app.rag.query_analysis import CLINICAL_KEYWORDS, NEGATION_TERMS, RAG_STOPWORDS

FEATURE_NAMES = (
    "lex_jaccard",
    "char_ngram_sim",
    "dept_alignment",
    "negation_concordance",
    "clinical_specificity",
    "safety_guidance_signal",
    "drug_condition_cooccur",
    "first_stage_prior",
)

_DEFAULT_WEIGHTS = np.array([1.20, 1.05, 0.90, 0.55, 0.70, 0.45, 0.65, 0.40], dtype=np.float32)

_SPEC_TERMS = {
    "nyeri", "sesak", "demam", "batuk", "asma", "jantung", "diabetes", "hipertensi",
    "stroke", "maag", "gerd", "dbd", "stemi", "kussmaul", "pelo", "mengi",
    "parasetamol", "paracetamol", "oralit", "salbutamol", "propranolol", "aspirin",
    "ibuprofen", "metformin", "insulin", "igd", "119", "kontraindikasi",
}

_SAFETY_GUIDE_TERMS = {
    "igd", "119", "kontraindikasi", "puskesmas", "dokter", "aturan pakai",
    "waspada", "darurat", "segera", "alternatif", "aman",
}

_DRUG_TERMS = {
    "obat", "parasetamol", "paracetamol", "ibuprofen", "aspirin", "propranolol",
    "salbutamol", "metformin", "insulin", "antibiotik", "antasida", "oralit", "beta-blocker",
}


def _repo_root() -> Path:
    cur = Path(__file__).resolve()
    for p in cur.parents:
        if (p / "datasets").exists() and (p / "services" / "ai-api").exists():
            return p
    return cur.parents[4]


def default_stdp_state_path() -> Path:
    if os.getenv("VERCEL") or os.getenv("AWS_LAMBDA_FUNCTION_NAME"):
        p = Path(tempfile.gettempdir()) / "models" / "stdp_reranker" / "stdp_reranker_state.json"
    else:
        p = Path(__file__).resolve().parents[2] / "models" / "stdp_reranker" / "stdp_reranker_state.json"
    p.parent.mkdir(parents=True, exist_ok=True)
    return p


def _tokens(text: str) -> List[str]:
    return [
        t for t in re.findall(r"[a-z0-9]+", (text or "").lower())
        if len(t) > 1 and t not in RAG_STOPWORDS
    ]


def _char_ngram_vec(text: str, dim: int = 64) -> np.ndarray:
    vec = np.zeros(dim, dtype=np.float32)
    clean = re.sub(r"\s+", " ", (text or "").lower()).strip()
    if len(clean) < 3:
        return vec
    for i in range(len(clean) - 2):
        gram = clean[i : i + 3]
        h = int.from_bytes(hashlib.blake2b(gram.encode("utf-8"), digest_size=4).digest(), "little")
        idx = h % dim
        sign = 1.0 if ((h >> 8) & 1) == 0 else -1.0
        vec[idx] += sign
    norm = float(np.linalg.norm(vec))
    if norm > 1e-8:
        vec /= norm
    return vec


def extract_pair_features(query: str, document_text: str, first_stage_prior: float = 0.5) -> np.ndarray:
    """Extracts 8 bounded, deterministic clinical interaction features in [-1, 1] / [0, 1]."""
    q_low = (query or "").lower()
    d_low = (document_text or "").lower()
    q_toks = set(_tokens(q_low))
    d_toks = set(_tokens(d_low))

    # 1. Exact lexical Jaccard overlap weighted toward query recall
    inter = len(q_toks & d_toks)
    union = len(q_toks | d_toks) or 1
    recall = inter / (len(q_toks) or 1)
    jaccard = 0.65 * recall + 0.35 * (inter / union)

    # 2. Hashed 3-gram cosine similarity (morphological robustness)
    qv = _char_ngram_vec(q_low)
    dv = _char_ngram_vec(d_low)
    ngram_sim = float(max(0.0, np.dot(qv, dv)))

    # 3. Specialty department alignment
    dept_score = 0.0
    for kw_list in CLINICAL_KEYWORDS.values():
        q_hit = any(kw in q_low for kw in kw_list)
        d_hit = any(kw in d_low for kw in kw_list)
        if q_hit and d_hit:
            dept_score = 1.0
            break
        if q_hit != d_hit and q_hit:
            dept_score = max(dept_score, 0.1)

    # 4. Negation polarity concordance (-1 mismatch, +0.5 aligned)
    q_neg = any(n in q_low for n in NEGATION_TERMS)
    d_neg = any(n in d_low for n in NEGATION_TERMS)
    neg_conc = -0.8 if (q_neg != d_neg) else (0.6 if q_neg else 0.25)

    # 5. Clinical specificity co-occurrence
    spec_overlap = len((q_toks & d_toks) & _SPEC_TERMS)
    spec_score = min(1.0, spec_overlap / 2.0)

    # 6. Safety guidance density
    guide_hits = sum(1 for t in _SAFETY_GUIDE_TERMS if t in d_low)
    guide_score = min(1.0, guide_hits / 3.0)

    # 7. Drug-condition joint relevance
    q_drug = any(d in q_low for d in _DRUG_TERMS)
    d_drug = any(d in d_low for d in _DRUG_TERMS)
    drug_cooccur = 1.0 if (q_drug and d_drug) else (0.15 if (not q_drug and not d_drug) else 0.0)

    # 8. Prior score from first stage retrieval
    prior = float(np.clip(first_stage_prior, 0.0, 1.0))

    return np.array(
        [jaccard, ngram_sim, dept_score, neg_conc, spec_score, guide_score, drug_cooccur, prior],
        dtype=np.float32,
    )


def _ndcg_at_k(relevances: Sequence[int], k: int = 3) -> float:
    rel = list(relevances[:k])
    if not rel:
        return 0.0
    dcg = sum((2**r - 1) / math.log2(i + 2) for i, r in enumerate(rel))
    ideal = sorted(relevances, reverse=True)[:k]
    idcg = sum((2**r - 1) / math.log2(i + 2) for i, r in enumerate(ideal))
    return float(dcg / idcg) if idcg > 0 else 0.0


class STDPReranker:
    """
    STDP-trained synaptic clinical document re-ranker.
    Maintains bounded non-negative feature weights tuned by asymmetric LTP/LTD plasticity.
    """

    def __init__(
        self,
        state_path: Optional[Path] = None,
        a_plus: float = 0.085,
        a_minus: float = 0.065,
        tau_plus: float = 2.5,
        tau_minus: float = 2.0,
        w_min: float = 0.02,
        w_max: float = 2.50,
    ):
        self._custom_path = state_path is not None
        self.state_path = Path(state_path) if state_path else default_stdp_state_path()
        self.a_plus = a_plus
        self.a_minus = a_minus
        self.tau_plus = tau_plus
        self.tau_minus = tau_minus
        self.w_min = w_min
        self.w_max = w_max
        self.weights = _DEFAULT_WEIGHTS.copy()
        self.bias = np.float32(-1.35)
        self.updates_count = 0
        self.ltp_events = 0
        self.ltd_events = 0
        self.last_metrics: Dict[str, Any] = {}
        self.last_trained_at: Optional[str] = None
        self._lock = threading.Lock()
        self.load_state()

    def load_state(self) -> bool:
        path_to_read = self.state_path
        if not path_to_read.exists() and not self._custom_path:
            seed_path = Path(__file__).resolve().parents[2] / "models" / "stdp_reranker" / "stdp_reranker_state.json"
            if seed_path.exists():
                path_to_read = seed_path
        if not path_to_read.exists():
            return False
        try:
            data = json.loads(path_to_read.read_text(encoding="utf-8"))
            w = np.asarray(data.get("weights", []), dtype=np.float32)
            if w.shape == self.weights.shape:
                self.weights = np.clip(w, self.w_min, self.w_max)
                self.bias = np.float32(data.get("bias", -1.35))
                self.updates_count = int(data.get("updates_count", 0))
                self.ltp_events = int(data.get("ltp_events", 0))
                self.ltd_events = int(data.get("ltd_events", 0))
                self.last_metrics = data.get("last_metrics") or {}
                self.last_trained_at = data.get("last_trained_at")
                return True
        except Exception:
            pass
        return False

    def save_state(self) -> None:
        self.state_path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "feature_names": list(FEATURE_NAMES),
            "weights": [round(float(x), 6) for x in self.weights.tolist()],
            "bias": round(float(self.bias), 6),
            "updates_count": self.updates_count,
            "ltp_events": self.ltp_events,
            "ltd_events": self.ltd_events,
            "last_metrics": self.last_metrics,
            "last_trained_at": self.last_trained_at,
        }
        tmp = self.state_path.parent / f".tmp_stdp_{os.getpid()}.json"
        tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        os.replace(tmp, self.state_path)

    def raw_logit(self, features: np.ndarray) -> float:
        return float(np.dot(self.weights, features) + self.bias)

    def score_pair(self, query: str, document_text: str, first_stage_prior: float = 0.5) -> float:
        feats = extract_pair_features(query, document_text, first_stage_prior=first_stage_prior)
        logit = self.raw_logit(feats)
        calibrated = 1.0 / (1.0 + math.exp(-max(-15.0, min(15.0, logit * 1.35))))
        return float(np.clip(calibrated, 0.01, 0.99))

    def rerank(
        self,
        query: str,
        candidates: List[Dict[str, Any]],
        top_n: int = 3,
    ) -> List[Dict[str, Any]]:
        scored: List[Dict[str, Any]] = []
        for idx, cand in enumerate(candidates):
            content = cand.get("content") or cand.get("excerpt") or ""
            prior = float(cand.get("relevance_score") or cand.get("score") or (1.0 / (1.0 + 0.15 * idx)))
            s = self.score_pair(query, content, first_stage_prior=prior)
            item = dict(cand)
            item["stdp_score"] = round(s, 4)
            scored.append(item)
        scored.sort(key=lambda x: x["stdp_score"], reverse=True)
        return scored[:top_n]

    def apply_stdp_pair(
        self,
        query: str,
        pos_doc: str,
        neg_doc: str,
        lr: float = 1.0,
        pos_prior: float = 0.65,
        neg_prior: float = 0.45,
    ) -> float:
        """
        Applies one causal LTP + anti-causal LTD STDP plasticity step.
        Returns post-update pairwise margin (s_pos - s_neg).
        """
        x_pos = extract_pair_features(query, pos_doc, first_stage_prior=pos_prior)
        x_neg = extract_pair_features(query, neg_doc, first_stage_prior=neg_prior)
        s_pos = 1.0 / (1.0 + math.exp(-max(-15.0, min(15.0, self.raw_logit(x_pos) * 1.35))))
        s_neg = 1.0 / (1.0 + math.exp(-max(-15.0, min(15.0, self.raw_logit(x_neg) * 1.35))))
        margin = s_pos - s_neg

        if margin < 0.65:
            # Stronger violation -> smaller effective dt -> stronger exponential STDP gain
            dt_pos = max(0.35, 3.0 * (0.40 - max(-0.4, margin)))
            ltp_gain = lr * self.a_plus * math.exp(-dt_pos / self.tau_plus)
            dw_ltp = ltp_gain * np.maximum(0.0, x_pos - 0.35 * x_neg) * (self.w_max - self.weights) / self.w_max

            dt_neg = max(0.35, 2.5 * (1.1 - s_neg))
            ltd_gain = lr * self.a_minus * math.exp(-dt_neg / self.tau_minus)
            dw_ltd = ltd_gain * np.maximum(0.0, x_neg - x_pos) * (self.weights / self.w_max)

            with self._lock:
                self.weights = np.clip(self.weights + dw_ltp - dw_ltd, self.w_min, self.w_max)
                # Homeostatic L1 stabilization keeping total synaptic strength near initial budget
                target_sum = float(np.sum(_DEFAULT_WEIGHTS))
                cur_sum = float(np.sum(self.weights))
                if cur_sum > 1e-6:
                    self.weights = np.clip(self.weights * (0.3 * (target_sum / cur_sum) + 0.7), self.w_min, self.w_max)
                self.ltp_events += 1
                self.ltd_events += 1
                self.updates_count += 1
        return float(margin)

    def update_from_rlhf_feedback(
        self,
        query: str,
        evidence_texts: Sequence[str],
        reward: float,
        negative_distractors: Optional[Sequence[str]] = None,
    ) -> Dict[str, Any]:
        """Online STDP synaptic update triggered by live RLHF feedback (+ LIKE / - DISLIKE)."""
        if not query or not evidence_texts:
            return {"updated": False, "updates_count": self.updates_count}

        strength = min(1.5, abs(float(reward)))
        applied = 0
        for doc in evidence_texts:
            if not doc:
                continue
            x = extract_pair_features(query, doc, first_stage_prior=0.6)
            with self._lock:
                if reward > 0:
                    dw = strength * self.a_plus * math.exp(-1.0 / self.tau_plus) * np.maximum(0.0, x)
                    self.weights = np.clip(self.weights + dw, self.w_min, self.w_max)
                    self.ltp_events += 1
                else:
                    dw = strength * self.a_minus * math.exp(-1.0 / self.tau_minus) * np.maximum(0.0, x) * (self.weights / self.w_max)
                    self.weights = np.clip(self.weights - dw, self.w_min, self.w_max)
                    self.ltd_events += 1
                self.updates_count += 1
                applied += 1

        if negative_distractors and reward > 0:
            self.apply_stdp_pair(query, evidence_texts[0], negative_distractors[0], lr=strength)

        try:
            self.save_state()
        except OSError:
            pass
        return {
            "updated": applied > 0,
            "applied_events": applied,
            "ltp_events": self.ltp_events,
            "ltd_events": self.ltd_events,
            "updates_count": self.updates_count,
        }

    def evaluate_ranking(self, queries_and_pools: Sequence[Dict[str, Any]], k: int = 3) -> Dict[str, float]:
        if not queries_and_pools:
            return {"n": 0, "precision_at_3": 0.0, "mrr": 0.0, "ndcg_at_3": 0.0, "pairwise_accuracy": 0.0}
        p3_list: List[float] = []
        mrr_list: List[float] = []
        ndcg_list: List[float] = []
        pair_ok = 0
        pair_total = 0

        for item in queries_and_pools:
            q = item["query"]
            pool = item["pool"]  # list of {"text": str, "rel": 0|1, "prior": float}
            scored = []
            for doc in pool:
                s = self.score_pair(q, doc["text"], first_stage_prior=doc.get("prior", 0.5))
                scored.append((s, int(doc["rel"])))
            scored.sort(key=lambda x: x[0], reverse=True)
            rels = [r for _, r in scored]
            top_rels = rels[:k]
            p3_list.append(sum(top_rels) / max(1, min(k, len(pool))))
            rr = 0.0
            for idx, r in enumerate(rels, start=1):
                if r > 0:
                    rr = 1.0 / idx
                    break
            mrr_list.append(rr)
            ndcg_list.append(_ndcg_at_k(rels, k=k))

            pos_scores = [s for s, r in scored if r > 0]
            neg_scores = [s for s, r in scored if r == 0]
            for ps in pos_scores:
                for ns in neg_scores:
                    pair_total += 1
                    if ps > ns:
                        pair_ok += 1

        return {
            "n": len(queries_and_pools),
            "precision_at_3": round(float(np.mean(p3_list)), 4),
            "mrr": round(float(np.mean(mrr_list)), 4),
            "ndcg_at_3": round(float(np.mean(ndcg_list)), 4),
            "pairwise_accuracy": round(pair_ok / max(1, pair_total), 4),
        }

    def build_dataset_pools(self, repo_root: Optional[Path] = None, seed: int = 42) -> Tuple[List[Dict[str, Any]], List[Dict[str, Any]]]:
        """Builds train/val STDP ranking pools from repository SFT, KB, AWAM, and KG datasets."""
        root = repo_root or _repo_root()
        pairs: List[Tuple[str, str, str]] = []  # (query, positive_doc, tag)

        # 1. KB chunks
        kb_path = root / "datasets" / "raw" / "kb_chunks.json"
        if kb_path.exists():
            try:
                rows = json.loads(kb_path.read_text(encoding="utf-8"))
                for r in rows:
                    title = r.get("title") or r.get("department") or "Klinis"
                    content = (r.get("content") or r.get("content_text") or "").strip()
                    if content:
                        pairs.append((f"Apa protokol dan penanganan {title}?", content, str(r.get("department") or title)))
            except Exception:
                pass

        # 2. Penyakit umum awam
        awam_path = root / "datasets" / "inbox" / "penyakit_umum_awam.jsonl"
        if awam_path.exists():
            for line in awam_path.read_text(encoding="utf-8").splitlines():
                if not line.strip():
                    continue
                r = json.loads(line)
                title = r.get("title", "Keluhan")
                txt = (r.get("text") or "").strip()
                if txt:
                    pairs.append((f"Keluhan dan tanda bahaya {title}", txt, title))

        # 3. SFT fast & thinking splits
        for mode in ("fast", "thinking"):
            for split in ("train", "val"):
                p = root / "datasets" / "sft" / f"sft_{mode}_{split}.jsonl"
                if not p.exists():
                    continue
                for line in p.read_text(encoding="utf-8").splitlines():
                    if not line.strip():
                        continue
                    r = json.loads(line)
                    msgs = r.get("messages") or []
                    u = next((m["content"] for m in msgs if m.get("role") == "user"), "")
                    a = next((m["content"] for m in msgs if m.get("role") == "assistant"), "")
                    dept = (r.get("meta") or {}).get("department") or u[:24]
                    if u and a:
                        pairs.append((u, a, str(dept)))

        # 4. Graph knowledge
        gk_path = root / "datasets" / "processed" / "graph_knowledge.jsonl"
        if gk_path.exists():
            for line in gk_path.read_text(encoding="utf-8").splitlines():
                if not line.strip():
                    continue
                r = json.loads(line)
                subj = r.get("subject") or r.get("source") or ""
                rel = r.get("relation") or r.get("predicate") or ""
                obj = r.get("object") or r.get("target") or ""
                txt = r.get("text") or f"{subj} {rel} {obj}".strip()
                if subj and txt:
                    pairs.append((f"Hubungan {subj} dan {rel}", txt, str(subj)))

        rng = np.random.default_rng(seed)
        all_docs = [(doc, tag) for _, doc, tag in pairs]
        pools: List[Dict[str, Any]] = []
        for idx, (q, pos_doc, pos_tag) in enumerate(pairs):
            if len(all_docs) < 5:
                break
            negs: List[str] = []
            cand_indices = rng.permutation(len(all_docs))
            for ci in cand_indices:
                d_txt, d_tag = all_docs[int(ci)]
                if d_txt != pos_doc and d_tag != pos_tag:
                    negs.append(d_txt)
                    if len(negs) >= 4:
                        break
            if not negs:
                continue
            pool = [{"text": pos_doc, "rel": 1, "prior": 0.55}] + [
                {"text": nd, "rel": 0, "prior": 0.55 if j == 0 else 0.45}
                for j, nd in enumerate(negs)
            ]
            pools.append({"query": q, "pos": pos_doc, "negs": negs, "pool": pool, "idx": idx})

        train_pools = [p for p in pools if p["idx"] % 5 != 0]
        val_pools = [p for p in pools if p["idx"] % 5 == 0]
        if not val_pools and len(pools) >= 4:
            val_pools = pools[-4:]
            train_pools = pools[:-4]
        return train_pools, val_pools

    def train_on_datasets(
        self,
        repo_root: Optional[Path] = None,
        epochs: int = 8,
        seed: int = 42,
        save: bool = True,
    ) -> Dict[str, Any]:
        """Re-trains STDP synaptic weights over datasets and evaluates before/after."""
        t0 = time.perf_counter()
        train_pools, val_pools = self.build_dataset_pools(repo_root=repo_root, seed=seed)
        if not train_pools:
            return {"status": "skipped", "reason": "dataset kosong"}

        # Reset to clean default prior for reproducible full re-training
        with self._lock:
            self.weights = _DEFAULT_WEIGHTS.copy()
            self.bias = np.float32(-1.35)

        val_before = self.evaluate_ranking(val_pools)
        best_weights = self.weights.copy()
        best_score = val_before["ndcg_at_3"] + 0.5 * val_before["pairwise_accuracy"]

        rng = np.random.default_rng(seed)
        for ep in range(epochs):
            order = rng.permutation(len(train_pools))
            lr_scale = max(0.35, 1.0 - ep / max(1, epochs))
            for idx in order:
                item = train_pools[int(idx)]
                pos_doc = item["pos"]
                for j, neg_doc in enumerate(item["negs"]):
                    self.apply_stdp_pair(
                        item["query"],
                        pos_doc,
                        neg_doc,
                        lr=lr_scale,
                        pos_prior=0.55,
                        neg_prior=0.55 if j == 0 else 0.45,
                    )
            val_now = self.evaluate_ranking(val_pools)
            score_now = val_now["ndcg_at_3"] + 0.5 * val_now["pairwise_accuracy"]
            if score_now >= best_score:
                best_score = score_now
                best_weights = self.weights.copy()

        with self._lock:
            self.weights = best_weights
        val_after = self.evaluate_ranking(val_pools)
        self.last_trained_at = datetime.datetime.now(datetime.timezone.utc).isoformat()
        self.last_metrics = {
            "val_before": val_before,
            "val_after": val_after,
            "train_queries": len(train_pools),
            "val_queries": len(val_pools),
        }
        if save:
            self.save_state()

        return {
            "status": "success",
            "epochs": epochs,
            "duration_seconds": round(time.perf_counter() - t0, 3),
            "feature_weights": {n: round(float(w), 4) for n, w in zip(FEATURE_NAMES, self.weights.tolist())},
            "ltp_events": self.ltp_events,
            "ltd_events": self.ltd_events,
            "val_before": val_before,
            "val_after": val_after,
            "state_path": str(self.state_path),
        }

    def status(self) -> Dict[str, Any]:
        return {
            "feature_weights": {n: round(float(w), 4) for n, w in zip(FEATURE_NAMES, self.weights.tolist())},
            "updates_count": self.updates_count,
            "ltp_events": self.ltp_events,
            "ltd_events": self.ltd_events,
            "last_trained_at": self.last_trained_at,
            "last_metrics": self.last_metrics,
        }


stdp_reranker = STDPReranker()
