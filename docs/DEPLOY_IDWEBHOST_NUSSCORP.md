# Panduan Deploy Subdomain `medis.nusscorp.my.id` (IDwebhost DNS + Vercel / VPS)

Panduan ini disesuaikan langsung untuk domain **nusscorp.my.id** pada panel **Kelola DNS IDwebhost** dengan record aktif:
- `nusscorp.my.id` → `A` → `216.198.79.1`
- `www` → `A` → `216.198.79.1`
- `medis` (`medis.nusscorp.my.id`) → `A` → `216.198.79.1` (**Vercel**)

---

## Opsi A (Sesuai DNS Anda Saat Ini `216.198.79.1`): Deploy di Vercel + Neon PostgreSQL

Karena `medis.nusscorp.my.id` sudah mengarah ke IP Vercel (`216.198.79.1`), Anda cukup menghubungkan domain tersebut di dashboard Vercel dan memastikan dua proyek (Web + API) terkonfigurasi:

### 1. Push Commit Lokal ke GitHub
Dari PowerShell lokal Anda (di luar sandbox):
```powershell
cd c:\Users\user\record-medical-development
# Opsional bila ingin ikut sertakan upgrade Next.js 16.5.0:
# git merge --no-ff chore/next-security-upgrade
git push origin main
```

### 2. Proyek Web (`apps/web`) di Vercel
1. Buka **Vercel Dashboard** → Proyek Frontend (`Root Directory: apps/web`) → **Settings → Domains** → klik **Add** → masukkan **`medis.nusscorp.my.id`**.
   Vercel otomatis memverifikasi `A` record `216.198.79.1` dan menerbitkan sertifikat SSL HTTPS Let's Encrypt.
2. Buka **Settings → Environment Variables** pada proyek Web, isi:
   - `NEXT_PUBLIC_SITE_URL` = `https://medis.nusscorp.my.id`
   - `BACKEND_API_URL` = `<URL proyek API Vercel Anda>` (mis. `https://ai-api-dusky-eight.vercel.app`)
   - *(Semua panggilan browser ke `/api/v1/*` akan di-proxy same-origin oleh `apps/web/next.config.ts` sehingga cookie/auth dan SSE tetap lancar).*

### 3. Proyek AI API (Root Repo / `services/ai-api`) di Vercel + Neon Database
1. Pastikan Proyek API (`vercel.json` / `api/index.py`) sudah memiliki Environment Variables berikut di **Settings → Environment Variables**:
   - `ENVIRONMENT` = `production`
   - `DATABASE_URL` = `<Connection string Neon PostgreSQL dengan ?sslmode=require>` *(Wajib Postgres agar `PatientMemory` lintas sesi, riwayat chat, dan feedback RLHF tersimpan permanen — SQLite `/tmp` di serverless bersifat sementara).*
   - `JWT_SECRET_KEY` = `<string acak kuat minimal 32 karakter>`
   - `CORS_ORIGINS` = `["https://medis.nusscorp.my.id","https://nusscorp.my.id","https://www.nusscorp.my.id"]`
   - `CORS_ORIGIN_REGEX` = `^https://([a-z0-9-]+\.)?nusscorp\.my\.id$`
   - `GROQ_API_KEY` = `<kunci API Groq>` *(opsional; bila kosong, fallback RAG + STDP + Kebijakan Threshold berjalan offline)*.
2. Trigger **Redeploy** pada kedua proyek di Vercel setelah `git push origin main`.
3. Cek live deployment:
   ```bash
   curl -fsS https://medis.nusscorp.my.id/api/v1/health
   ```

> [!NOTE]
> Serverless Vercel memakai `requirements.txt` ringan tanpa `torch` (< 250 MB bundle): di runtime serverless, `LoopedSafetyRuntime` otomatis memakai jalur fallback klinis cepat dan `STDPReranker` memuat bobot terlatih dari paket `services/ai-api/models/stdp_reranker/stdp_reranker_state.json`. Untuk menjalankan model PyTorch `looped_gpt3_sft.pt` penuh + Redis + Continuous Batching persisten di disk, gunakan Opsi B (VPS).

---

## Opsi B (Alternatif Bila Memakai VPS IDwebhost): Full Stack Docker + Caddy HTTPS

Jika nanti Anda memindahkan `A` record `medis` ke IP VPS IDwebhost:

1. Ubah record `medis` di IDwebhost menjadi `A -> <IP_PUBLIC_VPS_IDWEBHOST>`.
2. Buka port firewall VPS (`sudo ufw allow 80,443/tcp; sudo ufw allow 443/udp`).
3. Jalankan di VPS:
```bash
git clone https://github.com/not162/record-medical-development.git
cd record-medical-development

cp .env.production.example .env.production
nano .env.production
# Isi APP_DOMAIN=medis.nusscorp.my.id dan JWT_SECRET_KEY yang kuat

docker compose -f docker-compose.prod.yml --env-file .env.production up -d --build
```
4. Verifikasi kesehatan layanan:
```bash
curl -fsS https://medis.nusscorp.my.id/health
```
