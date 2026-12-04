"""
Cross-Session Longitudinal Patient Memory Service (UU PDP Safe & Low-Latency).

Continuously extracts, deduplicates, caches, and updates patient context across
sessions so even after old chats are deleted or a brand-new session is opened,
the clinical assistant recalls what the patient previously shared/created while
giving patients full Manage Memory control (add, pin, edit, delete, clear).
"""
from __future__ import annotations

import datetime
import re
import threading
from typing import Any, Dict, List, Optional, Tuple

from sqlalchemy.orm import Session

from app.agents.safety import mask_pii
from app.models import PatientMemory

VALID_MEMORY_CATEGORIES = {"keluhan", "obat", "alergi", "riwayat", "preferensi", "ringkasan_sesi"}

# Fast deterministic extractors (< 1ms CPU, zero external API calls)
_CONDITION_PATTERNS = [
    ("keluhan:nyeri_dada", "keluhan", re.compile(r"\bnyeri dada\b|\bdada ditekan\b|\bdada sakit\b", re.I), "Pernah mengeluhkan nyeri dada"),
    ("keluhan:sesak_asma", "riwayat", re.compile(r"\b(asma|sesak napas|mengi)\b", re.I), "Memiliki keluhan/riwayat asma atau sesak napas"),
    ("keluhan:demam", "keluhan", re.compile(r"\b(demam|meriang|panas tinggi)\b", re.I), "Pernah mengalami keluhan demam"),
    ("keluhan:lambung_gerd", "keluhan", re.compile(r"\b(maag|gerd|ulu hati|asam lambung|mual|perut perih)\b", re.I), "Memiliki keluhan lambung / maag / asam lambung"),
    ("riwayat:hipertensi", "riwayat", re.compile(r"\b(hipertensi|darah tinggi|tensi tinggi)\b", re.I), "Catatan terkait tekanan darah tinggi / hipertensi"),
    ("riwayat:diabetes", "riwayat", re.compile(r"\b(diabetes|gula darah|kencing manis|gds)\b", re.I), "Catatan terkait kadar gula darah / diabetes"),
    ("riwayat:kehamilan", "riwayat", re.compile(r"\b(sedang hamil|ibu hamil|hamil)\b", re.I), "Kondisi khusus: sedang hamil"),
]

_DRUG_PATTERNS = [
    ("obat:parasetamol", re.compile(r"\bparaset?amol\b", re.I), "Menyebut konsumsi/pertanyaan obat Parasetamol"),
    ("obat:ibuprofen", re.compile(r"\bibuprofen\b", re.I), "Menyebut konsumsi/pertanyaan Ibuprofen"),
    ("obat:aspirin", re.compile(r"\baspirin\b", re.I), "Menyebut konsumsi/pertanyaan Aspirin"),
    ("obat:propranolol", re.compile(r"\b(propranolol|beta[\s-]*blocker|penyekat beta)\b", re.I), "Menanyakan/terkait penyekat beta (Propranolol)"),
    ("obat:salbutamol", re.compile(r"\b(salbutamol|ventolin|inhaler)\b", re.I), "Menggunakan/menyebut inhaler/Salbutamol"),
    ("obat:metformin_insulin", re.compile(r"\b(metformin|insulin)\b", re.I), "Menyebut terapi diabetes (Metformin/Insulin)"),
    ("obat:antasida", re.compile(r"\bantasida\b", re.I), "Menyebut Antasida untuk keluhan lambung"),
    ("obat:oralit", re.compile(r"\boralit\b", re.I), "Menyebut Oralit untuk rehidrasi"),
]

_ALLERGY_RX = re.compile(r"\balergi\s+([a-z0-9\s\-]{2,40})", re.I)

# Lightweight thread-safe cache keyed by user_id -> list of serialized dicts
_MEMORY_CACHE: Dict[str, List[Dict[str, Any]]] = {}
_CACHE_LOCK = threading.Lock()
_READY_TABLES: set = set()


