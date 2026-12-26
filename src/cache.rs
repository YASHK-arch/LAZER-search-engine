use crate::contract::{FindResult, SliceKind, Warning};
use crate::roles::RoleContext;
use dashmap::DashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct FetchedDoc {
    pub final_url: String,
    pub status: u16,
    pub content_type: String,
    pub last_modified: Option<String>,
    pub bytes: Vec<u8>,
    pub login_wall: bool,
    pub authenticated: bool,
}

#[derive(Debug, Clone)]
pub struct StoredSlice {
    pub slice_id: String,
    pub kind: SliceKind,
    pub title: String,
    pub content: String,
    pub tokens: u64,
    pub date: Option<String>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ParsedDoc {
    pub url: String,
    pub title: String,
    pub date: Option<String>,
    pub slices: Vec<StoredSlice>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone)]
struct Timed<T> {
    value: T,
    inserted: Instant,
}

pub struct EngineCache {
    search_ttl: Duration,
    doc_ttl: Duration,
    searches: DashMap<String, Timed<Vec<FindResult>>>,
    docs: DashMap<String, Timed<FetchedDoc>>,
    parsed: DashMap<String, Timed<ParsedDoc>>,
    slices: DashMap<(String, String), Timed<StoredSlice>>,
    auth_cookies: DashMap<String, Timed<String>>,
    url_roles: DashMap<String, Timed<RoleContext>>,
    slice_queries: DashMap<(String, String), Timed<String>>,
    wikidata: DashMap<String, Timed<Vec<String>>>,
    peps_json: DashMap<String, Timed<String>>,
    sec_tickers: DashMap<String, Timed<String>>,
}

impl EngineCache {
    pub fn new() -> Self {
        Self {
            search_ttl: Duration::from_secs(600),
            doc_ttl: Duration::from_secs(600),
            searches: DashMap::new(),
            docs: DashMap::new(),
            parsed: DashMap::new(),
            slices: DashMap::new(),
            auth_cookies: DashMap::new(),
            url_roles: DashMap::new(),
            slice_queries: DashMap::new(),
            wikidata: DashMap::new(),
            peps_json: DashMap::new(),
            sec_tickers: DashMap::new(),
        }
    }

    pub fn has_search(&self, key: &str) -> bool {
        self.searches
            .get(key)
            .map(|e| e.inserted.elapsed() < self.search_ttl)
            .unwrap_or(false)
    }

    pub fn get_search(&self, key: &str) -> Option<Vec<FindResult>> {
        self.searches.get(key).and_then(|e| {
            if e.inserted.elapsed() < self.search_ttl {
                Some(e.value.clone())
            } else {
                None
            }
        })
    }

    pub fn put_search(&self, key: String, val: Vec<FindResult>) {
        if self.searches.len() > 2000 {
            self.searches.clear();
        }
        self.searches.insert(
            key,
            Timed {
                value: val,
                inserted: Instant::now(),
            },
        );
    }

    pub fn get_doc(&self, key: &str) -> Option<FetchedDoc> {
        self.docs.get(key).and_then(|e| {
            if e.inserted.elapsed() < self.doc_ttl {
                Some(e.value.clone())
            } else {
                None
            }
        })
    }

    pub fn put_doc(&self, key: String, doc: FetchedDoc) {
        if self.docs.len() > 500 {
            self.docs.clear();
        }
        self.docs.insert(
            key,
            Timed {
                value: doc,
                inserted: Instant::now(),
            },
        );
    }

    pub fn has_parsed(&self, key: &str) -> bool {
        self.parsed
            .get(key)
            .map(|e| e.inserted.elapsed() < self.doc_ttl)
            .unwrap_or(false)
    }

    pub fn get_parsed(&self, key: &str) -> Option<ParsedDoc> {
        self.parsed.get(key).and_then(|e| {
            if e.inserted.elapsed() < self.doc_ttl {
                Some(e.value.clone())
            } else {
                None
            }
        })
    }

    pub fn put_parsed(&self, key: String, parsed: ParsedDoc) {
        if self.parsed.len() > 500 {
            self.parsed.clear();
        }
        self.parsed.insert(
            key,
            Timed {
                value: parsed,
                inserted: Instant::now(),
            },
        );
    }

