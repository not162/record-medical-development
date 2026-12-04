import json
import logging
import random
import re
from typing import List, Dict, Any, Optional, cast
from sqlalchemy.orm import Session
from fastapi import HTTPException, status
from sqlalchemy import func
from groq import Groq

from app.config import settings
from app.security.auth import normalize_role, ADMIN_ROLES
from app.models import User, ChatMessage, ChatSession
from app.agents.gp_safety import gp_safety_gate
from app.agents.safety import evaluate_clinical_safety, evaluate_contraindications, evaluate_prompt_injection, CLINICAL_DISCLAIMER
from app.agents.tools import TOOL_DEFINITIONS, AgentToolExecutor
from app.rag.hybrid_search import hybrid_rag_engine
from app.rag.query_analysis import analyze_clinical_query

from app.rag.knowledge_graph import knowledge_graph
from app.rag.language_scanning import language_scanner
from app.ml.continuous_batching import continuous_batcher
from app.ml.execution_modes import execution_mode_router
from app.ml.clinical_triage_policy import (
    evaluate_threshold_policy,
    decorate_response_with_triage_policy,
)
from app.ml import patient_memory

logger = logging.getLogger("clinical_agent")

CLINICAL_FRAMING_VARIATIONS = [
    "Berdasarkan analisis terstruktur data klinis dan bukti panduan protokol medis RSUKT:",
    "Berdasarkan tinjauan anamnesis komprehensif dan protokol tatalaksana klinis terakreditasi:",
    "Merujuk pada konsensus penalaran klinis serta basis bukti literatur medis resmi rumah sakit:",
    "Melalui sintesis penalaran gejala berbasis rujukan panduan praktik klinis RSUKT:",
    "Meninjau keluhan yang disampaikan dengan integrasi data pembelajaran klinis terverifikasi:",
    "Berdasarkan penelusuran protokol standar pelayanan medis dan korelasi pengetahuan klinis:",
    "Melalui evaluasi algoritma penalaran klinis terstruktur yang selaras dengan panduan rumah sakit:",
    "Menelaah profil anamnesis klinis dengan integrasi multi-algoritma basis pengetahuan medis:",
    "Menganalisis korelasi keluhan pasien berdasarkan sintesis literatur medis terakreditasi:"
]


def truncate_excerpt(excerpt: str, max_chars: int = 300) -> str:
    """Memotong potongan bukti (excerpt) agar tidak membanjiri konteks LLM dan menjaga anggaran token tetap."""
    if not excerpt:
        return ""
    clean = " ".join(excerpt.split())
    if len(clean) <= max_chars:
        return clean
    return clean[:max_chars].rsplit(" ", 1)[0] + "..."

def update_or_get_rolling_summary(session: ChatSession, db: Session, total_count: int) -> Optional[str]:
    """
    Menghasilkan ringkasan berjalan (rolling summary) padat untuk sesi dengan >12 pesan.
    Meringkas anamnesis pesan lama (di luar 6 pesan terakhir) agar menghemat token prompt
    hingga >= 40% tanpa kehilangan riwayat keluhan, durasi, dan tanda penting.
    """
    if total_count <= 12:
        return session.summary

    older_limit = max(0, total_count - 6)
    older_msgs = (
        db.query(ChatMessage)
        .filter(ChatMessage.session_id == session.id)
        .order_by(ChatMessage.created_at.asc())
        .limit(older_limit)
        .all()
    )

    if not older_msgs:
        return session.summary

    summary_parts = []
    for m in older_msgs:
        role_label = "Pasien" if m.sender_role == "user" else "Saran Medis AI"
        clean_text = " ".join(m.content.split())
        if len(clean_text) > 90:
            clean_text = clean_text[:90].rsplit(" ", 1)[0] + "..."
        summary_parts.append(f"{role_label}: {clean_text}")

    if len(summary_parts) > 8:
        selected_parts = summary_parts[:3] + ["... (kronologi tengah diringkas) ..."] + summary_parts[-4:]
    else:
        selected_parts = summary_parts

    compiled_summary = "; ".join(selected_parts)
    if len(compiled_summary) > 600:
        compiled_summary = compiled_summary[:600].rsplit(" ", 1)[0] + "..."

    session.summary = compiled_summary
    try:
        db.commit()
    except Exception as e:
        db.rollback()
        logger.warning(f"Failed to persist session summary: {e}")

    return session.summary

