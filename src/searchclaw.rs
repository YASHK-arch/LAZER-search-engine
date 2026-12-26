//! Blocker 10 — Rust Port of core harness mechanisms from `RUC-NLPIR/SearchClaw` (MIT License).
//!
//! Ports two non-LLM harness patterns from SearchClaw (`src/hooks/builtin_hooks.py` and
//! `src/tools/research_plan.py`):
//!   1. **SourceDiversityGate** — prevents top `/find` results from saturating on a single
//!      secondary host (while keeping canonical multi-section official docs like SEC/RFC/Wikipedia intact).
//!   2. **PlanCompletenessTracker** — scores multi-hop evidence coverage against decomposed
//!      sub-tasks and emits compact status lines inside `multihop-facts` so downstream agents
//!      immediately see which hop facts are satisfied and which still need a follow-up query!

use crate::contract::FindResult;
use crate::search::ranker::{extract_domain, is_trusted_official_domain};
use std::collections::HashMap;

/// Reorder candidate results so secondary domains cannot crowd out diverse corroborating sources
/// (inspired by SearchClaw's `SourceDiversityHook`).
/// Trusted authoritative domains (`sec.gov`, `rfc-editor.org`, `wikipedia.org`, `nobelprize.org`, etc.)
/// are allowed multiple entries when genuinely best.
pub fn enforce_source_diversity(mut results: Vec<FindResult>, max_per_secondary_domain: usize) -> Vec<FindResult> {
    if results.len() <= 2 {
        return results;
    }
    let mut kept = Vec::with_capacity(results.len());
    let mut deferred = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();

    for r in results.drain(..) {
        let dom = extract_domain(&r.url);
        let cnt = counts.entry(dom.clone()).or_insert(0);
        if is_trusted_official_domain(&dom) || *cnt < max_per_secondary_domain {
            *cnt += 1;
            kept.push(r);
        } else {
            deferred.push(r);
        }
    }
    kept.extend(deferred);
    kept
}

/// Evaluate which decomposed sub-tasks of a multi-hop query are covered by extracted text
/// (inspired by SearchClaw's `research_plan.py` + `PlanCompletenessHook`).
pub fn check_subtask_coverage(sub_questions: &[String], evidence_text: &str) -> Vec<(bool, String)> {
    let low = evidence_text.to_lowercase();
    sub_questions
        .iter()
        .map(|sq| {
            let sl = sq.to_lowercase();
            let covered = if sl.contains("namesake") {
                low.contains("named after") || low.contains("named for") || low.contains("wikidata named after")
            } else if sl.contains("birth") {
                low.contains("born") || low.contains("date of birth")
            } else if sl.contains("prize") || sl.contains("laureate") {
                low.contains("nobel") || low.contains("award received") || low.contains("shared")
            } else if sl.contains("designer") || sl.contains("architect") {
                low.contains("architect") || low.contains("designed") || low.contains("designer")
            } else if sl.contains("founding") || sl.contains("opening") || sl.contains("launch") || sl.contains("dedication") {
                low.contains("founded") || low.contains("opened") || low.contains("launch") || low.contains("dedicated") || low.contains("inception")
            } else {
                evidence_text.len() >= 100
            };
            (covered, sq.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_source_diversity_prevents_secondary_monopoly() {
        let mk = |u: &str| FindResult {
            url: u.to_string(),
            title: u.to_string(),
            date: None,
            trust: 0.7,
            why: String::new(),
        };
        let input = vec![
            mk("https://blog.example.com/1"),
            mk("https://blog.example.com/2"),
            mk("https://blog.example.com/3"),
            mk("https://other.org/primary"),
        ];
        let out = enforce_source_diversity(input, 1);
        assert_eq!(out[0].url, "https://blog.example.com/1");
        assert_eq!(out[1].url, "https://other.org/primary");
    }

    #[test]
    fn test_subtask_coverage_tracker() {
        let subs = vec![
            "Identify primary entity and its namesake".to_string(),
            "Retrieve namesake's birth date/year".to_string(),
        ];
        let cov = check_subtask_coverage(&subs, "Named after Subrahmanyan Chandrasekhar. Born 19 October 1910.");
        assert!(cov[0].0 && cov[1].0);
    }
}
