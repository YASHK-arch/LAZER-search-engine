use crate::cache::EngineCache;
use crate::search::Candidate;
use once_cell::sync::Lazy;
use regex::Regex;
use reqwest::header::USER_AGENT;
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;

const SEC_UA: &str = "LazerSearch research@lazer-search.dev";

static YEAR_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(?:FY\s*|\b)(20[0-2]\d)\b").unwrap());

#[derive(Debug, Deserialize)]
struct TickerEntry {
    cik_str: u64,
    ticker: String,
    title: String,
}

#[derive(Debug, Deserialize)]
struct SubmissionsResp {
    filings: Option<FilingsBlock>,
}

#[derive(Debug, Deserialize)]
struct ArchiveFile {
    name: String,
}

#[derive(Debug, Deserialize)]
struct FilingsBlock {
    recent: Option<RecentFilings>,
    #[serde(default)]
    files: Vec<ArchiveFile>,
}

#[derive(Debug, Deserialize)]
struct RecentFilings {
    form: Vec<String>,
    #[serde(rename = "accessionNumber")]
    accession_number: Vec<String>,
    #[serde(rename = "filingDate")]
    filing_date: Vec<String>,
    #[serde(rename = "reportDate")]
    report_date: Vec<String>,
    #[serde(rename = "primaryDocument")]
    primary_document: Vec<String>,
}

/// Returns true if the query appears to ask about an SEC filing / 10-K / annual report / balance sheet.
pub fn is_sec_query(query: &str) -> bool {
    let q = query.to_lowercase();
    q.contains("10-k")
        || q.contains("10k")
        || q.contains("10-q")
        || q.contains("form 10")
        || q.contains("annual report")
        || q.contains("balance sheet")
        || q.contains("statements of financial position")
        || q.contains("consolidated balance")
        || q.contains("sec.gov")
        || q.contains("edgar")
        || (q.contains("fy20") && (q.contains("assets") || q.contains("goodwill") || q.contains("inventories") || q.contains("property, plant") || q.contains("deferred tax") || q.contains("cash")))
}

pub async fn search_sec_edgar(
    client: &Client,
    cache: &EngineCache,
    query: &str,
) -> Vec<Candidate> {
    if !is_sec_query(query) {
        return Vec::new();
    }

    let mut out = Vec::new();

    // Extract target fiscal year if present (handles "FY2019", "FY 2023", "2018 10-K", "December 31, 2023")
    let mut target_years: Vec<u32> = YEAR_RE
        .captures_iter(query)
        .filter_map(|c| c[1].parse::<u32>().ok())
        .collect();
    target_years.sort_unstable();
    target_years.dedup();
    // Primary filing year is the NEWEST year mentioned (e.g., "December 31, 2023 and 2022" -> 2023 10-K!)
    // unless query explicitly says "FY2019" / "2019 10-K" / "2018 10-K"
    static PRIMARY_FY_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)(?:FY\s*(20[0-2]\d)|(20[0-2]\d)\s*(?:form\s*)?10-k|(20[0-2]\d)\s+annual\s+report)").unwrap());
    let primary_year: Option<u32> = PRIMARY_FY_RE
        .captures(query)
        .and_then(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)))
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .or_else(|| target_years.last().copied());

    // 1. Resolve company CIK from official SEC company_tickers.json
    if let Some((cik, company_name)) = resolve_company_cik(client, cache, query).await {
        if let Some(mut filings) = fetch_10k_filings_for_cik(client, cik, &company_name, &target_years, primary_year, query).await {
            out.append(&mut filings);
        }
    }

    out
}