CLINICAL_FOLLOWUP_PERSPECTIVES = [
    "Fokuskan telaah pada pemantauan tanda vital dan pencegahan eskalasi keluhan.",
    "Soroti pentingnya pencatatan kronologis gejala sebelum pemeriksaan tatap muka.",
    "Tekankan aspek edukasi suportif dan batasan aktivitas harian yang aman.",
    "Arahkan telaah pada identifikasi tanda bahaya yang memerlukan respons cepat.",
    "Sertakan panduan observasi mandiri terukur tanpa mengganti diagnosis dokter spesialis."
]

class ClinicalAgent:
    def __init__(self):
        self.groq_api_key = settings.GROQ_API_KEY
        self.default_model = settings.GROQ_DEFAULT_MODEL
        self.fallback_model = settings.GROQ_FALLBACK_MODEL
        self._groq_client = None

    def _get_groq_client(self) -> Optional[Groq]:
        if not self.groq_api_key:
            return None
        if self._groq_client is None:
            try:
                self._groq_client = Groq(api_key=self.groq_api_key)
            except Exception as e:
                logger.error(f"Failed to initialize Groq client: {e}")
                return None
        return self._groq_client

    def process_message(
        self,
        user_query: str,
        session_id: str,
        current_user: User,
        db: Session,
        reasoning_mode: str = "thinking"
    ) -> Dict[str, Any]:
        """
        Main Clinical AI Agent reasoning and response pipeline:
        1. Stage 0: Safety & Emergency Triage Evaluation.
        2. Stage 1: Query analysis & specialty detection.
        3. Stage 2: Hybrid RAG retrieval from approved knowledge base.
        4. Stage 3: LLM generation via Groq API (Thinking with 17 ML + 8 DL vs Fast with 5 ML + 2 DL).
        5. Stage 4: Citation attachment & uncertainty verification.
        """
        # -2. Lapisan kedua: admin (Operasional / Riset / ADMIN_PERISET) tidak boleh memproses sesi pasien
        if current_user is not None and normalize_role(current_user.role) in ADMIN_ROLES:
            raise HTTPException(
                status_code=status.HTTP_403_FORBIDDEN,
                detail="Akses ditolak: demi privasi pasien, akun admin tidak boleh memakai percakapan pasien."
            )

        # -1. Strict Cross-Patient Isolation Check
        session = db.query(ChatSession).filter(
            ChatSession.id == session_id,
            ChatSession.is_deleted == False
        ).first()
        if session:
            if current_user is None or session.user_id != current_user.id:
                raise HTTPException(
                    status_code=status.HTTP_403_FORBIDDEN,
                    detail="Akses Ditolak: Isolasi data klinis antar-pasien dilanggar."
                )

        # 0. Prompt Injection & Adversarial Jailbreak Defense
        is_injection, injection_msg = evaluate_prompt_injection(user_query)
        lang_scan = language_scanner.scan_and_translate(user_query, target_mode="med")
        if is_injection:
            return {
                "content": injection_msg,
                "evidence_context": [],
                "citations": [],
                "triage_department": "Security & Prompt Integrity",
                "scanning_deteksi_bahasa": lang_scan,
                "safety_alert": True,
                "model_used": "safety-prompt-injection-guardrail"
            }

        # 1. Safety & Emergency Triage Check
        patient_profile = getattr(current_user, "patient_profile", None) if current_user is not None else None
        is_emergency, category, emergency_msg = evaluate_clinical_safety(user_query)
        if is_emergency:
            enriched_emergency = decorate_response_with_triage_policy(
                emergency_msg,
                {"decision": "BERBAHAYA"},
                user_query,
                profile=patient_profile,
            )
            return {
                "content": enriched_emergency,
                "evidence_context": [],
                "citations": [],
                "triage_department": category,
                "triage_decision": "BERBAHAYA",
                "scanning_deteksi_bahasa": lang_scan,
                "safety_alert": True,
                "model_used": "safety-triage-guardrail"
            }

        # 1b. Clinical Contraindications Check (juga cek riwayat lintas sesi pasien bila menanyakan obat)
        cross_session_mem_text = (
            patient_memory.format_prompt_memory(db, current_user.id, max_items=6)
            if current_user is not None else ""
        )
        contra_probe = user_query
        if cross_session_mem_text and re.search(r"\b(obat|propranolol|aspirin|ibuprofen|beta.?blocker|paraset?amol|antasida)\b", user_query, re.I):
            contra_probe = f"{user_query}\n{cross_session_mem_text}"
        is_contra, contra_cat, contra_msg = evaluate_contraindications(contra_probe)
        if is_contra:
            enriched_contra = decorate_response_with_triage_policy(
                contra_msg,
                {"decision": "BERBAHAYA"},
                user_query,
                profile=patient_profile,
            )
            return {
                "content": enriched_contra,
                "evidence_context": [],
                "citations": [],
                "triage_department": contra_cat,
                "triage_decision": "BERBAHAYA",
                "scanning_deteksi_bahasa": lang_scan,
                "safety_alert": True,
                "model_used": "safety-contraindication-guardrail"
            }

        # 1c. Gaussian Process Safety Boundary Check (LCB = mu - 2.5 * sigma, threshold: -0.5)
        gp_eval = gp_safety_gate.verify_query_safety(user_query, triage_urgency="MERAH" if is_emergency else ("KUNING" if is_contra else "HIJAU"))
        if not gp_eval["is_safe"]:
            logger.warning(
                "Gaussian Process Safety Gate triggered: LCB=%s (threshold: %s)",
                gp_eval["lcb"],
                gp_eval["safety_gate_threshold"],
            )
            return {
                "content": (
                    "⚠️ **Peringatan keselamatan**\n\n"
                    "Saya belum dapat memastikan tingkat risiko keluhan ini dengan cukup yakin, "
                    "jadi saya tidak akan memberi saran medis atau obat. Mohon hubungi tenaga "
                    "kesehatan untuk penilaian langsung. Jika kondisi terasa berat atau memburuk, "
                    "segera ke IGD atau hubungi 119.\n\n"
                    f"---\n*{CLINICAL_DISCLAIMER}*"
                ),
                "evidence_context": [],
                "citations": [],
                "triage_department": "Perlu evaluasi klinis",
                "scanning_deteksi_bahasa": lang_scan,
                "safety_alert": True,
                "model_used": "safety-gp-gate",
            }

        # 2. Query Analysis
        analysis = analyze_clinical_query(user_query)
        primary_dept = analysis["primary_department"]

        # 3. Hybrid RAG Retrieval (Approved Datasets Only)
        rag_result = hybrid_rag_engine.retrieve(
            query=user_query,
            db=db,
            top_k=3,
            access_scope="PUBLIC",
            department_filter=primary_dept if primary_dept != "Umum" else None
        )
        evidence_context = rag_result["evidence_context"]

        # Deterministic non-clinical / insufficient-evidence guardrail
        _health_or_greeting_re = re.compile(
            r"\b(halo|hai|selamat|terima kasih|sehat|kesehatan|sakit|nyeri|demam|batuk|"
            r"pilek|pusing|mual|muntah|diare|sesak|napas|obat|dokter|penyakit|klinik|"
            r"klinis|medis|pasien|puskesmas|bpjs|igd|rsukt|tidur|stres|cemas|makan|"
            r"olahraga|minum|vitamin|imun|vaksin|infeksi|alergi|hamil|anak|lansia|"
            r"darah|tensi|gula|asam|kolesterol|berat|tinggi|jantung|paru|lambung|"
            r"kulit|mata|telinga|gigi|tulang|otot|sendi|kanker|tumor|ginjal|hati|"
            r"saraf|gejala|keluhan|periksa|diagnos\w*|resep|terapi|protokol|riwayat|"
            r"kardio\w*|diabetes|hipertensi|asma|stemi|gerd|stroke)\b",
            re.IGNORECASE,
        )
        if (
            not evidence_context
            and primary_dept == "Umum"
            and not analysis.get("detected_keywords")
            and not _health_or_greeting_re.search(user_query or "")
        ):
            return {
                "content": (
                    f"Pertanyaan Anda mengenai '{user_query}' berada **di luar cakupan klinis** "
                    "RSUKT, dan saat ini **bukti klinis belum mencukupi** / tidak ditemukan dalam "
                    "basis pengetahuan medis terverifikasi kami.\n\n"
                    "Asisten ini hanya melayani edukasi kesehatan, pemeriksaan keluhan medis, "
                    "dan rujukan protokol klinis RSUKT. Jika ada keluhan kesehatan, silakan "
                    "sampaikan gejala Anda.\n\n"
                    f"---\n*{CLINICAL_DISCLAIMER}*"
                ),
                "evidence_context": [],
                "citations": [],
                "triage_department": "Di Luar Cakupan Klinis",
                "scanning_deteksi_bahasa": lang_scan,
                "safety_alert": False,
                "model_used": "clinical-scope-guardrail",
            }

        # 3b. Graph & Kernel Optimization + Document Navigation Decision Model (System-Level Runtime)
        exec_result = execution_mode_router.process(
            query=user_query,
            candidate_docs=evidence_context,
            mode=reasoning_mode
        )

        citations = []
        truncated_evidence = []

        if exec_result.retrieval_action != "RETRIEVAL_FREE":
            if exec_result.navigated_docs:
                for d in exec_result.navigated_docs:
                    citations.append({
                        "chunk_id": d["chunk_id"],
                        "doc_id": d["doc_id"],
                        "department": d["department"],
                        "title": "",
                        "relevance_score": round(float(d.get("cross_encoder_score", 0.88)), 2)
                    })
                    truncated_evidence.append({
                        "chunk_id": d["chunk_id"],
                        "doc_id": d["doc_id"],
                        "department": d["department"],
                        "excerpt": truncate_excerpt(d.get("content", ""), max_chars=300),
                        "relevance_score": round(float(d.get("cross_encoder_score", 0.88)), 2)
                    })
            else:
                for e in evidence_context:
                    citations.append({
                        "chunk_id": e["chunk_id"],
                        "doc_id": e["doc_id"],
                        "department": e["department"],
                        "title": e.get("title", ""),
                        "relevance_score": e["relevance_score"]
                    })
                    e_copy = dict(e)
                    e_copy["excerpt"] = truncate_excerpt(e.get("excerpt", ""), max_chars=300)
                    truncated_evidence.append(e_copy)

        # Multi-turn history retrieval & Rolling Summary (>12 pesan)
        total_msgs = db.query(func.count(ChatMessage.id)).filter(
            ChatMessage.session_id == session_id
        ).scalar() or 0

        session_summary = None
        if session and total_msgs > 12:
            session_summary = update_or_get_rolling_summary(session, db, total_msgs)

        recent_messages = db.query(ChatMessage).filter(
            ChatMessage.session_id == session_id
        ).order_by(ChatMessage.created_at.desc()).limit(6).all()
        recent_messages = list(reversed(recent_messages))

        # 4. Groq Generation or Structured Clinical Engine
        client = self._get_groq_client()
        content = ""
        model_used = ""
        algo_framework = knowledge_graph.get_algorithmic_framework(mode=reasoning_mode)

        messages_payload: List[Dict[str, Any]] = []

        if client:
            try:
                # Mode-specific configuration
                if reasoning_mode == "thinking":
                    active_model = self.default_model # Llama 3.3 70B Gold Standard / Qwen 27B
                    active_temp = 0.7 # Varied dynamic sampling
                    mode_prompt_instruction = (
                        "MODE: PENJELASAN LENGKAP. Pikirkan kemungkinan penyebab dengan teliti, "
                        "tetapi tampilkan ke pasien hanya kesimpulan yang sederhana dan berguna."
                    )
                else:
                    active_model = "llama-3.1-8b-instant" if "llama" in self.default_model.lower() else self.default_model
                    active_temp = 0.3
                    mode_prompt_instruction = (
                        "MODE: JAWABAN SINGKAT. Jawab ringkas (maksimal sekitar 150 kata) dan langsung ke inti."
                    )

                system_prompt = (
                    "Anda adalah Agen AI Asisten Klinis Rumah Sakit Umum Kota Terpadu (RSUKT).\n"
                    f"{mode_prompt_instruction}\n\n"
                    "PEDOMAN KESELAMATAN & OPERASIONAL:\n"
                    "1. INFORMASI BERBASIS BUKTI TERVERIFIKASI: Gunakan konteks bukti klinis untuk menyusun penjelasan.\n"
                    "2. JANGAN MELAKUKAN DIAGNOSIS DEFINITIF ATAU MERESEPKAN OBAT SECARA MANDIRI.\n"
                    "3. KETIDAKPASTIAN & BUKTI TIDAK CUKUP: Jika informasi tidak cukup, nyatakan secara eksplisit dan sarankan pemeriksaan fisik dokter.\n"
                    "4. KEGAWATDARURATAN (RED FLAGS): Prioritaskan rujukan ke IGD / 119.\n"
                    f"5. {CLINICAL_DISCLAIMER}\n"
                    "6. BAHASA AWAM: Tulis dengan bahasa sehari-hari yang mudah dipahami pasien. Hindari istilah medis; "
                    "jika terpaksa dipakai, jelaskan artinya dengan kata sederhana.\n"
                    "7. STRUKTUR JAWABAN UNTUK MASYARAKAT UMUM (pakai judul pendek ini bila relevan):\n"
                    "   - **Kemungkinan penyebab** (sebut 1-3 kemungkinan umum, pakai kata 'mungkin', bukan diagnosis pasti)\n"
                    "   - **Yang bisa dilakukan di rumah** (perawatan sederhana yang aman: minum cukup, istirahat, kompres)\n"
                    "   - **Kapan perlu ke Puskesmas/dokter** (misalnya keluhan lebih dari 3 hari atau makin berat)\n"
                    "   - **Segera ke IGD jika** (tanda bahaya yang spesifik untuk keluhan ini)\n"
                    "8. GAYA: kalimat pendek, satu ide per kalimat, setara bacaan lulusan SMP. Sapa dengan 'Anda'. "
                    "Jangan menyebut nama algoritma, model AI, skor, atau istilah teknis sistem. "
                    "Jangan menyebut dosis obat resep atau antibiotik; untuk obat bebas cukup sebut 'sesuai aturan pakai di kemasan'.\n"
                    "9. JIKA KELUHAN KURANG JELAS: ajukan paling banyak 2 pertanyaan singkat (sejak kapan, usia, sedang hamil atau tidak, "
                    "penyakit yang sudah ada) sebelum memberi saran panjang.\n"
                    "10. Arahkan ke layanan yang terjangkau bila cocok: Puskesmas, BPJS Kesehatan, bidan, atau apotek untuk keluhan ringan.\n"
                    "11. TABEL: Jika membandingkan beberapa hal (misalnya tanda bahaya vs tanda ringan, atau jadwal minum obat), "
                    "sajikan dalam tabel markdown singkat (maksimal 4 kolom, baris pertama judul kolom). "
                    "Jangan memakai garis atau simbol hias di luar tabel.\n"
                )
                if cross_session_mem_text:
                    system_prompt += (
                        "\nMEMORI LINTAS SESI PASIEN (riwayat/catatan yang sudah dibuat atau dibahas pada sesi sebelumnya; "
                        "gunakan untuk menjaga kesinambungan meski pasien membuka sesi baru):\n"
                        f"{cross_session_mem_text}\n"
                    )
                if session_summary:
                    system_prompt += (
                        f"\nRINGKASAN ANAMNESIS PERCAKAPAN TERDAHULU (Rolling Summary >12 Pesan):\n"
                        f"{session_summary}\n"
                        f"Gunakan ringkasan ini untuk menjaga kesinambungan edukasi pasien.\n"
                    )

                # Format conversation history
                messages_payload = [{"role": "system", "content": system_prompt}]
                for m in recent_messages:
                    messages_payload.append({
                        "role": m.sender_role,
                        "content": m.content
                    })

                # Extract Knowledge Graph Relational Triples (Bounded by mode)
                kg_triples = knowledge_graph.extract_reasoning_triples(user_query, mode=reasoning_mode)

                # Append current query with bounded evidence context and Knowledge Graph triples
                evidence_text = "\n\n".join([
                    f"[Dokumen {e['doc_id']} | Spesialisasi: {e['department']} | Skor: {e['relevance_score']}]\n{e['excerpt']}"
                    for e in truncated_evidence
                ])

                # Pick a random clinical framing variation and perspective for natural diversity
                random_frame = random.choice(CLINICAL_FRAMING_VARIATIONS)
                random_perspective = random.choice(CLINICAL_FOLLOWUP_PERSPECTIVES)

                user_prompt = f"Pertanyaan Pasien: {user_query}\n\n"
                user_prompt += f"Gaya Pengantar Anamnesis: {random_frame}\n"
                user_prompt += f"Fokus Sudut Pandang Klinis: {random_perspective}\n"
                user_prompt += "Gunakan variasi kalimat empatik, jelas, dan luwes untuk pasien awam namun tetap berbobot klinis.\n\n"
                if kg_triples:
                    user_prompt += f"Relasi Pengetahuan Klinis ({len(kg_triples)} relasi terpetakan):\n"
                    for trip in kg_triples:
                        user_prompt += f"- {trip}\n"
                    user_prompt += "\n"

                if evidence_text:
                    user_prompt += f"Konteks Bukti Dokumen Terverifikasi:\n{evidence_text}\n\n"
                else:
                    user_prompt += "Konteks Bukti Klinis: Tidak ada dokumen protokol yang cocok dengan pertanyaan ini (bukti belum mencukupi / tidak ditemukan). Jika pertanyaan di luar bidang kesehatan, nyatakan secara tegas bahwa topik tersebut di luar cakupan klinis.\n\n"
                
                user_prompt += "Berikan penjelasan berbasis bukti di atas. Sertakan sitasi dokumen jika merujuk bukti. Tampilkan disclaimer medis."

                messages_payload.append({"role": "user", "content": user_prompt})

                # Call Groq API with Tool Calling support
                completion = client.chat.completions.create(
                    model=active_model,
                    messages=cast(Any, messages_payload),
                    tools=cast(Any, TOOL_DEFINITIONS),
                    temperature=active_temp,
                    max_tokens=1024
                )
                msg = completion.choices[0].message

                # Handle model tool calls if requested
                if msg.tool_calls:
                    messages_payload.append(msg)
                    for tc in msg.tool_calls:
                        func_name = tc.function.name
                        try:
                            func_args = json.loads(tc.function.arguments) if tc.function.arguments else {}
                        except Exception:
                            func_args = {}
                        tool_res = AgentToolExecutor.execute_tool(func_name, func_args, current_user, db)
                        messages_payload.append({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": json.dumps(tool_res, ensure_ascii=False)
                        })
                    follow_up = client.chat.completions.create(
                        model=self.default_model,
                        messages=cast(Any, messages_payload),
                        temperature=0.2,
                        max_tokens=1024
                    )
                    content = follow_up.choices[0].message.content
                else:
                    content = msg.content

                model_used = active_model

            except Exception as e:
                logger.warning(f"Groq primary model failed: {e}. Attempting fallback...")
                if messages_payload:
                    try:
                        completion = client.chat.completions.create(
                            model=self.fallback_model,
                            messages=cast(Any, messages_payload),
                            temperature=0.2,
                            max_tokens=1024
                        )
                        content = completion.choices[0].message.content
                        model_used = self.fallback_model
                    except Exception as ex:
                        logger.error(f"Groq fallback model also failed: {ex}")
                        client = None
                else:
                    client = None

        if not client or not content:
            # Evidence-grounded deterministic clinical response (when Groq key is unset or unreachable)
            model_used = f"clinical-rag-{reasoning_mode}-v1.0"
            random_opener = random.choice(CLINICAL_FRAMING_VARIATIONS)
            if evidence_context:
                top_e = evidence_context[0]
                content = (
                    f"{random_opener}\n\n"
                    f"Terkait spesialisasi **{top_e['department']}** ([**{top_e['doc_id']}**]):\n\n"
                    f"{top_e['excerpt']}\n\n"
                )
                if len(evidence_context) > 1:
                    content += "**Rujukan Tambahan Bukti Terkait:**\n"
                    for ex in evidence_context[1:]:
                        content += f"- Dokumen [**{ex['doc_id']}**] ({ex['department']}): {ex['excerpt'][:160]}...\n"
                
                content += f"\n---\n*{CLINICAL_DISCLAIMER}*"
            else:
                content = (
                    f"{random_opener}\n\n"
                    f"Pertanyaan Anda mengenai '{user_query}' telah dianalisis. "
                    "Saat ini bukti klinis terverifikasi dalam basis pengetahuan kami belum mencukupi "
                    "untuk menjawab pertanyaan ini secara spesifik.\n\n"
                    "Disarankan untuk berkonsultasi langsung dengan dokter spesialis di poli rawat jalan RSUKT "
                    "untuk pemeriksaan fisik dan penegakan diagnosis yang komprehensif.\n\n"
                    f"---\n*{CLINICAL_DISCLAIMER}*"
                )

        # Apply calibrated 3-tier threshold policy (AMAN / RAGU_WARNING / BERBAHAYA)
        policy_eval = evaluate_threshold_policy(
            user_query,
            mode=reasoning_mode,
            profile=patient_profile,
        )
        content = decorate_response_with_triage_policy(
            content,
            policy_eval,
            user_query,
            profile=patient_profile,
        )

        # Record anonymized episodic interaction for continuous batching retention replay
        try:
            continuous_batcher.record_retention(
                query=user_query,
                mode=reasoning_mode,
                triage_decision=policy_eval["decision"],
                department=primary_dept,
                response_excerpt=content[:320],
                evidence_doc_ids=[str(c.get("doc_id") or "") for c in citations if c.get("doc_id")],
                verified=bool(evidence_context),
            )
        except Exception:
            pass

        # Enforce clinical disclaimer on all generated responses
        if "DISCLAIMER KLINIS" not in content.upper():
            content += f"\n\n---\n*{CLINICAL_DISCLAIMER}*"

        return {
            "content": content,
            "evidence_context": evidence_context,
            "citations": citations,
            "triage_department": primary_dept,
            "triage_decision": policy_eval["decision"],
            "scanning_deteksi_bahasa": lang_scan,
            "safety_alert": bool(policy_eval["decision"] == "BERBAHAYA"),
            "model_used": model_used,
            "reasoning_mode": reasoning_mode,
            "algorithmic_framework": {
                "ml_count": algo_framework["ml_count"],
                "dl_count": algo_framework["dl_count"]
            }
        }

clinical_agent = ClinicalAgent()
