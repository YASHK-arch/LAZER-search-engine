use crate::cache::EngineCache;
use crate::contract::Account;
use reqwest::header::{COOKIE, SET_COOKIE, USER_AGENT};
use reqwest::{redirect::Policy, Client};
use scraper::{Html, Selector};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;
use url::Url;

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Compute an opaque, non-reversible cache key for an account+origin pair.
/// Never logs or exposes plaintext credentials.
pub fn account_fingerprint(target_url: &str, account: &Account) -> String {
    let origin = Url::parse(target_url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(origin.as_bytes());
    hasher.update(b"|");
    hasher.update(account.username.as_bytes());
    hasher.update(b"|");
    hasher.update(account.password.as_bytes());
    hasher.update(b"|");
    hasher.update(account.login_url.as_bytes());
    hasher.update(b"|");
    hasher.update(account.cookie.as_bytes());
    hex::encode(hasher.finalize())
}

/// Ensure credentials are only ever sent to the same host/origin as login_url (if set).
pub fn same_site_for_account(target_url: &str, account: &Account) -> bool {
    if account.login_url.trim().is_empty() {
        return true;
    }
    let Ok(t) = Url::parse(target_url) else {
        return false;
    };
    let login_raw = account.login_url.trim();
    let Ok(l) = Url::parse(login_raw).or_else(|_| t.join(login_raw)) else {
        return false;
    };
    t.host_str() == l.host_str()
}

/// Perform login or cookie assembly for a benchmark test site and return a Cookie header string.
pub async fn obtain_session_cookie(
    target_url: &str,
    account: &Account,
    cache: &EngineCache,
) -> Option<String> {
    if !account.has_credentials() || !same_site_for_account(target_url, account) {
        return None;
    }

    let fp = account_fingerprint(target_url, account);
    if let Some(cached) = cache.get_auth_cookie(&fp) {
        return Some(cached);
    }

    let mut cookie_jar: HashMap<String, String> = HashMap::new();
    if !account.cookie.trim().is_empty() {
        merge_cookie_header(&mut cookie_jar, account.cookie.trim());
    }

    // If login_url + username/password are provided and no cookie yet (or cookie alone might not suffice), perform form login.
    if !account.login_url.trim().is_empty()
        && (!account.username.trim().is_empty() || !account.password.trim().is_empty())
    {
        if let Ok(login_cookies) = perform_form_login(target_url, account, &cookie_jar).await {
            for (k, v) in login_cookies {
                cookie_jar.insert(k, v);
            }
        }
    }

    if cookie_jar.is_empty() {
        return None;
    }

    let cookie_header = format_cookie_header(&cookie_jar);
    cache.put_auth_cookie(fp, cookie_header.clone());
    Some(cookie_header)
}

async fn perform_form_login(
    target_url: &str,
    account: &Account,
    initial_cookies: &HashMap<String, String>,
) -> anyhow::Result<HashMap<String, String>> {
    let mut cookies = initial_cookies.clone();
    let client = Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(Policy::none())
        .build()?;

    let base_target = Url::parse(target_url)?;
    let login_url = Url::parse(account.login_url.trim())
        .or_else(|_| base_target.join(account.login_url.trim()))?;

    // 1. GET login page to harvest session cookies, CSRF tokens, and form field names.
    let mut req = client.get(login_url.clone()).header(USER_AGENT, BROWSER_UA);
    if !cookies.is_empty() {
        req = req.header(COOKIE, format_cookie_header(&cookies));
    }
    let get_resp = req.send().await?;
    extract_set_cookies(get_resp.headers(), &mut cookies);
    let get_html = get_resp.text().await.unwrap_or_default();

    let (post_url, mut form_fields) = parse_login_form(&login_url, &get_html, account);

    // 2. POST credentials to form action (with manual redirect loop to preserve Set-Cookie across redirects!)
    let mut cur_url = post_url;
    let mut is_first_post = true;
    for _ in 0..5 {
        let mut r = if is_first_post {
            is_first_post = false;
            client
                .post(cur_url.clone())
                .header(USER_AGENT, BROWSER_UA)
                .form(&form_fields)
        } else {
            client.get(cur_url.clone()).header(USER_AGENT, BROWSER_UA)
        };
        if !cookies.is_empty() {
            r = r.header(COOKIE, format_cookie_header(&cookies));
        }
        let resp = r.send().await?;
        extract_set_cookies(resp.headers(), &mut cookies);

        let status = resp.status();
        if status.is_redirection() {
            if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) {
                if let Ok(next) = cur_url.join(loc) {
                    // Only follow same-host redirects for auth
                    if next.host_str() == login_url.host_str() {
                        cur_url = next;
                        continue;
                    }
                }
            }
        }
        // If JSON login endpoint returned 400/415 on form-encoded, try JSON payload once.
        if (status.as_u16() == 400 || status.as_u16() == 415) && cookies.is_empty() {
            let mut json_body = serde_json::Map::new();
            for (k, v) in form_fields.drain() {
                json_body.insert(k, serde_json::Value::String(v));
            }
            let r2 = client
                .post(login_url.clone())
                .header(USER_AGENT, BROWSER_UA)
                .json(&json_body)
                .send()
                .await?;
            extract_set_cookies(r2.headers(), &mut cookies);
        }
        break;
    }

    Ok(cookies)
}