    pub fn has_slice(&self, url_key: &str, slice_id: &str) -> bool {
        self.slices
            .get(&(url_key.to_string(), slice_id.to_string()))
            .map(|e| e.inserted.elapsed() < self.doc_ttl)
            .unwrap_or(false)
    }

    pub fn get_slice(&self, url_key: &str, slice_id: &str) -> Option<StoredSlice> {
        self.slices
            .get(&(url_key.to_string(), slice_id.to_string()))
            .and_then(|e| {
                if e.inserted.elapsed() < self.doc_ttl {
                    Some(e.value.clone())
                } else {
                    None
                }
            })
    }

    pub fn put_slice(&self, url_key: &str, slice: StoredSlice) {
        if self.slices.len() > 15_000 {
            self.slices.clear();
        }
        self.slices.insert(
            (url_key.to_string(), slice.slice_id.clone()),
            Timed {
                value: slice,
                inserted: Instant::now(),
            },
        );
    }

    pub fn record_slice_query(&self, url_key: &str, slice_id: &str, query_hash: String) {
        if self.slice_queries.len() > 20_000 {
            self.slice_queries.clear();
        }
        self.slice_queries.insert(
            (url_key.to_string(), slice_id.to_string()),
            Timed {
                value: query_hash,
                inserted: Instant::now(),
            },
        );
    }

    pub fn get_slice_query(&self, url_key: &str, slice_id: &str) -> Option<String> {
        self.slice_queries
            .get(&(url_key.to_string(), slice_id.to_string()))
            .and_then(|e| {
                if e.inserted.elapsed() < self.doc_ttl {
                    Some(e.value.clone())
                } else {
                    None
                }
            })
    }

    pub fn get_auth_cookie(&self, key: &str) -> Option<String> {
        self.auth_cookies.get(key).and_then(|e| {
            if e.inserted.elapsed() < Duration::from_secs(900) {
                Some(e.value.clone())
            } else {
                None
            }
        })
    }

    pub fn put_auth_cookie(&self, key: String, cookie: String) {
        self.auth_cookies.insert(
            key,
            Timed {
                value: cookie,
                inserted: Instant::now(),
            },
        );
    }

    pub fn remove_auth_cookie(&self, key: &str) {
        self.auth_cookies.remove(key);
    }

    /// Persist role context from `/find` so `/inspect` and `/open` preserve persona awareness
    /// even though `agent-search/1` omits `role` on `/inspect` and `/open` requests!
    pub fn record_url_role(&self, url: &str, ctx: RoleContext) {
        if self.url_roles.len() > 2000 {
            self.url_roles.clear();
        }
        let norm = url.trim().trim_end_matches('/').to_lowercase();
        self.url_roles.insert(
            norm,
            Timed {
                value: ctx,
                inserted: Instant::now(),
            },
        );
    }

    pub fn get_url_role(&self, url: &str) -> Option<RoleContext> {
        let norm = url.trim().trim_end_matches('/').to_lowercase();
        self.url_roles.get(&norm).and_then(|e| {
            if e.inserted.elapsed() < self.search_ttl {
                Some(e.value.clone())
            } else {
                None
            }
        })
    }

    pub fn get_wikidata(&self, key: &str) -> Option<Vec<String>> {
        self.wikidata.get(key).and_then(|e| {
            if e.inserted.elapsed() < Duration::from_secs(3600) {
                Some(e.value.clone())
            } else {
                None
            }
        })
    }

    pub fn put_wikidata(&self, key: String, facts: Vec<String>) {
        if self.wikidata.len() > 1000 {
            self.wikidata.clear();
        }
        self.wikidata.insert(
            key,
            Timed {
                value: facts,
                inserted: Instant::now(),
            },
        );
    }

    pub fn get_peps_json(&self) -> Option<String> {
        self.peps_json.get("peps").map(|e| e.value.clone())
    }

    pub fn put_peps_json(&self, raw: String) {
        self.peps_json.insert(
            "peps".to_string(),
            Timed {
                value: raw,
                inserted: Instant::now(),
            },
        );
    }

    pub fn get_sec_tickers(&self) -> Option<String> {
        self.sec_tickers.get("tickers").map(|e| e.value.clone())
    }

    pub fn put_sec_tickers(&self, raw: String) {
        self.sec_tickers.insert(
            "tickers".to_string(),
            Timed {
                value: raw,
                inserted: Instant::now(),
            },
        );
    }
}
