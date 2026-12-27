//! Blocker 10: Native Rust Wikidata Knowledge Graph Client (CC0 Public Domain).
//!
//! Zero-cost, zero API key, fully general entity-linking & 1-hop graph resolution:
//!   - Resolves an entity title to its Wikidata Q-ID via `wbsearchentities`.
//!   - Fetches structured claims (`Special:EntityData/{QID}.json`).
//!   - Follows 1-hop linked entity Q-IDs (batch `wbgetentities` call!) for:
//!       * P138  named after (namesake!)
//!       * P84   architect / P170 creator / P287 designed by
//!       * P569  date of birth / P570 date of death / P19 place of birth
//!       * P571  inception (founded) / P619 UTC launch date / P1619 date of official opening
//!       * P166  award received (WITH P585 point-in-time year qualifier!)
//!       * P22/P25/P26/P40  father / mother / spouse / child
//!   - Formats compact verified triples (~40-120 tokens) to enrich `multihop-facts`!

use crate::cache::EngineCache;
use reqwest::header::USER_AGENT;
use reqwest::Client;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const WD_UA: &str = "LazerAgentSearch/1.0 (https://github.com/YASHK-arch/LAZER-search-engine; research@lazer-search.dev)";

const PROP_LABELS: &[(&str, &str)] = &[
    ("P138", "Named after"),
    ("P287", "Designed by"),
    ("P84", "Architect"),
    ("P170", "Creator"),
    ("P112", "Founded by"),
    ("P569", "Date of birth"),
    ("P19", "Place of birth"),
    ("P570", "Date of death"),
    ("P571", "Founded/Inception"),
    ("P619", "Launch date"),
    ("P1619", "Official opening"),
    ("P793", "Key event"),
    ("P166", "Award received"),
    ("P22", "Father"),
    ("P25", "Mother"),
    ("P26", "Spouse"),
    ("P40", "Child"),
];

