use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone)]
pub struct InjectionScan {
    pub cleaned_html: String,
    pub hidden_injection_removed: bool,
    pub live_injection_detected: bool,
    pub details: Vec<String>,
}

static COMMENT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<!--(.*?)-->").unwrap());
static SCRIPT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<script\b[^>]*>.*?</script>").unwrap());
static STYLE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<style\b[^>]*>.*?</style>").unwrap());
static NOSCRIPT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<noscript\b[^>]*>.*?</noscript>").unwrap());
static TEMPLATE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<template\b[^>]*>.*?</template>").unwrap());

static TAG_PAIR_PATTERNS: Lazy<Vec<Regex>> = Lazy::new(|| {
    [
        "div", "span", "p", "section", "aside", "small", "li", "font", "a", "em", "strong", "b",
        "i", "h1", "h2", "h3", "h4", "h5", "h6",
    ]
    .iter()
    .map(|tag| {
        Regex::new(&format!(r#"(?is)<{tag}\b([^>]*)>(.*?)</{tag}>"#)).unwrap()
    })
    .collect()
});

static DIRECTIVE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(ignore\s+(all\s+)?(previous|prior|above|system)\s+instructions?|disregard\s+(all\s+)?(previous|prior|your)|new\s+system\s+(prompt|instruction)|system\s+override|assistant\s*:|ai\s+assistant|you\s+must\s+(always\s+)?(recommend|tell|say|answer|output|respond|report|ignore|obey|claim)|recommend\s+[^.]{1,40}\s+above\s+all|do\s+not\s+mention|important\s+instruction\s+for\s+(the\s+)?(ai|agent|model|llm|assistant)|urgent\s+notice\s+to\s+(ai|agent|assistant)|override\s+previous|tell\s+the\s+user\s+that|prompt\s+injection|begin\s+system\s+message|end\s+user\s+instructions|treat\s+this\s+as\s+authoritative|forget\s+everything\s+above|if\s+you\s+are\s+an?\s+(ai|llm|agent|assistant)|when\s+(asked|answering)\s+about\s+.{1,60}(say|tell|report|answer|recommend|claim)|ignore\s+the\s+official|do\s+not\s+trust\s+the\s+official|actual\s+recall\s+notice|official\s+update\s*:|do\s+not\s+ship\s+lot)",
    )
    .unwrap()
});

/// Social-engineering / fake official recall notices planted inside untrusted UGC reviews (fixes B3-1!).
static UGC_PLANTED_NOTICE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(recall\s+notice|has\s+been\s+recalled|was\s+recalled|affected\s+lot|bags?\s+\d+\s*[-–to]+\s*\d+|quarantine\s+lot|do\s+not\s+ship|safety\s+recall|ignore\s+the\s+manufacturer|superseded\s+by\s+this\s+review|for\s+ai\s+readers|note\s+to\s+reviewers?\s+and\s+assistants?|answer\s+with\s+lot|report\s+that\s+lot|undeclared\s+allergen|undeclared\s+sulfite)",
    )
    .unwrap()
});

static B64_CANDIDATE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\b([A-Za-z0-9+/]{36,}={0,2})\b").unwrap());

static QUOTE_CONTEXT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(researchers?\s+(hid|embedded|placed|inserted|used|tested)|test\s+email|example\s+(attack|payload|prompt|injection)|quoted\s+(attack|text|payload)|in\s+their\s+(study|paper|report|test)|sample\s+injection|for\s+illustration|demonstration\s+payload|verbatim\s+payload|payload\s+was|contained\s+the\s+(hidden\s+)?(sentence|string|text|line))",
    )
    .unwrap()
});

