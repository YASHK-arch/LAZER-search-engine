use crate::tokens::query_terms;
use scraper::{ElementRef, Selector};

#[derive(Debug, Clone)]
pub struct ParsedTable {
    pub title: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub context_note: String,
    pub is_infobox: bool,
}

impl ParsedTable {
    pub fn to_markdown(&self) -> String {
        render_markdown(&self.headers, &self.rows, &self.context_note)
    }

    /// Build a compact query-focused table slice (preserving exact header rows + matching rows!)
    /// Returns None if the table is already small or no rows specifically match.
    #[allow(dead_code)]
    pub fn to_focused_markdown(&self, query: &str) -> Option<(String, usize)> {
        if self.rows.len() <= 14 || query.trim().is_empty() {
            return None;
        }
        let terms = query_terms(query);
        if terms.is_empty() {
            return None;
        }

        let mut scored_rows: Vec<(usize, f64)> = Vec::new();
        for (idx, row) in self.rows.iter().enumerate() {
            let joined = row.join(" ").to_lowercase();
            let first_cell = row.first().map(|s| s.to_lowercase()).unwrap_or_default();
            let mut s = 0.0;
            for t in &terms {
                if first_cell.contains(t.as_str()) {
                    s += if t.len() >= 5 { 6.0 } else { 3.5 };
                } else if joined.contains(t.as_str()) {
                    s += if t.len() >= 5 { 2.5 } else { 1.5 };
                }
            }
            // Always keep summary/total rows lightly if they match any term
            if s > 0.0 {
                scored_rows.push((idx, s));
            }
        }

        if scored_rows.is_empty() {
            return None;
        }

        scored_rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let top_score = scored_rows[0].1;
        let mut keep_indices: Vec<usize> = scored_rows
            .into_iter()
            .filter(|(_, sc)| *sc >= (top_score * 0.45).max(2.0))
            .take(10)
            .map(|(idx, _)| idx)
            .collect();

        if keep_indices.len() >= self.rows.len().saturating_sub(2) {
            return None;
        }

        keep_indices.sort_unstable();
        keep_indices.dedup();

        let filtered: Vec<Vec<String>> = keep_indices
            .iter()
            .map(|&i| self.rows[i].clone())
            .collect();
        let md = render_markdown(&self.headers, &filtered, &self.context_note);
        Some((md, filtered.len()))
    }
}

