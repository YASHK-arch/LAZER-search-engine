mod auth;
mod cache;
mod contract;
mod credibility;
mod evidence;
mod fetcher;
mod focus;
mod freshness;
mod ml_bridge;
mod multihop;
mod parser;
mod pbr;
mod roles;
mod search;
mod searchclaw;
mod searcrawl;
mod storm_sources;
mod telemetry;
mod tokens;
mod wikidata;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use cache::EngineCache;
use clap::Parser;
use contract::{
    ErrorResponse, FindRequest, FindResponse, InspectRequest, OpenRequest, CONTRACT_VERSION,
    MAX_FIND_BYTES, MAX_INSPECT_BYTES, MAX_OPEN_BYTES,
};
use fetcher::Fetcher;
use ml_bridge::MlBridge;
use search::worker::SearchWorker;
use telemetry::{short_hash, TelemetryLogger, TelemetryRecord};
use serde::Serialize;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "lazer-search", about = "High-precision Rust Agent Search Engine (agent-search/1)")]
struct Args {
    #[arg(long, default_value_t = 8787)]
    port: u16,

    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    #[arg(long, default_value_t = 4)]
    workers: usize,
}

#[derive(Clone)]
struct AppState {
    cache: Arc<EngineCache>,
    worker: Arc<SearchWorker>,
    fetcher: Arc<Fetcher>,
    ml_bridge: Arc<MlBridge>,
    telemetry: Arc<TelemetryLogger>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive("lazer_search=info".parse()?))
        .with_target(false)
        .init();

    let args = Args::parse();
    let script_path = locate_worker_script("search_worker.py");
    let ml_script_path = locate_worker_script("ml_worker.py");
    tracing::info!(
        "Starting lazer-search on {}:{} (worker: {}, ml: {})",
        args.host,
        args.port,
        script_path.display(),
        ml_script_path.display()
    );

    let cache = Arc::new(EngineCache::new());
    let worker = Arc::new(SearchWorker::new(script_path, args.workers));
    let ml_bridge = Arc::new(MlBridge::new(ml_script_path));
    let fetcher = Arc::new(Fetcher::new(cache.clone(), worker.clone(), ml_bridge.clone()));
    let telemetry = Arc::new(TelemetryLogger::from_env());

    // Warm up search worker and local cross-encoder reranker in background (zero port-bind delay!)
    let warm_worker = worker.clone();
    tokio::spawn(async move {
        warm_worker.warm_up().await;
    });
    let warm_ml = ml_bridge.clone();
    tokio::spawn(async move {
        warm_ml.warm_up().await;
    });

    let state = AppState {
        cache,
        worker,
        fetcher,
        ml_bridge,
        telemetry,
    };

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/find", post(find_handler))
        .route("/inspect", post(inspect_handler))
        .route("/open", post(open_handler))
        .with_state(state);

    let addr: SocketAddr = format!("{}:{}", args.host, args.port).parse()?;
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("Listening on http://{}", addr);

    axum::serve(listener, app).await?;
    Ok(())
}

fn locate_worker_script(name: &str) -> PathBuf {
    let direct = PathBuf::from("scripts").join(name);
    if direct.exists() {
        return direct;
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            let cand = anc.join("scripts").join(name);
            if cand.exists() {
                return cand;
            }
        }
    }
    direct
}

async fn health_handler() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok", "contract": CONTRACT_VERSION }))
}