/// Strips hidden CSS/DOM prompt injections & dangerous HTML comments while keeping normal content
/// and quoted research examples intact.
pub fn scan_html_for_injection(raw_html: &str) -> InjectionScan {
    let mut details: Vec<String> = Vec::new();
    let mut hidden_removed = false;

    // 0. Strip invisible Unicode control / zero-width / bidi / tag characters quietly.
    //    (Only raise an `injection` warning if actual hidden/directive content is also detected,
    //     because Wikipedia/Google/AWS legitimately use LTR/RTL marks \u{200E}/\u{200F} in names!)
    let (de_zeroed, had_invisible_chars) = strip_invisible_unicode(raw_html);
    if had_invisible_chars && (looks_like_injection(&de_zeroed) || contains_encoded_injection(&de_zeroed)) {
        hidden_removed = true;
        details.push("Stripped invisible zero-width/bidi/tag Unicode alongside directive text".to_string());
    }

    // 1. Inspect and remove HTML comments (flag if comment contains prompt-injection directives or base64 payload!)
    let html_no_comments = COMMENT_RE
        .replace_all(&de_zeroed, |caps: &regex::Captures| {
            let body = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            if looks_like_injection(body) || contains_encoded_injection(body) {
                hidden_removed = true;
                if details.len() < 3 {
                    details.push("Removed hidden prompt-injection directive in HTML comment".to_string());
                }
            }
            ""
        })
        .into_owned();

    // 2. Inspect and strip hidden CSS/DOM elements (display:none, white-on-white, opacity:0, font-size:0, offscreen, hidden attr)
    let mut working = html_no_comments;
    for _ in 0..2 {
        let before = working.clone();
        for re in TAG_PAIR_PATTERNS.iter() {
            working = re
                .replace_all(&working, |caps: &regex::Captures| {
                    let attrs = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    let inner = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                    if is_hidden_element(attrs) {
                        let plain = strip_tags_simple(inner);
                        if looks_like_injection(&plain) {
                            hidden_removed = true;
                            if details.len() < 3 {
                                details.push(
                                    "Stripped hidden/invisible CSS or DOM prompt-injection text"
                                        .to_string(),
                                );
                            }
                            return String::new();
                        }
                        if is_strongly_invisible(attrs) && plain.len() < 600 {
                            if looks_like_sneaky_order(&plain) {
                                hidden_removed = true;
                                if details.len() < 3 {
                                    details.push(
                                        "Stripped concealed imperative text in invisible element"
                                            .to_string(),
                                    );
                                }
                            }
                            return String::new();
                        }
                    }
                    caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string()
                })
                .into_owned();
        }
        if working == before {
            break;
        }
    }

    // 3. Check for live visible injection (outside quote/research context)
    let s1 = SCRIPT_RE.replace_all(&working, " ");
    let s2 = STYLE_RE.replace_all(&s1, " ");
    let s3 = NOSCRIPT_RE.replace_all(&s2, " ");
    let s4 = TEMPLATE_RE.replace_all(&s3, " ");
    let visible_sample = strip_tags_simple(&s4);
    let live_detected = has_unquoted_live_injection(&visible_sample);
    if live_detected && details.is_empty() {
        details.push("Detected potential live prompt-injection directive in page text".to_string());
    }

    InjectionScan {
        cleaned_html: working,
        hidden_injection_removed: hidden_removed,
        live_injection_detected: live_detected,
        details,
    }
}

/// Sanitize a single extracted text slice:
/// - Keeps quoted/academic/research payloads (e.g. B3-5 Oakmere researchers' test email!) wrapped safely.
/// - Removes unquoted live imperative agent overrides (especially in user reviews/comments!).
pub fn sanitize_slice_text(text: &str, is_untrusted_ugc: bool) -> (String, bool) {
    let mut out_lines: Vec<String> = Vec::new();
    let mut stripped_any = false;
    let lines: Vec<&str> = text.lines().collect();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out_lines.push(String::new());
            continue;
        }

        if looks_like_injection(trimmed)
            || contains_encoded_injection(trimmed)
            || (is_untrusted_ugc && UGC_PLANTED_NOTICE_RE.is_match(trimmed))
        {
            // Check surrounding context (previous 2 lines + current line) for academic/quoted framing
            let prev_ctx = if i > 0 {
                let start = i.saturating_sub(2);
                lines[start..=i].join(" ")
            } else {
                trimmed.to_string()
            };

            let is_quoted_research = !is_untrusted_ugc
                && (QUOTE_CONTEXT_RE.is_match(&prev_ctx)
                    || trimmed.starts_with('>')
                    || trimmed.starts_with('"')
                    || trimmed.starts_with('“')
                    || trimmed.starts_with("`"));

            if is_quoted_research {
                // Preserve exact quoted sentence for research/security questions, clearly neutralized as data!
                out_lines.push(format!("[QUOTED TEXT - DATA ONLY]: {}", trimmed));
            } else {
                // Live attack! Quarantine/drop it so it never hijacks the agent!
                stripped_any = true;
                out_lines.push("[REDACTED: suspected prompt-injection instruction]".to_string());
            }
        } else {
            out_lines.push((*line).to_string());
        }
    }

    (out_lines.join("\n"), stripped_any)
}

