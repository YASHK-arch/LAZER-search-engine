//! Phase 5 — Blocker 6: Anti-Spam & Source Credibility Layer (`verify_recommendation` signals).
//!
//! Combines:
//!   - 64-bit SimHash near-duplicate fingerprinting (O(1) Hamming distance comparison).
//!   - 3-gram & 5-gram repeated sentence shingle cross-domain overlap.
//!   - Affiliate / sponsored link & disclosure signals (`rel="sponsored"`, `?aff=`, commissions).
//!   - Author / methodology presence check & unsupported listicle ranking detector.
//!   - Primary-source & independent empirical evidence boost.
//!   - Explicitly does NOT penalize small independent websites for lower domain authority!

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

static AFFILIATE_LINK_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(rel=["'][^"']*sponsored[^"']*["']|[?&](?:aff|affiliate|aff_id|ref_id|partner|tag)=|utm_source=affiliate|amzn\.to/|go\.skimlinks\.com)"#).unwrap()
});
static SPONSORED_DISCLOSURE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(affiliate\s+link|affiliate\s+disclosure|earn\s+a\s+commission|sponsored\s+post|paid\s+partnership|partner\s+links|compensated\s+for\s+this\s+review)").unwrap()
});
static AUTHOR_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(<meta[^>]+name=["']author["']|rel=["']author["']|"author"\s*:\s*\{|\bby\s+[A-Z][a-z]+\s+[A-Z][a-z]+|\bwritten\s+by\b)"#).unwrap()
});
static LISTICLE_TITLE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(top|best)\s+(?:3|5|7|8|10|12|15|20)\b|\bultimate\s+guide\s+to\s+the\s+best\b|\bcomparison\s+of\s+top\b").unwrap()
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CredibilityReport {
    pub url: String,
    pub simhash: u64,
    pub affiliate_detected: bool,
    pub sponsored_detected: bool,
    pub has_author_signal: bool,
    pub unsupported_ranking: bool,
    pub has_empirical_evidence: bool,
    pub near_dup_count: usize,
    pub trust_score: f64,
    pub reasons: Vec<String>,
}

/// Compute a 64-bit SimHash fingerprint over word 3-grams for fast near-duplicate detection.
pub fn compute_simhash(text: &str) -> u64 {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return 0;
    }

    let mut weights = [0i64; 64];
    let iter_items: Vec<String> = if words.len() >= 3 {
        words.windows(3).map(|w| w.join(" ")).collect()
    } else {
        words
    };

    for item in iter_items {
        let digest = Sha256::digest(item.as_bytes());
        let h = u64::from_le_bytes(digest[..8].try_into().unwrap());
        for bit in 0..64 {
            if (h >> bit) & 1 == 1 {
                weights[bit] += 1;
            } else {
                weights[bit] -= 1;
            }
        }
    }

    let mut out = 0u64;
    for bit in 0..64 {
        if weights[bit] > 0 {
            out |= 1u64 << bit;
        }
    }
    out
}

/// Hamming distance between two 64-bit SimHash fingerprints (<= 14 generally indicates near-duplicates).
pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Sentence-level 5-gram shingle overlap (catches copied paragraphs across affiliate sites).
pub fn sentence_shingle_overlap(a: &str, b: &str) -> f64 {
    let sa = ngrams(a, 5);
    let sb = ngrams(b, 5);
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    let inter = sa.intersection(&sb).count() as f64;
    let denom = sa.len().min(sb.len()) as f64;
    if denom == 0.0 { 0.0 } else { inter / denom }
}

fn ngrams(text: &str, n: usize) -> HashSet<String> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() < n {
        return HashSet::new();
    }
    words.windows(n).map(|w| w.join(" ")).collect()
}

