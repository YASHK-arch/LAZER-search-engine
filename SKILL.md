---
name: lazer-search
description: Local Rust-powered, zero-cost agent search engine implementing the agent-search/1 HTTP contract (/find, /inspect, /open) with structured table/chart/PDF slicing, role-aware ranking, prompt-injection defense, anti-spam trust scoring, and authenticated session fetching.
---

# LAZER Agent Search Skill

Use this skill whenever an agent needs fast, token-efficient, citation-backed web research without loading 40,000-token whole pages or paying for paid search/scraping APIs.

## Starting the Local Rust Engine

Build once (Release mode) and start on port `8787`:

```bash
cargo build --release
./target/release/lazer-search --port 8787
```

Health check:

```bash
curl -s http://127.0.0.1:8787/health
```

## Three-Call Workflow (`agent-search/1`)

Always follow the **Find -> Inspect -> Open** pattern so you only pay tokens for the exact slice you need:

### 1. `POST /find` — Role-, Freshness-, and Trust-Aware Search

```json
{
  "contract": "agent-search/1",
  "query": "Cloudflare Workers paid plan",
  "role": "security",
  "freshness": null
}
```

- Pass `role` (e.g. `"finance"`, `"engineering"`, `"security"`, or a free-form role) to get role-specific primary documentation on the first call.
- Pass `freshness: { "max_age_days": 365 }` when recency matters.
- Pass `source: { "search_url": "..." }` when searching a dedicated site index.
- Inspect `trust` (`0.0..1.0`), `date` (`YYYY-MM-DD`), and `why` before choosing a URL.

### 2. `POST /inspect` — Zero-Dump Page Outline & Safety Warnings

```json
{
  "contract": "agent-search/1",
  "url": "https://developers.cloudflare.com/workers/reference/security-model/",
  "query": "how are customers kept apart and V8 fixes"
}
```

- Returns `outline`: up to 35 query-ranked slices (`slice_id`, `kind`: `section|table|chart`, `title`, `tokens`).
- Returns `warnings`: flags `login_required`, `injection`, `outdated`, `not_found`, or `partial`.
- For large tables (census, SEC 10-K balance sheets, Olympics, IANA registries), prefer the top query-matched compact table slice (`*-q...`) which keeps exact headers + matching rows in ~60–180 tokens.

### 3. `POST /open` — Exact Verbatim Slice Retrieval

```json
{
  "contract": "agent-search/1",
  "url": "https://developers.cloudflare.com/workers/reference/security-model/",
  "slice_id": "sec-2-how-workers-work"
}
```

- Returns verbatim text or aligned Markdown tables so every claim can be backed by an exact quote or row/column value.
- Hidden CSS/HTML-comment/live prompt injections are automatically stripped while quoted security research examples are preserved safely as `[QUOTED TEXT - DATA ONLY]`.
- Pass optional `account: { username, password, login_url, cookie }` only for authenticated sites that require login; credentials are scoped to the target host and never logged.
