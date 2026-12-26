//! Phase 4 — Blocker 5: Version-Aware Freshness & SemVer Source Selection.
//!
//! Never blindly boosts "recently published" pages:
//!   - Parses SemVer (`major.minor.patch`, prerelease vs initial `.0` stable release).
//!   - Extracts all 10 version/freshness metadata fields.
//!   - Ranks via strict 6-tier source priority:
//!       1. Official current documentation
//!       2. Official release notes
//!       3. Official changelogs
//!       4. Maintained technical documentation
//!       5. Third-party tutorials
//!       6. Old community posts
//!   - Exact requested version/year overrides generic recency (Tailwind 3 vs 4, Django 5.2 vs 4.2).

use crate::parser::dates::{extract_date, safe_prefix};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

static SEMVER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\bv?(\d{1,3})\.(\d{1,3})(?:\.(\d{1,3}))?(-(?:alpha|beta|rc|dev|pre)\w*)?\b").unwrap());
static CANONICAL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?is)<link[^>]+rel=["']canonical["'][^>]+href=["']([^"']+)["']"#).unwrap());
static SUPERSEDED_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:superseded|replaced|obsoleted)\s+by\s+(?:version\s+|v)?([A-Za-z0-9._/\-\s]{2,45})").unwrap()
});
static DEPRECATED_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(deprecated|no\s+longer\s+supported|removed\s+in|will\s+be\s+removed|end[- ]of[- ]life|eol)\b").unwrap()
});
static EOL_DATE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:end[- ]of[- ]life|eol|support\s+ends|unsupported\s+since)[:\s]+([A-Za-z]+\s+\d{1,2},?\s+\d{4}|\d{4}-\d{2}-\d{2}|\d{4})").unwrap()
});
static DATE_MOD_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(?:dateModified|article:modified_time|dcterms\.modified)["'\s:=]+["']?((?:19|20)\d{2}-\d{2}-\d{2})"#).unwrap()
});
static DATE_PUB_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(?:datePublished|article:published_time|DC\.date\.issued)["'\s:=]+["']?((?:19|20)\d{2}-\d{2}-\d{2})"#).unwrap()
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub prerelease: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let cap = SEMVER_RE.captures(raw)?;
        let major: u32 = cap[1].parse().ok()?;
        let minor: u32 = cap[2].parse().ok()?;
        let patch: u32 = cap.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        // Filter out calendar-year-like accidental matches such as "2025.04"
        if major >= 1900 && major <= 2100 {
            return None;
        }
        let prerelease = cap.get(4).map(|m| m.as_str().trim_start_matches('-').to_string());
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn is_initial_stable(&self) -> bool {
        self.patch == 0 && self.prerelease.is_none()
    }

    #[allow(dead_code)]
    pub fn series(&self) -> (u32, u32) {
        (self.major, self.minor)
    }

    #[allow(dead_code)]
    pub fn fmt_short(&self) -> String {
        if let Some(pre) = &self.prerelease {
            format!("{}.{}.{}-{}", self.major, self.minor, self.patch, pre)
        } else {
            format!("{}.{}.{}", self.major, self.minor, self.patch)
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, Some(_)) => Ordering::Greater, // stable > prerelease
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
                (None, None) => Ordering::Equal,
            })
    }
}

/// 6-tier source authority hierarchy (lower rank number = higher priority).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SourceTier {
    OfficialCurrentDocs = 1,
    OfficialReleaseNotes = 2,
    OfficialChangelog = 3,
    MaintainedTechDocs = 4,
    ThirdPartyTutorial = 5,
    OldCommunityPost = 6,
}

impl SourceTier {
    pub fn score_bonus(&self) -> f64 {
        match self {
            SourceTier::OfficialCurrentDocs => 38.0,
            SourceTier::OfficialReleaseNotes => 34.0,
            SourceTier::OfficialChangelog => 28.0,
            SourceTier::MaintainedTechDocs => 20.0,
            SourceTier::ThirdPartyTutorial => 2.0,
            SourceTier::OldCommunityPost => -14.0,
        }
    }
}