def _ensure_table(db: Session) -> None:
    try:
        bind = db.get_bind()
        key = id(bind)
        if key not in _READY_TABLES:
            PatientMemory.__table__.create(bind=bind, checkfirst=True)
            _READY_TABLES.add(key)
    except Exception:
        pass


def _serialize(row: PatientMemory) -> Dict[str, Any]:
    return {
        "id": row.id,
        "category": row.category,
        "memory_key": row.memory_key,
        "content": row.content,
        "source_session_id": row.source_session_id,
        "is_pinned": bool(row.is_pinned),
        "is_active": bool(row.is_active),
        "hit_count": int(row.hit_count or 1),
        "created_at": row.created_at.isoformat() if row.created_at else None,
        "updated_at": row.updated_at.isoformat() if row.updated_at else None,
    }


def invalidate_cache(user_id: str) -> None:
    with _CACHE_LOCK:
        _MEMORY_CACHE.pop(user_id, None)


def list_memories(db: Session, user_id: str, active_only: bool = False) -> List[Dict[str, Any]]:
    _ensure_table(db)
    if active_only:
        with _CACHE_LOCK:
            cached = _MEMORY_CACHE.get(user_id)
        if cached is not None:
            return [dict(item) for item in cached]

    q = db.query(PatientMemory).filter(PatientMemory.user_id == user_id)
    if active_only:
        q = q.filter(PatientMemory.is_active == True)
    rows = q.order_by(PatientMemory.is_pinned.desc(), PatientMemory.updated_at.desc()).limit(50).all()
    items = [_serialize(r) for r in rows]
    if active_only:
        with _CACHE_LOCK:
            _MEMORY_CACHE[user_id] = items
    return items


def _upsert_row(
    db: Session,
    user_id: str,
    category: str,
    memory_key: str,
    content: str,
    session_id: Optional[str] = None,
    is_pinned: Optional[bool] = None,
) -> PatientMemory:
    safe_content = mask_pii((content or "").strip())[:500]
    cat = category if category in VALID_MEMORY_CATEGORIES else "keluhan"
    now = datetime.datetime.now(datetime.timezone.utc)

    existing = (
        db.query(PatientMemory)
        .filter(PatientMemory.user_id == user_id, PatientMemory.memory_key == memory_key)
        .first()
    )
    if existing:
        existing.content = safe_content
        existing.category = cat
        existing.hit_count = int(existing.hit_count or 1) + 1
        existing.updated_at = now
        if session_id:
            existing.source_session_id = session_id
        if is_pinned is not None:
            existing.is_pinned = is_pinned
        existing.is_active = True
        return existing

    row = PatientMemory(
        user_id=user_id,
        category=cat,
        memory_key=memory_key[:120],
        content=safe_content,
        source_session_id=session_id,
        is_pinned=bool(is_pinned) if is_pinned is not None else False,
        is_active=True,
        hit_count=1,
        created_at=now,
        updated_at=now,
    )
    db.add(row)
    return row


def extract_turn_memories(
    user_query: str,
    triage_dept: str = "Umum",
    safety_alert: bool = False,
) -> List[Tuple[str, str, str]]:
    """Returns list of (category, memory_key, masked_summary) from a user message."""
    q = mask_pii((user_query or "").strip())
    if len(q) < 4:
        return []
    found: List[Tuple[str, str, str]] = []

    for mkey, cat, rx, desc in _CONDITION_PATTERNS:
        if rx.search(q):
            found.append((cat, mkey, f"{desc} (konteks: {q[:120]})"))

    for mkey, rx, desc in _DRUG_PATTERNS:
        if rx.search(q):
            found.append(("obat", mkey, f"{desc} (konteks: {q[:120]})"))

    m_alergi = _ALLERGY_RX.search(q)
    if m_alergi:
        allergen = m_alergi.group(1).strip(" .,:;!?")[:60]
        if allergen:
            key_slug = re.sub(r"[^a-z0-9]+", "_", allergen.lower()).strip("_")[:40]
            found.append(("alergi", f"alergi:{key_slug or 'umum'}", f"Alergi dilaporkan pasien: {allergen}"))

    # Always maintain an updated rolling cross-session note for continuity (no non-clinical noise)
    if triage_dept and triage_dept not in ("Di Luar Cakupan Klinis", "Security & Prompt Integrity"):
        flag_note = " [perhatian/risiko]" if safety_alert else ""
        found.append((
            "ringkasan_sesi",
            f"topik_terakhir:{triage_dept.lower()[:40]}",
            f"Topik {triage_dept}{flag_note}: {q[:180]}",
        ))

    return found