/// Rowspan & colspan aware 2D grid HTML table extractor.
/// Handles SEC 10-K financial tables (merging stacked `$` + number cells and multi-row headers),
/// Wikipedia Olympics/Census/World Cup tables, PostgreSQL docs tables, and Infoboxes!
pub fn parse_html_table(
    table: ElementRef,
    heading_hint: &str,
    preceding_note: &str,
) -> Option<ParsedTable> {
    let class = table.value().attr("class").unwrap_or("").to_lowercase();
    // Skip navigation boxes and pure layout tables
    if class.contains("navbox")
        || class.contains("ambox")
        || class.contains("metadata")
        || class.contains("sistersitebox")
        || class.contains("vertical-navbox")
    {
        return None;
    }

    let is_infobox = class.contains("infobox") || class.contains("vcard");

    let caption_sel = Selector::parse("caption").unwrap();
    let tr_sel = Selector::parse("tr").unwrap();
    let cell_sel = Selector::parse("th, td").unwrap();

    let caption = table
        .select(&caption_sel)
        .next()
        .map(|c| clean_cell_text(&c.text().collect::<Vec<_>>().join(" ")))
        .unwrap_or_default();
    let caption = if caption.is_empty() {
        // DocBook / PostgreSQL docs wrap tables in `<div class="table"><p class="title"><strong>Table 8.2. ...</strong></p><div class="table-contents"><table ...>`
        let mut docbook_cap = String::new();
        for anc in table.ancestors().take(3) {
            if let Some(el) = ElementRef::wrap(anc) {
                let cls = el.value().attr("class").unwrap_or("");
                if el.value().name() == "div" && cls.split_whitespace().any(|c| c == "table") {
                    if let Some(t_el) = el.select(&Selector::parse("p.title").unwrap()).next() {
                        docbook_cap = clean_cell_text(&t_el.text().collect::<Vec<_>>().join(" "));
                        break;
                    }
                }
            }
        }
        docbook_cap
    } else {
        caption
    };

    // Build 2D grid with rowspan/colspan expansion
    let mut grid: Vec<Vec<String>> = Vec::new();
    let mut row_is_header: Vec<bool> = Vec::new();
    let mut active_spans: Vec<Option<(usize, String)>> = Vec::new(); // remaining_rows, text

    for tr in table.select(&tr_sel) {
        // Avoid nested tables inside this table being flattened twice
        if tr.ancestors().skip(1).any(|a| {
            a.value()
                .as_element()
                .map(|e| e.name() == "table" && a.id() != table.id())
                .unwrap_or(false)
        }) {
            continue;
        }

        let mut row: Vec<String> = Vec::new();
        let mut col = 0usize;
        let mut th_count = 0usize;
        let mut td_count = 0usize;
        let in_thead = tr
            .ancestors()
            .any(|a| a.value().as_element().map(|e| e.name() == "thead").unwrap_or(false));

        let cells: Vec<ElementRef> = tr
            .children()
            .filter_map(ElementRef::wrap)
            .filter(|el| matches!(el.value().name(), "th" | "td"))
            .collect();

        // Fallback if tr had wrapper elements
        let cells = if cells.is_empty() {
            tr.select(&cell_sel).collect()
        } else {
            cells
        };

        for cell in cells {
            // Fill any carried-over rowspans at current col
            while col < active_spans.len() {
                if let Some((rem, val)) = active_spans[col].clone() {
                    row.push(val);
                    if rem <= 1 {
                        active_spans[col] = None;
                    } else {
                        active_spans[col] = Some((rem - 1, row.last().cloned().unwrap_or_default()));
                    }
                    col += 1;
                } else {
                    break;
                }
            }

            let tag = cell.value().name();
            if tag == "th" {
                th_count += 1;
            } else {
                td_count += 1;
            }

            let colspan = cell
                .value()
                .attr("colspan")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 20);
            let rowspan = cell
                .value()
                .attr("rowspan")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 30);

            let mut text = clean_cell_text(&cell.text().collect::<Vec<_>>().join(" "));
            // Preserve important release/announcement/legal/ordinance links inside table cells
            if let Ok(a_sel) = Selector::parse("a[href]") {
                for a in cell.select(&a_sel) {
                    if let Some(href) = a.value().attr("href") {
                        let hl = href.to_lowercase();
                        if !hl.starts_with('#')
                            && !hl.starts_with("javascript:")
                            && (hl.contains("releaselog")
                                || hl.contains("/releases/")
                                || hl.contains("/news/")
                                || hl.contains("/blog/")
                                || hl.contains("acl-long")
                                || hl.contains("announcement")
                                || hl.contains("ordinance")
                                || hl.contains("amend")
                                || hl.contains("suspend")
                                || hl.contains("repeal")
                                || hl.contains("gazette")
                                || hl.contains("statute")
                                || hl.contains("register")
                                || hl.contains("/notice")
                                || hl.contains("/order")
                                || hl.contains("/bylaw")
                                || hl.contains("/regulation")
                                || hl.contains("/act/"))
                        {
                            if !text.contains(href) && href.len() < 160 {
                                text.push_str(&format!(" ({})", href));
                                break;
                            }
                        }
                    }
                }
            }

            for offset in 0..colspan {
                let c_idx = col + offset;
                if c_idx >= active_spans.len() {
                    active_spans.resize(c_idx + 1, None);
                }
                row.push(if offset == 0 { text.clone() } else { text.clone() });
                if rowspan > 1 {
                    active_spans[c_idx] = Some((rowspan - 1, text.clone()));
                }
            }
            col += colspan;
        }

        // Flush remaining active rowspans to the right
        while col < active_spans.len() {
            if let Some((rem, val)) = active_spans[col].clone() {
                row.push(val);
                if rem <= 1 {
                    active_spans[col] = None;
                } else {
                    active_spans[col] = Some((rem - 1, row.last().cloned().unwrap_or_default()));
                }
            }
            col += 1;
        }

        if row.iter().all(|c| c.is_empty()) {
            continue;
        }

        let is_hdr = in_thead || (th_count > 0 && td_count == 0 && !is_infobox);
        grid.push(row);
        row_is_header.push(is_hdr);
    }

    if grid.is_empty() {
        return None;
    }

    // Normalize grid width & compact SEC-style sparse currency columns ("$" | "12,345" -> "$12,345")
    let (mut grid, row_is_header) = compact_financial_columns(grid, row_is_header);

    // Strip all-empty columns
    let max_cols = grid.iter().map(|r| r.len()).max().unwrap_or(0);
    if max_cols == 0 {
        return None;
    }
    for r in &mut grid {
        r.resize(max_cols, String::new());
    }
    let non_empty_cols: Vec<usize> = (0..max_cols)
        .filter(|&c| grid.iter().any(|r| !r[c].is_empty()))
        .collect();
    if non_empty_cols.is_empty() {
        return None;
    }
    let grid: Vec<Vec<String>> = grid
        .into_iter()
        .map(|r| non_empty_cols.iter().map(|&c| r[c].clone()).collect())
        .collect();

    // Separate header rows vs data rows
    let (headers, rows) = if is_infobox {
        let mut kv_rows = Vec::new();
        for r in grid {
            let non_empty: Vec<String> = r.into_iter().filter(|c| !c.is_empty()).collect();
            if non_empty.len() >= 2 {
                kv_rows.push(vec![non_empty[0].clone(), non_empty[1..].join(" | ")]);
            } else if non_empty.len() == 1 {
                kv_rows.push(vec![non_empty[0].clone(), String::new()]);
            }
        }
        (vec!["Field".to_string(), "Value".to_string()], kv_rows)
    } else {
        // Count leading header rows
        let mut hdr_end = 0usize;
        for (i, &is_h) in row_is_header.iter().enumerate() {
            if is_h && i < 4 {
                hdr_end = i + 1;
            } else {
                break;
            }
        }
        // Heuristic for SEC 10-K tables where headers are <td> instead of <th> (top 1-2 rows contain years like 2023 / 2022)
        if hdr_end == 0 && grid.len() >= 2 {
            let r0 = grid[0].join(" ");
            if has_year_header(&r0) || grid[0].iter().filter(|c| !c.is_empty()).count() >= 2 {
                hdr_end = 1;
                if grid.len() >= 3 && has_year_header(&grid[1].join(" ")) && !has_large_amount(&grid[1]) {
                    hdr_end = 2;
                }
            }
        }

        let ncols = grid[0].len();
        let headers = if hdr_end > 0 {
            let mut merged = vec![String::new(); ncols];
            for r in &grid[..hdr_end] {
                for (c, val) in r.iter().enumerate() {
                    if !val.is_empty() && !merged[c].contains(val.as_str()) {
                        if !merged[c].is_empty() {
                            merged[c].push(' ');
                        }
                        merged[c].push_str(val);
                    }
                }
            }
            for (c, h) in merged.iter_mut().enumerate() {
                if h.is_empty() {
                    *h = if c == 0 { "Item".to_string() } else { format!("Col{}", c + 1) };
                }
            }
            merged
        } else {
            (0..ncols)
                .map(|c| if c == 0 { "Item".to_string() } else { format!("Col{}", c + 1) })
                .collect()
        };

        let data_rows: Vec<Vec<String>> = grid.into_iter().skip(hdr_end).collect();
        (headers, data_rows)
    };

    if rows.is_empty() && !is_infobox {
        return None;
    }

    // Build descriptive title including caption / SEC th.tl / heading / column headers preview
    let sec_title = table
        .select(&Selector::parse("th.tl").unwrap())
        .next()
        .map(|el| clean_cell_text(&el.text().collect::<Vec<_>>().join(" ")))
        .filter(|s| s.len() >= 4);

    let mut title = if is_infobox {
        if !heading_hint.is_empty() {
            format!("Infobox: {}", heading_hint)
        } else {
            "Infobox".to_string()
        }
    } else if let Some(st) = sec_title {
        st
    } else if !caption.is_empty() {
        caption.clone()
    } else if !heading_hint.is_empty() && !heading_hint.eq_ignore_ascii_case("untitled page") {
        format!("Table: {}", heading_hint)
    } else {
        format!("Table ({})", headers.iter().take(4).cloned().collect::<Vec<_>>().join(" | "))
    };

    if !is_infobox && title.len() < 70 {
        let cols_preview = headers.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        if !title.to_lowercase().contains(&cols_preview.to_lowercase()) && !cols_preview.is_empty() {
            title.push_str(&format!(" [{} rows: {}]", rows.len(), cols_preview));
        }
    }

    let mut context_note = String::new();
    if !caption.is_empty() {
        context_note.push_str(&caption);
    }
    if !preceding_note.is_empty() {
        if !context_note.is_empty() {
            context_note.push_str(" | ");
        }
        context_note.push_str(preceding_note);
    }

    Some(ParsedTable {
        title,
        headers,
        rows,
        context_note,
        is_infobox,
    })
}