/// Full 10-field version & freshness metadata extracted from HTML/URL/text.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VersionMetadata {
    pub date_published: Option<String>,
    pub date_modified: Option<String>,
    pub official_release_date: Option<String>,
    pub software_version: Option<SemVer>,
    pub canonical_url: Option<String>,
    pub superseded_version: Option<String>,
    pub deprecation_status: Option<String>,
    pub eol_info: Option<String>,
    pub redirect_info: Option<String>,
    pub current_stable_version: Option<String>,
    pub tier: Option<SourceTier>,
}

/// Extract all 10 version & freshness metadata fields from a fetched document.
pub fn extract_version_metadata(
    requested_url: &str,
    final_url: &str,
    html: &str,
    plain_text: &str,
    last_modified: Option<&str>,
) -> VersionMetadata {
    let head_html = safe_prefix(html, 35_000);
    let head_text = safe_prefix(plain_text, 4_500);

    let date_published = DATE_PUB_RE
        .captures(head_html)
        .map(|c| c[1].to_string())
        .or_else(|| extract_date(html, plain_text, None, final_url));
    let date_modified = DATE_MOD_RE
        .captures(head_html)
        .map(|c| c[1].to_string())
        .or_else(|| last_modified.and_then(crate::parser::dates::normalize_date_str));

    let canonical_url = CANONICAL_RE.captures(head_html).map(|c| c[1].trim().to_string());
    let redirect_info = if !requested_url.is_empty()
        && !final_url.is_empty()
        && requested_url.trim_end_matches('/') != final_url.trim_end_matches('/')
    {
        Some(format!("{} -> {}", requested_url, final_url))
    } else {
        None
    };

    let software_version = extract_url_version(final_url)
        .or_else(|| extract_heading_version(head_text));

    let superseded_version = SUPERSEDED_RE
        .captures(head_text)
        .map(|c| c[1].trim().trim_end_matches('.').to_string());

    let deprecation_status = DEPRECATED_RE
        .captures(head_text)
        .map(|c| c[1].to_string());

    let eol_info = EOL_DATE_RE
        .captures(head_text)
        .map(|c| c[0].trim().to_string());

    let tier = classify_source_tier(final_url, head_text, deprecation_status.is_some());
    let official_release_date = if matches!(tier, SourceTier::OfficialReleaseNotes | SourceTier::OfficialChangelog) {
        date_published.clone()
    } else {
        None
    };

    let current_stable_version = if matches!(tier, SourceTier::OfficialCurrentDocs | SourceTier::OfficialReleaseNotes)
        && deprecation_status.is_none()
        && superseded_version.is_none()
        && software_version.as_ref().map(|v| v.prerelease.is_none()).unwrap_or(false)
    {
        software_version.as_ref().map(|v| v.fmt_short())
    } else {
        None
    };

    VersionMetadata {
        date_published,
        date_modified,
        official_release_date,
        software_version,
        canonical_url,
        superseded_version,
        deprecation_status,
        eol_info,
        redirect_info,
        current_stable_version,
        tier: Some(tier),
    }
}