/// Given a page title (e.g. "Chandra X-ray Observatory - Wikipedia") or query subject,
/// return compact Wikidata structured triples including resolved 1-hop entity names AND
/// linked-entity birth/founding dates!
pub async fn fetch_wikidata_facts(
    client: &Client,
    cache: &EngineCache,
    raw_title: &str,
) -> Option<Vec<String>> {
    let entity_name = raw_title
        .trim()
        .trim_end_matches(" - Wikipedia")
        .trim_end_matches(" — Wikipedia")
        .trim_end_matches(" | Britannica")
        .trim_end_matches(" - NobelPrize.org")
        .trim_end_matches(" | NASA")
        .trim();
    if entity_name.len() < 3 || entity_name.len() > 80 {
        return None;
    }
    let en_low = entity_name.to_lowercase();
    if matches!(
        en_low.as_str(),
        "mission"
            | "overview"
            | "history"
            | "about"
            | "home"
            | "index"
            | "pricing"
            | "limits"
            | "security"
            | "documentation"
            | "docs"
            | "introduction"
            | "summary"
            | "facts"
            | "biography"
            | "features"
            | "faq"
            | "faqs"
    ) {
        return None;
    }

    let cache_key = format!("wd::{}", entity_name.to_lowercase());
    if let Some(cached) = cache.get_wikidata(&cache_key) {
        return if cached.is_empty() { None } else { Some(cached) };
    }

    let search_url = format!(
        "https://www.wikidata.org/w/api.php?action=wbsearchentities&search={}&language=en&format=json&limit=1",
        percent_encoding::utf8_percent_encode(entity_name, percent_encoding::NON_ALPHANUMERIC)
    );
    let resp = client
        .get(&search_url)
        .header(USER_AGENT, WD_UA)
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?;
    let search_json: Value = resp.json().await.ok()?;
    let qid = search_json
        .get("search")?
        .as_array()?
        .first()?
        .get("id")?
        .as_str()?
        .to_string();

    let ent_url = format!(
        "https://www.wikidata.org/w/api.php?action=wbgetentities&ids={}&props=labels|descriptions|claims&languages=en&format=json",
        qid
    );
    let ent_resp = client
        .get(&ent_url)
        .header(USER_AGENT, WD_UA)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .ok()?;
    let ent_json: Value = ent_resp.json().await.ok()?;
    let entity = ent_json.get("entities")?.get(&qid)?;
    let claims = entity.get("claims")?;
    let label = entity
        .pointer("/labels/en/value")
        .and_then(Value::as_str)
        .unwrap_or(entity_name);
    let desc = entity
        .pointer("/descriptions/en/value")
        .and_then(Value::as_str)
        .unwrap_or("");

    // Collect all referenced Q-IDs (including P138/P84/P287/P19/P166/family) to resolve in ONE batch call!
    let mut ref_qids: HashSet<String> = HashSet::new();
    let mut raw_entries: Vec<(String, String, Option<String>, Option<String>)> = Vec::new(); // (prop_label, value_or_qid, qualifier_year, prop_code)

    for &(prop, prop_lbl) in PROP_LABELS {
        let Some(arr) = claims.get(prop).and_then(Value::as_array) else {
            continue;
        };
        let cap = if prop == "P166" || prop == "P40" || prop == "P26" { 6 } else { 3 };
        for item in arr.iter().take(cap) {
            let dv = item.pointer("/mainsnak/datavalue");
            let Some(dv) = dv else { continue };
            let dtype = dv.get("type").and_then(Value::as_str).unwrap_or("");
            let qual_yr = extract_qualifier_year(item);
            if dtype == "wikibase-entityid" {
                if let Some(target_id) = dv.pointer("/value/id").and_then(Value::as_str) {
                    ref_qids.insert(target_id.to_string());
                    raw_entries.push((prop_lbl.to_string(), target_id.to_string(), qual_yr, Some(prop.to_string())));
                }
            } else if dtype == "time" {
                if let Some(t) = dv.pointer("/value/time").and_then(Value::as_str) {
                    let clean_t = clean_wd_time(t);
                    raw_entries.push((prop_lbl.to_string(), clean_t, qual_yr, None));
                }
            }
        }
    }

    // Batch-resolve all linked Q-IDs (plus fetch P569 birth date / P19 birth place for linked humans!)
    let mut label_map: HashMap<String, String> = HashMap::new();
    let mut linked_bio: HashMap<String, String> = HashMap::new();
    if !ref_qids.is_empty() {
        let ids_vec: Vec<String> = ref_qids.into_iter().take(30).collect();
        let batch_url = format!(
            "https://www.wikidata.org/w/api.php?action=wbgetentities&ids={}&props=labels|claims&languages=en&format=json",
            ids_vec.join("|")
        );
        if let Ok(br) = client
            .get(&batch_url)
            .header(USER_AGENT, WD_UA)
            .timeout(Duration::from_secs(5))
            .send()
            .await
        {
            if let Ok(bj) = br.json::<Value>().await {
                if let Some(ents) = bj.get("entities").and_then(Value::as_object) {
                    for (id, ev) in ents {
                        if let Some(lbl) = ev.pointer("/labels/en/value").and_then(Value::as_str) {
                            label_map.insert(id.clone(), lbl.to_string());
                        }
                        // For key 1-hop humans (named_after / architect / creator / spouse / child), extract birth year inline!
                        if let Some(born) = ev
                            .pointer("/claims/P569/0/mainsnak/datavalue/value/time")
                            .and_then(Value::as_str)
                        {
                            linked_bio.insert(id.clone(), format!("born {}", clean_wd_time(born)));
                        }
                    }
                }
            }
        }
    }

    let mut lines = Vec::new();
    if !desc.is_empty() {
        lines.push(format!("- Wikidata {} ({}): {}", label, qid, desc));
    }
    for (prop_lbl, val, qual_yr, prop_code) in raw_entries {
        if val.starts_with('Q') && val[1..].chars().all(|c| c.is_ascii_digit()) {
            let resolved = label_map.get(&val).cloned().unwrap_or(val.clone());
            // Filter noisy award entries (keep Nobel Prizes & major awards)
            if prop_code.as_deref() == Some("P166")
                && qual_yr.is_none()
                && !resolved.to_lowercase().contains("nobel")
            {
                continue;
            }
            let mut line = format!("- Wikidata {}: {}", prop_lbl, resolved);
            if let Some(yr) = qual_yr {
                line.push_str(&format!(" ({})", yr));
            }
            if matches!(
                prop_code.as_deref(),
                Some("P138" | "P84" | "P287" | "P170" | "P112" | "P22" | "P25" | "P26" | "P40")
            ) {
                if let Some(bio) = linked_bio.get(&val) {
                    line.push_str(&format!(" [{}]", bio));
                }
            }
            lines.push(line);
        } else {
            lines.push(format!("- Wikidata {}: {}", prop_lbl, val));
        }
    }

    if lines.len() > 16 {
        lines.truncate(16);
    }
    cache.put_wikidata(cache_key, lines.clone());
    if lines.is_empty() { None } else { Some(lines) }
}

