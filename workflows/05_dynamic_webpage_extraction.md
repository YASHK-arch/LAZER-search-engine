# Workflow 5: Dynamic Webpage Extraction

## Objective
Detect login walls (including HTTP 200 empty auth shells), authenticate cleanly when valid credentials are supplied, isolate per-user browser sessions, and handle JS-rendered pages without leaking credentials or bypassing access controls.

## Preconditions
- `src/auth.rs`, `src/fetcher.rs`, and `src/searcrawl.rs` available.
- Optional local Playwright / SearCrawl service if testing dynamic JS rendering.
- Never run against unauthorized targets or CAPTCHA-gated resources.

## Required Tools
- Rust toolchain, Python 3.x, `scripts/test_all_blockers.py` (includes mock CSRF login-wall server).
- Optional: Playwright / Chromium or local SearCrawl HTTP service (`localhost`).

## Ordered Implementation Steps
1. Inspect HTTP status, content length, and DOM shell for login-wall signatures (`<input type="password">`, sign-in forms, empty app shells returning HTTP 200).
2. When no valid session/credentials exist and a login wall is detected, emit an explicit `login_required` warning and clean placeholder slice — never fabricate page content or return raw login HTML.
3. When authorized credentials are provided, perform host-scoped authentication (CSRF token extraction + session cookie storage in `EngineCache` scoped by `Fetcher::cache_key(url, account)`).
4. Isolate cache entries and focused `-qf` slice IDs by `auth_key` hash so authenticated content can never leak to unauthenticated or cross-user requests.
5. For JS-heavy or empty extractions on non-login pages, fall back optionally to configured local rendering (Playwright / SearCrawl) with strict timeouts, max response byte caps, and empty-result rejection.
6. Run prompt-injection scanning (`src/parser/injection.rs`) on retrieved untrusted HTML before returning slices.

## Validation Checks
- Unauthenticated request to mock login-wall returns `warnings: [{"code": "login_required"}]`.
- Authenticated request with valid mock credentials succeeds via CSRF form login and extracts post-login content.
- Verify no passwords, cookies, or session tokens appear in logs or telemetry JSONL.

## Expected Results
- Clean separation between locked pages (explicit `login_required`) and legitimately extracted authenticated content.
- Zero cross-user cache contamination.

## Failure Handling
- If authentication fails or a session expires, return `login_required` or `blocked` cleanly without retrying endlessly.
- If a page presents a CAPTCHA or anti-bot gate, stop and report the block — never attempt to bypass it.

## Resource Constraints
- Bounded timeouts and concurrency on optional browser fallbacks.
- Keep Playwright/SearCrawl strictly optional so default Rust binary stays fast and self-contained on Windows.