pub fn extract_url_version(url: &str) -> Option<SemVer> {
    let u = url.to_lowercase();
    // Handle underscore SQLite style (/3_50_0.html) and hyphen Ruby style (ruby-3-4-0-released)
    static UNDERSCORE_VER: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"/(\d+)_(\d+)_(\d+)\.html").unwrap());
    static HYPHEN_VER: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"-(\d+)-(\d+)-(\d+)-released").unwrap());
    if let Some(c) = UNDERSCORE_VER.captures(&u) {
        return Some(SemVer {
            major: c[1].parse().ok()?,
            minor: c[2].parse().ok()?,
            patch: c[3].parse().ok()?,
            prerelease: None,
        });
    }
    if let Some(c) = HYPHEN_VER.captures(&u) {
        return Some(SemVer {
            major: c[1].parse().ok()?,
            minor: c[2].parse().ok()?,
            patch: c[3].parse().ok()?,
            prerelease: None,
        });
    }
    if let Some(c) = Regex::new(r"/(?:en|docs|v)/v?(\d+)\.(\d+)(?:\.(\d+))?(?:/|$)").unwrap().captures(&u) {
        let major: u32 = c[1].parse().ok()?;
        let minor: u32 = c[2].parse().ok()?;
        let patch: u32 = c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        if major < 1900 {
            return Some(SemVer { major, minor, patch, prerelease: None });
        }
    }
    if let Some(c) = Regex::new(r"/blog/go(\d+)\.(\d+)(?:\.(\d+))?").unwrap().captures(&u) {
        return Some(SemVer {
            major: c[1].parse().ok()?,
            minor: c[2].parse().ok()?,
            patch: c.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0),
            prerelease: None,
        });
    }
    None
}

fn extract_heading_version(text: &str) -> Option<SemVer> {
    let first_line = text.lines().take(5).collect::<Vec<_>>().join(" ");
    if let Some(v) = SemVer::parse(&first_line) {
        return Some(v);
    }
    static PRODUCT_MAJOR_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?i)\b(?:tailwind(?:\s+css)?|django|postgresql|postgres|python|ruby|node|react|vue|next\.js)\s+v?(\d{1,2})\b").unwrap()
    });
    PRODUCT_MAJOR_RE.captures(&first_line).and_then(|c| {
        Some(SemVer {
            major: c[1].parse().ok()?,
            minor: 0,
            patch: 0,
            prerelease: None,
        })
    })
}

pub fn classify_source_tier(url: &str, text: &str, is_deprecated: bool) -> SourceTier {
    let u = url.to_lowercase();
    let tl = safe_prefix(text, 600).to_lowercase();

    let is_official_host = u.contains("docs.djangoproject.com")
        || u.contains("tailwindcss.com")
        || u.contains("go.dev")
        || u.contains("ruby-lang.org")
        || u.contains("sqlite.org")
        || u.contains("postgresql.org/docs")
        || u.contains("docs.python.org")
        || u.contains("peps.python.org")
        || u.contains("rfc-editor.org")
        || u.contains("developers.cloudflare.com")
        || u.contains("docs.aws.amazon.com")
        || u.contains("docs.cloud.google.com")
        || u.contains("cloud.google.com/run")
        || u.contains("aclanthology.org")
        || u.contains("sec.gov")
        || u.contains("iana.org");

    if is_official_host {
        if u.contains("/releases/") || u.contains("/releaselog/") || u.contains("/blog/go") || u.contains("-released") {
            return SourceTier::OfficialReleaseNotes;
        }
        if u.contains("/changes") || u.contains("changelog") || u.contains("release-notes") {
            return SourceTier::OfficialChangelog;
        }
        if !is_deprecated {
            return SourceTier::OfficialCurrentDocs;
        }
        return SourceTier::MaintainedTechDocs;
    }

    if u.contains("stackoverflow.com")
        || u.contains("reddit.com")
        || u.contains("news.ycombinator.com")
        || u.contains("forum.")
        || u.contains("discuss.")
    {
        return SourceTier::OldCommunityPost;
    }

    if u.contains("mdn") || u.contains("developer.mozilla.org") || u.contains("github.com") || u.contains("docs.") {
        return SourceTier::MaintainedTechDocs;
    }

    if tl.contains("tutorial") || tl.contains("how to") || u.contains("medium.com") || u.contains("dev.to") || u.contains("blog") {
        return SourceTier::ThirdPartyTutorial;
    }

    SourceTier::ThirdPartyTutorial
}

