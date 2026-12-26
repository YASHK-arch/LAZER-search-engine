use crate::search::Candidate;
use reqwest::header::USER_AGENT;
use reqwest::Client;
use serde::Deserialize;

const WIKI_UA: &str = "LazerAgentSearch/1.0 (https://github.com/lazer-search; research@lazer-search.dev)";

#[derive(Debug, Deserialize)]
struct WikiResp {
    query: Option<WikiQuery>,
}

#[derive(Debug, Deserialize)]
struct WikiQuery {
    search: Vec<WikiHit>,
}

#[derive(Debug, Deserialize)]
struct WikiHit {
    title: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    timestamp: String,
}

pub async fn search_wikipedia(client: &Client, query: &str, limit: usize) -> Vec<Candidate> {
    let url = format!(
        "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&format=json&srlimit={}&srprop=snippet|timestamp",
        percent_encoding::utf8_percent_encode(query, percent_encoding::NON_ALPHANUMERIC),
        limit.min(8)
    );

    let Ok(resp) = client
        .get(&url)
        .header(USER_AGENT, WIKI_UA)
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await
    else {
        return Vec::new();
    };

    let Ok(parsed) = resp.json::<WikiResp>().await else {
        return Vec::new();
    };

    let Some(q) = parsed.query else {
        return Vec::new();
    };

    let q_low = query.trim().to_lowercase();
    q.search
        .into_iter()
        .enumerate()
        .map(|(idx, hit)| {
            let slug = hit.title.replace(' ', "_");
            let page_url = format!(
                "https://en.wikipedia.org/wiki/{}",
                percent_encoding::utf8_percent_encode(&slug, percent_encoding::CONTROLS)
                    .to_string()
                    .replace(' ', "_")
            );
            let date = if hit.timestamp.len() >= 10 {
                Some(hit.timestamp[..10].to_string())
            } else {
                None
            };
            let clean_snip = strip_html_tags(&hit.snippet);
            let t_low = hit.title.to_lowercase();
            let exact_boost = if t_low == q_low {
                24.0
            } else if idx == 0 && (q_low.contains(&t_low) || t_low.contains(&q_low)) {
                14.0
            } else {
                (4.0 - idx as f64).max(0.0) * 1.5
            };
            Candidate {
                url: page_url,
                title: format!("{} - Wikipedia", hit.title),
                snippet: clean_snip,
                date,
                source: "wikipedia".to_string(),
                base_trust: 0.86,
                extra_boost: exact_boost,
            }
        })
        .collect()
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    html_escape::decode_html_entities(&out).into_owned()
}
