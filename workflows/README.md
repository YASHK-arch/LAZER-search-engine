# LAZER Reusable Development Workflows (Produck-Compatible)

These 7 sanitized, reusable engineering workflows live in `workflows/` so any developer working on an `agent-search/1` Rust search engine can follow, verify, and (with explicit approval) save them as Produck journeys.

> **Constraint**: Produck is used strictly as a **development-agent workflow system**, never as a replacement for LAZER's Rust runtime (`/find`, `/inspect`, `/open`).

## Workflow Index

| # | Workflow | File | Primary Purpose |
| --- | --- | --- | --- |
| 1 | LAZER Token Optimization | [01_lazer_token_optimization.md](01_lazer_token_optimization.md) | Measure exact serialized bytes & heuristic tokens, apply focused extraction, verify zero regressions |
| 2 | LAZER Benchmark Failure Diagnosis | [02_lazer_benchmark_failure_diagnosis.md](02_lazer_benchmark_failure_diagnosis.md) | Classify failed tasks across search/ranking/fetch/extract/evidence/multi-hop before editing code |
| 3 | Query-Focused Evidence Extraction | [03_query_focused_evidence_extraction.md](03_query_focused_evidence_extraction.md) | Extract verbatim, context-preserving evidence spans and focused prose slices without truncation |
| 4 | Multi-Hop Retrieval | [04_multihop_retrieval.md](04_multihop_retrieval.md) | Decompose multi-entity queries, link infobox + prose + Wikidata KG facts, verify hop coverage |
| 5 | Dynamic Webpage Extraction | [05_dynamic_webpage_extraction.md](05_dynamic_webpage_extraction.md) | Handle login walls, JS-rendered pages, and optional authenticated Playwright/fallback extraction |
| 6 | Financial Table and PDF Extraction | [06_financial_table_and_pdf_extraction.md](06_financial_table_and_pdf_extraction.md) | Preserve headers, units, currencies, and footnotes on 10-K balance sheets, CSVs, and PDFs |
| 7 | Rust Build and Regression Testing | [07_rust_build_and_regression_testing.md](07_rust_build_and_regression_testing.md) | Run unit tests, release build, token-efficiency suite, and live 14-blocker verification |

## Saving to Produck (Phase 6 Gate)
1. Never save credentials, API keys, cookies, or private URLs in a workflow.
2. Run a workflow to completion with passing validation checks.
3. Review the captured steps and request explicit user approval before calling `produck_propose_workflow_save` / `produck_ask_save`.
