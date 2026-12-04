"""
Iteration-Level Continuous Batching Engine & Episodic Retention Buffer.

Features:
- Groups concurrent inference requests arriving within `iteration_window_ms`
  and runs them in ONE vectorized forward pass (`looped_safety_runtime.score_queries`
  or custom batch handler) for low CPU latency.
- Maintains a persistent, PII-masked `RetentionBuffer` (RLHF + Clinical Triage
  replay memory) to prevent catastrophic forgetting during Recursive Self-Improvement.
"""
from __future__ import annotations

import asyncio
import datetime
import hashlib
import json
import os
import random
import tempfile
import threading
import time
from collections import deque
from pathlib import Path
from typing import Any, Deque, Dict, List, Optional, Sequence

from app.agents.safety import mask_pii


def default_retention_path() -> Path:
    base = Path(os.environ.get("RLHF_STATE_DIR", Path(tempfile.gettempdir()) / "rsukt_rlhf"))
    base.mkdir(parents=True, exist_ok=True)
    return base / "retention_buffer.jsonl"


class RetentionBuffer:
    """Thread-safe PII-masked episodic memory buffer with atomic disk compaction."""

    def __init__(self, path: Optional[Path] = None, max_items: int = 1000):
        self.path = Path(path) if path else default_retention_path()
        self.max_items = max_items
        self._items: Deque[Dict[str, Any]] = deque(maxlen=max_items)
        self._by_hash: Dict[str, Dict[str, Any]] = {}
        self._lock = threading.Lock()
        self._dirty_since_flush = 0
        self._load()

    def _key(self, text: str) -> str:
        norm = " ".join((text or "").lower().split())
        return hashlib.sha256(norm.encode("utf-8")).hexdigest()[:24]

    def _load(self) -> None:
        if not self.path.exists():
            return
        try:
            with self.path.open("r", encoding="utf-8") as f:
                for line in f:
                    if not line.strip():
                        continue
                    row = json.loads(line)
                    k = row.get("hash") or self._key(row.get("query", ""))
                    row["hash"] = k
                    self._items.append(row)
                    self._by_hash[k] = row
        except Exception:
            pass

    def flush(self) -> None:
        with self._lock:
            self._flush_unlocked()

    def _flush_unlocked(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.parent / f".tmp_ret_{os.getpid()}.jsonl"
        with tmp.open("w", encoding="utf-8") as f:
            for item in self._items:
                f.write(json.dumps(item, ensure_ascii=False) + "\n")
        os.replace(tmp, self.path)
        self._dirty_since_flush = 0

    def record(
        self,
        query: str,
        mode: str = "thinking",
        triage_decision: str = "AMAN",
        department: str = "Umum",
        reward: Optional[float] = None,
        response_excerpt: str = "",
        evidence_doc_ids: Optional[Sequence[str]] = None,
        verified: bool = False,
        flush_now: bool = False,
    ) -> Dict[str, Any]:
        masked_q = mask_pii((query or "").strip())
        if len(masked_q) < 4:
            return {}
        masked_resp = mask_pii((response_excerpt or "").strip())[:400]
        k = self._key(masked_q)
        now = datetime.datetime.now(datetime.timezone.utc).isoformat()
        with self._lock:
            existing = self._by_hash.get(k)
            if existing:
                existing["updated_at"] = now
                existing["hits"] = int(existing.get("hits", 1)) + 1
                existing["triage_decision"] = triage_decision or existing.get("triage_decision", "AMAN")
                if reward is not None:
                    existing["reward"] = round(float(reward), 4)
                if masked_resp:
                    existing["response_excerpt"] = masked_resp
                if verified:
                    existing["verified"] = True
                entry = dict(existing)
            else:
                entry = {
                    "hash": k,
                    "query": masked_q[:400],
                    "mode": mode,
                    "triage_decision": triage_decision,
                    "department": department,
                    "reward": round(float(reward), 4) if reward is not None else None,
                    "response_excerpt": masked_resp,
                    "evidence_doc_ids": list(evidence_doc_ids or [])[:4],
                    "verified": bool(verified or (reward is not None and reward > 0)),
                    "hits": 1,
                    "created_at": now,
                    "updated_at": now,
                }
                self._items.append(entry)
                self._by_hash[k] = entry

            self._dirty_since_flush += 1
            if flush_now or self._dirty_since_flush >= 5:
                try:
                    self._flush_unlocked()
                except OSError:
                    pass
            return dict(entry)

    def update_reward(self, query: str, reward: float, response_excerpt: str = "") -> bool:
        k = self._key(mask_pii((query or "").strip()))
        with self._lock:
            row = self._by_hash.get(k)
            if row is None:
                return False
            row["reward"] = round(float(reward), 4)
            row["verified"] = bool(reward > 0)
            if response_excerpt:
                row["response_excerpt"] = mask_pii(response_excerpt)[:400]
            row["updated_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
            try:
                self._flush_unlocked()
            except OSError:
                pass
            return True

    def sample_replay(self, limit: int = 24, verified_ratio: float = 0.6, seed: int = 42) -> List[Dict[str, Any]]:
        """Returns a mixed replay batch balancing verified anchors + uncertain/negative examples."""
        with self._lock:
            items = list(self._items)
        if not items or limit <= 0:
            return []
        rng = random.Random(seed)
        verified = [r for r in items if r.get("verified") or (r.get("reward") is not None and r["reward"] > 0)]
        hard_or_uncertain = [
            r for r in items
            if (r.get("reward") is not None and r["reward"] <= 0) or r.get("triage_decision") in ("RAGU_WARNING", "BERBAHAYA")
        ]
        n_ver = min(len(verified), max(1, int(round(limit * verified_ratio))))
        rng.shuffle(verified)
        rng.shuffle(hard_or_uncertain)
        chosen: List[Dict[str, Any]] = []
        seen = set()
        for r in verified[:n_ver] + hard_or_uncertain:
            h = r["hash"]
            if h not in seen:
                chosen.append(dict(r))
                seen.add(h)
            if len(chosen) >= limit:
                break
        if len(chosen) < limit:
            for r in reversed(items):
                if r["hash"] not in seen:
                    chosen.append(dict(r))
                    seen.add(r["hash"])
                if len(chosen) >= limit:
                    break
        return chosen

    def summary(self) -> Dict[str, Any]:
        with self._lock:
            items = list(self._items)
        by_decision: Dict[str, int] = {"AMAN": 0, "RAGU_WARNING": 0, "BERBAHAYA": 0}
        pos_rewards = 0
        neg_rewards = 0
        verified = 0
        for r in items:
            d = r.get("triage_decision", "AMAN")
            by_decision[d] = by_decision.get(d, 0) + 1
            if r.get("verified"):
                verified += 1
            rew = r.get("reward")
            if rew is not None:
                if rew > 0:
                    pos_rewards += 1
                else:
                    neg_rewards += 1
        return {
            "total_retained": len(items),
            "max_capacity": self.max_items,
            "verified_anchors": verified,
            "positive_rlhf_items": pos_rewards,
            "negative_rlhf_items": neg_rewards,
            "by_decision": by_decision,
            "path": str(self.path),
        }


class BatchRequest:
    """Represents a single inference or embedding request in the continuous batch."""

    def __init__(self, request_id: str, payload: Any, future: asyncio.Future, priority: int = 1):
        self.request_id = request_id
        self.payload = payload
        self.future = future
        self.priority = priority
        self.created_at = time.time()
        self.step = 0


class ContinuousBatchingEngine:
    """
    Iteration-level continuous batching scheduler for clinical AI inference + retention.
    Merges concurrent requests from simultaneous users into adaptive micro-batches.
    """

    def __init__(
        self,
        batch_size: int = 16,
        max_batch_size: int = 64,
        latency_budget_ms: float = 25.0,
        iteration_window_ms: float = 10.0,
        retention_buffer: Optional[RetentionBuffer] = None,
    ):
        self.batch_size = batch_size
        self.max_batch_size = max_batch_size
        self.latency_budget_ms = latency_budget_ms
        self.iteration_window_ms = iteration_window_ms
        self.queue: List[BatchRequest] = []
        self._lock = asyncio.Lock()
        self._running = False
        self._worker_task: Optional[asyncio.Task] = None
        self.retention = retention_buffer or RetentionBuffer()
        self._stats: Dict[str, Any] = {
            "total_requests": 0,
            "total_batches": 0,
            "avg_batch_size": 0.0,
            "avg_batch_latency_ms": 0.0,
            "continuous_batching_active": True,
        }

    def _run_batch_inference(self, batch: List[BatchRequest]) -> List[Optional[Dict[str, Any]]]:
        """Executes vectorized Looped Transformer scoring for queued query payloads."""
        query_indices = [
            i for i, req in enumerate(batch)
            if isinstance(req.payload, dict) and req.payload.get("query")
        ]
        preds_map: Dict[int, Dict[str, Any]] = {}
        if query_indices:
            try:
                from app.ml.looped_transformer import looped_safety_runtime

                queries = [str(batch[i].payload["query"]) for i in query_indices]
                mode = str(batch[query_indices[0]].payload.get("mode", "thinking"))
                scored = looped_safety_runtime.score_queries(queries, mode=mode)
                for i, pred in zip(query_indices, scored):
                    preds_map[i] = pred
            except Exception:
                pass
        return [preds_map.get(i) for i in range(len(batch))]

    async def enqueue(self, payload: Any, priority: int = 1) -> Any:
        """Enqueues an incoming user request and awaits its continuous batch result."""
        loop = asyncio.get_running_loop()
        future = loop.create_future()
        request_id = f"cb_{time.time_ns()}_{len(self.queue)}"
        req = BatchRequest(request_id, payload, future, priority)

        async with self._lock:
            self.queue.append(req)
            self._stats["total_requests"] += 1
            if not self._running:
                self._running = True
                self._worker_task = asyncio.create_task(self._scheduler_loop())

        return await future

    async def _scheduler_loop(self):
        """Continuously assembles and dispatches iteration-level batches."""
        while True:
            await asyncio.sleep(self.iteration_window_ms / 1000.0)
            batch: List[BatchRequest] = []

            async with self._lock:
                if not self.queue:
                    self._running = False
                    break
                self.queue.sort(key=lambda r: (-r.priority, r.created_at))
                current_batch_size = min(len(self.queue), self.max_batch_size)
                batch = self.queue[:current_batch_size]
                self.queue = self.queue[current_batch_size:]

            if batch:
                t0 = time.perf_counter()
                predictions = self._run_batch_inference(batch)
                elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 3)
                self._stats["total_batches"] += 1
                prev_n = self._stats["total_batches"] - 1
                self._stats["avg_batch_size"] = round(
                    (self._stats["avg_batch_size"] * prev_n + len(batch)) / self._stats["total_batches"], 2
                )
                self._stats["avg_batch_latency_ms"] = round(
                    (self._stats["avg_batch_latency_ms"] * prev_n + elapsed_ms) / self._stats["total_batches"], 3
                )

                for req, pred in zip(batch, predictions):
                    if not req.future.done():
                        res: Dict[str, Any] = {
                            "request_id": req.request_id,
                            "batched": True,
                            "batch_size": len(batch),
                            "batch_latency_ms": elapsed_ms,
                            "latency_budget_ms": self.latency_budget_ms,
                            "processed_at": time.time(),
                        }
                        if pred is not None:
                            res["looped_prediction"] = pred
                        req.future.set_result(res)

    def record_retention(
        self,
        query: str,
        mode: str = "thinking",
        triage_decision: str = "AMAN",
        department: str = "Umum",
        reward: Optional[float] = None,
        response_excerpt: str = "",
        evidence_doc_ids: Optional[Sequence[str]] = None,
        verified: bool = False,
        flush_now: bool = False,
    ) -> Dict[str, Any]:
        return self.retention.record(
            query=query,
            mode=mode,
            triage_decision=triage_decision,
            department=department,
            reward=reward,
            response_excerpt=response_excerpt,
            evidence_doc_ids=evidence_doc_ids,
            verified=verified,
            flush_now=flush_now,
        )

    def get_metrics(self) -> Dict[str, Any]:
        return {
            **self._stats,
            "queue_depth": len(self.queue),
            "max_batch_size": self.max_batch_size,
            "latency_budget_ms": self.latency_budget_ms,
            "retention": self.retention.summary(),
        }


# Global continuous batching engine instance
continuous_batcher = ContinuousBatchingEngine()