async fn find_handler(
    State(state): State<AppState>,
    Json(req): Json<FindRequest>,
) -> Response {
    if req.contract != CONTRACT_VERSION {
        return json_response(
            StatusCode::OK,
            &ErrorResponse::new("unsupported", format!("Unsupported contract: {}", req.contract)),
        );
    }

    let started = std::time::Instant::now();
    let find_cache_key = format!(
        "find::{}::{}::{}",
        req.query.trim().to_lowercase(),
        req.role.as_deref().unwrap_or("").to_lowercase(),
        req.freshness.as_ref().map(|f| f.max_age_days).unwrap_or(0)
    );
    let cache_hit = req.source.is_none() && state.cache.has_search(&find_cache_key);

    let results = search::handle_find(
        &req,
        state.fetcher.clone(),
        state.cache.clone(),
        state.worker.clone(),
        state.ml_bridge.clone(),
    )
    .await;

    let mut resp = FindResponse { results };
    // Enforce 64 KiB cap strictly
    while serde_json::to_vec(&resp).map(|b| b.len()).unwrap_or(0) > MAX_FIND_BYTES
        && resp.results.len() > 1
    {
        resp.results.pop();
    }

    let serialized = serde_json::to_string(&resp).unwrap_or_default();
    let content_text: String = resp
        .results
        .iter()
        .map(|r| format!("{} {} {}", r.title, r.url, r.why))
        .collect::<Vec<_>>()
        .join("\n");
    let elapsed_ms = started.elapsed().as_millis() as u64;
    state.telemetry.record(&TelemetryRecord {
        endpoint: "/find".to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        latency_ms: elapsed_ms,
        serialized_bytes: serialized.len(),
        serialized_chars: serialized.chars().count(),
        estimated_response_tokens: tokens::estimate_tokens(&serialized),
        estimated_content_tokens: tokens::estimate_tokens(&content_text),
        token_estimator: "heuristic_word_char_avg_approx",
        num_results: resp.results.len(),
        num_outline_slices: 0,
        num_opened_slices: 0,
        url_hash: resp.results.first().map(|r| short_hash(&r.url)),
        slice_id: None,
        query_hash: Some(short_hash(req.query.trim())),
        cache_hit,
        task_id: None,
        failure_origin: if resp.results.is_empty() { Some("1_search".to_string()) } else { None },
    });

    if std::env::var("LAZER_LOG_CALLS").is_ok() {
        let take_n = if req.source.is_some() { 8 } else { 3 };
        let top: Vec<&str> = resp.results.iter().take(take_n).map(|r| r.url.as_str()).collect();
        tracing::info!(
            "FIND q={:?} role={:?} src={} -> {} hits ({}B, ~{}t) top={:?}",
            req.query,
            req.role,
            req.source.is_some(),
            resp.results.len(),
            serialized.len(),
            tokens::estimate_tokens(&serialized),
            top
        );
    }

    raw_json_response(StatusCode::OK, serialized.into_bytes())
}

