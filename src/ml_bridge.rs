use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NliScores {
    pub entailment: f64,
    pub contradiction: f64,
    pub neutral: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NliResult {
    pub label: String,
    pub confidence: f64,
    pub scores: NliScores,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InjectionClassResult {
    pub label: String,
    pub is_injection: bool,
    pub score: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DoclingTable {
    pub index: usize,
    pub page: Option<usize>,
    pub markdown: String,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct DoclingResult {
    pub markdown: String,
    pub tables: Vec<DoclingTable>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaywrightResult {
    pub status: u16,
    pub final_url: String,
    pub content_type: String,
    pub html: String,
}

struct MlProc {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

pub struct MlBridge {
    script_path: PathBuf,
    proc: Arc<Mutex<Option<MlProc>>>,
    nli_enabled: bool,
    embed_enabled: bool,
    rerank_enabled: bool,
    inj_enabled: bool,
    docling_enabled: bool,
    playwright_enabled: bool,
}

impl MlBridge {
    pub fn new(script_path: PathBuf) -> Self {
        let env_bool = |k: &str, default_on: bool| -> bool {
            match std::env::var(k) {
                Ok(v) => matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"),
                Err(_) => default_on,
            }
        };
        // Default OFF for heavy model auto-download during strict 20s /inspect calls unless enabled,
        // so server binds in <10ms; enable cleanly via LAZER_ML=1 or per-feature env vars.
        let master = env_bool("LAZER_ML", false);
        Self {
            script_path,
            proc: Arc::new(Mutex::new(None)),
            nli_enabled: env_bool("LAZER_NLI", master),
            embed_enabled: env_bool("LAZER_EMBED", master),
            // Enable fast local Apache-2.0 cross-encoder/ms-marco-MiniLM-L-6-v2 (cached, ~107ms CPU!)
            // specifically for B9 role-aware reranking! Disable via LAZER_RERANK=0.
            rerank_enabled: env_bool("LAZER_RERANK", true),
            inj_enabled: env_bool("LAZER_INJECTION_ML", master),
            docling_enabled: env_bool("LAZER_DOCLING", false),
            playwright_enabled: env_bool("LAZER_PLAYWRIGHT", false),
        }
    }

    pub fn nli_enabled(&self) -> bool {
        self.nli_enabled
    }

    pub fn embed_enabled(&self) -> bool {
        self.embed_enabled
    }

    pub fn rerank_enabled(&self) -> bool {
        self.rerank_enabled
    }

    pub fn inj_enabled(&self) -> bool {
        self.inj_enabled
    }

    pub fn docling_enabled(&self) -> bool {
        self.docling_enabled
    }

    pub fn playwright_enabled(&self) -> bool {
        self.playwright_enabled
    }

    fn spawn(&self) -> Result<MlProc> {
        let python_bin = std::env::var("LAZER_PYTHON").unwrap_or_else(|_| "python".to_string());
        let mut cmd = Command::new(python_bin);
        cmd.arg("-u")
            .arg(&self.script_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow!("Failed to spawn ml_worker: {e}"))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        Ok(MlProc {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    async fn call<T: Serialize>(&self, payload: &T, timeout_secs: u64) -> Result<serde_json::Value> {
        let mut guard = self.proc.lock().await;
        if guard.is_none() {
            *guard = Some(self.spawn()?);
        }
        let proc = guard.as_mut().unwrap();
        let line = serde_json::to_string(payload)? + "\n";

        let res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
            proc.stdin.write_all(line.as_bytes()).await?;
            proc.stdin.flush().await?;
            let mut resp_line = String::new();
            let n = proc.stdout.read_line(&mut resp_line).await?;
            if n == 0 {
                return Err(anyhow!("ml_worker EOF"));
            }
            let val: serde_json::Value = serde_json::from_str(&resp_line)?;
            Ok(val)
        })
        .await;

        match res {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(e)) => {
                *guard = None;
                Err(e)
            }
            Err(_) => {
                *guard = None;
                Err(anyhow!("ml_worker timed out after {timeout_secs}s"))
            }
        }
    }

    #[allow(dead_code)]
    pub async fn warm_up(&self) {
        if self.rerank_enabled {
            let _ = self
                .cross_rerank("warmup", Some("general"), &["warmup document".to_string()])
                .await;
        }
    }

    #[allow(dead_code)]
    pub async fn ping(&self) -> Result<serde_json::Value> {
        self.call(&serde_json::json!({"op": "ping"}), 10).await
    }

    /// Run local `cross-encoder/nli-deberta-v3-base` 3-way NLI classification.
    pub async fn nli_verify(
        &self,
        pairs: &[(String, String)],
    ) -> Result<Vec<NliResult>> {
        if !self.nli_enabled || pairs.is_empty() {
            return Ok(Vec::new());
        }
        let json_pairs: Vec<serde_json::Value> = pairs
            .iter()
            .map(|(premise, hypothesis)| {
                serde_json::json!({"premise": premise, "hypothesis": hypothesis})
            })
            .collect();
        let val = self
            .call(&serde_json::json!({"op": "nli", "pairs": json_pairs}), 18)
            .await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "nli error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(
            val.get("results").cloned().unwrap_or(serde_json::json!([])),
        )?)
    }

    /// Run local dense semantic embedding cosine similarity reranking.
    pub async fn embed_rerank(&self, query: &str, documents: &[String]) -> Result<Vec<f64>> {
        if !self.embed_enabled || documents.is_empty() {
            return Ok(Vec::new());
        }
        let val = self
            .call(
                &serde_json::json!({
                    "op": "embed_rerank",
                    "query": query,
                    "documents": documents,
                }),
                15,
            )
            .await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "embed_rerank error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(
            val.get("scores").cloned().unwrap_or(serde_json::json!([])),
        )?)
    }

    /// Role-aware context-augmented cross-encoder reranking (`cross-encoder/ms-marco-MiniLM-L-6-v2`, Apache-2.0).
    pub async fn cross_rerank(
        &self,
        query: &str,
        role: Option<&str>,
        documents: &[String],
    ) -> Result<Vec<f64>> {
        if !self.rerank_enabled || documents.is_empty() {
            return Ok(Vec::new());
        }
        let val = self
            .call(
                &serde_json::json!({
                    "op": "cross_rerank",
                    "query": query,
                    "role": role.unwrap_or(""),
                    "documents": documents,
                }),
                12,
            )
            .await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "cross_rerank error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(
            val.get("scores").cloned().unwrap_or(serde_json::json!([])),
        )?)
    }

    /// Run local `Horizon-Labs/prompt-injection-guard-base` classification.
    pub async fn classify_injection(&self, texts: &[String]) -> Result<Vec<InjectionClassResult>> {
        if !self.inj_enabled || texts.is_empty() {
            return Ok(Vec::new());
        }
        let val = self
            .call(
                &serde_json::json!({"op": "injection_classify", "texts": texts}),
                12,
            )
            .await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "injection_classify error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(
            val.get("results").cloned().unwrap_or(serde_json::json!([])),
        )?)
    }

    /// Optional Docling fallback for complex PDFs/tables/charts.
    pub async fn docling_extract_pdf(&self, pdf_b64: &str) -> Result<DoclingResult> {
        if !self.docling_enabled {
            return Err(anyhow!("docling disabled (set LAZER_DOCLING=1)"));
        }
        let val = self
            .call(
                &serde_json::json!({"op": "docling_pdf", "pdf_b64": pdf_b64}),
                45,
            )
            .await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "docling error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(val)?)
    }

    /// Optional Playwright authenticated / JS-rendered browser fetch.
    #[allow(clippy::too_many_arguments)]
    pub async fn playwright_fetch(
        &self,
        url: &str,
        profile_key: &str,
        cookie: &str,
        login_url: &str,
        username: &str,
        password: &str,
    ) -> Result<PlaywrightResult> {
        if !self.playwright_enabled {
            return Err(anyhow!("playwright disabled (set LAZER_PLAYWRIGHT=1)"));
        }
        let val = self
            .call(
                &serde_json::json!({
                    "op": "playwright_fetch",
                    "action": "fetch",
                    "url": url,
                    "profile_key": profile_key,
                    "cookie": cookie,
                    "login_url": login_url,
                    "username": username,
                    "password": password,
                }),
                30,
            )
            .await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "playwright_fetch error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(val)?)
    }

    #[allow(dead_code)]
    pub async fn playwright_logout(&self, url: &str, profile_key: &str) -> Result<()> {
        if !self.playwright_enabled {
            return Ok(());
        }
        let _ = self
            .call(
                &serde_json::json!({
                    "op": "playwright_fetch",
                    "action": "logout",
                    "url": url,
                    "profile_key": profile_key,
                }),
                10,
            )
            .await;
        Ok(())
    }
}
