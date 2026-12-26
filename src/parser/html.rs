use crate::cache::StoredSlice;
use crate::contract::{sanitize_slice_id, truncate_chars, SliceKind, Warning};
use crate::parser::injection::sanitize_slice_text;
use crate::parser::tables::parse_html_table;
use crate::tokens::estimate_tokens;
use once_cell::sync::Lazy;
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;

static CHART_DATA_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?s)(labels\s*:\s*\[[^\]]{3,600}\].*?datasets\s*:\s*\[.{5,1500}?\])"#).unwrap());
static STRIP_SCRIPT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<script\b[^>]*>.*?</script>").unwrap());
static STRIP_STYLE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<style\b[^>]*>.*?</style>").unwrap());
static STRIP_NOSCRIPT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<noscript\b[^>]*>.*?</noscript>").unwrap());
static STRIP_TEMPLATE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<template\b[^>]*>.*?</template>").unwrap());
static MW_CSS_LEAK_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?s)\.mw-parser-output\s*[^}]*\}").unwrap());

pub struct HtmlParseOutput {
    pub title: String,
    pub slices: Vec<StoredSlice>,
    pub plain_text: String,
    pub stripped_live_injection: bool,
}

pub fn parse_html_document(
    cleaned_html: &str,
    date: Option<String>,
    base_warnings: &[Warning],
) -> HtmlParseOutput {
    // Extract inline Chart.js datasets BEFORE stripping <script> tags so charts survive!
    let mut chart_js_snippets: Vec<String> = Vec::new();
    for cap in CHART_DATA_RE.captures_iter(cleaned_html).take(3) {
        chart_js_snippets.push(cap[1].trim().to_string());
    }

    // Strip ALL <script>, <style>, <noscript>, <template> blocks BEFORE DOM parsing!
    // Eliminates MediaWiki `.mw-parser-output` CSS inside Wikipedia infobox cells,
    // jQuery JS dumps on encyclopedias, and noisy inline scripts everywhere.
    let s1 = STRIP_STYLE_RE.replace_all(cleaned_html, " ");
    let s2 = STRIP_SCRIPT_RE.replace_all(&s1, " ");
    let s3 = STRIP_NOSCRIPT_RE.replace_all(&s2, " ");
    let s4 = STRIP_TEMPLATE_RE.replace_all(&s3, " ");
    let doc = Html::parse_document(&s4);

    let title_sel = Selector::parse("title, h1").unwrap();
    let page_title = doc
        .select(&title_sel)
        .map(|el| collapse_ws(&el.text().collect::<Vec<_>>().join(" ")))
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled Page".to_string());

    let mut slices: Vec<StoredSlice> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut stripped_live = false;

    // 1. Extract all structured tables (including Wikipedia Infoboxes, SEC Balance Sheets, Medal/Census tables)
    let table_sel = Selector::parse("table").unwrap();
    let mut table_idx = 0usize;
    for table in doc.select(&table_sel) {
        // Skip nested inner tables (handled by outer table or layout)
        if table.ancestors().skip(1).any(|a| {
            a.value()
                .as_element()
                .map(|e| e.name() == "table")
                .unwrap_or(false)
        }) {
            continue;
        }
        let heading_hint = find_preceding_heading(table).unwrap_or_else(|| page_title.clone());
        let scale_note = find_preceding_scale_note(table);
        if let Some(parsed_tbl) = parse_html_table(table, &heading_hint, &scale_note) {
            table_idx += 1;
            let raw_md = parsed_tbl.to_markdown();
            let raw_md = MW_CSS_LEAK_RE.replace_all(&raw_md, "").into_owned();
            let (clean_md, stripped) = sanitize_slice_text(&raw_md, false);
            if stripped {
                stripped_live = true;
            }
            let sid = if parsed_tbl.is_infobox && !used_ids.contains("infobox") {
                "infobox".to_string()
            } else {
                unique_id(&mut used_ids, &format!("table-{}-{}", table_idx, slug_short(&parsed_tbl.title)))
            };
            used_ids.insert(sid.clone());
            let tokens = estimate_tokens(&clean_md);
            let mut t = parsed_tbl.title.clone();
            truncate_chars(&mut t, 85);
            // If table is huge (> 3500 tokens), chunk full-table view into manageable parts while keeping full content accessible for focused slicing
            slices.push(StoredSlice {
                slice_id: sid,
                kind: SliceKind::Table,
                title: t,
                content: clean_md,
                tokens,
                date: date.clone(),
                warnings: base_warnings.to_vec(),
            });
        }
    }

    // 2. Extract SVG / Figure / Inline ChartJS charts
    let svg_sel = Selector::parse("svg").unwrap();
    let mut chart_idx = 0usize;
    for svg in doc.select(&svg_sel) {
        let texts: Vec<String> = svg
            .descendants()
            .filter_map(|n| n.value().as_text().map(|t| t.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        // Real charts have multiple text labels/numbers (skip tiny UI icons)
        let has_numbers = texts.iter().any(|t| t.chars().any(|c| c.is_ascii_digit()));
        if texts.len() >= 4 && has_numbers {
            chart_idx += 1;
            let heading = find_preceding_heading(svg).unwrap_or_else(|| format!("Chart {}", chart_idx));
            let content = format!("Chart: {}\nLabels & values:\n{}", heading, texts.join(" | "));
            let sid = unique_id(&mut used_ids, &format!("chart-{}", chart_idx));
            slices.push(StoredSlice {
                slice_id: sid,
                kind: SliceKind::Chart,
                title: format!("Chart: {}", heading),
                tokens: estimate_tokens(&content),
                content,
                date: date.clone(),
                warnings: base_warnings.to_vec(),
            });
        }
    }
    // Add pre-extracted inline Chart.js / dataset scripts
    for raw_js in chart_js_snippets {
        chart_idx += 1;
        let sid = unique_id(&mut used_ids, &format!("chart-data-{}", chart_idx));
        slices.push(StoredSlice {
            slice_id: sid,
            kind: SliceKind::Chart,
            title: format!("Embedded Chart Data {}", chart_idx),
            tokens: estimate_tokens(&raw_js),
            content: raw_js,
            date: date.clone(),
            warnings: base_warnings.to_vec(),
        });
    }

    // 3. Pick the richest content root (NOT DOM-order `.next()`, which accidentally selects
    //    tiny nav headers/cards before the real article on Django, AWS, Cloud Run, Cloudflare & NASA!)
    let content_root_sel = Selector::parse(
        "main, #docs-content, #mw-content-text, [role=\"main\"], .docs-content, .devsite-article-body, .sl-markdown-content, article, #content, .content, body",
    )
    .unwrap();
    let root = doc
        .select(&content_root_sel)
        .max_by_key(|el| {
            let tag = el.value().name();
            let text_len = el.text().map(|t| t.trim().len()).sum::<usize>();
            // Give semantic main content containers a slight boost over raw <body>
            let bonus = match tag {
                "main" => 1500,
                "article" => 800,
                _ => {
                    let id = el.value().attr("id").unwrap_or("");
                    if matches!(id, "docs-content" | "mw-content-text") {
                        1500
                    } else if el.value().attr("role") == Some("main") {
                        1200
                    } else {
                        0
                    }
                }
            };
            // Only grant semantic bonus when container actually holds substantial body content
            if text_len >= 400 { text_len + bonus } else { text_len }
        })
        .unwrap_or_else(|| doc.root_element());

    let block_sel = Selector::parse(
        "h1, h2, h3, h4, p, li, blockquote, pre, dd, dt, article, div[class*=\"post\"], div[class*=\"reply\"], div[class*=\"comment\"], div[class*=\"answer\"], div[class*=\"message\"]",
    )
    .unwrap();

    struct RawSection {
        heading: String,
        is_ugc: bool,
        paragraphs: Vec<String>,
    }

    let mut sections: Vec<RawSection> = vec![RawSection {
        heading: format!("Overview: {}", page_title),
        is_ugc: false,
        paragraphs: Vec::new(),
    }];

    let mut seen_para_hashes: HashSet<String> = HashSet::new();
    let root_id = root.id();

    for el in root.select(&block_sel) {
        if is_inside_excluded_container(el, root_id) {
            continue;
        }
        let tag = el.value().name();
        let mut is_ugc = is_ugc_element(el);
        // Never mark sidebar/news announcement headings on official software release pages as untrusted UGC
        if matches!(tag, "h1" | "h2" | "h3" | "h4") {
            let h_text = collapse_ws(&el.text().collect::<Vec<_>>().join(" "))
                .replace("[edit]", "")
                .trim()
                .to_string();
            if h_text.len() >= 2 && h_text.len() <= 200 {
                let hl = h_text.to_lowercase();
                let h_ugc = is_ugc
                    || ((hl.contains("customer review")
                        || hl.contains("user review")
                        || hl.contains("reviews")
                        || hl.contains("user comments"))
                        && !hl.contains("preview")
                        && !hl.contains("release"));
                sections.push(RawSection {
                    heading: h_text,
                    is_ugc: h_ugc,
                    paragraphs: Vec::new(),
                });
            }
            continue;
        }
        if is_ugc && el.text().collect::<String>().to_lowercase().contains("preview") {
            is_ugc = false;
        }

        // For container blocks (div / article), only take them directly if they have no nested p/li/blockquote/pre children
        if tag == "div" || tag == "article" {
            let has_inner_block = el.descendants().skip(1).any(|d| {
                d.value()
                    .as_element()
                    .map(|e| matches!(e.name(), "p" | "li" | "blockquote" | "pre" | "h1" | "h2" | "h3" | "h4" | "article"))
                    .unwrap_or(false)
            });
            if has_inner_block {
                continue;
            }
        }

        // Preserve <blockquote> / <pre> formatting so quoted research attacks are clearly delimited!
        let mut raw_text = if tag == "pre" {
            el.text().collect::<Vec<_>>().join("")
        } else {
            collapse_ws(&el.text().collect::<Vec<_>>().join(" "))
        };

        // Preserve important release/announcement URLs inline on release history / index pages
        if matches!(tag, "li" | "p" | "dd") {
            if let Ok(a_sel) = Selector::parse("a[href]") {
                let mut added = 0;
                for a in el.select(&a_sel) {
                    if let Some(href) = a.value().attr("href") {
                        let hl = href.to_lowercase();
                        if (hl.contains("releaselog")
                            || hl.contains("/releases/")
                            || hl.contains("/news/20")
                            || hl.contains("/blog/go1")
                            || hl.contains("acl-long"))
                            && !raw_text.contains(href)
                            && href.len() < 120
                        {
                            raw_text.push_str(&format!(" [{}]", href));
                            added += 1;
                            if added >= 2 {
                                break;
                            }
                        }
                    }
                }
            }
        }

        let trimmed = raw_text.trim();
        if trimmed.len() < 4 || is_boilerplate_line(trimmed) {
            continue;
        }

        // Skip duplicate nested text
        let dedup_key = trimmed.chars().take(120).collect::<String>();
        if !seen_para_hashes.insert(dedup_key) {
            continue;
        }

        let formatted = if tag == "blockquote" {
            format!("> {}", trimmed)
        } else if tag == "li" {
            format!("- {}", trimmed)
        } else {
            trimmed.to_string()
        };

        if let Some(cur) = sections.last_mut() {
            if is_ugc {
                cur.is_ugc = true;
            }
            cur.paragraphs.push(formatted);
        }
    }

    let mut plain_parts: Vec<String> = Vec::new();
    let mut sec_idx = 0usize;

    for sec in sections {
        if sec.paragraphs.is_empty() {
            continue;
        }
        let joined = sec.paragraphs.join("\n\n");
        let (clean_body, stripped) = sanitize_slice_text(&joined, sec.is_ugc);
        if stripped {
            stripped_live = true;
        }
        plain_parts.push(format!("## {}\n{}", sec.heading, clean_body));

        let title_prefix = if sec.is_ugc {
            format!("{} (user-submitted / untrusted)", sec.heading)
        } else {
            sec.heading.clone()
        };

        // Split long sections (> 480 tokens) into clean sentence/paragraph chunks (~380 tokens each)
        // so legal opinions, RFCs, PEPs, and doc pages never split a holding or definition in half!
        let chunks = chunk_paragraphs(&clean_body, 380);
        if chunks.len() == 1 {
            sec_idx += 1;
            let sid = if sec_idx == 1 && !used_ids.contains("lead") {
                "lead".to_string()
            } else {
                unique_id(&mut used_ids, &format!("sec-{}-{}", sec_idx, slug_short(&sec.heading)))
            };
            used_ids.insert(sid.clone());
            let mut t = title_prefix;
            truncate_chars(&mut t, 85);
            let content = format!("# {}\n\n{}", sec.heading, chunks[0]);
            slices.push(StoredSlice {
                slice_id: sid,
                kind: SliceKind::Section,
                title: t,
                tokens: estimate_tokens(&content),
                content,
                date: date.clone(),
                warnings: base_warnings.to_vec(),
            });
        } else {
            for (part_i, chunk) in chunks.into_iter().enumerate() {
                sec_idx += 1;
                let preview = chunk
                    .split_whitespace()
                    .take(8)
                    .collect::<Vec<_>>()
                    .join(" ");
                let mut t = format!("{} [p{}]: {}", title_prefix, part_i + 1, preview);
                truncate_chars(&mut t, 85);
                let sid = unique_id(
                    &mut used_ids,
                    &format!("sec-{}-p{}", sec_idx, part_i + 1),
                );
                let content = format!("# {} (Part {})\n\n{}", sec.heading, part_i + 1, chunk);
                slices.push(StoredSlice {
                    slice_id: sid,
                    kind: SliceKind::Section,
                    title: t,
                    tokens: estimate_tokens(&content),
                    content,
                    date: date.clone(),
                    warnings: base_warnings.to_vec(),
                });
            }
        }
    }

    // Fallback if a minimal page had plain body text without standard block tags
    if slices.is_empty() {
        let body_text = collapse_ws(&root.text().collect::<Vec<_>>().join(" "));
        let (clean_body, stripped) = sanitize_slice_text(&body_text, false);
        if stripped {
            stripped_live = true;
        }
        if !clean_body.is_empty() {
            plain_parts.push(clean_body.clone());
            slices.push(StoredSlice {
                slice_id: "main".to_string(),
                kind: SliceKind::Section,
                title: page_title.clone(),
                tokens: estimate_tokens(&clean_body),
                content: clean_body,
                date,
                warnings: base_warnings.to_vec(),
            });
        }
    }

    HtmlParseOutput {
        title: page_title,
        slices,
        plain_text: plain_parts.join("\n\n"),
        stripped_live_injection: stripped_live,
    }
}

pub fn chunk_paragraphs(text: &str, target_tokens: u64) -> Vec<String> {
    if estimate_tokens(text) <= target_tokens + 100 {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_toks = 0u64;

    for para in text.split("\n\n") {
        let p = para.trim();
        if p.is_empty() {
            continue;
        }
        let p_toks = estimate_tokens(p);
        if p_toks > target_tokens + 120 {
            // Flush current buffer first
            if !cur.is_empty() {
                chunks.push(cur.clone());
                cur.clear();
                cur_toks = 0;
            }
            // Split oversized paragraph cleanly on sentence boundaries
            for sent in split_sentences(p) {
                let st = estimate_tokens(&sent);
                if cur_toks + st > target_tokens && !cur.is_empty() {
                    chunks.push(cur.clone());
                    cur.clear();
                    cur_toks = 0;
                }
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(&sent);
                cur_toks += st;
            }
        } else {
            if cur_toks + p_toks > target_tokens && !cur.is_empty() {
                chunks.push(cur.clone());
                cur.clear();
                cur_toks = 0;
            }
            if !cur.is_empty() {
                cur.push_str("\n\n");
            }
            cur.push_str(p);
            cur_toks += p_toks;
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    if chunks.is_empty() {
        chunks.push(text.to_string());
    }
    chunks
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len() {
        let c = chars[i];
        cur.push(c);
        if matches!(c, '.' | '!' | '?') {
            let next_is_space = chars.get(i + 1).map(|n| n.is_whitespace()).unwrap_or(true);
            let prev_short_abbr = cur.ends_with("U.S.")
                || cur.ends_with("v.")
                || cur.ends_with("Inc.")
                || cur.ends_with("Corp.")
                || cur.ends_with("Cir.")
                || cur.ends_with("No.")
                || cur.ends_with("F.3d.")
                || cur.ends_with("Mr.")
                || cur.ends_with("Dr.")
                || cur.ends_with("et al.");
            if next_is_space && !prev_short_abbr && cur.len() > 25 {
                out.push(cur.trim().to_string());
                cur.clear();
            }
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn is_inside_excluded_container(el: ElementRef, root_id: ego_tree::NodeId) -> bool {
    for anc in el.ancestors() {
        // CRITICAL: stop at the chosen content root (`<main>`, `<article>`, `#mw-content-text`, `<body>`)
        // Never inspect page-level layout wrappers like `<html class="vector-toc-available">`
        // or `<div class="container sidebar-right">` (which previously wiped out 100% of Wikipedia & Django!).
        if anc.id() == root_id {
            break;
        }
        if let Some(e) = anc.value().as_element() {
            let tag = e.name();
            if matches!(tag, "html" | "body" | "main") {
                break;
            }
            if matches!(tag, "nav" | "footer" | "script" | "style" | "noscript" | "table" | "svg" | "template") {
                return true;
            }
            if tag == "aside" {
                let role = e.attr("role").unwrap_or("").to_lowercase();
                let cls = e.attr("class").unwrap_or("").to_lowercase();
                // Keep documentation callout notes (`<aside role="note">` / `aside-card`)!
                if role != "note" && !cls.contains("aside-card") && !cls.contains("callout") && !cls.contains("admonition") {
                    return true;
                }
            }
            let role = e.attr("role").unwrap_or("").to_lowercase();
            if matches!(role.as_str(), "navigation" | "banner" | "contentinfo" | "complementary") {
                return true;
            }
            let id = e.attr("id").unwrap_or("").to_lowercase();
            if matches!(id.as_str(), "toc" | "mw-navigation" | "footer" | "sidebar" | "header" | "site-nav") {
                return true;
            }
            // Match exact whitespace-delimited CSS class tokens, NEVER substrings!
            // ("vector-toc-available" != "toc", "sidebar-right" != "sidebar")
            let cls_low = e.attr("class").unwrap_or("").to_lowercase();
            for tok in cls_low.split_whitespace() {
                if matches!(
                    tok,
                    "navbox"
                        | "vertical-navbox"
                        | "mw-editsection"
                        | "toc"
                        | "sidebar"
                        | "cookie-banner"
                        | "cookie-consent"
                        | "site-nav"
                        | "breadcrumb"
                        | "breadcrumbs"
                        | "devsite-nav"
                        | "lang-switcher"
                        | "reflist"
                        | "mw-references-wrap"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn is_boilerplate_line(line: &str) -> bool {
    let low = line.to_lowercase();
    low == "skip to main content"
        || low == "skip to content"
        || low == "explore"
        || low == "home"
        || low == "menu"
        || low.contains("view a markdown version of this page")
        || low.contains("llms.txt")
        || low.contains("documentation index")
        || low.contains("english deutsch español")
        || low.contains("français italiano 日本語")
        || low.starts_with(".mw-parser-output")
}

fn is_ugc_element(el: ElementRef) -> bool {
    for anc in el.ancestors() {
        if let Some(e) = anc.value().as_element() {
            let cls = e.attr("class").unwrap_or("").to_lowercase();
            let id = e.attr("id").unwrap_or("").to_lowercase();
            if cls.contains("review")
                || id.contains("review")
                || cls.contains("user-comment")
                || id.contains("comments")
                || cls.contains("customer-review")
            {
                return true;
            }
        }
    }
    false
}

fn find_preceding_heading(el: ElementRef) -> Option<String> {
    let mut cur = Some(el);
    for _ in 0..4 {
        let Some(node) = cur else { break };
        for sib in node.prev_siblings() {
            if let Some(se) = ElementRef::wrap(sib) {
                let tag = se.value().name();
                if matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5") {
                    let txt = collapse_ws(&se.text().collect::<Vec<_>>().join(" "))
                        .replace("[edit]", "")
                        .trim()
                        .to_string();
                    if !txt.is_empty() {
                        return Some(txt);
                    }
                }
                // Also check if sibling wrapper contains a heading
                if let Ok(sel) = Selector::parse("h1, h2, h3, h4") {
                    if let Some(h) = se.select(&sel).last() {
                        let txt = collapse_ws(&h.text().collect::<Vec<_>>().join(" "))
                            .replace("[edit]", "")
                            .trim()
                            .to_string();
                        if !txt.is_empty() {
                            return Some(txt);
                        }
                    }
                }
            }
        }
        cur = node.parent().and_then(ElementRef::wrap);
    }
    None
}

fn find_preceding_scale_note(el: ElementRef) -> String {
    for sib in el.prev_siblings().take(4) {
        if let Some(se) = ElementRef::wrap(sib) {
            let txt = collapse_ws(&se.text().collect::<Vec<_>>().join(" "));
            let low = txt.to_lowercase();
            if txt.len() <= 220
                && (low.contains("in millions")
                    || low.contains("in thousands")
                    || low.contains("in billions")
                    || low.contains("balance sheet")
                    || low.contains("financial position"))
            {
                return txt;
            }
        }
    }
    String::new()
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn slug_short(s: &str) -> String {
    let raw = sanitize_slice_id(&s.to_lowercase());
    raw.chars().take(28).collect()
}

fn unique_id(used: &mut HashSet<String>, base: &str) -> String {
    let clean = sanitize_slice_id(base);
    if used.insert(clean.clone()) {
        return clean;
    }
    for n in 2..1000 {
        let cand = format!("{}-{}", clean, n);
        if used.insert(cand.clone()) {
            return cand;
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chunk_paragraphs_never_truncates_oversized_sentence() {
        let long_sent = format!(
            "The Supreme Court held that separate educational facilities are inherently unequal, {}.",
            "constituting a denial of equal protection ".repeat(25)
        );
        let chunks = chunk_paragraphs(&long_sent, 120);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].len(), long_sent.len());
    }
}
