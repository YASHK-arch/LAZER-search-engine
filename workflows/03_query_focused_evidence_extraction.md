# Workflow 3: Query-Focused Evidence Extraction

## Objective
Extract compact, verbatim, context-preserving evidence spans and focused prose slices from opened documents so agents receive exact supporting sentences without full-page token dumps or fabricated paraphrases.

## Preconditions
- Parsed document slices available in `EngineCache`.
- Original user `query` known during `/inspect`.
- `src/focus.rs` and `src/evidence.rs` present in the workspace.

## Required Tools
- Rust toolchain (`cargo test`, `cargo build --release`), Python 3.x.
- Local optional NLI worker (`scripts/ml_worker.py` with `cross-encoder/nli-deberta-v3-base` when enabled).

## Ordered Implementation Steps
1. Classify query shape via `QueryProfile::analyze(query)` (`SingleFact`, `Comparison`, `List`, `Explanation`, `MultiHop`, `FullTable`).
2. Extract candidate verbatim sentences preserving abbreviations (`U.S.`, `v.`, `Inc.`, `F.3d.`, `et al.`) and never truncating an oversized single sentence.
3. Score sentences across multiple signals: exact term hits, identifiers (`_`), numbers, years, SemVer versions, qualifiers (`MUST NOT`, `unless`, `in millions`), and heading relevance.
4. Expand contiguous context windows backward on pronouns and backward value references (`BACKREF_RE`: `"this initial value"`, `"that value"`, `"the above"`), and forward on qualifiers/exceptions.
5. Verify numbers, dates, units, and polarity independently via `verify_numbers_dates_units()`; run local NLI verification when enabled.
6. Retain full 11-field `EvidenceSpan` metadata internally (`url`, `page_title`, `source_date`, `exact_quotation`, `char_start`, `char_end`, `section_heading`, `retrieval_timestamp`, `content_hash`, `verification_result`, `confidence_score`, `contradicting_evidence`).
7. Format compact agent-facing output: 1 high-confidence span for simple claims, contradiction + supporting sentence for conflicting claims, and up to 3 facet-covering spans for compound (`and`/multi-item) queries.
8. Cache focused slices under deterministic `-qf<hash>` IDs so different queries on the same URL never collide.

## Validation Checks
- Oversized single sentence test passes with zero truncation.
- Contradictory claim test flags polarity difference and retains verbatim deciding sentence.
- Compound query test (`10_multiple_independent_quotes`) recovers all requested facets even when one sentence contains `"MUST NOT"`.
- Two queries on the same URL return distinct `-qf` slice IDs and isolated content.

## Expected Results
- Ordinary single-fact prose slices shrink ~70%–89% while preserving exact verbatim quotations and necessary surrounding context.
- Zero fabricated paraphrases or dropped legal/technical qualifiers.

## Failure Handling
- If a focused slice saves `< 20%` and `< 20` tokens, fall back to the original slice to avoid wrapper churn.
- If a requested `-qf` slice ID is missing from cache (expired TTL), return `not_found` — never silently return an unrelated slice.

## Resource Constraints
- No mandatory external LLM APIs; deterministic extraction runs in sub-millisecond Rust.
- Local NLI model remains optional and lazily loaded outside port-bind startup.
