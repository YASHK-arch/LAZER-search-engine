# Workflow 1: LAZER Token Optimization

## Objective
Reduce serialized response bytes and agent-facing token usage across `/find`, `/inspect`, and `/open` while preserving `agent-search/1` compatibility, factual completeness, evidence verification, and multi-hop coverage.

## Preconditions
- Clean or intentionally reviewed Git working tree in the LAZER repository.
- Rust toolchain (`cargo`, `rustc`) and Python 3.x installed.
- Baseline metrics recorded (exact `serialized_bytes`, `serialized_chars`, and heuristic `estimated_response_tokens`).
- No active benchmark server bound to port `8787`.

## Required Tools
- Shell (`powershell` / `bash`), `git`, `cargo`, `python`.
- Repository modules: `src/telemetry.rs`, `src/tokens.rs`, `src/focus.rs`, `src/cache.rs`, `src/parser/mod.rs`, `src/evidence.rs`, `src/search/ranker.rs`.
- Regression harness: `scripts/test_token_efficiency.py` and `scripts/test_all_blockers.py`.

## Ordered Implementation Steps
1. Verify `git rev-parse HEAD` and `git status --short`; do not discard uncommitted work.
2. Audit endpoint telemetry across `/find`, `/inspect`, and `/open` so all three record exact `serialized_bytes`, `serialized_chars`, heuristic token estimates (explicitly labeled non-BPE), `cache_hit`, `url_hash`, `query_hash`, and `slice_id`.
3. Inspect ordinary prose extraction (`src/focus.rs`): tune adaptive `prose_target_tokens()` by `QueryShape` (`SingleFact`, `Comparison`, `List`, `Explanation`, `MultiHop`, `FullTable`) while preserving pronouns, backward value references, qualifiers, and oversized single sentences.
4. Keep deterministic query-specific slice IDs (`-qf<hash>`) encoding `url | query | role | content_hash | auth_key`, keeping raw slices cached internally and returning `not_found` for missing `-qf` IDs.
5. Verify adaptive `/inspect` outline caps, section-level diversity, and focused table row caps (`build_focused_markdown_table_slice()`).
6. Compact agent-facing output in `src/evidence.rs` (omitting redundant internal hashes/offsets) while keeping the full 11-field `EvidenceSpan` struct internally and preserving multi-facet coverage.
7. Filter and deduplicate `multihop.rs` + `wikidata.rs` facts via `filter_wikidata_facts()` and `dedup_fact_lines()`.
8. Tune adaptive `/find` limit (`default 4`, expand to `6` for roles, multi-item, close rank 5/6 scores, or distinct trusted official domains).
9. Run validation checks and inspect exact telemetry JSONL summaries before finalizing.

## Validation Checks
- `cargo test` passes with 0 failures and 0 new warnings.
- `cargo build --release` exits 0.
- `python -u scripts/test_token_efficiency.py` passes **14/14** cases.
- `python -u scripts/test_all_blockers.py` passes **14/14** cases against `target/release/lazer-search.exe`.
- Verify response caps remain strictly `<= 64 KiB` (`/find`, `/inspect`) and `<= 256 KiB` (`/open`).

## Expected Results
- Measurable reduction in `/inspect` and `/open` serialized bytes and heuristic tokens on single-metric tables and prose sections (without claiming projected leaderboard medians).
- 100% recovery of expected facts across all 14 regression cases and zero broken live blocker checks.

## Failure Handling
- If a focused slice drops a required fact (e.g., backward reference `"this initial value"` or sibling registry row like `MIBenum`), widen the general context/registry rule — never hardcode task answers.
- If a compound query with `"MUST NOT"` triggers polarity contradiction and drops another facet, ensure facet-coverage runs alongside contradiction preservation.
- Do not spend practice leaderboard quota while diagnosing synthetic/local regressions.

## Resource Constraints
- Local CPU/memory only; zero mandatory external LLM API calls.
- Preserve existing Rust architecture, request/response schemas, and Windows compatibility.
- Keep `LAZER_TELEMETRY_LOG` optional via environment variable (no telemetry fields added to API JSON).
