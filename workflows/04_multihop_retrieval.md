# Workflow 4: Multi-Hop Retrieval

## Objective
Resolve multi-hop entity, namesake, biography, and prize-chain questions accurately by combining structured infoboxes, narrative prose relationship sentences, and CC0 Wikidata 1-hop KG triples into compact, verified `multihop-facts` slices.

## Preconditions
- Network access to canonical primary sources (e.g., Wikipedia, NobelPrize.org, Wikidata API) when running live checks.
- Modules present: `src/multihop.rs`, `src/wikidata.rs`, `src/search/official.rs`, `src/searchclaw.rs`.

## Required Tools
- Rust toolchain (`cargo test`, `cargo build --release`), Python diagnostic harness.
- HTTP client (`reqwest`) with polite `User-Agent` and bounded timeouts (4–5s).

## Ordered Implementation Steps
1. Detect multi-hop intent via `is_multihop_query(query)` (namesakes, birth years, designers/architects, founders, openings, launches, Nobel laureates/citations, age/year differences).
2. Decompose the question into ordered sub-questions (`decompose_question()`) tracking what entities and relationships must be verified.
3. Route canonical entity/biography queries to authoritative primary pages (avoiding list/aggregator collisions such as `List_of_Nobel_Peace_Prize_laureates` when a specific person page is needed).
4. Extract structured infobox key-value facts filtered by query intent (born, founded, opened, launched, architect/designer, spouse/parents/children, awards).
5. Extract narrative prose relationship sentences from `lead` and overview sections (`named after`, `original design`, `Nobel citation`, `jointly with`) — never relying on infoboxes alone.
6. Enrich with cached Wikidata 1-hop triples (`P138`, `P84`, `P287`, `P569`, `P571`, `P619`, `P1619`, `P166`+`P585`), filtered with `filter_wikidata_facts()` and deduplicated with `dedup_fact_lines()`.
7. Track sub-task coverage (`searchclaw::check_subtask_coverage`) and keep hops bounded with cache reuse (`EngineCache`).

## Validation Checks
- Run `cargo test multihop`.
- Run live sub-query coverage checks across multi-hop chains confirming each required fact (date, name, citation, co-laureate) appears in top-1..top-4 slices with zero warnings.
- Verify no duplicate fact lines appear in `multihop-facts`.

## Expected Results
- Complete, compact `multihop-facts` slices (~70–360 tokens per hop) covering both structured dates and narrative relationship clauses.
- Zero unnecessary re-fetching of already cached entities.

## Failure Handling
- If Wikidata times out or returns no Q-ID match, continue gracefully with infobox + prose facts without failing `/inspect`.
- Never infer a relationship solely because two entities share a webpage — require an explicit supporting sentence or typed Wikidata edge.

## Resource Constraints
- Wikidata calls strictly capped (4–5s timeout, 1-hour cache TTL, max 8 filtered lines appended).
- Keep multi-hop slices adaptively sized rather than forcing single-fact token ceilings.
