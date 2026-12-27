# LAZER Search Engine

**LAZER Search Engine — blazing-fast, local Rust agent search and precision-slicing engine.**

LAZER is a local search service built for agent workflows that need fast discovery and compact, query-relevant evidence instead of full-page dumps. It combines multi-source retrieval, role-aware ranking, and structured content slicing behind a simple HTTP API.

## Highlights

- **Fast local engine**: Async Rust service (`tokio` + `axum` + `reqwest`) with in-memory caching for low-latency repeated lookups.
- **Agent-ready slicing**: Returns query-focused outlines and compact content slices so agents can inspect and open only the evidence they need.
- **Multi-source retrieval**: Blends web search, authoritative domain sources, and site-specific search adapters.
- **Role-aware ranking**: Uses query/role expansion, URL/title/content scoring, graph-based reranking, and optional local cross-encoder reranking.
- **Safety and extraction built in**: Handles prompt-injection filtering, freshness/outdated signals, duplicate/spam suppression, login-aware fetch flows, and table/PDF extraction.

## Core capabilities

### Search and ranking (`/find`)
- Accepts a query with optional `role`, `freshness`, `source`, and `account` context.
- Supports benchmark-style site search via `source.search_url` (JSON/HTML search endpoints, candidate parsing, and prefetch verification).
- Uses a local Python meta-search worker (`scripts/search_worker.py`) for DDG/Bing/Yahoo discovery (`ddgs` + `primp`).
- Includes native authoritative connectors/sources such as SEC EDGAR, Wikipedia/MediaWiki, RFC Editor, Python PEP index, IANA registries, Cornell LII / CourtListener / FindLaw, and Nobel/official documentation.
- Applies role-aware scoring, PBR-style graph reranking (`src/pbr.rs`), source-diversity gating, and unreliable-source penalties.
- Supports optional local cross-encoder reranking through `scripts/ml_worker.py` (enabled by default; disable with `LAZER_RERANK=0`).
- Supports optional SearCrawl fallback when `SEARCRAWL_URL` is configured.

### Inspection and slicing (`/inspect`, `/open`)
- Generates query-aware outlines with token estimates and slice metadata.
- Serves focused prose/table slices from cached parsed documents (compact evidence first, full source retained internally).
- Builds evidence-focused slices with numeric/date/entity checks and optional local NLI verification.
- Builds multi-hop fact slices for entity-relationship queries, with Wikidata enrichment.
- Includes domain-specific extraction paths (e.g., SEC filing/balance-sheet helpers, RFC/PEP/registry/legal/policy-aware slicing).

### Safety, reliability, and operations
- Scans and strips hidden prompt-injection content (with optional local ML classifier).
- Detects login walls and supports host-scoped authenticated fetches via `account` fields (credentials are not logged).
- Extracts dates/freshness signals and flags outdated/superseded content.
- Enforces strict response-size caps below API limits (`/find` and `/inspect` < 64 KiB, `/open` < 256 KiB).
- Emits optional JSONL telemetry with latency and exact byte/char counts (`LAZER_TELEMETRY_LOG`).

## API

LAZER serves an HTTP API (contract: `agent-search/1`).

- `GET /health`  
  Returns service status and contract version.

- `POST /find`  
  Request: `contract`, `query`, optional `role`, `freshness`, `source`, `account`  
  Response: ranked `results[]` with `url`, `title`, `date`, `trust`, `why`

- `POST /inspect`  
  Request: `contract`, `url`, optional `query`, optional `account`  
  Response: `outline[]` (`slice_id`, `kind`, `title`, `tokens`) and `warnings[]`

- `POST /open`  
  Request: `contract`, `url`, `slice_id`, optional `account`  
  Response: `slice_id`, `kind`, `content`, `date`, `warnings[]`

Errors use the contract shape:

```json
{"error":{"code":"unsupported|blocked|not_found|internal","message":"..."}}
```

## Quickstart

### Prerequisites