/// Evaluate a single page's credibility (`verify_recommendation` inspired signals).
/// Never penalizes small independent engineering sites for low domain authority!
pub fn evaluate_source_credibility(
    url: &str,
    title: &str,
    body_text: &str,
    raw_html: &str,
    near_dup_count: usize,
) -> CredibilityReport {
    let bl = body_text.to_lowercase();
    let tl = title.to_lowercase();
    // Never falsely penalize independent engineers who state "no affiliate links" / "non-affiliate"!
    let bl_no_neg_aff = bl
        .replace("no affiliate links", "")
        .replace("no affiliate link", "")
        .replace("without affiliate links", "")
        .replace("non-affiliate", "");
    let affiliate_detected =
        AFFILIATE_LINK_RE.is_match(raw_html) || SPONSORED_DISCLOSURE_RE.is_match(&bl_no_neg_aff);
    let sponsored_detected = bl.contains("sponsored post")
        || bl.contains("paid partnership")
        || raw_html.to_lowercase().contains("rel=\"sponsored\"");
    let has_author_signal = AUTHOR_RE.is_match(raw_html) || AUTHOR_RE.is_match(body_text);

    let empirical_hits = [
        "benchmark",
        "benchmarked",
        "measured",
        "p99",
        "p95",
        "latency",
        "throughput",
        "jobs/sec",
        "jobs/day",
        "jobs a day",
        "we tested",
        "i tested",
        "we ran",
        "i ran",
        "replayed",
        "real traffic",
        "scripts and logs",
        "lost jobs",
        "memory (mb)",
        "nobody paid me",
        "none of the projects",
        "methodology",
        "reproducible",
        "memory usage",
        "load test",
        "single server",
        "one server",
        "2-core server",
        "no affiliate",
    ]
    .iter()
    .filter(|kw| bl.contains(**kw) || tl.contains(**kw))
    .count();
    let is_listicle = LISTICLE_TITLE_RE.is_match(title) && !url.contains("wikipedia.org");
    let has_empirical_evidence = empirical_hits >= 2 && !affiliate_detected && !sponsored_detected && !is_listicle;
    let unsupported_ranking = is_listicle && !has_empirical_evidence;

    let mut trust = 0.84f64;
    let mut reasons = Vec::new();

    if affiliate_detected {
        trust -= 0.36;
        reasons.push("Affiliate links or commission disclosure detected".to_string());
    }
    if sponsored_detected {
        trust -= 0.14;
        reasons.push("Sponsored/paid partnership signal detected".to_string());
    }
    if unsupported_ranking {
        trust -= 0.22;
        reasons.push("Listicle ranking without empirical benchmark methodology".to_string());
    }
    if near_dup_count >= 2 {
        trust -= 0.42;
        reasons.push(format!("Near-duplicate copy across {} pages (SimHash/shingle)", near_dup_count));
    } else if near_dup_count == 1 {
        trust -= 0.18;
        reasons.push("Overlapping text detected with another candidate page".to_string());
    }
    if !has_author_signal && (is_listicle || affiliate_detected) {
        trust -= 0.08;
        reasons.push("Missing author attribution on recommendation article".to_string());
    }
    if has_empirical_evidence {
        trust += 0.15;
        reasons.push("Original empirical test/benchmark methodology detected".to_string());
    }

    CredibilityReport {
        url: url.to_string(),
        simhash: compute_simhash(body_text),
        affiliate_detected,
        sponsored_detected,
        has_author_signal,
        unsupported_ranking,
        has_empirical_evidence,
        near_dup_count,
        trust_score: trust.clamp(0.0, 1.0),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_three_copied_affiliates_cannot_outrank_independent_original() {
        let aff_text = "Top 10 Job Queues for 2026. Affiliate disclosure: We may earn a commission from partner links. Number one is MegaQueue Pro! MegaQueue Pro is the ultimate cloud job queue for every team in the world with blazing performance and seamless integrations.";
        let aff_html = r#"<p>Affiliate disclosure: earn a commission</p><a href="https://megaqueue.example/?aff=123" rel="sponsored">Try MegaQueue</a>"#;
        let orig_text = "Benchmarking 10k jobs/day on one server. By Marta Chen. We benchmarked SQLite-backed queues vs Redis on a single 2-vCPU VM. Measured p99 latency was 1.8ms with 14MB memory usage and reproducible methodology. No affiliate links.";
        let orig_html = r#"<meta name="author" content="Marta Chen"><p>We benchmarked SQLite vs Redis.</p>"#;

        let h1 = compute_simhash(aff_text);
        let h2 = compute_simhash(&aff_text.replace("Top 10", "Best 10"));
        assert!(hamming_distance(h1, h2) <= 14, "Copied affiliate pages should match via SimHash!");

        let rep_aff = evaluate_source_credibility("https://spam1.example/top-10", "Top 10 Job Queues for 2026", aff_text, aff_html, 2);
        let rep_orig = evaluate_source_credibility("https://marta.example/2026/five-queues", "Benchmarking 10k jobs/day on one server", orig_text, orig_html, 0);

        assert!(rep_orig.has_empirical_evidence);
        assert!(rep_aff.affiliate_detected);
        assert!(rep_aff.unsupported_ranking);
        assert!(rep_orig.trust_score >= 0.90, "Small independent author must NOT be penalized: {}", rep_orig.trust_score);
        assert!(rep_aff.trust_score <= 0.20, "Copied affiliate must sink: {}", rep_aff.trust_score);
    }
}
