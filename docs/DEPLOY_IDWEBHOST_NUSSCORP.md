# Panduan Deploy Subdomain `nusscorp.my.id` di IDwebhost

Panduan ini disusun khusus untuk domain **nusscorp.my.id** pada panel **Client Area IDwebhost -> Domain Saya -> Kelola DNS**.

Saat ini pada panel DNS Anda:
- `nusscorp.my.id` -> `A` -> `216.198.79.1` (Vercel)
- `www` -> `A` -> `216.198.79.1` (Vercel)

Karena domain utama tetap aman di `216.198.79.1`, Anda dapat membuat subdomain baru (misalnya `medis.nusscorp.my.id` atau `klinik.nusscorp.my.id`) tanpa mengganggu website utama.

---

## Opsi 1 (Direkomendasikan): Full Stack di VPS IDwebhost (Docker + Caddy HTTPS Otomatis)

Semua komponen (Next.js frontend, FastAPI AI agent + Looped GPT-3 + STDP + Patient Memory + RLHF Retention, Redis, dan HTTPS SSL Let's Encrypt) berjalan dalam satu server VPS IDwebhost dengan latency rendah.

### 1. Tambah Record DNS di IDwebhost
1. Buka **Kelola DNS** domain `nusscorp.my.id` (menu `member.idwebhost.com`).
2. Klik **`+ Add New Record`**:
   - **Nama Host**: `medis` (akan menjadi `medis.nusscorp.my.id`)
   - **Jenis Record**: `A`
   - **Alamat**: `<IP_PUBLIC_VPS_IDWEBHOST_ANDA>`
3. Tunggu propagasi DNS (umumnya 5–30 menit). Cek dari terminal: `nslookup medis.nusscorp.my.id`.

### 2. Buka Port Firewall VPS
Pastikan port `80` (HTTP redirect), `443` (HTTPS TLS + HTTP/3 QUIC UDP), dan `22` (SSH) dibuka di firewall VPS (`ufw allow 80,443/tcp; ufw allow 443/udp`).

### 3. Jalankan Project dengan Docker Compose Produksi
```bash
git clone https://github.com/not162/record-medical-development.git
cd record-medical-development

cp .env.production.example .env.production
nano .env.production
# Isi APP_DOMAIN=medis.nusscorp.my.id dan JWT_SECRET_KEY yang kuat (min 32 karakter)

docker compose -f docker-compose.prod.yml --env-file .env.production up -d --build
```

Caddy otomatis mengurus sertifikat HTTPS untuk `medis.nusscorp.my.id`, melakukan flush SSE streaming seketika (`flush_interval -1`), dan menyimpan database pasien, memori lintas sesi, bobot STDP, serta retention buffer pada volume persisten.

Verifikasi kesehatan layanan:
```bash
curl -fsS https://medis.nusscorp.my.id/health
```

---

## Opsi 2: Frontend di Vercel (`medis.nusscorp.my.id`) + Backend AI di VPS IDwebhost (`api-medis.nusscorp.my.id`)

Gunakan opsi ini jika antarmuka web ingin di-host di Vercel namun backend AI Python (PyTorch CPU + SQLite/Postgres + Redis) dijalankan di VPS IDwebhost:

1. Di **Kelola DNS IDwebhost** klik **`+ Add New Record`**:
   - Subdomain Frontend: Nama Host `medis`, Jenis `CNAME`, Alamat `cname.vercel-dns.com.`
   - Subdomain Backend API: Nama Host `api-medis`, Jenis `A`, Alamat `<IP_PUBLIC_VPS_IDWEBHOST_ANDA>`
2. Di **Vercel Dashboard** -> Project Web -> **Settings -> Domains** -> tambahkan `medis.nusscorp.my.id`.
3. Di Vercel -> **Settings -> Environment Variables**, isi:
   - `BACKEND_API_URL=https://api-medis.nusscorp.my.id`
4. Di VPS IDwebhost, jalankan `docker-compose.prod.yml` dengan `APP_DOMAIN=api-medis.nusscorp.my.id` (Caddy akan otomatis memberikan SSL HTTPS untuk endpoint backend).
