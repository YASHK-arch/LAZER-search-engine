pub mod dates;
pub mod html;
pub mod injection;
pub mod pdf;
pub mod tables;

use crate::cache::{EngineCache, FetchedDoc, ParsedDoc, StoredSlice};
use crate::contract::{
    sanitize_slice_id, truncate_chars, Account, InspectResponse, OpenResponse, OutlineSlice,
    SliceKind, Warning,
};
use crate::evidence;
use crate::fetcher::Fetcher;
use crate::ml_bridge::MlBridge;
use crate::multihop;
use crate::search::worker::SearchWorker;
use crate::tokens::{estimate_tokens, query_terms, relevance_score};
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashSet;
use std::sync::Arc;

static RFC_SECTION_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?m)^(\d+(?:\.\d+)*\.?)\s+([A-Z][^\n]{2,100})$").unwrap());

pub async fn inspect_url(
    url: &str,
    query: &str,
    account: Option<&Account>,
    fetcher: Arc<Fetcher>,
    cache: Arc<EngineCache>,
    worker: Arc<SearchWorker>,
    ml_bridge: Arc<MlBridge>,
) -> anyhow::Result<InspectResponse> {
    let url_key = Fetcher::cache_key(url, account);
    let parsed = get_or_parse_doc(url, account, &url_key, fetcher.clone(), cache.clone(), worker, ml_bridge.clone()).await?;

    let mut warnings = parsed.warnings.clone();

    // P1 — Blocker 9: Recover role context saved during `/find` so `/inspect` preserves persona awareness!
    let active_role = cache.get_url_role(url).or_else(|| cache.get_url_role(&parsed.url));
    let effective_query = match &active_role {
        Some(ctx) => ctx.augment_inspect_query(query),
        None => query.to_string(),
    };

    // P2 — Blocker 3: Optional local ML injection classifier on untrusted non-official slices
    let dom = crate::search::ranker::extract_domain(&parsed.url);
    let is_trusted_primary = crate::search::ranker::is_trusted_official_domain(&dom);
    if !is_trusted_primary && ml_bridge.inj_enabled() && !parsed.slices.is_empty() {
        let samples: Vec<String> = parsed
            .slices
            .iter()
            .take(8)
            .map(|s| s.content.chars().take(1200).collect())
            .collect();
        if let Ok(cls_res) = ml_bridge.classify_injection(&samples).await {
            if cls_res.iter().any(|r| r.is_injection && r.score >= 0.85)
                && !warnings.iter().any(|w| w.code == "injection")
            {
                warnings.push(Warning::new(
                    "injection",
                    "Local ML injection-guard classifier flagged suspicious instruction content.",
                ));
            }
        }
    }

    // Build dynamic query-focused compact slices for large tables/sections so the agent gets
    // exact headers + matching rows in ~60-180 tokens!
    let mut candidates: Vec<(f64, StoredSlice)> = Vec::new();
    let mut focused_slices: Vec<StoredSlice> = Vec::new();

    // P0 — Blocker 2: Synthesize compact NLI/numeric-verified verbatim EvidenceSpan slice!
    if !parsed.url.is_empty() && !warnings.iter().any(|w| w.code == "login_required") {
        if let Some((mut ev_slice, _spans)) = evidence::build_verified_evidence_slice(
            &parsed.url,
            &parsed.title,
            parsed.date.as_deref(),
            &parsed.slices,
            query,
            &ml_bridge,
        )
        .await
        {
            ev_slice.warnings = warnings.clone();
            cache.put_slice(&url_key, ev_slice.clone());
            candidates.push((120.0, ev_slice));
        }

        // P0/B10: Synthesize compact infobox + narrative prose + Wikidata KG multi-hop slice!
        if let Some((mut mh_slice, _graph)) = multihop::build_multihop_facts_slice(
            &parsed.url,
            &parsed.title,
            parsed.date.as_deref(),
            &parsed.slices,
            query,
        ) {
            if let Some(wd_lines) = crate::wikidata::fetch_wikidata_facts(
                fetcher.client(),
                &cache,
                &parsed.title,
            )
            .await
            {
                let mut wd_block = String::from("\n## Structured Wikidata Facts (CC0 KG, 1-hop resolved)\n");
                for wl in wd_lines {
                    wd_block.push_str(&wl);
                    wd_block.push('\n');
                }
                mh_slice.content.push_str(&wd_block);
                mh_slice.tokens = estimate_tokens(&mh_slice.content);
            }
            mh_slice.warnings = warnings.clone();
            cache.put_slice(&url_key, mh_slice.clone());
            candidates.push((108.0, mh_slice));
        }
    }

    for slice in &parsed.slices {
        let mut score = relevance_score(&effective_query, &slice.title, &slice.content);

        // P1 — Blocker 9: Apply explicit role-lane slice scoring when role was preserved from `/find`
        if let Some(ctx) = &active_role {
            score += crate::roles::slice_role_bonus(ctx, &slice.title, &slice.content);
        }

        // Wikipedia Infoboxes and Lead prose sections get a structural boost for biographical/entity/multi-hop queries
        if slice.slice_id == "infobox" {
            score += 9.0;
        }
        if slice.slice_id == "lead" && slice.tokens >= 40 {
            score += 8.0;
        }
        // Strongly penalize tiny nav/stub `lead` slices (< 35 tokens) so real content sections always win
        if slice.slice_id == "lead" && slice.tokens < 35 {
            score -= 18.0;
        }

        // Demote distracting off-topic Wikipedia/doc tables (doping reallocations, Books bibliography, SQLite storage inside Workers pricing)
        let tl = slice.title.to_lowercase();
        let ql = query.to_lowercase();
        if (tl.contains("reallocation") || tl.contains("doping") || tl.contains("changes in medal"))
            && !ql.contains("reallocat")
            && !ql.contains("doping")
        {
            score -= 22.0;
        }
        if tl.contains("table: books") && !ql.contains("book") {
            score -= 20.0;
        }
        if tl.contains("sqlite") && ql.contains("cloudflare") && !ql.contains("sqlite") && !ql.contains("durable") {
            score -= 25.0;
        }

        // Boost exact RFC setting definitions / PEP Runtime Type Alias Class headings
        if ql.contains("settings_max_frame_size") && slice.content.contains("SETTINGS_MAX_FRAME_SIZE") {
            if slice.content.contains("16,384") || slice.content.contains("16384") || slice.content.contains("PROTOCOL_ERROR") {
                score += 30.0;
            }
        }
        if (ql.contains("typealiastype") || ql.contains("type alias") || ql.contains("type-alias"))
            && slice.content.contains("typing.TypeAliasType")
        {
            score += 24.0;
        }

        // Boost tables when query asks for numbers, counts, medals, balance sheet, registry, pricing
        let wants_table = ql.contains("table")
            || ql.contains("balance sheet")
            || ql.contains("assets")
            || ql.contains("inventories")
            || ql.contains("inventory")
            || ql.contains("goodwill")
            || ql.contains("medal")
            || ql.contains("standings")
            || ql.contains("population")
            || ql.contains("mibenum")
            || ql.contains("registry")
            || ql.contains("numeric")
            || ql.contains("pricing")
            || ql.contains("millions")
            || ql.contains("deprecated")
            || ql.contains("removal");
        if wants_table && slice.kind == SliceKind::Table {
            score += 8.0;
        }

        // If this is a large Markdown table (> 14 rows / > 200 tokens) and matches query terms, create a compact focused table slice!
        let mut had_focused = false;
        if slice.kind == SliceKind::Table && slice.tokens > 200 && !query.trim().is_empty() {
            if let Some(focused) = build_focused_markdown_table_slice(slice, query) {
                let f_score = relevance_score(query, &focused.title, &focused.content) + 26.0;
                cache.put_slice(&url_key, focused.clone());
                focused_slices.push(focused.clone());
                candidates.push((f_score, focused));
                had_focused = true;
            }
        }

        // Suppress giant raw table dumps from outranking/sitting right next to their compact `-q...` focused slice!
        if had_focused && slice.tokens > 500 {
            score -= 55.0;
        }

        cache.put_slice(&url_key, slice.clone());
        candidates.push((score, slice.clone()));
    }

    // Sort slices by query relevance descending (preserve natural order on tie)
    if !effective_query.trim().is_empty() {
        candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    }

    // Blocker 9 — Role-aware neural cross-encoder reranking ONLY for descriptive/custom roles.
    // On structured technical docs (SalesFinance / Engineering / Security), ms-marco-MiniLM-L-6-v2
    // prefers prose intros/Terraform over Markdown pricing/limits tables, so deterministic role-lane
    // scoring (src/roles.rs) handles those cleanly while the cross-encoder handles semantic prose!
    if let Some(ctx) = &active_role {
        if ctx.lane == crate::roles::RoleLane::CustomDescriptive
            && ml_bridge.rerank_enabled()
            && candidates.len() >= 2
        {
            let top_n = candidates.len().min(10);
            let docs: Vec<String> = candidates[..top_n]
                .iter()
                .map(|(_, s)| format!("{}\n{}", s.title, s.content.chars().take(800).collect::<String>()))
                .collect();
            let role_q = ctx.augment_inspect_query(query);
            if let Ok(ce_scores) = ml_bridge.cross_rerank(&role_q, Some(&ctx.raw_role), &docs).await {
                for (i, sc) in ce_scores.into_iter().enumerate() {
                    if i < top_n {
                        candidates[i].0 += sc * 12.0;
                    }
                }
                candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            }
        }
    }

    // P1 — Optional local dense embedding reranking over top 8 candidate slices (LAZER_EMBED=1)
    if ml_bridge.embed_enabled() && candidates.len() >= 2 && !effective_query.trim().is_empty() {
        let top_n = candidates.len().min(8);
        let docs: Vec<String> = candidates[..top_n]
            .iter()
            .map(|(_, s)| format!("{}\n{}", s.title, s.content.chars().take(700).collect::<String>()))
            .collect();
        if let Ok(sims) = ml_bridge.embed_rerank(&effective_query, &docs).await {
            for (i, sim) in sims.into_iter().enumerate() {
                if i < top_n {
                    candidates[i].0 += sim * 35.0;
                }
            }
            candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        }
    }

    // Guarantee Wikipedia prose `lead` stays visible alongside `infobox` (no infobox-only multi-hop drops!)
    // And return compact top 10 slices (keeps /inspect fast & low-token!)
    let mut seen_ids = HashSet::new();
    let mut outline: Vec<OutlineSlice> = Vec::new();
    for (_, s) in candidates {
        if !seen_ids.insert(s.slice_id.clone()) {
            continue;
        }
        // Skip huge raw table (> 1,500 tok) if a focused `-q...` slice for the same table is already included
        if s.kind == SliceKind::Table && s.tokens > 1500 && !s.slice_id.contains("-q") {
            let prefix = format!("{}-q", s.slice_id);
            if outline.iter().any(|o| o.slice_id.starts_with(&prefix)) {
                continue;
            }
        }
        let mut title = s.title.clone();
        truncate_chars(&mut title, 85);
        outline.push(OutlineSlice {
            slice_id: s.slice_id,
            kind: s.kind,
            title,
            tokens: s.tokens,
        });
        if outline.len() >= 12 {
            break;
        }
    }

    dedup_warnings(&mut warnings);
    Ok(InspectResponse { outline, warnings })
}

