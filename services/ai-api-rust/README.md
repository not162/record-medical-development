# RSUKT Asisten Kesehatan — Fullstack Rust + AI Agent

Refactor arsitektur penuh dari **Clinic with Agent Healthy** (`web-omega-nine-24.vercel.app`) menjadi sistem **Fullstack Rust murni** (`Axum` + `Askama` + `Redb` + **Native Multi-Agent AI & Dataset Text Trainer**) tanpa ketergantungan search engine eksternal — belajar langsung dari kalimat teks dataset (`SFT`, `KB`, `CSV`) dan API AI (`Groq` / OpenAI-compatible).

## Struktur Workspace Cargo

- `crates/rsukt-core`: Model domain (`User`, `UserRole`, `PatientProfile`, `ChatSession`, `ChatMessage`, `PatientMemoryItem`, `FeedbackRecord`, `AuditLogEntry`), UU PDP PII Purifier (`mask_pii`), Red-Flag & Contraindication Guardrails, Prompt Injection Guard, Gaussian Process Safety Gate (`LCB = mu - 2.5*sigma >= -0.5`), dan kalkulator Wellness deterministik (tanpa LLM).
- `crates/rsukt-rag`: Language Scanner (`LAY_TO_CLINICAL_MAP` -> ICD-10 & `<2med_id>`), Hybrid RAG (`BM25 + 384d cosine + RRF + STDP`), dan Medical Knowledge Graph traversal (`graph_knowledge.jsonl`).
- `crates/rsukt-agent`:
  - `trainer.rs`: **Pure-Rust Text Dataset Trainer + AI API Distillation (`ClinicalBrain`)** yang melatih klasifikasi poli & risiko (Multinomial Naive Bayes + bigram TF) serta bank exemplar SFT dari `datasets/sft_thinking.jsonl`, `sft_fast.jsonl`, `penyakit_umum_awam.jsonl`, `clinical_cases.jsonl`, `df_clinical_combined.csv`, dan `kb_chunks.json` (**tanpa search engine**).
  - `orchestrator.rs`: Multi-stage Clinical AI Agent (`ClinicalAgentOrchestrator`) dengan tool calling (`8` clinical tools), cross-session memory, rolling summary (>12 pesan), 3-tier triage decoration, dan graceful grounded fallback bila offline.
  - `llm_gateway.rs`: Async `reqwest` client (OpenAI/Groq-compatible) dengan `native-tls` (Schannel di Windows, zero C compiler).
- `crates/rsukt-server`: Server HTTP/SSR (`Axum 0.8` + `Askama 0.12` + Tailwind CSS + `Redb` ACID embedded DB), REST API `/api/v1/*`, SSE streaming `/api/v1/chat/messages/stream`, dan RBAC ketat (`USER`, `ADMIN`, `RESEARCHER`).

## Menjalankan di Lokal (Windows / Linux)

```powershell
# 1. Salin konfigurasi lingkungan (opsional isi GROQ_API_KEY)
copy .env.example .env

# 2. Jalankan test seluruh workspace
.\run_dev.ps1 test

# 3. Latih ulang model teks dari dataset & API AI
.\run_dev.ps1 train

# 4. Jalankan web server (http://localhost:8080)
.\run_dev.ps1 run
```

## Auto-Deploy GitHub & Vercel

1. Workflow CI/CD otomatis tersedia di `.github/workflows/ci-deploy.yml` dan skrip helper di `deploy_auto.ps1`.
2. Gunakan author `not162` (`284813665+not162@users.noreply.github.com`) saat commit agar kompatibel dengan scope Vercel Hobby `not162`.
3. Untuk menjalankan binary Axum penuh di cloud (Container/VPS), gunakan `Dockerfile` yang telah mengompilasi release binary dan menjalankan `--train` saat build.
