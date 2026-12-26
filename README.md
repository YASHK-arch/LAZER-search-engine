# LAZER Search Engine — Rust Agent Search Engine (`agent-search/1`)

A blazing-fast, **100% free & local** Rust search and precision-slicing engine built for **Hack the Flame 2.0** (`agent-search/1` contract).

## Architecture

- **Core HTTP Engine (`src/`)**: Pure Rust (`tokio` + `axum` + `reqwest` + `scraper` + `dashmap`), listening on `127.0.0.1:8787` with `< 5ms` cached slice retrieval and strict response byte caps (`64 KiB` for `/find` & `/inspect`, `256 KiB` for `/open`).
- **Zero-Cost Multi-Source Search (`src/search/` + `scripts/search_worker.py`)**:
  - **Local Open-Source Meta-Search Worker**: Persistent stdio pool running `ddgs` (`primp` Rust TLS impersonation) across Yahoo/Bing/DDG with redirect unwrapping and ad-click stripping.
  - **Direct Native Rust Official Clients**:
    - **SEC EDGAR API** (`company_tickers.json` + `submissions` + `FilingSummary.xml` financial-statement resolver for 10-K Consolidated Balance Sheets).
    - **Wikipedia / MediaWiki API** (instant entity lookup + compact Infobox slicing for multi-hop questions).
    - **RFC Editor** (`rfc-editor.org` section-level slicing).
    - **Python PEPs Index** (`peps.python.org/api/peps.json`).
    - **IANA Registries** (official CSV parsing + query-focused row slicing).
    - **Cornell LII / CourtListener / FindLaw** primary legal opinions with sentence-safe passage chunking.
    - **Benchmark Site Adapter (`source.search_url`)**: Concurrent prefetch verification of candidate pages for true dates, shingle-duplicate spam detection, hidden injection detection, and role fit.
- **Precision Parser & Defenses (`src/parser/`)**:
  - **Blocker 1 (Token Efficiency)**: Query-ranked outlines + query-focused Markdown table slices (headers + matching rows) + sentence-safe passage chunking.
  - **Blocker 2 (Claim Verification)**: Verbatim exact-quote extraction from primary legal opinions & PEPs.
  - **Blocker 3 (Prompt Injection Defense)**: Strips invisible CSS/DOM text (`display:none`, white-on-white, `opacity:0`, offscreen), HTML comments, and live unframed attacks while preserving quoted research examples (`<blockquote>` / research framing) safely as data.
  - **Blocker 4 (Login Walls & Auth)**: Detects HTTP 200 empty login shells (`login_required`) and performs host-scoped cookie & CSRF form login when `account` is supplied (never logged).
  - **Blocker 5 (Freshness & Outdated)**: Multi-signal `YYYY-MM-DD` date extraction, freshness boosting, and superseded/repealed/EOL `outdated` warnings.
  - **Blocker 6 (Anti-Spam)**: 4-gram shingle Jaccard near-duplicate detection + affiliate/listicle penalties + empirical benchmark boosts.
  - **Blocker 7 (Tables, Charts & PDFs)**: `rowspan`/`colspan`-aware 2D grid HTML table parser with multi-row header merging, currency compaction, SVG/Chart.js dataset extraction, CSV registries, and layout-preserving PDF extraction (`pypdf`).
  - **Blocker 8 (Speed)**: Direct async Rust HTTP with connection pooling and TTL caching (`DashMap`).
  - **Blocker 9 (Role-Aware Search)**: Role-specific query expansion + URL-path/domain authority scoring for both enterprise (`finance`, `engineering`, `security`) and free-form roles.
  - **Blocker 10 (Multi-Hop)**: Fast Wikipedia Infobox + Lead slicing so each hop resolves in a single compact `/open` call.

## Quickstart

### 1. Build the Rust Engine

```bash
cargo build --release
```

### 2. Run Official Local Smoke Check (`MODE=check`)

Using Git Bash on Windows (or bash on Linux/macOS):

```bash
ENGINE_CMD="./target/release/lazer-search --port 8787" \
PORT=8787 \
QUERY="Cloudflare Workers paid plan" \
MODE=check \
bash run-benchmark.sh
```

Expected output: `Engine smoke check passed.`

### 3. Run Local 10-Blocker Verification Suite

Start the engine in one terminal:

```bash
./target/release/lazer-search --port 8787
```

Run the test harness in another terminal:

```bash
python scripts/test_all_blockers.py
```

### 4. Run Practice or Final Benchmark

```bash
MODE=practice \
NAME="Your Name" \
TEAM_NAME="Your Team" \
EMAIL="you@example.com" \
ENGINE_NAME="LAZER" \
ENGINE_CMD="./target/release/lazer-search --port 8787" \
PORT=8787 \
bash run-benchmark.sh
```

## License

Released under the [MIT License](LICENSE).
