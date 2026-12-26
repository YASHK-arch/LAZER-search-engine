use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Deserialize)]
pub struct WorkerSearchHit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    #[serde(default)]
    pub engine: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WorkerFetchResult {
    pub status: u16,
    pub final_url: String,
    pub content_type: String,
    pub body_b64: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PdfPageText {
    pub page: usize,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct WorkerPdfResult {
    pub num_pages: usize,
    pub pages: Vec<PdfPageText>,
}

struct WorkerProc {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

pub struct SearchWorker {
    script_path: PathBuf,
    procs: Vec<Mutex<Option<WorkerProc>>>,
    rr: AtomicU64,
}

impl SearchWorker {
    pub fn new(script_path: PathBuf, pool_size: usize) -> Self {
        let mut procs = Vec::with_capacity(pool_size);
        for _ in 0..pool_size.max(1) {
            procs.push(Mutex::new(None));
        }
        Self {
            script_path,
            procs,
            rr: AtomicU64::new(0),
        }
    }

    fn spawn(&self) -> Result<WorkerProc> {
        // Prefer uv (ensures ddgs + primp + pypdf are available in isolated cached env), fallback to python.
        let mut cmd = if which_exists("uv") {
            let mut c = Command::new("uv");
            c.args([
                "run",
                "--quiet",
                "--with",
                "ddgs",
                "--with",
                "pypdf",
                "python",
                "-u",
            ])
            .arg(&self.script_path);
            c
        } else {
            let mut c = Command::new("python");
            c.arg("-u").arg(&self.script_path);
            c
        };

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| anyhow!("Failed to spawn search_worker: {e}"))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        Ok(WorkerProc {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    async fn call<T: Serialize>(&self, payload: &T, timeout_secs: u64) -> Result<serde_json::Value> {
        let idx = (self.rr.fetch_add(1, Ordering::Relaxed) as usize) % self.procs.len();
        let req_id = self.rr.fetch_add(1, Ordering::Relaxed);
        let mut req_val = serde_json::to_value(payload)?;
        if let Some(obj) = req_val.as_object_mut() {
            obj.insert("id".to_string(), serde_json::json!(req_id));
        }
        let line = serde_json::to_string(&req_val)? + "\n";
        let mut guard = self.procs[idx].lock().await;

        for attempt in 0..2 {
            if guard.is_none() {
                *guard = Some(self.spawn()?);
            }
            let proc = guard.as_mut().unwrap();

            let res = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
                proc.stdin.write_all(line.as_bytes()).await?;
                proc.stdin.flush().await?;
                loop {
                    let mut resp_line = String::new();
                    let n = proc.stdout.read_line(&mut resp_line).await?;
                    if n == 0 {
                        return Err(anyhow!("worker EOF"));
                    }
                    let val: serde_json::Value = serde_json::from_str(&resp_line)?;
                    if val.get("id").and_then(|v| v.as_u64()) == Some(req_id) || val.get("id").is_none() {
                        return Ok(val);
                    }
                }
            })
            .await;

            match res {
                Ok(Ok(val)) => return Ok(val),
                Ok(Err(e)) => {
                    *guard = None;
                    if attempt == 1 {
                        return Err(e);
                    }
                }
                Err(_) => {
                    *guard = None;
                    if attempt == 1 {
                        return Err(anyhow!("worker call timed out after {timeout_secs}s"));
                    }
                }
            }
        }
        Err(anyhow!("worker call failed"))
    }

    pub async fn warm_up(&self) {
        let _ = self
            .call(&serde_json::json!({"op": "ping"}), 15)
            .await;
    }

    pub async fn search(
        &self,
        query: &str,
        max_results: usize,
        timelimit: Option<&str>,
    ) -> Result<Vec<WorkerSearchHit>> {
        let req = serde_json::json!({
            "op": "search",
            "query": query,
            "max_results": max_results,
            "timelimit": timelimit,
            "backends": ["yahoo", "bing", "auto"],
        });
        let val = self.call(&req, 8).await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "worker search error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        let hits: Vec<WorkerSearchHit> =
            serde_json::from_value(val.get("results").cloned().unwrap_or(serde_json::json!([])))?;
        Ok(hits)
    }

    pub async fn fetch(&self, url: &str) -> Result<WorkerFetchResult> {
        let req = serde_json::json!({
            "op": "fetch",
            "url": url,
        });
        let val = self.call(&req, 24).await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "worker fetch error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(val)?)
    }

    pub async fn extract_pdf(&self, pdf_b64: &str, max_pages: usize) -> Result<WorkerPdfResult> {
        let req = serde_json::json!({
            "op": "pdf",
            "pdf_b64": pdf_b64,
            "max_pages": max_pages,
        });
        let val = self.call(&req, 35).await?;
        if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(anyhow!(
                "worker pdf error: {}",
                val.get("error").and_then(|v| v.as_str()).unwrap_or("unknown")
            ));
        }
        Ok(serde_json::from_value(val)?)
    }
}

fn which_exists(bin: &str) -> bool {
    std::process::Command::new(bin)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