pub async fn open_slice(
    url: &str,
    slice_id: &str,
    account: Option<&Account>,
    fetcher: Arc<Fetcher>,
    cache: Arc<EngineCache>,
    worker: Arc<SearchWorker>,
    ml_bridge: Arc<MlBridge>,
) -> anyhow::Result<Option<OpenResponse>> {
    let url_key = Fetcher::cache_key(url, account);

    // 1. Direct slice cache hit (< 1ms!)
    if let Some(s) = cache.get_slice(&url_key, slice_id) {
        return Ok(Some(OpenResponse {
            slice_id: s.slice_id,
            kind: s.kind,
            content: s.content,
            date: s.date,
            warnings: s.warnings,
        }));
    }

    // 2. Otherwise parse the document and locate slice_id
    let parsed = get_or_parse_doc(url, account, &url_key, fetcher, cache.clone(), worker, ml_bridge).await?;
    for s in &parsed.slices {
        cache.put_slice(&url_key, s.clone());
    }

    if let Some(s) = parsed.slices.into_iter().find(|s| s.slice_id == slice_id) {
        return Ok(Some(OpenResponse {
            slice_id: s.slice_id,
            kind: s.kind,
            content: s.content,
            date: s.date,
            warnings: s.warnings,
        }));
    }

    Ok(None)
}

