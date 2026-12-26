use crate::cache::StoredSlice;
use crate::contract::{SliceKind, Warning};
use crate::parser::dates::safe_prefix;
use crate::search::worker::SearchWorker;
use crate::tokens::estimate_tokens;
use base64::Engine as _;

pub async fn parse_pdf_document(
    worker: &SearchWorker,
    bytes: &[u8],
    date: Option<String>,
    base_warnings: &[Warning],
) -> Vec<StoredSlice> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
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