- Rust toolchain (stable)
- Python 3 (for worker scripts)
- Bash + Node.js 22+ (only needed for `run-benchmark.sh` smoke/check flow)

### 1. Build

```bash
cargo build --release
```

On Windows, the binary is `./target/release/lazer-search.exe`.

### 2. Run

```bash
./target/release/lazer-search --host 127.0.0.1 --port 8787
```

If `python` is not on your PATH, set `LAZER_PYTHON` to your Python executable.

### 3. Smoke check (optional)

```bash
ENGINE_CMD="./target/release/lazer-search --port 8787" \
PORT=8787 \
QUERY="Cloudflare Workers paid plan" \
MODE=check \
bash run-benchmark.sh
```

A successful run prints: `Engine smoke check passed.`

## Configuration

### Runtime and diagnostics

- `LAZER_LOG_CALLS=1` — log per-request summaries for `/find`, `/inspect`, and `/open`
- `LAZER_TELEMETRY_LOG=path/to/telemetry.jsonl` — append JSONL diagnostics (exact bytes/chars, latency, heuristic token estimates)
- `LAZER_PYTHON=python` — Python executable used for worker scripts

### Search integrations

- `SEARCRAWL_URL=http://127.0.0.1:...` — enable optional SearCrawl fallback (used when normal results are sparse)
- `SEARCRAWL_ENGINES=...` — override the SearCrawl engine list

### Local ML worker (optional)

The ML worker (`scripts/ml_worker.py`) is lazy-loaded. Heavy features are off by default unless explicitly enabled (reranking is enabled by default).

- `LAZER_ML=1` — enable ML-backed features that follow the master default
- `LAZER_RERANK=1|0` — cross-encoder reranking (default: `1`)
- `LAZER_NLI=1|0` — NLI-based claim verification
- `LAZER_EMBED=1|0` — embedding-based rerank support
- `LAZER_INJECTION_ML=1|0` — ML injection classifier
- `LAZER_DOCLING=1|0` — Docling PDF extraction path
- `LAZER_PLAYWRIGHT=1|0` — Playwright fetch path
- `LAZER_NLI_MODEL`, `LAZER_EMBED_MODEL`, `LAZER_RERANK_MODEL`, `LAZER_INJ_MODEL` — model overrides

## Repository layout

```text
src/
  main.rs            # HTTP server, routing, response caps, telemetry hooks
  contract.rs        # agent-search/1 request/response types and limits
  search/            # find pipeline (official sources, worker, ranking, site search)
  parser/            # HTML/table/PDF parsing, injection filtering, date extraction
  fetcher.rs         # Fetching, caching, and auth-aware retrieval
  focus.rs           # Query profiling and focused prose/table slicing
  evidence.rs        # Verbatim evidence-span selection and verification
  multihop.rs        # Multi-hop fact graph and slice synthesis
  wikidata.rs        # Wikidata entity/claim enrichment
  pbr.rs             # PBR-style role-aware graph reranking
  ml_bridge.rs       # Rust <-> Python ML worker bridge
  telemetry.rs       # JSONL diagnostics
scripts/
  search_worker.py   # DDG/Bing/Yahoo search + primp fetch + PDF extraction helper
  ml_worker.py       # Optional local ML worker
  test_all_blockers.py
  test_token_efficiency.py
  replay_benchmark.py
  eval_55_runner.py
run-benchmark.sh     # Contract smoke/check runner
```

## Development scripts

- `scripts/test_all_blockers.py` — local regression checks against a running engine
- `scripts/test_token_efficiency.py` — token/size-focused checks
- `scripts/replay_benchmark.py` — replay/regression harness
- `scripts/eval_55_runner.py` — local evaluation harness

## Notes

- Telemetry token counts are heuristic estimates; byte and character counts are exact.
- Some local folders (such as `runs/` or scratch outputs) may contain experiment artifacts and are not part of the runtime API.

## License

Released under the [MIT License](LICENSE).