/// Query-aware filtering of Wikidata triples so unrelated attributes (e.g. death date,
/// unrelated awards, or generic descriptions) do not bloat multi-hop responses.
pub fn filter_wikidata_facts(lines: Vec<String>, query: &str) -> Vec<String> {
    let ql = query.to_lowercase();
    let wants_death = ql.contains("died") || ql.contains("death");
    let wants_award = ql.contains("nobel") || ql.contains("prize") || ql.contains("award") || ql.contains("laureate");
    let wants_family = ql.contains("daughter")
        || ql.contains("son")
        || ql.contains("married")
        || ql.contains("spouse")
        || ql.contains("wife")
        || ql.contains("husband")
        || ql.contains("parent")
        || ql.contains("father")
        || ql.contains("mother")
        || ql.contains("child")
        || ql.contains("brother")
        || ql.contains("sister");
    let wants_design = ql.contains("design") || ql.contains("architect") || ql.contains("creator") || ql.contains("built") || ql.contains("engineer");
    let wants_birth = ql.contains("born") || ql.contains("birth") || ql.contains("how old") || ql.contains("age") || ql.contains("years");
    let wants_date = ql.contains("found") || ql.contains("open") || ql.contains("launch") || ql.contains("dedicat") || ql.contains("year") || ql.contains("date");
    let wants_named = ql.contains("named") || ql.contains("namesake");

    let mut out = Vec::new();
    for line in lines {
        let ll = line.to_lowercase();
        // Drop unresolved raw Wikidata Q-IDs like "Father: Q134067774"
        if ll.contains(": q") && line.split(": Q").nth(1).map(|s| s.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)).unwrap_or(false) {
            continue;
        }
        let keep = if ll.contains("date of death") {
            wants_death
        } else if ll.contains("award received") {
            wants_award
        } else if ll.contains("father:") || ll.contains("mother:") || ll.contains("spouse:") || ll.contains("child:") {
            wants_family
        } else if ll.contains("designed by") || ll.contains("architect") || ll.contains("creator") || ll.contains("named after") {
            true
        } else if ll.contains("date of birth") || ll.contains("place of birth") {
            true
        } else if ll.contains("founded/inception") || ll.contains("launch date") || ll.contains("official opening") || ll.contains("founded by") || ll.contains("key event") {
            true
        } else {
            // Keep brief entity description when helpful for disambiguation
            !wants_birth && !wants_date && !wants_named && !wants_family && !wants_design && !wants_award
        };
        if keep {
            out.push(line);
        }
        if out.len() >= 14 {
            break;
        }
    }
    crate::focus::dedup_fact_lines(out)
}

fn extract_qualifier_year(claim: &Value) -> Option<String> {
    let t = claim
        .pointer("/qualifiers/P585/0/datavalue/value/time")
        .and_then(Value::as_str)?;
    Some(clean_wd_time(t))
}

fn clean_wd_time(raw: &str) -> String {
    let s = raw.trim_start_matches('+');
    let date_part = s.split('T').next().unwrap_or(s);
    if date_part.ends_with("-00-00") {
        date_part[..4].to_string()
    } else if date_part.ends_with("-00") {
        date_part[..7].to_string()
    } else {
        date_part.to_string()
    }
}