async fn resolve_company_cik(
    client: &Client,
    cache: &EngineCache,
    query: &str,
) -> Option<(u64, String)> {
    let raw_json = if let Some(cached) = cache.get_sec_tickers() {
        cached
    } else {
        let resp = client
            .get("https://www.sec.gov/files/company_tickers.json")
            .header(USER_AGENT, SEC_UA)
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .ok()?;
        let txt = resp.text().await.ok()?;
        if txt.len() > 1000 {
            cache.put_sec_tickers(txt.clone());
        }
        txt
    };

    let map: HashMap<String, TickerEntry> = serde_json::from_str(&raw_json).ok()?;
    let q_low = query.to_lowercase();

    // Normalize common corporate suffixes out for clean matching
    let q_clean = q_low
        .replace("'s", "")
        .replace("’s", "")
        .replace("inc.", "")
        .replace("corp.", "")
        .replace("corporation", "")
        .replace("company", "");

    // Well-known ticker/alias shortcuts for unambiguous matching when full legal name differs
    let known_aliases: &[(&str, &str)] = &[
        ("ibm", "IBM"),
        ("international business machines", "IBM"),
        ("boeing", "BA"),
        ("costco", "COST"),
        ("apple", "AAPL"),
        ("intel", "INTC"),
        ("microsoft", "MSFT"),
        ("best buy", "BBY"),
        ("starbucks", "SBUX"),
        ("alphabet", "GOOGL"),
        ("google", "GOOGL"),
        ("amazon", "AMZN"),
        ("meta platforms", "META"),
        ("nvidia", "NVDA"),
        ("tesla", "TSLA"),
        ("walmart", "WMT"),
        ("target", "TGT"),
        ("oracle", "ORCL"),
        ("cisco", "CSCO"),
        ("visa", "V"),
        ("mastercard", "MA"),
        ("paypal", "PYPL"),
        ("square", "XYZ"),
        ("block inc", "XYZ"),
        ("nvidia", "NVDA"),
        ("coca-cola", "KO"),
        ("netflix", "NFLX"),
        ("adobe", "ADBE"),
        ("salesforce", "CRM"),
        ("jpmorgan", "JPM"),
        ("johnson & johnson", "JNJ"),
        ("exxon", "XOM"),
        ("chevron", "CVX"),
        ("pfizer", "PFE"),
        ("pepsico", "PEP"),
        ("nike", "NKE"),
        ("disney", "DIS"),
        ("mcdonald", "MCD"),
        ("home depot", "HD"),
        ("ford motor", "F"),
        ("general motors", "GM"),
    ];

    let q_words: std::collections::HashSet<&str> = q_clean
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|w| !w.is_empty())
        .collect();
    for (alias, ticker) in known_aliases {
        let matched = if alias.contains(' ') || alias.contains('&') || alias.contains('-') {
            q_low.contains(alias)
        } else {
            q_words.contains(alias)
        };
        if matched {
            if let Some(entry) = map.values().find(|e| e.ticker.eq_ignore_ascii_case(ticker)) {
                return Some((entry.cik_str, entry.title.clone()));
            }
        }
    }

    // General fuzzy match across all ~10,000 SEC registrants
    let mut best: Option<(usize, u64, String)> = None;
    for entry in map.values() {
        let title_low = entry.title.to_lowercase();
        let core = title_low
            .split(&[' ', ',', '.', '/'][..])
            .filter(|w| {
                w.len() >= 3
                    && !matches!(
                        *w,
                        "inc" | "corp" | "corporation" | "company" | "co" | "ltd" | "plc" | "llc" | "holdings" | "group" | "the" | "and"
                    )
            })
            .collect::<Vec<_>>();
        if core.is_empty() {
            continue;
        }
        let matched = core.iter().filter(|w| q_clean.contains(**w)).count();
        if matched == core.len() || (core.len() >= 2 && matched >= 2) {
            let score = matched * 10 + core[0].len();
            if best.as_ref().map(|b| score > b.0).unwrap_or(true) {
                best = Some((score, entry.cik_str, entry.title.clone()));
            }
        }
    }

    best.map(|(_, cik, title)| (cik, title))
}

