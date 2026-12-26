use once_cell::sync::Lazy;
use regex::Regex;

static ISO_DATE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b((?:19|20)\d{2})-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])\b").unwrap());
static URL_DATE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"/((?:19|20)\d{2})/(0[1-9]|1[0-2])/(0[1-9]|[12]\d|3[01])(?:/|$)").unwrap());
static META_DATE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?i)(?:article:published_time|article:modified_time|datePublished|dateModified|pubdate|DC\.date\.issued|last-modified|dcterms\.modified|dcterms\.issued)["'\s:=]+["']?((?:19|20)\d{2}-\d{2}-\d{2})"#,
    )
    .unwrap()
});
static TIME_TAG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)<time[^>]+datetime=["']((?:19|20)\d{2}-\d{2}-\d{2})"#).unwrap());
static TEXT_MONTH_DAY_YEAR_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(January|February|March|April|May|June|July|August|September|October|November|December|Jan|Feb|Mar|Apr|Jun|Jul|Aug|Sep|Sept|Oct|Nov|Dec)\.?\s+(\d{1,2}),?\s+((?:19|20)\d{2})\b",
    )
    .unwrap()
});
static TEXT_DAY_MONTH_YEAR_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(\d{1,2})\s+(January|February|March|April|May|June|July|August|September|October|November|December|Jan|Feb|Mar|Apr|Jun|Jul|Aug|Sep|Sept|Oct|Nov|Dec)\.?,?\s+((?:19|20)\d{2})\b",
    )
    .unwrap()
});

/// UTF-8 safe byte prefix slicer — never panics on multibyte characters.
pub fn safe_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

pub fn normalize_date_str(raw: &str) -> Option<String> {
    if let Some(c) = ISO_DATE_RE.captures(raw) {
        return Some(format!("{}-{}-{}", &c[1], &c[2], &c[3]));
    }
    if let Some(c) = TEXT_MONTH_DAY_YEAR_RE.captures(raw) {
        let m = month_num(&c[1])?;
        let d: u32 = c[2].parse().ok()?;
        let y: u32 = c[3].parse().ok()?;
        if (1..=31).contains(&d) {
            return Some(format!("{:04}-{:02}-{:02}", y, m, d));
        }
    }
    if let Some(c) = TEXT_DAY_MONTH_YEAR_RE.captures(raw) {
        let d: u32 = c[1].parse().ok()?;
        let m = month_num(&c[2])?;
        let y: u32 = c[3].parse().ok()?;
        if (1..=31).contains(&d) {
            return Some(format!("{:04}-{:02}-{:02}", y, m, d));
        }
    }
    None
}

pub fn extract_date(
    html: &str,
    plain_text: &str,
    last_modified: Option<&str>,
    url: &str,
) -> Option<String> {
    // 1. Structured HTML meta / JSON-LD dates
    if !html.is_empty() {
        let head = safe_prefix(html, 30_000);
        if let Some(c) = META_DATE_RE.captures(head) {
            return Some(c[1].to_string());
        }
        if let Some(c) = TIME_TAG_RE.captures(head) {
            return Some(c[1].to_string());
        }
    }

    // 2. URL date pattern (/YYYY/MM/DD/)
    if let Some(c) = URL_DATE_RE.captures(url) {
        return Some(format!("{}-{}-{}", &c[1], &c[2], &c[3]));
    }

    // 3. Prominent dates in top 2500 bytes of visible text
    let top_text = safe_prefix(plain_text, 2500);
    if let Some(d) = normalize_date_str(top_text) {
        return Some(d);
    }

    // 4. HTTP Last-Modified header (e.g. "Wed, 21 Oct 2025 07:28:00 GMT")
    if let Some(lm) = last_modified {
        if let Some(d) = normalize_date_str(lm) {
            return Some(d);
        }
    }

    None
}

/// Detect outdated, superseded, repealed, or end-of-life banners/notices.
pub fn detect_outdated_signals(
    _html: &str,
    plain_text: &str,
    _date: Option<&str>,
) -> Option<String> {
    let head = safe_prefix(plain_text, 4000).to_lowercase();

    let patterns: &[(&str, &str)] = &[
        ("has been superseded", "Document indicates it has been superseded by a newer version"),
        ("superseded by", "Document indicates it is superseded by a newer version"),
        ("replaced by", "Document indicates it has been replaced by a newer notice or version"),
        ("this document is outdated", "Page explicitly warns it is outdated"),
        ("this version is no longer supported", "Documentation is for an unsupported/end-of-life version"),
        ("unsupported version", "Documentation is for an unsupported version"),
        ("end of life", "Page references an end-of-life release"),
        ("has been repealed", "Document indicates provision has been repealed"),
        ("repealed by", "Document indicates provision was repealed"),
        ("suspended until", "Document notes a suspension period"),
        ("amended by", "Document notes subsequent amendments"),
        ("obsoleted by", "Specification has been obsoleted by a newer RFC/version"),
    ];

    for (pat, msg) in patterns {
        if head.contains(pat) {
            return Some((*msg).to_string());
        }
    }

    None
}

fn month_num(m: &str) -> Option<u32> {
    match m.to_lowercase().trim_end_matches('.') {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}