async fn inspect_handler(
    State(state): State<AppState>,
    Json(req): Json<InspectRequest>,
) -> Response {
    if req.contract != CONTRACT_VERSION {
        return json_response(
            StatusCode::OK,
            &ErrorResponse::new("unsupported", format!("Unsupported contract: {}", req.contract)),
        );
    }

    let started = std::time::Instant::now();
    let url_trimmed = req.url.trim();
    let query_trimmed = req.query.trim();
    let url_key = Fetcher::cache_key(url_trimmed, req.account.as_ref());
    let cache_hit = state.cache.has_parsed(&url_key);

    match parser::inspect_url(
        url_trimmed,
        query_trimmed,
        req.account.as_ref(),
        state.fetcher.clone(),
        state.cache.clone(),
        state.worker.clone(),
        state.ml_bridge.clone(),
    )
    .await
    {
        Ok(mut resp) => {
            while serde_json::to_vec(&resp).map(|b| b.len()).unwrap_or(0) > MAX_INSPECT_BYTES
                && resp.outline.len() > 1
            {
                resp.outline.pop();
            }
            let serialized = serde_json::to_string(&resp).unwrap_or_default();
            let content_text: String = resp
                .outline
                .iter()
                .map(|o| format!("{} {}", o.slice_id, o.title))
                .collect::<Vec<_>>()
                .join("\n");
            state.telemetry.record(&TelemetryRecord {
                endpoint: "/inspect".to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                latency_ms: started.elapsed().as_millis() as u64,
                serialized_bytes: serialized.len(),
                serialized_chars: serialized.chars().count(),
                estimated_response_tokens: tokens::estimate_tokens(&serialized),
                estimated_content_tokens: tokens::estimate_tokens(&content_text),
                token_estimator: "heuristic_word_char_avg_approx",
                num_results: 0,
                num_outline_slices: resp.outline.len(),
                num_opened_slices: 0,
                url_hash: Some(short_hash(url_trimmed)),
                slice_id: None,
                query_hash: Some(short_hash(query_trimmed)),
                cache_hit,
                task_id: None,
                failure_origin: if resp.outline.is_empty() { Some("5_extraction".to_string()) } else { None },
            });
            if std::env::var("LAZER_LOG_CALLS").is_ok() {
                let top3: Vec<String> = resp
                    .outline
                    .iter()
                    .take(3)
                    .map(|s| format!("{}({}t)", s.slice_id, s.tokens))
                    .collect();
                let warns: Vec<&str> = resp.warnings.iter().map(|w| w.code.as_str()).collect();
                tracing::info!(
                    "INSPECT url={} q={:?} auth={} -> {} slices ({}B, ~{}t) top3={:?} warns={:?}",
                    req.url,
                    req.query,
                    req.account.as_ref().map(|a| a.has_credentials()).unwrap_or(false),
                    resp.outline.len(),
                    serialized.len(),
                    tokens::estimate_tokens(&serialized),
                    top3,
                    warns
                );
            }
            raw_json_response(StatusCode::OK, serialized.into_bytes())
        }
        Err(e) => {
            let msg = e.to_string();
            let code = if msg.contains("Invalid URL") || msg.contains("Only http/https") {
                "unsupported"
            } else if msg.starts_with("blocked:") {
                "blocked"
            } else {
                "internal"
            };
            let err_body = ErrorResponse::new(code, msg);
            let serialized = serde_json::to_string(&err_body).unwrap_or_default();
            state.telemetry.record(&TelemetryRecord {
                endpoint: "/inspect".to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                latency_ms: started.elapsed().as_millis() as u64,
                serialized_bytes: serialized.len(),
                serialized_chars: serialized.chars().count(),
                estimated_response_tokens: tokens::estimate_tokens(&serialized),
                estimated_content_tokens: 0,
                token_estimator: "heuristic_word_char_avg_approx",
                num_results: 0,
                num_outline_slices: 0,
                num_opened_slices: 0,
                url_hash: Some(short_hash(url_trimmed)),
                slice_id: None,
                query_hash: Some(short_hash(query_trimmed)),
                cache_hit,
                task_id: None,
                failure_origin: Some(if code == "blocked" { "3_fetching".to_string() } else { "5_extraction".to_string() }),
            });
            raw_json_response(StatusCode::OK, serialized.into_bytes())
        }
    }
}

