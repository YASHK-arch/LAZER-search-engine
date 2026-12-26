# Workflow 2: LAZER Benchmark Failure Diagnosis

## Objective
Diagnose failed `agent-search/1` benchmark tasks systematically by isolating the exact failing pipeline stage (`search`, `ranking`, `fetching`, `auth`, `extraction`, `evidence_selection`, `verification`, `multihop`, or `formatting`) before making any code changes.

## Preconditions
- Official benchmark result JSON (e.g., `runN_result.json`) or failing query list available.
- Fresh release binary compiled (`target/release/lazer-search.exe`).
- Port `8787` free.

## Required Tools
- Shell (`powershell`), `python`, `target/release/lazer-search.exe`.
- Environment flags: `LAZER_LOG_CALLS=1`, `LAZER_TELEMETRY_LOG=<path>`.
- Local diagnostic scripts (read-only against live public docs; zero benchmark quota spent).

## Ordered Implementation Steps
1. Group failing tasks by blocker and official failure reason (`missing_fact`, `too_much_text`, `wrong_source`, `wrong_order`, `same_results`).
2. Start `target/release/lazer-search.exe --port 8787` with `LAZER_LOG_CALLS=1` and `LAZER_TELEMETRY_LOG=runs/diag_telemetry.jsonl`.
3. For each failing topic/sub-query, call `POST /find`, `POST /inspect`, and `POST /open` for top-1 through top-4 slices.
4. Record for every call: returned `#1` URL, `outline` slice IDs/tokens, `warnings`, top-1 fact match, top-4 fact match, and exact `serialized_bytes`.
5. Classify each failure strictly:
   - Wrong/missing URL → `search` or `ranking`.
   - HTTP 403/404/empty shell → `fetching` or `auth`.
   - Fact absent from entire parsed doc → `extraction`.
   - Fact in top-4 but not top-1 → `inspect_ranking`.
   - Fact dropped inside `-qf` slice → `focused_slice_selection`.
   - High token count with fact present → `too_much_text`.
6. Stop the server cleanly and write a concise failure matrix before proposing code edits.

## Validation Checks
- Every classified failure cites observed `/find`, `/inspect`, or `/open` evidence (never guesswork).
- Zero benchmark practice quota consumed during diagnosis.
- Diagnostic telemetry file contains no credentials, cookies, or tokens.

## Expected Results
- Prioritized root-cause table separating genuine extraction bugs from ranking/token-budget issues.
- Reproducible failing query + expected fact list ready for regression testing.

## Failure Handling
- If an external origin rate-limits or times out, retry once with backoff and mark the task `network_transient` rather than blaming parser code.
- If a benchmark task uses a private mock site (`source.search_url`), test via a local fixture server reproducing the contract rather than guessing page HTML.

## Resource Constraints
- Keep diagnostic runs bounded (avoid bulk parallel scraping of external hosts).
- Never claim synthetic/local checks are official leaderboard results.