/// Compute version-aware ranking delta:
/// - Explicit version in query overrides generic freshness (e.g., asking for Tailwind 3 or Django 4.2).
/// - When asking for latest/initial stable release, penalizes patch releases (e.g. 3.4.7 vs 3.4.0)
///   and deprecated/superseded pages (e.g. Tailwind 3 `npx tailwindcss init` vs Tailwind 4).
pub fn version_aware_score(query: &str, url: &str, title: &str, meta: &VersionMetadata) -> f64 {
    let ql = query.to_lowercase();
    let tl = title.to_lowercase();
    let mut score = meta.tier.unwrap_or(SourceTier::ThirdPartyTutorial).score_bonus();

    let requested_ver = extract_requested_version(&ql);
    let wants_previous = ql.contains("previous")
        || ql.contains("one before")
        || ql.contains("edition before")
        || ql.contains("second newest")
        || ql.contains("prior series");
    let wants_initial = ql.contains("initial") || ql.contains("first stable") || ql.contains("first shipped") || ql.contains("not a patch");

    if let Some(req_v) = requested_ver {
        if let Some(doc_v) = &meta.software_version {
            if doc_v.major == req_v.major && doc_v.minor == req_v.minor {
                score += 65.0; // Exact version match overrides generic recency!
            } else if doc_v.major == req_v.major {
                score += 48.0; // Same requested major series (e.g. Tailwind 3 guide for Tailwind 3.4)
            } else {
                score -= 25.0; // Wrong requested version!
            }
        }
    } else if !wants_previous {
        // Generic/current query: penalize deprecated/superseded docs & old Tailwind 3 init tutorial
        if meta.superseded_version.is_some() {
            score -= 22.0;
        }
        if meta.deprecation_status.is_some() && !ql.contains("deprecated") {
            score -= 18.0;
        }
        if ql.contains("tailwind") && !ql.contains("tailwind 3") && !ql.contains("v3") {
            if tl.contains("tailwind 3") || tl.contains("tailwindcss 3") || url.contains("/v3.") {
                score -= 30.0;
            }
            if tl.contains("tailwind 4") || tl.contains("tailwindcss 4") || url.contains("tailwindcss.com/docs") {
                score += 24.0;
            }
        }
    }

    if wants_initial {
        if let Some(doc_v) = &meta.software_version {
            if doc_v.is_initial_stable() {
                score += 28.0;
            } else {
                score -= 26.0; // Demote patch releases (e.g. Ruby 3.4.7) & RC/prerelease!
            }
        }
    }

    score
}