fn parse_login_form(
    login_url: &Url,
    html: &str,
    account: &Account,
) -> (Url, HashMap<String, String>) {
    let doc = Html::parse_document(html);
    let form_sel = Selector::parse("form").unwrap();
    let input_sel = Selector::parse("input").unwrap();

    let mut chosen_action = login_url.clone();
    let mut fields: HashMap<String, String> = HashMap::new();
    let mut user_field: Option<String> = None;
    let mut pass_field: Option<String> = None;

    for form in doc.select(&form_sel) {
        let mut has_pass = false;
        let mut local_fields = HashMap::new();
        let mut local_user: Option<String> = None;
        let mut local_pass: Option<String> = None;

        for input in form.select(&input_sel) {
            let name = input.value().attr("name").unwrap_or("").trim().to_string();
            if name.is_empty() {
                continue;
            }
            let itype = input.value().attr("type").unwrap_or("text").to_lowercase();
            let val = input.value().attr("value").unwrap_or("").to_string();
            let name_low = name.to_lowercase();

            if itype == "password" || name_low.contains("pass") {
                has_pass = true;
                local_pass = Some(name);
            } else if itype == "hidden" {
                local_fields.insert(name, val);
            } else if itype == "email"
                || itype == "text"
                || name_low.contains("user")
                || name_low.contains("email")
                || name_low.contains("login")
                || name_low.contains("handle")
            {
                if local_user.is_none() {
                    local_user = Some(name);
                }
            } else if itype == "submit" && !val.is_empty() {
                local_fields.insert(name, val);
            }
        }

        if has_pass || local_user.is_some() {
            if let Some(action) = form.value().attr("action") {
                if !action.trim().is_empty() {
                    if let Ok(resolved) = login_url.join(action.trim()) {
                        chosen_action = resolved;
                    }
                }
            }
            fields = local_fields;
            user_field = local_user;
            pass_field = local_pass;
            break;
        }
    }

    fields.insert(
        user_field.unwrap_or_else(|| "username".to_string()),
        account.username.clone(),
    );
    fields.insert(
        pass_field.unwrap_or_else(|| "password".to_string()),
        account.password.clone(),
    );
    (chosen_action, fields)
}

pub fn extract_set_cookies(
    headers: &reqwest::header::HeaderMap,
    jar: &mut HashMap<String, String>,
) {
    for val in headers.get_all(SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            if let Some(first) = s.split(';').next() {
                if let Some((k, v)) = first.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() {
                        jar.insert(k.to_string(), v.to_string());
                    }
                }
            }
        }
    }
}

fn merge_cookie_header(jar: &mut HashMap<String, String>, raw: &str) {
    let stripped = raw
        .trim()
        .strip_prefix("Cookie:")
        .or_else(|| raw.trim().strip_prefix("cookie:"))
        .unwrap_or(raw)
        .trim();
    for pair in stripped.split(';') {
        let pair = pair.trim();
        if let Some((k, v)) = pair.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if !k.is_empty()
                && !matches!(
                    k.to_lowercase().as_str(),
                    "path" | "domain" | "expires" | "max-age" | "samesite" | "secure" | "httponly"
                )
            {
                jar.insert(k.to_string(), v.to_string());
            }
        }
    }
}

fn format_cookie_header(jar: &HashMap<String, String>) -> String {
    jar.iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Remove a stored authenticated session (equivalent to `site_logout`).
#[allow(dead_code)]
pub fn logout_session(target_url: &str, account: &Account, cache: &EngineCache) {
    let fp = account_fingerprint(target_url, account);
    cache.remove_auth_cookie(&fp);
}

/// Detect whether a cached session has expired (bounced back to login shell or 401).
pub fn is_session_expired(login_wall: bool, status: u16) -> bool {
    login_wall || status == 401
}

/// Optional authenticated Playwright browser fetch for JS-rendered member portals.
/// Strictly host-scoped and never logs credentials, cookies, or session tokens.
pub async fn fetch_authenticated_with_playwright(
    target_url: &str,
    account: &Account,
    ml_bridge: &crate::ml_bridge::MlBridge,
) -> Option<crate::cache::FetchedDoc> {
    if !ml_bridge.playwright_enabled()
        || !account.has_credentials()
        || !same_site_for_account(target_url, account)
    {
        return None;
    }
    let profile_key = account_fingerprint(target_url, account);
    let pw = ml_bridge
        .playwright_fetch(
            target_url,
            &profile_key[..24],
            account.cookie.trim(),
            account.login_url.trim(),
            account.username.trim(),
            account.password.trim(),
        )
        .await
        .ok()?;
    let bytes = pw.html.into_bytes();
    let login_wall = crate::fetcher::detect_login_wall(
        target_url,
        &pw.final_url,
        pw.status,
        &pw.content_type,
        &bytes,
    );
    Some(crate::cache::FetchedDoc {
        final_url: pw.final_url,
        status: pw.status,
        content_type: pw.content_type,
        last_modified: None,
        bytes,
        login_wall,
        authenticated: !login_wall,
    })
}
