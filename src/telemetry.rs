//! Complete Endpoint Token Accounting & Diagnostic Telemetry.
//!
//! Records measurements from the EXACT serialized JSON response bytes for all
//! three endpoints (`/find`, `/inspect`, `/open`) without modifying `agent-search/1`.
//!
//! IMPORTANT: The official Hack the Flame benchmark tokenizer is NOT exposed by
//! `run-benchmark.sh`. All `estimated_*_tokens` fields use LAZER's heuristic
//! approximation (`tokens::estimate_tokens`), NOT an exact BPE tokenizer.
//! Byte and character counts are always exact.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryRecord {
    pub endpoint: String,
    pub timestamp: String,
    pub latency_ms: u64,
    pub serialized_bytes: usize,
    pub serialized_chars: usize,
    pub estimated_response_tokens: u64,
    pub estimated_content_tokens: u64,
    pub token_estimator: &'static str,
    pub num_results: usize,
    pub num_outline_slices: usize,
    pub num_opened_slices: usize,
    pub url_hash: Option<String>,
    pub slice_id: Option<String>,
    pub query_hash: Option<String>,
    pub cache_hit: bool,
    pub task_id: Option<String>,
    pub failure_origin: Option<String>,
}

pub fn short_hash(input: &str) -> String {
    let h = hex::encode(Sha256::digest(input.as_bytes()));
    h[..12].to_string()
}

pub struct TelemetryLogger {
    path: Option<PathBuf>,
    lock: Mutex<()>,
}

impl TelemetryLogger {
    pub fn from_env() -> Self {
        let path = std::env::var("LAZER_TELEMETRY_LOG")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    pub fn record(&self, rec: &TelemetryRecord) {
        let Some(p) = &self.path else {
            return;
        };
        let Ok(line) = serde_json::to_string(rec) else {
            return;
        };
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", line);
        }
    }
}
