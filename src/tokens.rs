use std::collections::{HashMap, HashSet};

/// Fast HEURISTIC BPE-like token count approximation (NOT an exact BPE tokenizer!).
/// Averages `words * 1.32` and `chars / 4.0`. Always report exact `serialized_bytes`
/// and `serialized_chars` separately from this approximation.
pub fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let words = text.split_whitespace().count() as f64;
    let chars = text.chars().count() as f64;
    let by_words = words * 1.32;
    let by_chars = chars / 4.0;
    ((by_words + by_chars) / 2.0).ceil().max(1.0) as u64
}

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "being", "by", "can", "could", "did", "do",
    "does", "for", "from", "get", "give", "had", "has", "have", "he", "her", "his", "how", "i",
    "if", "in", "into", "is", "it", "its", "just", "may", "me", "more", "most", "my", "no", "not",
    "of", "on", "one", "only", "or", "other", "our", "out", "over", "per", "she", "should", "so",
    "some", "such", "than", "that", "the", "their", "them", "then", "there", "these", "they",
    "this", "those", "to", "too", "two", "under", "up", "us", "use", "using", "was", "we", "were",
    "what", "when", "where", "which", "who", "whom", "why", "will", "with", "would", "you", "your",
    "answer", "report", "tell", "find", "list", "show", "about", "both", "each", "rather", "not",
    "instead", "rather", "first", "second", "third", "give", "quote", "exact", "number", "page",
    "site", "table", "line", "row", "column",
];

pub fn tokenize_terms(text: &str) -> Vec<String> {
    let stop: HashSet<&str> = STOPWORDS.iter().copied().collect();
    let mut out = Vec::new();
    for raw in text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '.') {
        let tok = raw.trim_matches(|c: char| c == '.' || c == '-' || c == '_').to_lowercase();
        if tok.len() < 2 {
            continue;
        }
        if stop.contains(tok.as_str()) {
            continue;
        }
        out.push(tok);
    }
    out
}

/// Extract meaningful query terms including preserved bigrams/numbers.
pub fn query_terms(query: &str) -> Vec<String> {
    let mut terms = tokenize_terms(query);
    // Also split hyphenated tokens so "non-authoritative" matches "authoritative" too
    let mut extra = Vec::new();
    for t in &terms {
        if t.contains('-') || t.contains('_') {
            for part in t.split(|c| c == '-' || c == '_') {
                if part.len() >= 2 {
                    extra.push(part.to_string());
                }
            }
        }
    }
    terms.extend(extra);
    let mut seen = HashSet::new();
    terms.retain(|t| seen.insert(t.clone()));
    terms
}

/// Score a text segment against query terms using BM25-inspired TF + exact phrase + number boost.
pub fn relevance_score(query: &str, title: &str, body: &str) -> f64 {
    let q_terms = query_terms(query);
    if q_terms.is_empty() {
        return 0.0;
    }
    let title_low = title.to_lowercase();
    let body_low = body.to_lowercase();
    let q_low = query.to_lowercase();

    // Exact phrase match in title or body
    let mut score = 0.0;
    if q_low.len() >= 6 {
        if title_low.contains(&q_low) {
            score += 20.0;
        } else if body_low.contains(&q_low) {
            score += 10.0;
        }
    }

    // Check quoted phrases inside query
    let mut in_quote = false;
    let mut cur = String::new();
    for c in query.chars() {
        if c == '"' {
            if in_quote && cur.trim().len() >= 4 {
                let phrase = cur.trim().to_lowercase();
                if title_low.contains(&phrase) {
                    score += 18.0;
                }
                if body_low.contains(&phrase) {
                    score += 14.0;
                }
            }
            cur.clear();
            in_quote = !in_quote;
        } else if in_quote {
            cur.push(c);
        }
    }

    let body_len = body_low.split_whitespace().count().max(1) as f64;
    let title_words: HashMap<String, usize> = count_words(&title_low);
    let body_words: HashMap<String, usize> = count_words(&body_low);

    let mut matched_terms = 0usize;
    for term in &q_terms {
        let is_ident = term.contains('_') && term.len() >= 6;
        let is_num_or_code = term.chars().any(|c| c.is_ascii_digit());
        let weight = if is_ident {
            14.0
        } else if is_num_or_code {
            2.4
        } else if term.len() >= 7 {
            1.6
        } else {
            1.0
        };

        let tf_title = *title_words.get(term).unwrap_or(&0) as f64
            + if title_low.contains(term.as_str()) { 0.7 } else { 0.0 };
        let tf_body = *body_words.get(term).unwrap_or(&0) as f64
            + if body_low.contains(term.as_str()) { 0.3 } else { 0.0 };

        if tf_title > 0.0 || tf_body > 0.0 {
            matched_terms += 1;
        }

        // BM25 saturation
        let k1 = 1.5;
        let norm_body = (tf_body * (k1 + 1.0)) / (tf_body + k1 * (0.25 + 0.75 * (body_len / 250.0)));
        score += weight * (tf_title * 3.2 + norm_body * 1.8);
    }

    // Coverage bonus: slices matching a large fraction of distinct query terms jump to top
    let coverage = matched_terms as f64 / (q_terms.len() as f64);
    score += coverage * 12.0;

    // Proximity bonus: if >=2 query terms appear close together in body
    if matched_terms >= 2 && body_low.len() < 30_000 {
        let mut positions: Vec<usize> = Vec::new();
        for term in &q_terms {
            if let Some(pos) = body_low.find(term.as_str()) {
                positions.push(pos);
            }
        }
        positions.sort_unstable();
        if positions.len() >= 2 {
            let mut close_pairs = 0;
            for w in positions.windows(2) {
                if w[1].saturating_sub(w[0]) <= 180 {
                    close_pairs += 1;
                }
            }
            score += (close_pairs as f64).min(6.0) * 2.0;
        }
    }

    score
}

fn count_words(text: &str) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for raw in text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        let tok = raw.trim_matches(|c: char| c == '-' || c == '_');
        if tok.len() >= 2 {
            *map.entry(tok.to_string()).or_insert(0) += 1;
        }
    }
    map
}

/// Shingle Jaccard similarity for near-duplicate SEO/affiliate spam detection.
pub fn shingle_jaccard(a: &str, b: &str) -> f64 {
    shingle_jaccard_k(a, b, 3)
}

pub fn shingle_jaccard_k(a: &str, b: &str, k: usize) -> f64 {
    let sa = word_shingles(a, k);
    let sb = word_shingles(b, k);
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    let inter = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn word_shingles(text: &str, k: usize) -> HashSet<String> {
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
    let mut set = HashSet::new();
    if words.len() < k {
        if !words.is_empty() {
            set.insert(words.join(" "));
        }
        return set;
    }
    for w in words.windows(k) {
        set.insert(w.join(" "));
    }
    set
}