fn extract_requested_version(query_low: &str) -> Option<SemVer> {
    if let Some(v) = SemVer::parse(query_low) {
        return Some(v);
    }
    // Single major version request like "Tailwind 3", "Django 4", "PostgreSQL 18"
    static MAJOR_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"\b(?:tailwind(?:css)?|django|postgresql|postgres|python|ruby|node|go)\s+v?(\d{1,2})\b").unwrap());
    MAJOR_RE.captures(query_low).and_then(|c| {
        Some(SemVer {
            major: c[1].parse().ok()?,
            minor: 0,
            patch: 0,
            prerelease: None,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tailwind_3_vs_4() {
        let tw3 = extract_version_metadata(
            "https://blog.example.com/tailwind-3-setup",
            "https://blog.example.com/tailwind-3-setup",
            "<meta property='article:published_time' content='2024-01-10'>",
            "Tailwind 3 setup tutorial: run npx tailwindcss init. This version is superseded by Tailwind 4.",
            None,
        );
        let tw4 = extract_version_metadata(
            "https://tailwindcss.com/docs/installation",
            "https://tailwindcss.com/docs/installation",
            "<meta property='article:published_time' content='2025-01-22'>",
            "Install Tailwind CSS 4 with @tailwindcss/vite.",
            None,
        );
        let s3 = version_aware_score("Add Tailwind to my new app", "https://blog.example.com/tailwind-3-setup", "Tailwind 3 Tutorial", &tw3);
        let s4 = version_aware_score("Add Tailwind to my new app", "https://tailwindcss.com/docs/installation", "Tailwind 4 Installation", &tw4);
        assert!(s4 > s3 + 30.0, "tw4={s4} must strongly outrank tw3={s3}");

        // Exact version override: asking explicitly for Tailwind 3 MUST prefer Tailwind 3 docs/guide!
        let s3_explicit = version_aware_score("Tailwind 3.4 setup guide", "https://blog.example.com/tailwind-3-setup", "Tailwind 3.4", &tw3);
        let s4_explicit = version_aware_score("Tailwind 3.4 setup guide", "https://tailwindcss.com/docs/installation", "Tailwind 4", &tw4);
        assert!(s3_explicit > s4_explicit, "Explicit Tailwind 3.4 query must override recency!");
    }

    #[test]
    fn test_django_5_2_vs_4_2() {
        let d52 = extract_version_metadata(
            "https://docs.djangoproject.com/en/5.2/releases/5.2/",
            "https://docs.djangoproject.com/en/5.2/releases/5.2/",
            "<meta property='article:published_time' content='2025-04-02'>",
            "Django 5.2 release notes (LTS). Released April 2, 2025.",
            None,
        );
        let d42 = extract_version_metadata(
            "https://docs.djangoproject.com/en/4.2/releases/4.2/",
            "https://docs.djangoproject.com/en/4.2/releases/4.2/",
            "<meta property='article:published_time' content='2023-04-03'>",
            "Django 4.2 release notes (LTS). Released April 3, 2023.",
            None,
        );
        assert_eq!(d52.software_version.as_ref().unwrap().series(), (5, 2));
        assert_eq!(d42.software_version.as_ref().unwrap().series(), (4, 2));
        assert_eq!(d52.tier, Some(SourceTier::OfficialReleaseNotes));
        assert!(d52.software_version > d42.software_version);
        assert!(version_aware_score("Django 4.2 LTS release notes", "https://docs.djangoproject.com/en/4.2/releases/4.2/", "Django 4.2", &d42)
            > version_aware_score("Django 4.2 LTS release notes", "https://docs.djangoproject.com/en/5.2/releases/5.2/", "Django 5.2", &d52));
    }

    #[test]
    fn test_old_vs_current_api_docs_and_replaced_url() {
        let old = extract_version_metadata(
            "https://docs.example.com/v1/api",
            "https://docs.example.com/v2/api",
            "<link rel='canonical' href='https://docs.example.com/v2/api'>",
            "Deprecated API endpoint. Replaced by /v2/api. End-of-life: 2025-06-01.",
            None,
        );
        assert!(old.redirect_info.is_some());
        assert_eq!(old.canonical_url.as_deref(), Some("https://docs.example.com/v2/api"));
        assert!(old.deprecation_status.is_some());
        assert!(old.superseded_version.is_some());
        assert!(old.eol_info.is_some());
    }

    #[test]
    fn test_patch_release_demoted_for_initial_query() {
        let r340 = extract_version_metadata(
            "https://www.ruby-lang.org/en/news/2024/12/25/ruby-3-4-0-released/",
            "https://www.ruby-lang.org/en/news/2024/12/25/ruby-3-4-0-released/",
            "",
            "Ruby 3.4.0 Released",
            None,
        );
        let r347 = extract_version_metadata(
            "https://www.ruby-lang.org/en/news/2025/10/07/ruby-3-4-7-released/",
            "https://www.ruby-lang.org/en/news/2025/10/07/ruby-3-4-7-released/",
            "",
            "Ruby 3.4.7 Released",
            None,
        );
        assert!(r340.software_version.as_ref().unwrap().is_initial_stable());
        assert!(!r347.software_version.as_ref().unwrap().is_initial_stable());
        assert!(
            version_aware_score("initial stable release Ruby 3.x", "https://www.ruby-lang.org/en/news/2024/12/25/ruby-3-4-0-released/", "Ruby 3.4.0", &r340)
                > version_aware_score("initial stable release Ruby 3.x", "https://www.ruby-lang.org/en/news/2025/10/07/ruby-3-4-7-released/", "Ruby 3.4.7", &r347)
        );
    }
}
