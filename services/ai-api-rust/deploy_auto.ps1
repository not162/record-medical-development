param(
    [string]$RemoteUrl = "https://github.com/not162/record-medical-development.git",
    [string]$Branch = "feat/rust-agent",
    [string]$CommitMessage = "feat(rust-agent): fullstack Rust Axum + AI agent + dataset text trainer",
    [switch]$DeployVercel
)

$ErrorActionPreference = "Stop"

Write-Host "[1/4] Menjalankan unit & integration test Rust..." -ForegroundColor Cyan
.\run_dev.ps1 test
if ($LASTEXITCODE -ne 0) { throw "Cargo test gagal!" }

Write-Host "[2/4] Melatih Clinical Brain dari dataset teks & API AI..." -ForegroundColor Cyan
.\run_dev.ps1 train
if ($LASTEXITCODE -ne 0) { throw "Training gagal!" }

Write-Host "[3/4] Menyiapkan commit dengan author not162 (kompatibel Vercel Hobby)..." -ForegroundColor Cyan
if (-not (Test-Path ".git")) {
    git init
    git remote add origin $RemoteUrl
}
git checkout -B $Branch
git add -A
git -c user.name=not162 -c user.email=284813665+not162@users.noreply.github.com commit -m $CommitMessage

Write-Host "[4/4] Push ke GitHub ($RemoteUrl -> $Branch)..." -ForegroundColor Cyan
git push -u origin $Branch

if ($DeployVercel) {
    Write-Host "[Vercel] Memicu deployment production..." -ForegroundColor Cyan
    vercel --prod
}