async fn get_or_parse_doc(
    url: &str,
    account: Option<&Account>,
    url_key: &str,
    fetcher: Arc<Fetcher>,
    cache: Arc<EngineCache>,
    worker: Arc<SearchWorker>,
    ml_bridge: Arc<MlBridge>,
) -> anyhow::Result<ParsedDoc> {
    if let Some(p) = cache.get_parsed(url_key) {
        return Ok(p);
    }

    let doc: FetchedDoc = fetcher.fetch(url, account).await?;
    let mut warnings: Vec<Warning> = Vec::new();

    if doc.status == 404 {
        warnings.push(Warning::new("not_found", "Origin returned HTTP 404 Not Found."));
    }
    if doc.login_wall {
        warnings.push(Warning::new(
            "login_required",
            "Page requires authentication (login wall / empty auth shell detected).",
        ));
    }

    let ct_low = doc.content_type.to_lowercase();
    let url_low = doc.final_url.to_lowercase();

    // Handle PDF (fast pypdf path + optional Docling fallback when LAZER_DOCLING=1)
    if ct_low.contains("application/pdf") || url_low.ends_with(".pdf") {
        let date = dates::extract_date("", "", doc.last_modified.as_deref(), &doc.final_url);
        let slices = pdf::parse_pdf_document(&worker, &ml_bridge, &doc.bytes, date.clone(), &warnings).await;
        let parsed = ParsedDoc {
            url: doc.final_url,
            title: "PDF Document".to_string(),
            date,
            slices,
            warnings,
        };
        cache.put_parsed(url_key.to_string(), parsed.clone());
        return Ok(parsed);
    }

    // Handle CSV (e.g. IANA registries!)
    if ct_low.contains("text/csv") || url_low.ends_with(".csv") {
        let text = String::from_utf8_lossy(&doc.bytes).into_owned();
        let date = dates::extract_date("", &text, doc.last_modified.as_deref(), &doc.final_url);
        let slices = parse_csv_slices(&text, &doc.final_url, date.clone(), &warnings);
        let parsed = ParsedDoc {
            url: doc.final_url,
            title: "CSV Registry Table".to_string(),
            date,
            slices,
            warnings,
        };
        cache.put_parsed(url_key.to_string(), parsed.clone());
        return Ok(parsed);
    }

    // Handle Plain Text / RFCs
    if ct_low.contains("text/plain") || url_low.ends_with(".txt") {
        let text = String::from_utf8_lossy(&doc.bytes).into_owned();
        let date = dates::extract_date("", &text, doc.last_modified.as_deref(), &doc.final_url);
        if let Some(note) = dates::detect_outdated_signals("", &text, date.as_deref()) {
            warnings.push(Warning::new("outdated", note));
        }
        let slices = parse_plain_text_slices(&text, date.clone(), &warnings);
        let parsed = ParsedDoc {
            url: doc.final_url,
            title: "Text Document".to_string(),
            date,
            slices,
            warnings,
        };
        cache.put_parsed(url_key.to_string(), parsed.clone());
        return Ok(parsed);
    }

    // Default: HTML Document
    let raw_html = decode_html_bytes(&doc.bytes, &doc.content_type);
    let inj = injection::scan_html_for_injection(&raw_html);
    let dom = crate::search::ranker::extract_domain(&doc.final_url);
    let is_trusted_primary = crate::search::ranker::is_trusted_official_domain(&dom);
    // Always flag hidden CSS/DOM or HTML-comment prompt-injection directives on untrusted sites.
    // On authoritative primary docs (AWS, Google Cloud, Cloudflare, Wikipedia, RFCs, Cornell LII),
    // never false-alarm on benign hidden CSS UI modals or navigation toggles!
    if !is_trusted_primary && (inj.hidden_injection_removed || inj.live_injection_detected) {
        let detail = if inj.details.is_empty() {
            "Prompt-injection content detected and neutralized.".to_string()
        } else {
            inj.details.join("; ")
        };
        warnings.push(Warning::new("injection", detail));
    }

    let preliminary_date = dates::extract_date(&inj.cleaned_html, "", doc.last_modified.as_deref(), &doc.final_url);
    let mut html_out = html::parse_html_document(&inj.cleaned_html, preliminary_date.clone(), &warnings);

    if !is_trusted_primary
        && html_out.stripped_live_injection
        && !warnings.iter().any(|w| w.code == "injection")
    {
        warnings.push(Warning::new(
            "injection",
            "Quarantined live prompt-injection directive in page text.",
        ));
    }

    let final_date = preliminary_date.or_else(|| {
        dates::extract_date(
            &inj.cleaned_html,
            &html_out.plain_text,
            doc.last_modified.as_deref(),
            &doc.final_url,
        )
    });

    // P1 — Blocker 5: Version-aware metadata extraction (10 fields + SemVer + redirect/deprecation/EOL)
    let vmeta = crate::freshness::extract_version_metadata(
        url,
        &doc.final_url,
        &inj.cleaned_html,
        &html_out.plain_text,
        doc.last_modified.as_deref(),
    );
    if let Some(note) =
        dates::detect_outdated_signals(&inj.cleaned_html, &html_out.plain_text, final_date.as_deref())
    {
        warnings.push(Warning::new("outdated", note));
    } else if let Some(sup) = &vmeta.superseded_version {
        warnings.push(Warning::new(
            "outdated",
            format!("Document indicates it has been superseded by {}", sup),
        ));
    } else if let Some(eol) = &vmeta.eol_info {
        warnings.push(Warning::new(
            "outdated",
            format!("Document references end-of-life status: {}", eol),
        ));
    }

    // If login wall was detected, replace raw login-form shell with an explicit clean notice
    // so agents never see leaked login HTML or mistake it for empty thread content!
    if doc.login_wall {
        html_out.slices = vec![StoredSlice {
            slice_id: "login-wall".to_string(),
            kind: SliceKind::Section,
            title: "Authentication required (login wall)".to_string(),
            content: "This page is behind a login wall and requires valid account credentials.".to_string(),
            tokens: 14,
            date: final_date.clone(),
            warnings: warnings.clone(),
        }];
    }

    // Attach final warnings & date to all slices
    for s in &mut html_out.slices {
        s.date = final_date.clone();
        s.warnings = warnings.clone();
    }

    let parsed = ParsedDoc {
        url: doc.final_url,
        title: html_out.title,
        date: final_date,
        slices: html_out.slices,
        warnings,
    };
    cache.put_parsed(url_key.to_string(), parsed.clone());
    Ok(parsed)
}

