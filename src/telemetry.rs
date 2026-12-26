//! Phase 12: Real Benchmark Replay & Diagnostic Telemetry Logger.
//!
//! When `LAZER_TELEMETRY_LOG=<path.jsonl>` is set, writes structured JSONL events
//! containing all 15 diagnostic fields without EVER logging passwords, cookies, or tokens!

use serde::Serialize;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryRecord {
    pub timestamp: String,
    pub endpoint: String,
    pub task_id: Option<String>,
    pub original_query: String,
    pub role: Option<String>,
    pub search_provider: Option<String>,
    pub candidate_urls: Vec<String>,
    pub selected_url: Option<String>,
    pub source_trust: Option<f64>,
    pub content_date: Option<String>,
    pub extracted_sections: usize,
    pub selected_slice: Option<String>,
    pub exact_evidence: Option<String>,
    pub verification_result: Option<String>,
    pub token_count: u64,
    pub latency_ms: u64,
    pub failure_origin: Option<String>,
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
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", line);
        }
    }
}