async fn open_handler(
    State(state): State<AppState>,
    Json(req): Json<OpenRequest>,
) -> Response {
    if req.contract != CONTRACT_VERSION {
        return json_response(
            StatusCode::OK,
            &ErrorResponse::new("unsupported", format!("Unsupported contract: {}", req.contract)),
        );
    }

    let started = std::time::Instant::now();
    let url_trimmed = req.url.trim();
    let sid_trimmed = req.slice_id.trim();
    let url_key = Fetcher::cache_key(url_trimmed, req.account.as_ref());
    let cache_hit = state.cache.has_slice(&url_key, sid_trimmed);
    let qhash = state.cache.get_slice_query(&url_key, sid_trimmed);

    match parser::open_slice(
        url_trimmed,
        sid_trimmed,
        req.account.as_ref(),
        state.fetcher.clone(),
        state.cache.clone(),
        state.worker.clone(),
        state.ml_bridge.clone(),
    )
    .await
    {
        Ok(Some(mut resp)) => {
            // Strictly enforce 256 KiB cap
            if resp.content.len() > MAX_OPEN_BYTES - 2048 {
                let mut end = MAX_OPEN_BYTES - 2048;
                while !resp.content.is_char_boundary(end) && end > 0 {
                    end -= 1;
                }
                resp.content.truncate(end);
                resp.warnings.push(contract::Warning::new(
                    "partial",
                    "Slice content truncated to fit 256 KiB response limit.",
                ));
            }
            let serialized = serde_json::to_string(&resp).unwrap_or_default();
            if std::env::var("LAZER_LOG_CALLS").is_ok() {
                tracing::info!(
                    "OPEN url={} sid={} ({}B, ~{}t)",
                    url_trimmed,
                    resp.slice_id,
                    serialized.len(),
                    tokens::estimate_tokens(&serialized)
                );
            }
            state.telemetry.record(&TelemetryRecord {
                endpoint: "/open".to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                latency_ms: started.elapsed().as_millis() as u64,
                serialized_bytes: serialized.len(),
                serialized_chars: serialized.chars().count(),
                estimated_response_tokens: tokens::estimate_tokens(&serialized),
                estimated_content_tokens: tokens::estimate_tokens(&resp.content),
                token_estimator: "heuristic_word_char_avg_approx",
                num_results: 0,
                num_outline_slices: 0,
                num_opened_slices: 1,
                url_hash: Some(short_hash(url_trimmed)),
                slice_id: Some(resp.slice_id.clone()),
                query_hash: qhash,
                cache_hit,
                task_id: None,
                failure_origin: None,
            });
            raw_json_response(StatusCode::OK, serialized.into_bytes())
        }
        Ok(None) => {
            let err_body = ErrorResponse::new("not_found", format!("No such slice: {}", sid_trimmed));
            let serialized = serde_json::to_string(&err_body).unwrap_or_default();
            state.telemetry.record(&TelemetryRecord {
                endpoint: "/open".to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                latency_ms: started.elapsed().as_millis() as u64,
                serialized_bytes: serialized.len(),
                serialized_chars: serialized.chars().count(),
                estimated_response_tokens: tokens::estimate_tokens(&serialized),
                estimated_content_tokens: 0,
                token_estimator: "heuristic_word_char_avg_approx",
                num_results: 0,
                num_outline_slices: 0,
                num_opened_slices: 0,
                url_hash: Some(short_hash(url_trimmed)),
                slice_id: Some(sid_trimmed.to_string()),
                query_hash: qhash,
                cache_hit,
                task_id: None,
                failure_origin: Some("6_evidence_selection".to_string()),
            });
            raw_json_response(StatusCode::OK, serialized.into_bytes())
        }
        Err(e) => {
            let err_body = ErrorResponse::new("internal", e.to_string());
            let serialized = serde_json::to_string(&err_body).unwrap_or_default();
            state.telemetry.record(&TelemetryRecord {
                endpoint: "/open".to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                latency_ms: started.elapsed().as_millis() as u64,
                serialized_bytes: serialized.len(),
                serialized_chars: serialized.chars().count(),
                estimated_response_tokens: tokens::estimate_tokens(&serialized),
                estimated_content_tokens: 0,
                token_estimator: "heuristic_word_char_avg_approx",
                num_results: 0,
                num_outline_slices: 0,
                num_opened_slices: 0,
                url_hash: Some(short_hash(url_trimmed)),
                slice_id: Some(sid_trimmed.to_string()),
                query_hash: qhash,
                cache_hit,
                task_id: None,
                failure_origin: Some("5_extraction".to_string()),
            });
            raw_json_response(StatusCode::OK, serialized.into_bytes())
        }
    }
}

fn raw_json_response(status: StatusCode, bytes: Vec<u8>) -> Response {
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json; charset=utf-8")],
        bytes,
    )
        .into_response()
}

fn json_response<T: Serialize>(status: StatusCode, body: &T) -> Response {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| {
        b"{\"error\":{\"code\":\"internal\",\"message\":\"serialization failed\"}}".to_vec()
    });
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json; charset=utf-8")],
        bytes,
    )
        .into_response()
}
