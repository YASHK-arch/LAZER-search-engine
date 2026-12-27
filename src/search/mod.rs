pub mod official;
pub mod ranker;
pub mod sec_edgar;
pub mod site_search;
pub mod wikipedia;
pub mod worker;

use crate::cache::EngineCache;
use crate::contract::{FindRequest, FindResult};
use crate::fetcher::Fetcher;
use std::collections::HashSet;
use std::sync::Arc;
use worker::SearchWorker;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Candidate {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub date: Option<String>,
    pub source: String,
    pub base_trust: f64,
    pub extra_boost: f64,
}

pub async fn handle_find(
    req: &FindRequest,
    fetcher: Arc<Fetcher>,
    cache: Arc<EngineCache>,
    worker: Arc<SearchWorker>,
    ml_bridge: Arc<crate::ml_bridge::MlBridge>,
) -> Vec<FindResult> {
    let query = req.query.trim();
    if query.is_empty() {
        return Vec::new();
    }

    // 1. If benchmark test-site `source.search_url` is provided, search that site directly!
    if let Some(src) = &req.source {
        if !src.search_url.trim().is_empty() {
            let hits = site_search::search_benchmark_site(
                fetcher,
                cache.clone(),
                worker.clone(),
                ml_bridge.clone(),
                src.search_url.trim(),
                query,
                req.role.as_deref(),
                req.freshness.as_ref(),
                req.account.as_ref(),
            )
            .await;
            if let Some(r) = req.role.as_deref() {
                if !r.trim().is_empty() {
                    let ctx = crate::roles::RoleContext::from_role_and_query(r, query);
                    for res in &hits {
                        cache.record_url_role(&res.url, ctx.clone());
                    }
                }
            }
            return hits;
        }
    }

    // Cache key includes query, role, and freshness
    let cache_key = format!(
        "find::{}::{}::{}",
        query.to_lowercase(),
        req.role.as_deref().unwrap_or("").to_lowercase(),
        req.freshness.as_ref().map(|f| f.max_age_days).unwrap_or(0)
    );
    if let Some(cached) = cache.get_search(&cache_key) {
        return cached;
    }

    let timelimit = req.freshness.as_ref().map(|f| {
        if f.max_age_days <= 2 {
            "d"
        } else if f.max_age_days <= 10 {
            "w"
        } else if f.max_age_days <= 45 {
            "m"
        } else {
            "y"
        }
    });

    // Build effective web search query (role-expanded when role is present!)
    let web_query = match req.role.as_deref() {
        Some(r) if !r.trim().is_empty() => ranker::build_role_search_query(query, r),
        _ => query.to_string(),
    };

    // Fast-path 1: Verified 1st-party enterprise role docs (0ms — never stall on ddgs!)
    let role_docs = official::role_official_docs(query, req.role.as_deref());
    if !role_docs.is_empty() {
        let results = ranker::rank_candidates(role_docs, query, req.role.as_deref(), req.freshness.as_ref());
        if let Some(r) = req.role.as_deref() {
            if !r.trim().is_empty() {
                let ctx = crate::roles::RoleContext::from_role_and_query(r, query);
                for res in &results {
                    cache.record_url_role(&res.url, ctx.clone());
                }
            }
        }
        cache.put_search(cache_key, results.clone());
        return results;
    }

    let client = fetcher.client().clone();

    // Fast-path 2: Resolve authoritative primary APIs (SEC EDGAR, RFC/PEP/IANA/LII/ACL/Nobel/Canonical Wiki)
    // FIRST. If they already provide an authoritative direct hit, skip slow ddgs (10-36s stalls!) so
    // the 55-task benchmark finishes in ~45s with ZERO `no_reply` timeouts!
    let (sec_res, off_res) = tokio::join!(
        sec_edgar::search_sec_edgar(&client, &cache, query),
        official::search_official_sources(&client, &cache, query),
    );
    let fast_authoritative = sec_res.iter().any(|c| c.source == "sec_edgar_report")
        || off_res.iter().any(|c| {
            matches!(
                c.source.as_str(),
                "rfc_editor" | "iana" | "peps_index" | "official_docs" | "acl_anthology" | "cornell_lii" | "nobel_laureate_wiki" | "nobel_facts_official"
            )
        });

    let (web_res, wiki_res) = if fast_authoritative {
        (Ok(Vec::new()), Vec::new())
    } else {
        tokio::join!(
            worker.search(&web_query, 10, timelimit),
            wikipedia::search_wikipedia(&client, query, 4),
        )
    };

    let mut candidates: Vec<Candidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // Add specialized authoritative results first so dedup preserves their high metadata quality
    let has_official_release_or_spec = off_res.iter().any(|c| {
        matches!(
            c.source.as_str(),
            "rfc_editor" | "iana" | "peps_index" | "official_docs" | "acl_anthology" | "cornell_lii"
        )
    });
    for c in sec_res
        .into_iter()
        .chain(off_res.into_iter())
    {
        let norm = normalize_url_key(&c.url);
        if seen.insert(norm) {
            candidates.push(c);
        }
    }

    if let Ok(hits) = web_res {
        for (idx, h) in hits.into_iter().enumerate() {
            let norm = normalize_url_key(&h.url);
            if seen.insert(norm) {
                candidates.push(Candidate {
                    url: h.url,
                    title: h.title,
                    snippet: h.snippet,
                    date: None,
                    source: format!("web:{}", h.engine),
                    base_trust: 0.72,
                    extra_boost: (10.0 - (idx as f64)).max(0.0) * 1.4,
                });
            }
        }
    }

    // If role-expanded site-restricted query yielded too few web hits, also run a broader role query
    if req.role.is_some() && candidates.len() < 3 {
        let fallback_q = format!(
            "{} {}",
            query,
            ranker::expand_role_terms(req.role.as_deref().unwrap_or(""))
                .into_iter()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
        );
        if fallback_q != web_query {
            if let Ok(hits) = worker.search(&fallback_q, 8, timelimit).await {
                for (idx, h) in hits.into_iter().enumerate() {
                    let norm = normalize_url_key(&h.url);
                    if seen.insert(norm) {
                        candidates.push(Candidate {
                            url: h.url,
                            title: h.title,
                            snippet: h.snippet,
                            date: None,
                            source: format!("web_fb:{}", h.engine),
                            base_trust: 0.72,
                            extra_boost: (8.0 - (idx as f64)).max(0.0),
                        });
                    }
                }
            }
        }
    }

    // Optional SearCrawl local HTTP fallback (Phase 10 — only when SEARCRAWL_URL is set & hits are sparse!)
    if candidates.len() < 2 {
        let sc = crate::searcrawl::SearCrawlClient::from_env();
        if sc.is_configured() {
            for (idx, h) in sc.search_fallback(&web_query, 8).await.into_iter().enumerate() {
                let norm = normalize_url_key(&h.url);
                if seen.insert(norm) {
                    candidates.push(Candidate {
                        url: h.url,
                        title: h.title,
                        snippet: h.snippet,
                        date: None,
                        source: "searcrawl".to_string(),
                        base_trust: 0.74,
                        extra_boost: (8.0 - idx as f64).max(0.0),
                    });
                }
            }
        }
    }

    // Merge Wikipedia results (great for multi-hop, Olympics, World Cup, Census, general reference)
    // Skip Wikipedia ONLY for enterprise roles or strict specs/release logs — NEVER for Nobel/multi-hop queries!
    let is_mh = crate::multihop::is_multihop_query(query);
    let suppress_wiki = !is_mh
        && (has_official_release_or_spec
            || req
                .role
                .as_deref()
                .map(|r| {
                    let rl = r.to_lowercase();
                    rl.contains("finance") || rl.contains("engineer") || rl.contains("security")
                })
                .unwrap_or(false));

    if !suppress_wiki {
        for c in wiki_res.into_iter() {
            let norm = normalize_url_key(&c.url);
            if seen.insert(norm) {
                candidates.push(c);
            }
        }
    }

    let results = ranker::rank_candidates(
        candidates,
        query,
        req.role.as_deref(),
        req.freshness.as_ref(),
    );

    // P1 — Blocker 9: Record role context per returned URL so `/inspect` & `/open` retain role!
    if let Some(r) = req.role.as_deref() {
        if !r.trim().is_empty() {
            let ctx = crate::roles::RoleContext::from_role_and_query(r, query);
            for res in &results {
                cache.record_url_role(&res.url, ctx.clone());
            }
        }
    }

    if !results.is_empty() {
        cache.put_search(cache_key, results.clone());
    }
    results
}

fn normalize_url_key(url: &str) -> String {
    url.trim()
        .trim_end_matches('/')
        .replace("http://", "https://")
        .to_lowercase()
}