async fn fetch_10k_filings_for_cik(
    client: &Client,
    cik: u64,
    company_name: &str,
    target_years: &[u32],
    primary_year: Option<u32>,
    query: &str,
) -> Option<Vec<Candidate>> {
    let url = format!("https://data.sec.gov/submissions/CIK{:010}.json", cik);
    let resp = client
        .get(&url)
        .header(USER_AGENT, SEC_UA)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .ok()?;
    let sub: SubmissionsResp = resp.json().await.ok()?;
    let filings_block = sub.filings?;
    let mut batches: Vec<RecentFilings> = Vec::new();
    if let Some(recent) = filings_block.recent {
        batches.push(recent);
    }

    let mut matches: Vec<(i32, Candidate)> = Vec::new();
    let wants_bs = {
        let ql = query.to_lowercase();
        ql.contains("balance sheet")
            || ql.contains("financial position")
            || ql.contains("assets")
            || ql.contains("goodwill")
            || ql.contains("inventories")
            || ql.contains("inventory")
            || ql.contains("property, plant")
            || ql.contains("deferred tax")
            || ql.contains("cash and cash equivalents")
    };

    // If an exact target year wasn't found in recent filings, also fetch first historical submissions archive!
    let has_exact_in_recent = !target_years.is_empty()
        && batches.iter().any(|b| {
            b.form.iter().zip(b.report_date.iter()).any(|(f, rd)| {
                (f == "10-K" || f == "10-K/A")
                    && rd
                        .get(0..4)
                        .and_then(|s| s.parse::<u32>().ok())
                        .map(|y| target_years.contains(&y))
                        .unwrap_or(false)
            })
        });
    if !target_years.is_empty() && !has_exact_in_recent {
        if let Some(first_archive) = filings_block.files.first() {
            let arch_url = format!("https://data.sec.gov/submissions/{}", first_archive.name);
            if let Ok(ar) = client
                .get(&arch_url)
                .header(USER_AGENT, SEC_UA)
                .timeout(Duration::from_secs(7))
                .send()
                .await
            {
                if let Ok(arch_batch) = ar.json::<RecentFilings>().await {
                    batches.push(arch_batch);
                }
            }
        }
    }

    for recent in &batches {
        let n = recent
            .form
            .len()
            .min(recent.accession_number.len())
            .min(recent.filing_date.len())
            .min(recent.report_date.len())
            .min(recent.primary_document.len());

        for i in 0..n {
            if recent.form[i] != "10-K" && recent.form[i] != "10-K/A" {
                continue;
            }
            let report_date = &recent.report_date[i];
            let filing_date = &recent.filing_date[i];
            let rep_year: u32 = report_date.get(0..4).and_then(|s| s.parse().ok()).unwrap_or(0);
            let fil_year: u32 = filing_date.get(0..4).and_then(|s| s.parse().ok()).unwrap_or(0);

            let mut year_score = if let Some(py) = primary_year {
                if rep_year == py {
                    200
                } else if target_years.contains(&rep_year) {
                    // Comparative year mentioned in prompt (e.g. 2022 in a 2023 annual report) — rank strictly below primary!
                    80
                } else if rep_year == py + 1 || fil_year == py {
                    30
                } else {
                    continue;
                }
            } else {
                rep_year as i32
            };

            if recent.form[i] == "10-K" {
                year_score += 10;
            }

            let acc_no_dashes = recent.accession_number[i].replace('-', "");
            let base_dir = format!(
                "https://www.sec.gov/Archives/edgar/data/{}/{}/",
                cik, acc_no_dashes
            );
            let primary_url = format!("{}{}", base_dir, recent.primary_document[i]);

            if wants_bs && year_score >= 190 {
                if let Some((r_url, r_title)) = resolve_filing_summary_report(client, &base_dir, query).await {
                    matches.push((
                        year_score + 40,
                        Candidate {
                            url: r_url,
                            title: format!("{} FY{} Form 10-K - {}", company_name, rep_year, r_title),
                            snippet: format!(
                                "Official SEC EDGAR {} Form 10-K financial statement ({}) for period ending {} (filed {}).",
                                company_name, r_title, report_date, filing_date
                            ),
                            date: Some(filing_date.clone()),
                            source: "sec_edgar_report".to_string(),
                            base_trust: 0.99,
                            extra_boost: 95.0,
                        },
                    ));
                }
            }

            matches.push((
                year_score,
                Candidate {
                    url: primary_url,
                    title: format!("{} FY{} Form {}", company_name, rep_year, recent.form[i]),
                    snippet: format!(
                        "Official SEC EDGAR {} Form {} for period ending {} (filed {}).",
                        company_name, recent.form[i], report_date, filing_date
                    ),
                    date: Some(filing_date.clone()),
                    source: "sec_edgar".to_string(),
                    base_trust: 0.96,
                    extra_boost: if year_score >= 190 { 65.0 } else { 10.0 },
                },
            ));
        }
    }

    matches.sort_by(|a, b| b.0.cmp(&a.0));
    Some(matches.into_iter().take(4).map(|(_, c)| c).collect())
}

/// Reads SEC EDGAR FilingSummary.xml in the filing directory to find the exact Balance Sheet report (e.g. R4.htm).
pub async fn resolve_filing_summary_report(
    client: &Client,
    base_dir: &str,
    query: &str,
) -> Option<(String, String)> {
    let summary_url = format!("{}FilingSummary.xml", base_dir);
    let resp = client
        .get(&summary_url)
        .header(USER_AGENT, SEC_UA)
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let xml = resp.text().await.ok()?;

    // Extract <Report> blocks with <ShortName> and <HtmlFileName>
    static REPORT_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?s)<Report[^>]*>(.*?)</Report>").unwrap());
    static SHORT_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?s)<ShortName>(.*?)</ShortName>").unwrap());
    static HTML_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?s)<HtmlFileName>(.*?)</HtmlFileName>").unwrap());

    let q_low = query.to_lowercase();
    let mut best: Option<(i32, String, String)> = None;

    for cap in REPORT_RE.captures_iter(&xml) {
        let block = &cap[1];
        let short = SHORT_RE
            .captures(block)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        let html = HTML_RE
            .captures(block)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        if short.is_empty() || html.is_empty() {
            continue;
        }
        let sl = short.to_lowercase();
        // Exclude parenthetical / details / tables notes when user wants the face of the balance sheet!
        let is_parenthetical = sl.contains("parenthetical");
        let is_detail = sl.contains("details") || sl.contains("tables") || sl.contains("policies");

        let mut score = 0i32;
        if sl.contains("balance sheet") || sl.contains("financial position") {
            score += 50;
            if sl.contains("consolidated") {
                score += 15;
            }
            if is_parenthetical {
                score -= 35;
            }
            if is_detail {
                score -= 40;
            }
        } else if (q_low.contains("income") || q_low.contains("operations") || q_low.contains("revenue"))
            && (sl.contains("operations") || sl.contains("income") || sl.contains("earnings"))
            && !is_detail
            && !is_parenthetical
        {
            score += 45;
        } else if q_low.contains("cash flow") && sl.contains("cash flow") && !is_detail {
            score += 45;
        }

        if score > 20 && best.as_ref().map(|b| score > b.0).unwrap_or(true) {
            best = Some((score, format!("{}{}", base_dir, html), short));
        }
    }

    best.map(|(_, u, t)| (u, t))
}
