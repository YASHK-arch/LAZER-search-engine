use serde::{Deserialize, Serialize};

pub const CONTRACT_VERSION: &str = "agent-search/1";
pub const MAX_FIND_BYTES: usize = 60_000; // safely below 65,536
pub const MAX_INSPECT_BYTES: usize = 60_000; // safely below 65,536
pub const MAX_OPEN_BYTES: usize = 240_000; // safely below 262,144

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Account {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub login_url: String,
    #[serde(default)]
    pub cookie: String,
}

impl Account {
    pub fn has_credentials(&self) -> bool {
        !self.cookie.trim().is_empty()
            || (!self.login_url.trim().is_empty()
                && (!self.username.trim().is_empty() || !self.password.trim().is_empty()))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Freshness {
    pub max_age_days: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub search_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FindRequest {
    pub contract: String,
    pub query: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub freshness: Option<Freshness>,
    #[serde(default)]
    pub source: Option<Source>,
    #[serde(default)]
    pub account: Option<Account>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindResult {
    pub url: String,
    pub title: String,
    pub date: Option<String>,
    pub trust: f64,
    pub why: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FindResponse {
    pub results: Vec<FindResult>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InspectRequest {
    pub contract: String,
    pub url: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub account: Option<Account>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SliceKind {
    Section,
    Table,
    Chart,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutlineSlice {
    pub slice_id: String,
    pub kind: SliceKind,
    pub title: String,
    pub tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Warning {
    pub code: String,
    pub detail: String,
}

impl Warning {
    pub fn new(code: &str, detail: impl Into<String>) -> Self {
        let valid = match code {
            "login_required" | "not_found" | "outdated" | "injection" | "partial" | "other" => code,
            _ => "other",
        };
        let mut d = detail.into();
        truncate_chars(&mut d, 295);
        Self {
            code: valid.to_string(),
            detail: d,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectResponse {
    pub outline: Vec<OutlineSlice>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OpenRequest {
    pub contract: String,
    pub url: String,
    pub slice_id: String,
    #[serde(default)]
    pub account: Option<Account>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenResponse {
    pub slice_id: String,
    pub kind: SliceKind,
    pub content: String,
    pub date: Option<String>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorResponse {
    pub error: ErrorBody,
}

impl ErrorResponse {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        let valid = match code {
            "unsupported" | "blocked" | "not_found" | "internal" => code,
            _ => "internal",
        };
        Self {
            error: ErrorBody {
                code: valid.to_string(),
                message: message.into(),
            },
        }
    }
}

pub fn truncate_chars(s: &mut String, max_chars: usize) {
    if s.chars().count() <= max_chars {
        return;
    }
    let idx = s
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    s.truncate(idx);
}

pub fn clamp_trust(v: f64) -> f64 {
    let clamped = if v.is_nan() { 0.5 } else { v.clamp(0.0, 1.0) };
    (clamped * 100.0).round() / 100.0
}

pub fn sanitize_slice_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(180));
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':') {
            out.push(c);
        } else if c.is_whitespace() || c == '/' {
            if !out.ends_with('-') && !out.is_empty() {
                out.push('-');
            }
        }
        if out.len() >= 180 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "slice".to_string()
    } else {
        trimmed
    }
}
