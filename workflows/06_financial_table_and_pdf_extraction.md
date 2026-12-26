# Workflow 6: Financial Table and PDF Extraction

## Objective
Extract compact, accurate Markdown slices from HTML/SEC 10-K financial tables, CSV registries, and PDF documents while preserving multi-row headers, row-column alignment, units, currencies, and footnotes.

## Preconditions
- `src/parser/tables.rs`, `src/parser/pdf.rs`, `src/parser/mod.rs`, and `src/focus.rs` available.
- Optional Docling backend configured (`LAZER_DOCLING=1`) only for complex layout PDFs.

## Required Tools
- Rust toolchain (`cargo test`, `cargo build --release`), Python 3.x (`pypdf` fast path; optional Docling fallback).
- Regression tests: `scripts/test_token_efficiency.py` (cases 1–3, 6–8) and `scripts/test_all_blockers.py` (Apple 10-K, IANA CSV, Athens 2004).

## Ordered Implementation Steps
1. Parse HTML/CSV/PDF tables preserving multi-row header lines, column alignment, scale notes (`"Amounts in millions"`), currencies, and trailing footnotes.
2. In `build_focused_markdown_table_slice()`, return `None` (keep the complete table) when `QueryShape::FullTable` is requested.
3. For all other tables with `>= 4` data rows (no `> 14` rows or `> 200` token floor), expand simple singular/plural stems (`inventories` ↔ `inventory`), ignore generic financial/header-year noise as sole selectors, and select matching rows adaptively:
   - Single-metric balance sheets: 1–3 rows.
   - Large lookup registries (`>= 60` rows or hyphen/underscore identifiers): up to 3 rows/term, 8 total.
   - Comparisons / multi-metric queries: up to 14 rows.
4. Suppress the bulky raw table slice beside its compact `-qf` counterpart in `/inspect`, while keeping the full table cached internally.
5. Invoke optional Docling extraction only when the fast Rust HTML / `pypdf` path loses layout or yields insufficient structure.

## Validation Checks
- Cases `01`, `02`, `03`, `06`, `07`, `08` pass in `scripts/test_token_efficiency.py`.
- Live checks pass on SEC EDGAR Apple FY2023 10-K (`$43,715M`), IANA Character Sets CSV (all 4 MIBenums), and Athens 2004 Olympics Medal Table (Japan & Spain).
- Verify units/scale notes and footnotes remain intact in focused outputs.

## Expected Results
- **70%–89%** heuristic token reduction on single-metric financial tables without losing headers, scale notes, or numeric accuracy.
- Complete tables preserved verbatim when explicitly requested.

## Failure Handling
- If a focused table saves `< 20%` and `< 20` tokens or matches `>= len - 2` rows, return the original table slice directly.
- Never drop a required row simply because another row matched more generic words (`total`, `million`, fiscal year).

## Resource Constraints
- Keep Rust HTML extraction as the fast path; keep Docling model loading outside request startup latency.
- Enforce 256 KiB hard response cap on `/open` and 64 KiB on `/inspect`.