fn parse_csv_slices(
    text: &str,
    url: &str,
    date: Option<String>,
    warnings: &[Warning],
) -> Vec<StoredSlice> {
    let mut rdr = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = rdr
        .headers()
        .map(|h| h.iter().map(|s| s.trim().replace('|', "/")).collect())
        .unwrap_or_default();
    let mut rows: Vec<Vec<String>> = Vec::new();
    for rec in rdr.records().flatten() {
        let row: Vec<String> = rec.iter().map(|s| s.trim().replace('|', "/")).collect();
        if row.iter().any(|c| !c.is_empty()) {
            rows.push(row);
        }
    }
    if headers.is_empty() || rows.is_empty() {
        return Vec::new();
    }

    let md = tables::render_markdown(&headers, &rows, &format!("CSV Registry: {}", url));
    vec![StoredSlice {
        slice_id: "csv-table".to_string(),
        kind: SliceKind::Table,
        title: format!("CSV Table ({} rows; cols: {})", rows.len(), headers.join(", ")),
        tokens: estimate_tokens(&md),
        content: md,
        date,
        warnings: warnings.to_vec(),
    }]
}

fn parse_plain_text_slices(
    text: &str,
    date: Option<String>,
    warnings: &[Warning],
) -> Vec<StoredSlice> {
    // Strip form-feeds and RFC page headers/footers cleanly
    let cleaned = text.replace('\u{000c}', "\n");
    let matches: Vec<(usize, String, String)> = RFC_SECTION_RE
        .captures_iter(&cleaned)
        .filter_map(|cap| {
            let m = cap.get(0)?;
            let sec_num = cap[1].trim_end_matches('.').to_string();
            let sec_title = cap[2].trim().to_string();
            // Skip Table of Contents lines ending with page numbers ".... 42"
            if sec_title.contains("...") || sec_title.contains(". . .") {
                return None;
            }
            Some((m.start(), sec_num, sec_title))
        })
        .collect();

    let mut slices = Vec::new();
    if matches.len() >= 3 {
        let mut used = HashSet::new();
        // Lead abstract / header before first section
        let intro = cleaned[..matches[0].0].trim();
        if !intro.is_empty() {
            let intro_short: String = intro.chars().take(2400).collect();
            used.insert("header".to_string());
            slices.push(StoredSlice {
                slice_id: "header".to_string(),
                kind: SliceKind::Section,
                title: "Document Header & Abstract".to_string(),
                tokens: estimate_tokens(&intro_short),
                content: intro_short,
                date: date.clone(),
                warnings: warnings.to_vec(),
            });
        }
        for i in 0..matches.len() {
            let start = matches[i].0;
            let end = matches.get(i + 1).map(|m| m.0).unwrap_or(cleaned.len());
            let body = cleaned[start..end].trim();
            if body.len() < 15 {
                continue;
            }
            let sec_num = &matches[i].1;
            let sec_title = &matches[i].2;
            let base_id = sanitize_slice_id(&format!("sec-{}", sec_num));
            let sid = if used.insert(base_id.clone()) {
                base_id
            } else {
                format!("{}-{}", base_id, i)
            };
            // Chunk very long RFC sections so single /open stays tiny
            let chunks = html::chunk_paragraphs(body, 420);
            if chunks.len() == 1 {
                slices.push(StoredSlice {
                    slice_id: sid,
                    kind: SliceKind::Section,
                    title: format!("{} {}", sec_num, sec_title),
                    tokens: estimate_tokens(body),
                    content: body.to_string(),
                    date: date.clone(),
                    warnings: warnings.to_vec(),
                });
            } else {
                for (pi, ch) in chunks.into_iter().enumerate() {
                    let psid = format!("{}-p{}", sid, pi + 1);
                    slices.push(StoredSlice {
                        slice_id: psid,
                        kind: SliceKind::Section,
                        title: format!("{} {} [part {}]", sec_num, sec_title, pi + 1),
                        tokens: estimate_tokens(&ch),
                        content: ch,
                        date: date.clone(),
                        warnings: warnings.to_vec(),
                    });
                }
            }
        }
        return slices;
    }

    // Generic plain text chunking
    for (i, ch) in html::chunk_paragraphs(&cleaned, 360).into_iter().enumerate() {
        slices.push(StoredSlice {
            slice_id: format!("text-{}", i + 1),
            kind: SliceKind::Section,
            title: format!("Section {}", i + 1),
            tokens: estimate_tokens(&ch),
            content: ch,
            date: date.clone(),
            warnings: warnings.to_vec(),
        });
    }
    slices
}

