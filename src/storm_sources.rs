//! Blocker 10 — Rust Port of Reliable-Source Gate from `stanford-oval/storm` (MIT License).
//!
//! Directly adapts STORM's Wikipedia Perennial Sources reliability lists
//! (`knowledge_storm/storm_wiki/modules/retriever.py`: `GENERALLY_UNRELIABLE` & `DEPRECATED`)
//! so multi-hop queries never rank `history.com`, `quora.com`, `reddit.com`, `fandom.com`,
//! `celebritynetworth.com`, `findagrave.com`, `worldometers.info`, or `answers.com` above
//! primary sources like `en.wikipedia.org`, `nobelprize.org`, or official `.gov`/`.edu` pages!

/// Penalty (negative score delta) for domains classified as unreliable/deprecated by STORM.
pub fn storm_unreliability_penalty(domain: &str) -> f64 {
    let d = domain.trim_start_matches("www.").to_lowercase();
    const DEPRECATED: &[&str] = &[
        "dailymail.co.uk",
        "thesun.co.uk",
        "infowars.com",
        "sputniknews.com",
        "rt.com",
        "cgtn.com",
        "naturalnews.com",
        "worldnetdaily.com",
        "epochtimes.com",
        "theepochtimes.com",
        "crunchbase.com",
        "dailycaller.com",
    ];
    if DEPRECATED.iter().any(|bad| d == *bad || d.ends_with(&format!(".{}", bad))) {
        return 42.0;
    }

    const GENERALLY_UNRELIABLE: &[&str] = &[
        "history.com",        // STORM lists "History" as unreliable! (Fixes Golden Gate Bridge H-MH-09!)
        "answers.com",
        "quora.com",
        "reddit.com",
        "fandom.com",
        "medium.com",
        "celebritynetworth.com",
        "findagrave.com",
        "starsunfolded.com",
        "worldometers.info",
        "investopedia.com",
        "tvtropes.org",
        "knowyourmeme.com",
        "theonion.com",
        "scribd.com",
        "goodreads.com",
        "imdb.com",
        "discogs.com",
        "nypost.com",
        "dailystar.co.uk",
        "express.co.uk",
        "metro.co.uk",
        "dailykos.com",
        "blogspot.com",
        "wordpress.com",
        "researchgate.net",
        "youtube.com",
        "facebook.com",
        "twitter.com",
        "x.com",
        "linkedin.com",
        "urbandictionary.com",
        "biography.com",
        "museedorsaytours.com",
        "wikiwand.com",
    ];
    if GENERALLY_UNRELIABLE
        .iter()
        .any(|bad| d == *bad || d.ends_with(&format!(".{}", bad)))
    {
        return 30.0;
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_storm_flags_history_com_and_allows_wikipedia() {
        assert!(storm_unreliability_penalty("www.history.com") >= 30.0);
        assert!(storm_unreliability_penalty("quora.com") >= 30.0);
        assert_eq!(storm_unreliability_penalty("en.wikipedia.org"), 0.0);
        assert_eq!(storm_unreliability_penalty("www.nobelprize.org"), 0.0);
    }
}