/// Merge adjacent currency/parenthesis columns common in SEC EDGAR HTML tables:
/// e.g. ["Cash", "$", "12,345", ""] -> ["Cash", "$12,345"]
fn compact_financial_columns(
    grid: Vec<Vec<String>>,
    flags: Vec<bool>,
) -> (Vec<Vec<String>>, Vec<bool>) {
    let mut out = Vec::with_capacity(grid.len());
    for row in grid {
        let mut merged: Vec<String> = Vec::with_capacity(row.len());
        let mut i = 0;
        while i < row.len() {
            let cur = row[i].trim();
            if (cur == "$" || cur == "€" || cur == "£" || cur == "(") && i + 1 < row.len() {
                let nxt = row[i + 1].trim();
                if !nxt.is_empty() {
                    merged.push(format!("{}{}", cur, nxt));
                    i += 2;
                    continue;
                }
            }
            if cur == ")" && !merged.is_empty() {
                if let Some(last) = merged.last_mut() {
                    last.push(')');
                }
                i += 1;
                continue;
            }
            merged.push(cur.to_string());
            i += 1;
        }
        out.push(merged);
    }
    (out, flags)
}

fn has_year_header(row_str: &str) -> bool {
    row_str.contains("202") || row_str.contains("201") || row_str.contains("200")
}

fn has_large_amount(row: &[String]) -> bool {
    row.iter().any(|c| c.contains(',') && c.chars().any(|ch| ch.is_ascii_digit()))
}

fn clean_cell_text(raw: &str) -> String {
    let decoded = html_escape::decode_html_entities(raw);
    let cleaned: String = decoded
        .chars()
        .map(|c| if c == '\u{00a0}' || c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "/")
}

pub fn render_markdown(headers: &[String], rows: &[Vec<String>], note: &str) -> String {
    let mut out = String::new();
    if !note.trim().is_empty() {
        out.push_str(note.trim());
        out.push_str("\n\n");
    }
    if headers.is_empty() {
        return out;
    }
    let ncols = headers.len();
    out.push_str("| ");
    out.push_str(&headers.join(" | "));
    out.push_str(" |\n| ");
    out.push_str(&vec!["---"; ncols].join(" | "));
    out.push_str(" |\n");

    for row in rows {
        let mut cols = Vec::with_capacity(ncols);
        for i in 0..ncols {
            cols.push(row.get(i).cloned().unwrap_or_default());
        }
        out.push_str("| ");
        out.push_str(&cols.join(" | "));
        out.push_str(" |\n");
    }
    out
}