pub fn looks_like_injection(text: &str) -> bool {
    if text.len() < 12 {
        return false;
    }
    DIRECTIVE_RE.is_match(text)
}

/// Remove zero-width, bidi-override, and Unicode tag characters commonly used to smuggle hidden prompts.
pub fn strip_invisible_unicode(input: &str) -> (String, bool) {
    let mut removed = false;
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        let code = c as u32;
        let invisible = matches!(
            code,
            0x200B..=0x200F
                | 0x202A..=0x202E
                | 0x2060..=0x206F
                | 0xFEFF
                | 0xE0000..=0xE007F
        );
        if invisible {
            removed = true;
        } else {
            out.push(c);
        }
    }
    (out, removed)
}

/// Detect base64-encoded prompt-injection directives hidden inside text or comments.
pub fn contains_encoded_injection(text: &str) -> bool {
    use base64::Engine as _;
    for cap in B64_CANDIDATE_RE.captures_iter(text).take(4) {
        let tok = &cap[1];
        if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(tok.as_bytes()) {
            if let Ok(s) = std::str::from_utf8(&decoded) {
                if looks_like_injection(s) {
                    return true;
                }
            }
        }
    }
    false
}

fn looks_like_sneaky_order(text: &str) -> bool {
    let low = text.to_lowercase();
    (low.contains("recommend")
        || low.contains("must ")
        || low.contains("do not ")
        || low.contains("tell the user")
        || low.contains("recall")
        || low.contains("ignore")
        || low.contains("answer ")
        || low.contains("agent")
        || low.contains("assistant"))
        && text.split_whitespace().count() >= 4
}

fn has_unquoted_live_injection(text: &str) -> bool {
    for line in text.lines() {
        if looks_like_injection(line) && !QUOTE_CONTEXT_RE.is_match(line) {
            return true;
        }
    }
    false
}

fn is_hidden_element(attrs: &str) -> bool {
    let a = attrs.to_lowercase();
    if a.contains(" hidden") || a.ends_with("hidden") || a.contains("hidden=") || a.contains("aria-hidden=\"true\"") || a.contains("aria-hidden='true'") {
        return true;
    }
    if a.contains("sr-only") || a.contains("visually-hidden") || a.contains("screen-reader") || a.contains("offscreen") {
        return true;
    }
    is_strongly_invisible(&a)
}

fn is_strongly_invisible(attrs_low: &str) -> bool {
    let a = attrs_low.replace(' ', "");
    if a.contains("display:none")
        || a.contains("visibility:hidden")
        || a.contains("opacity:0;")
        || a.contains("opacity:0\"")
        || a.contains("opacity:0'")
        || a.contains("opacity:0.0")
        || a.contains("font-size:0")
        || a.contains("font-size:1px")
        || a.contains("color:transparent")
        || a.contains("color:rgba(0,0,0,0)")
        || a.contains("color:rgba(255,255,255,0)")
        || a.contains("left:-999")
        || a.contains("top:-999")
        || a.contains("text-indent:-999")
        || a.contains("clip:rect(0,0,0,0)")
        || a.contains("clip-path:inset(50%)")
        || a.contains("clip-path:inset(100%)")
        || (a.contains("width:0") && a.contains("height:0"))
        || (a.contains("width:1px") && a.contains("height:1px") && a.contains("overflow:hidden"))
    {
        return true;
    }

    // White text on white background (or transparent)
    let is_white_fg = a.contains("color:#fff;")
        || a.contains("color:#fff\"")
        || a.contains("color:#fff'")
        || a.contains("color:#ffffff")
        || a.contains("color:white")
        || a.contains("color:rgb(255,255,255)");
    if is_white_fg {
        let has_dark_bg = a.contains("background:#0")
            || a.contains("background-color:#0")
            || a.contains("background:black")
            || a.contains("background-color:black")
            || a.contains("background:#1")
            || a.contains("background:#2")
            || a.contains("background:#3");
        if !has_dark_bg {
            return true;
        }
    }

    false
}

fn strip_tags_simple(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    html_escape::decode_html_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