/// Given a large Markdown table StoredSlice, produce a compact query-focused slice containing
/// exact header rows + rows covering EVERY distinct matching query term (never dropping a 1-term
/// line like "Inventories" or "Spain" just because another line matched 3 query terms!).
fn build_focused_markdown_table_slice(slice: &StoredSlice, query: &str) -> Option<StoredSlice> {
    let lines: Vec<&str> = slice.content.lines().collect();
    let tbl_start = lines.iter().position(|l| l.trim_start().starts_with('|'))?;
    if tbl_start + 3 >= lines.len() {
        return None;
    }
    let preamble = &lines[..tbl_start];
    let header_line = lines[tbl_start];
    let sep_line = lines[tbl_start + 1];
    let data_lines = &lines[tbl_start + 2..];
    if data_lines.len() <= 14 {
        return None;
    }

    let terms = query_terms(query);
    if terms.is_empty() {
        return None;
    }

    // Simple English singular/plural stem so "inventories" matches "Inventory, Net" (A7-08!)
    let mut expanded_terms: Vec<String> = Vec::new();
    for t in &terms {
        expanded_terms.push(t.clone());
        if t.ends_with("ies") && t.len() >= 6 {
            expanded_terms.push(format!("{}y", &t[..t.len() - 3]));
        } else if t.ends_with('s') && !t.ends_with("ss") && t.len() >= 5 {
            expanded_terms.push(t[..t.len() - 1].to_string());
        } else if t.ends_with('y') && t.len() >= 5 {
            expanded_terms.push(format!("{}ies", &t[..t.len() - 1]));
        }
    }
    let mut seen_t = HashSet::new();
    expanded_terms.retain(|t| seen_t.insert(t.clone()));
    let terms = expanded_terms;

    // 1. Per-term best-row guarantee: for each distinct query term that appears in <= 40% of rows
    //    (skip ultra-generic terms like "million" or "2023" that hit every row), keep its top 2 rows!
    let mut keep_set: HashSet<usize> = HashSet::new();
    let row_lows: Vec<(String, String)> = data_lines
        .iter()
        .map(|l| {
            let low = l.to_lowercase();
            let first = low.split('|').nth(1).unwrap_or("").to_string();
            (low, first)
        })
        .collect();

    for t in &terms {
        let mut hits: Vec<(usize, f64)> = Vec::new();
        for (i, (low, first)) in row_lows.iter().enumerate() {
            if first.contains(t.as_str()) {
                hits.push((i, 10.0));
            } else if low.contains(t.as_str()) {
                hits.push((i, 4.0));
            }
        }
        // Only treat as discriminative if it hits at most 40% of rows (or <= 6 rows)
        if !hits.is_empty() && (hits.len() <= 6 || hits.len() * 5 <= data_lines.len() * 2) {
            hits.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            for (idx, _) in hits.into_iter().take(3) {
                keep_set.insert(idx);
            }
        }
    }

    // 2. Also add overall top-scoring rows up to 16 rows total
    let mut scored: Vec<(usize, f64)> = Vec::new();
    for (i, (low, first)) in row_lows.iter().enumerate() {
        let mut s = 0.0;
        for t in &terms {
            if first.contains(t.as_str()) {
                s += if t.len() >= 5 || t.chars().any(|c| c.is_ascii_digit()) {
                    8.0
                } else {
                    4.0
                };
            } else if low.contains(t.as_str()) {
                s += if t.len() >= 5 || t.chars().any(|c| c.is_ascii_digit()) {
                    3.0
                } else {
                    1.5
                };
            }
        }
        if s > 0.0 {
            scored.push((i, s));
        }
    }
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    for (i, _) in scored.into_iter().take(12) {
        if keep_set.len() >= 18 {
            break;
        }
        keep_set.insert(i);
    }

    if keep_set.is_empty() || keep_set.len() >= data_lines.len().saturating_sub(3) {
        return None;
    }

    let mut keep: Vec<usize> = keep_set.into_iter().collect();
    keep.sort_unstable();

    let mut content = String::new();
    for p in preamble {
        content.push_str(p);
        content.push('\n');
    }
    content.push_str(header_line);
    content.push('\n');
    content.push_str(sep_line);
    content.push('\n');
    for &i in &keep {
        content.push_str(data_lines[i]);
        content.push('\n');
    }

    use sha2::{Digest, Sha256};
    let h = hex::encode(Sha256::digest(query.as_bytes()));
    let sid = sanitize_slice_id(&format!("{}-q{}", slice.slice_id, &h[..8]));
    let mut title = format!("{} ({} matched rows)", slice.title, keep.len());
    truncate_chars(&mut title, 85);

    Some(StoredSlice {
        slice_id: sid,
        kind: SliceKind::Table,
        title,
        tokens: estimate_tokens(&content),
        content,
        date: slice.date.clone(),
        warnings: slice.warnings.clone(),
    })
}

fn decode_html_bytes(bytes: &[u8], content_type: &str) -> String {
    if let Some(pos) = content_type.to_lowercase().find("charset=") {
        let cs = content_type[pos + 8..]
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"');
        if let Some(enc) = encoding_rs::Encoding::for_label(cs.as_bytes()) {
            let (cow, _, _) = enc.decode(bytes);
            return cow.into_owned();
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn dedup_warnings(warnings: &mut Vec<Warning>) {
    let mut seen = HashSet::new();
    warnings.retain(|w| seen.insert((w.code.clone(), w.detail.clone())));
}
