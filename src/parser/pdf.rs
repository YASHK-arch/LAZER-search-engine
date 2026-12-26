use crate::cache::StoredSlice;
use crate::contract::{SliceKind, Warning};
use crate::ml_bridge::MlBridge;
use crate::parser::dates::safe_prefix;
use crate::search::worker::SearchWorker;
use crate::tokens::estimate_tokens;
use base64::Engine as _;

pub async fn parse_pdf_document(
    worker: &SearchWorker,
    ml_bridge: &MlBridge,
    bytes: &[u8],
    date: Option<String>,
    base_warnings: &[Warning],
) -> Vec<StoredSlice> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);

    // Phase 8 — Optional selective Docling fallback for complex PDFs/tables/charts
    // (only triggered when LAZER_DOCLING=1 so default path stays ultra-fast!)
    if ml_bridge.docling_enabled() {
        if let Ok(doc_res) = ml_bridge.docling_extract_pdf(&b64).await {
            let mut d_slices = Vec::new();
            for tbl in doc_res.tables {
                if !tbl.markdown.trim().is_empty() {
                    let page_lbl = tbl.page.map(|p| format!("p.{}", p)).unwrap_or_else(|| "PDF".to_string());
                    d_slices.push(StoredSlice {
                        slice_id: format!("docling-table-{}", tbl.index),
                        kind: SliceKind::Table,
                        title: format!("Table {} ({}, Docling)", tbl.index, page_lbl),
                        tokens: estimate_tokens(&tbl.markdown),
                        content: tbl.markdown,
                        date: date.clone(),
                        warnings: base_warnings.to_vec(),
                    });
                }
            }
            if !doc_res.markdown.trim().is_empty() {
                for (i, ch) in crate::parser::html::chunk_paragraphs(&doc_res.markdown, 420)
                    .into_iter()
                    .take(20)
                    .enumerate()
                {
                    d_slices.push(StoredSlice {
                        slice_id: format!("docling-sec-{}", i + 1),
                        kind: SliceKind::Section,
                        title: format!("Document Section {} (Docling)", i + 1),
                        tokens: estimate_tokens(&ch),
                        content: ch,
                        date: date.clone(),
                        warnings: base_warnings.to_vec(),
                    });
                }
            }
            if !d_slices.is_empty() {
                return d_slices;
            }
        }
    }

    let Ok(res) = worker.extract_pdf(&b64, 18).await else {
        return Vec::new();
    };

    let mut slices = Vec::new();
    for page in res.pages {
        let cleaned = compact_pdf_text(&page.text);
        if cleaned.is_empty() {
            continue;
        }
        let tabular_lines = cleaned
            .lines()
            .filter(|l| l.contains("   ") && l.chars().any(|c| c.is_ascii_digit()))
            .count();
        let kind = if tabular_lines >= 4 {
            SliceKind::Table
        } else {
            SliceKind::Section
        };
        let first_line = cleaned
            .lines()
            .map(str::trim)
            .find(|l| l.len() >= 4)
            .unwrap_or("PDF Page");
        let title = format!("Page {}: {}", page.page, safe_prefix(first_line, 75));

        slices.push(StoredSlice {
            slice_id: format!("pdf-page-{}", page.page),
            kind,
            title,
            tokens: estimate_tokens(&cleaned),
            content: cleaned,
            date: date.clone(),
            warnings: base_warnings.to_vec(),
        });
    }
    slices
}

/// Remove excessive horizontal padding spaces from pypdf layout output while keeping column alignment readable.
fn compact_pdf_text(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Collapse runs of > 4 spaces into "   " (3 spaces) so tables keep columns without wasting tokens
        let mut out = String::with_capacity(trimmed.len());
        let mut space_run = 0usize;
        for c in trimmed.chars() {
            if c == ' ' {
                space_run += 1;
                if space_run <= 3 {
                    out.push(' ');
                }
            } else {
                space_run = 0;
                out.push(c);
            }
        }
        lines.push(out);
    }
    lines.join("\n")
}