def upsert_memories_from_turn(
    db: Session,
    user_id: Optional[str],
    session_id: Optional[str],
    user_query: str,
    triage_dept: str = "Umum",
    safety_alert: bool = False,
) -> List[Dict[str, Any]]:
    if not user_id:
        return []
    _ensure_table(db)
    entries = extract_turn_memories(user_query, triage_dept=triage_dept, safety_alert=safety_alert)
    if not entries:
        return []

    saved_rows: List[PatientMemory] = []
    for cat, mkey, content in entries:
        saved_rows.append(_upsert_row(db, user_id, cat, mkey, content, session_id=session_id))
    db.commit()
    for r in saved_rows:
        db.refresh(r)
    invalidate_cache(user_id)
    return [_serialize(r) for r in saved_rows]


def add_or_update_manual_memory(
    db: Session,
    user_id: str,
    category: str,
    content: str,
    memory_key: Optional[str] = None,
    is_pinned: bool = True,
) -> Dict[str, Any]:
    _ensure_table(db)
    clean = mask_pii((content or "").strip())
    if not clean:
        raise ValueError("Isi memori tidak boleh kosong.")
    slug = memory_key or f"manual:{re.sub(r'[^a-z0-9]+', '_', clean.lower()).strip('_')[:48] or 'catatan'}"
    row = _upsert_row(db, user_id, category, slug, clean, session_id=None, is_pinned=is_pinned)
    db.commit()
    db.refresh(row)
    invalidate_cache(user_id)
    return _serialize(row)


def update_memory_item(
    db: Session,
    user_id: str,
    memory_id: str,
    content: Optional[str] = None,
    category: Optional[str] = None,
    is_pinned: Optional[bool] = None,
    is_active: Optional[bool] = None,
) -> Optional[Dict[str, Any]]:
    _ensure_table(db)
    row = db.query(PatientMemory).filter(PatientMemory.id == memory_id, PatientMemory.user_id == user_id).first()
    if not row:
        return None
    if content is not None and content.strip():
        row.content = mask_pii(content.strip())[:500]
    if category is not None and category in VALID_MEMORY_CATEGORIES:
        row.category = category
    if is_pinned is not None:
        row.is_pinned = bool(is_pinned)
    if is_active is not None:
        row.is_active = bool(is_active)
    row.updated_at = datetime.datetime.now(datetime.timezone.utc)
    db.commit()
    db.refresh(row)
    invalidate_cache(user_id)
    return _serialize(row)


def delete_memory_item(db: Session, user_id: str, memory_id: str) -> bool:
    _ensure_table(db)
    row = db.query(PatientMemory).filter(PatientMemory.id == memory_id, PatientMemory.user_id == user_id).first()
    if not row:
        return False
    db.delete(row)
    db.commit()
    invalidate_cache(user_id)
    return True


def clear_all_memories(db: Session, user_id: str) -> int:
    _ensure_table(db)
    deleted = db.query(PatientMemory).filter(PatientMemory.user_id == user_id).delete()
    db.commit()
    invalidate_cache(user_id)
    return int(deleted)


def format_prompt_memory(db: Session, user_id: Optional[str], max_items: int = 6) -> str:
    if not user_id:
        return ""
    items = list_memories(db, user_id, active_only=True)
    if not items:
        return ""
    lines = []
    for item in items[:max_items]:
        pin = "[Prioritas] " if item.get("is_pinned") else ""
        lines.append(f"- ({item['category']}) {pin}{item['content']}")
    return "\n".join(lines)
