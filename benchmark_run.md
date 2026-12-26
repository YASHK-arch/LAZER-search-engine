# LAZER Benchmark Run Commands

Quick copy-paste commands for running **LAZER** against the Hack the Flame 2.0 benchmark (`https://bench.hack.produck.dev/board/flame`).

## 1. Practice Run (`MODE=practice`)

### Git Bash (Recommended)

```bash
MODE=practice \
NAME="Yash Kumar" \
TEAM_NAME="malfunction.dotenv" \
EMAIL="yashkumar02006@gmail.com" \
ENGINE_NAME="LAZER" \
ENGINE_CMD="./target/release/lazer-search.exe --port 8787" \
PORT=8787 \
bash run-benchmark.sh
```

### Windows PowerShell

```powershell
$env:MODE = "practice"
$env:NAME = "Yash Kumar"
$env:TEAM_NAME = "malfunction.dotenv"
$env:EMAIL = "yashkumar02006@gmail.com"
$env:ENGINE_NAME = "LAZER"
$env:ENGINE_CMD = "./target/release/lazer-search.exe --port 8787"
$env:PORT = "8787"
& "C:\Program Files\Git\bin\bash.exe" run-benchmark.sh
```

---

## 2. Resume an Interrupted Practice Run

Replace `YOUR_ID.YOUR_KEY` with the private `Resume handle` printed when the run started:

```bash
MODE=practice \
RESUME="YOUR_ID.YOUR_KEY" \
ENGINE_CMD="./target/release/lazer-search.exe --port 8787" \
PORT=8787 \
bash run-benchmark.sh
```

---

## 3. Local Smoke Check (`MODE=check` — Free, Does Not Use Quota)

```bash
MODE=check \
QUERY="Cloudflare Workers paid plan" \
ENGINE_CMD="./target/release/lazer-search.exe --port 8787" \
PORT=8787 \
bash run-benchmark.sh
```

---

## 4. Rebuild & Run Local 10-Blocker Verification Suite

After making any Rust changes:

```powershell
cargo build --release
```

Then run the local 14-test verification suite (free, does not use practice quota):

```powershell
$proc = Start-Process -FilePath ".\target\release\lazer-search.exe" -ArgumentList "--port","8787" -PassThru -NoNewWindow
Start-Sleep -Seconds 2
try { python -u scripts/test_all_blockers.py } finally { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
```

---

## 5. Final Submission (`MODE=final` — 1 Attempt Only)

Run only after you are satisfied with your practice score:

```bash
MODE=final \
NAME="Yash Kumar" \
TEAM_NAME="malfunction.dotenv" \
EMAIL="yashkumar02006@gmail.com" \
ENGINE_NAME="LAZER" \
ENGINE_CMD="./target/release/lazer-search.exe --port 8787" \
PORT=8787 \
bash run-benchmark.sh
```
