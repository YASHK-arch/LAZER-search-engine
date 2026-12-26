# Workflow 7: Rust Build and Regression Testing

## Objective
Validate every LAZER change reproducibly using Rust unit tests, optimized release compilation, the 14-case token-efficiency suite, and the live 14-blocker verification suite before considering any practice leaderboard run.

## Preconditions
- Rust toolchain (`cargo`, `rustc`) and Python 3.x on `PATH`.
- Port `8787` available (no stale `lazer-search.exe` running).
- Local workspace at repository root.

## Required Tools
- PowerShell 5.1+ (use `;` and `$LASTEXITCODE`, never `&&`), `cargo`, `python`.
- Scripts: `scripts/test_token_efficiency.py`, `scripts/test_all_blockers.py`.

## Ordered Implementation Steps
1. Run `git status --short` to review modified files and ensure no secrets or temporary files are staged.
2. Run unit tests: `cargo test` (confirm 0 failures and check for compiler warnings).
3. Build release binary: `cargo build --release`.
4. Run token-efficiency suite (14 required regression cases + exact-byte telemetry): `python -u scripts/test_token_efficiency.py`.
5. Launch `target/release/lazer-search.exe --port 8787` with `LAZER_TELEMETRY_LOG=runs/all_blockers_telemetry.jsonl`, wait for `/health` 200 OK, and run `python -u scripts/test_all_blockers.py`.
6. Stop the server cleanly in a `finally` block so port `8787` is released.
7. Summarize exact `serialized_bytes`, heuristic `estimated_response_tokens` (explicitly labeled non-BPE), test pass counts, and any regressions fixed.

## Validation Checks
- `cargo test`: **all passed, 0 failed**.
- `cargo build --release`: exit code 0.
- `scripts/test_token_efficiency.py`: **14/14 passed**.
- `scripts/test_all_blockers.py`: **14/14 passed**.
- Confirm no orphaned `lazer-search.exe` process remains listening on `8787`.

## Expected Results
- Clean release binary verified on both synthetic fixtures and live public sources.
- Reproducible JSON telemetry summaries stored under `runs/`.

## Failure Handling
- If a test fails in `test_token_efficiency.py` or `test_all_blockers.py`, inspect exact `/inspect` outline and `/open` content before modifying code.
- If a live web test fails due to transient HTTP timeout, re-run that single check before classifying it as a code regression.
- Never report synthetic/local test results as official Hack the Flame leaderboard scores.

## Resource Constraints
- Do not consume official practice benchmark quota during routine development validation.
- Keep all commands Windows PowerShell 5.1 compatible.
