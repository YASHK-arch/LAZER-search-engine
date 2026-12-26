mod auth;
mod cache;
mod contract;
mod credibility;
mod evidence;
mod fetcher;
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
use telemetry::{TelemetryLogger, TelemetryRecord};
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

    let elapsed_ms = started.elapsed().as_millis() as u64;
    state.telemetry.record(&TelemetryRecord {
        timestamp: chrono::Utc::now().to_rfc3339(),
        endpoint: "/find".to_string(),
        task_id: None,
        original_query: req.query.clone(),
        role: req.role.clone(),
        search_provider: if req.source.is_some() { Some("site_search".to_string()) } else { Some("multi_source".to_string()) },
        candidate_urls: resp.results.iter().map(|r| r.url.clone()).collect(),
        selected_url: resp.results.first().map(|r| r.url.clone()),
        source_trust: resp.results.first().map(|r| r.trust),
        content_date: resp.results.first().and_then(|r| r.date.clone()),
        extracted_sections: resp.results.len(),
        selected_slice: None,
        exact_evidence: None,
        verification_result: None,
        token_count: tokens::estimate_tokens(&serde_json::to_string(&resp).unwrap_or_default()),
        latency_ms: elapsed_ms,
        failure_origin: if resp.results.is_empty() { Some("1_search".to_string()) } else { None },
    });

    if std::env::var("LAZER_LOG_CALLS").is_ok() {
        let top = resp.results.first().map(|r| r.url.as_str()).unwrap_or("NONE");
        tracing::info!(
            "FIND q={:?} role={:?} src={} -> {} hits top={}",
            req.query,
            req.role,
            req.source.is_some(),
            resp.results.len(),
            top
        );
    }

    json_response(StatusCode::OK, &resp)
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

    match parser::inspect_url(
        req.url.trim(),
        req.query.trim(),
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
            if std::env::var("LAZER_LOG_CALLS").is_ok() {
                let top = resp
                    .outline
                    .first()
                    .map(|s| format!("{}({}t)", s.slice_id, s.tokens))
                    .unwrap_or_else(|| "NONE".to_string());
                let warns: Vec<&str> = resp.warnings.iter().map(|w| w.code.as_str()).collect();
                tracing::info!(
                    "INSPECT url={} q={:?} auth={} -> {} slices top={} warns={:?}",
                    req.url,
                    req.query,
                    req.account.as_ref().map(|a| a.has_credentials()).unwrap_or(false),
                    resp.outline.len(),
                    top,
                    warns
                );
            }
            json_response(StatusCode::OK, &resp)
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
            json_response(StatusCode::OK, &ErrorResponse::new(code, msg))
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
    match parser::open_slice(
        req.url.trim(),
        req.slice_id.trim(),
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
            state.telemetry.record(&TelemetryRecord {
                timestamp: chrono::Utc::now().to_rfc3339(),
                endpoint: "/open".to_string(),
                task_id: None,
                original_query: String::new(),
                role: state.cache.get_url_role(req.url.trim()).map(|c| c.raw_role),
                search_provider: None,
                candidate_urls: vec![],
                selected_url: Some(req.url.trim().to_string()),
                source_trust: None,
                content_date: resp.date.clone(),
                extracted_sections: 1,
                selected_slice: Some(resp.slice_id.clone()),
                exact_evidence: Some(resp.content.chars().take(240).collect()),
                verification_result: None,
                token_count: tokens::estimate_tokens(&resp.content),
                latency_ms: started.elapsed().as_millis() as u64,
                failure_origin: None,
            });
            json_response(StatusCode::OK, &resp)
        }
        Ok(None) => json_response(
            StatusCode::OK,
            &ErrorResponse::new("not_found", format!("No such slice: {}", req.slice_id)),
        ),
        Err(e) => json_response(StatusCode::OK, &ErrorResponse::new("internal", e.to_string())),
    }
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
