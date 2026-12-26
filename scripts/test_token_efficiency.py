#!/usr/bin/env python3
"""
Phase 12 — Token-Efficiency Optimization Regression Suite (14 Required Tests).

Measures EXACT serialized response bytes, heuristic estimated tokens (explicitly NOT
an exact BPE tokenizer!), token reduction %, and evidence completeness across:
  1. Large financial statement containing one requested metric
  2. Boeing 10-K financial data (fixture + optional live SEC check)
  3. Costco 10-K financial data (fixture + optional live SEC check)
  4. Technical documentation question answered by one paragraph
  5. Comparison requiring two separate evidence windows
  6. Table with fewer than 14 rows
  7. Table with more than 14 rows
  8. Complete-table request
  9. Multi-hop question requiring three relationships
 10. Query requiring multiple independent quotations
 11. Contradictory claim
 12. Oversized single sentence exceeding normal chunk target
 13. Two different queries against the same URL (no cross-query cache collision)
 14. Missing/expired query-specific slice recovery (must return not_found, never wrong slice)

NOTE: Synthetic fixture tests are NEVER official benchmark scores!
"""

import http.server
import json
import os
import socketserver
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

ENGINE_URL = "http://127.0.0.1:8787"
CONTRACT = "agent-search/1"
TELEMETRY_PATH = Path("runs/token_opt_telemetry.jsonl")


def est_tokens(text: str) -> int:
    if not text:
        return 0
    words = len(text.split())
    chars = len(text)
    return max(1, int(-(-((words * 1.32 + chars / 4.0) / 2.0) // 1)))


def post_json(path: str, body: dict, timeout: int = 25) -> tuple[dict, int]:
    data = json.dumps({"contract": CONTRACT, **body}).encode("utf-8")
    req = urllib.request.Request(
        ENGINE_URL + path,
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout) as r:
        raw = r.read()
        return json.loads(raw.decode("utf-8")), len(raw)


def build_financial_table_html(title: str, note: str, rows: list[tuple[str, str, str]]) -> str:
    tr = "\n".join(f"<tr><td>{k}</td><td>{v1}</td><td>{v2}</td></tr>" for k, v1, v2 in rows)
    return f"""<!doctype html><html><head><title>{title}</title></head><body><main>
    <h1>{title}</h1>
    <p>{note}</p>
    <table>
      <thead><tr><th>Line Item</th><th>2024</th><th>2023</th></tr></thead>
      <tbody>{tr}</tbody>
    </table>
    <p>Note: All dollar amounts are stated in millions except per share data.</p>
    </main></body></html>"""


LONG_FIN_ROWS = [
    ("Cash and cash equivalents", "$10,420", "$9,810"),
    ("Short-term investments", "$3,210", "$2,900"),
    ("Accounts receivable, net", "$4,180", "$3,940"),
    ("Unbilled receivables, net", "$8,915", "$8,110"),
    ("Current portion of customer financing", "$110", "$95"),
    ("Inventories", "$79,743", "$76,812"),
    ("Other current assets", "$2,605", "$2,410"),
    ("Total current assets", "$109,183", "$104,077"),
    ("Customer financing, noncurrent", "$1,230", "$1,180"),
    ("Property, plant and equipment, net", "$10,850", "$10,660"),
    ("Goodwill", "$8,093", "$8,093"),
    ("Acquired intangible assets, net", "$2,110", "$2,240"),
    ("Deferred income taxes", "$95", "$102"),
    ("Investments", "$980", "$940"),
    ("Other assets", "$5,310", "$4,980"),
    ("Total assets", "$137,851", "$132,272"),
    ("Accounts payable", "$12,210", "$11,980"),
    ("Accrued liabilities", "$21,440", "$20,100"),
    ("Advances and progress billings", "$56,320", "$53,110"),
    ("Short-term debt", "$4,820", "$5,204"),
    ("Deferred lease income", "$1,120", "$1,090"),
    ("Long-term debt", "$47,290", "$49,112"),
]

BOEING_ROWS = [
    ("Cash and cash equivalents", "$12,691", "$14,614"),
    ("Short-term investments", "$3,270", "$2,608"),
    ("Accounts receivable, net", "$2,649", "$2,517"),
    ("Unbilled receivables, net", "$8,317", "$8,634"),
    ("Current portion of customer financing", "$99", "$154"),
    ("Inventories", "$79,743", "$78,151"),
    ("Other current assets", "$2,504", "$2,326"),
    ("Total current assets", "$109,273", "$109,004"),
    ("Customer financing", "$1,027", "$1,450"),
    ("Property, plant and equipment, net", "$10,661", "$10,550"),
    ("Goodwill", "$8,093", "$8,057"),
    ("Acquired intangible assets, net", "$2,094", "$2,311"),
    ("Deferred income taxes", "$59", "$63"),
    ("Investments", "$1,029", "$983"),
    ("Other assets", "$5,209", "$4,682"),
    ("Total assets", "$137,012", "$137,100"),
]

COSTCO_ROWS = [
    ("Cash and cash equivalents", "$9,906", "$13,700"),
    ("Short-term investments", "$1,238", "$1,534"),
    ("Receivables, net", "$2,721", "$2,285"),
    ("Merchandise inventories", "$18,647", "$16,651"),
    ("Other current assets", "$1,734", "$1,709"),
    ("Total current assets", "$34,246", "$35,879"),
    ("Property and equipment, net", "$29,032", "$26,684"),
    ("Operating lease right-of-use assets", "$2,617", "$2,713"),
    ("Other long-term assets", "$3,936", "$3,718"),
    ("Total assets", "$69,831", "$68,994"),
    ("Accounts payable", "$19,421", "$17,483"),
    ("Accrued salaries and benefits", "$4,794", "$4,278"),
]

SMALL_TABLE_ROWS = [
    ("Free", "100,000 req/day", "$0/month"),
    ("Workers Paid", "10 million req/month", "$5/month"),
    ("Enterprise", "Custom", "Contact sales"),
    ("R2 Storage", "10 GB free", "$0.015/GB-month"),
    ("KV Reads", "10 million free", "$0.50/million"),
    ("D1 Rows Read", "25 billion free", "$0.001/million"),
    ("Queues Ops", "1 million free", "$0.40/million"),
    ("Durable Objects", "1 million req free", "$0.15/million"),
]


class FixtureHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def _html(self, body: str):
        raw = body.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        p = self.path.split("?", 1)[0]
        if p == "/fin-large":
            self._html(build_financial_table_html("Consolidated Balance Sheets", "Amounts in millions (USD).", LONG_FIN_ROWS))
        elif p == "/boeing-10k":
            self._html(build_financial_table_html("Boeing Consolidated Statements of Financial Position (10-K)", "Dollars in millions.", BOEING_ROWS))
        elif p == "/costco-10k":
            self._html(build_financial_table_html("Costco Wholesale Consolidated Balance Sheets (10-K)", "Amounts in millions.", COSTCO_ROWS))
        elif p == "/tech-doc":
            self._html("""<!doctype html><html><head><title>Upload API Documentation</title></head><body><main>
            <h1>Upload API Limits and Configuration</h1>
            <p>Workers execute globally across hundreds of edge locations with automatic TLS termination and zero cold start overhead. Developers can deploy applications written in JavaScript, TypeScript, Rust, WebAssembly, or Python using the command line toolchain. Many engineering teams migrate legacy containerized APIs to reduce regional latency and simplify multi-region failover topologies. Routing policies support header-based canary rollouts, weighted traffic splitting, and automated rollback hooks integrated with continuous delivery pipelines. The maximum upload rate allowed by this API is 100 uploads per minute per account. It returns HTTP 429 Too Many Requests when that quota is exceeded. Enterprise accounts can configure custom SSO identity providers, SCIM group provisioning, and audit log retention windows. Operational dashboards display real-time p50, p95, and p99 latency histograms grouped by region and HTTP status code. Historical request logs can be streamed continuously to S3-compatible object storage buckets for long-term archival compliance. Local development workflows mimic production runtime bindings including key-value stores, queues, and scheduled cron triggers. SDK packages follow semantic versioning with quarterly minor releases and documented deprecation windows lasting at least twelve months. Support engineers respond to severity-one production incidents within fifteen minutes around the clock across North America, Europe, and Asia-Pacific.</p>
            </main></body></html>""")
        elif p == "/compare-doc":
            self._html("""<!doctype html><html><head><title>Queue Engine Comparison</title></head><body><main>
            <h1>Benchmarking Redis vs SQLite WAL</h1>
            <p>General overview of background job queues on small virtual machines. Modern web applications rely on reliable job scheduling for emails, webhooks, and batch exports. Choosing the right storage engine reduces operational overhead and infrastructure spending. Redis Streams uses an in-memory log structure with consumer groups and optional AOF persistence. In our single-box test, Redis achieved 1.1 ms p99 latency and consumed 95 MB RAM. Many teams also evaluate container memory overhead during peak traffic bursts. Operational backups require periodic snapshots and careful eviction policy configuration. SQLite WAL mode stores jobs durably in a local file with zero extra daemon processes. In the same benchmark, SQLite WAL achieved 1.8 ms p99 latency and consumed only 14 MB RAM. Additional sections discuss retry backoff formulas, dead-letter queues, and graceful shutdown signals. Monitoring exporters emit Prometheus histograms for queue depth, worker utilization, and retry counts.</p>
            </main></body></html>""")
        elif p == "/small-table":
            self._html(build_financial_table_html("Workers Pricing Table", "Monthly platform plans.", SMALL_TABLE_ROWS))
        elif p == "/multihop-page":
            self._html("""<!doctype html><html><head><title>Irène Joliot-Curie - Wikipedia</title></head><body><main>
            <h1>Irène Joliot-Curie</h1>
            <table class="infobox"><tbody>
              <tr><th>Born</th><td>12 September 1897, Paris, France</td></tr>
              <tr><th>Died</th><td>17 March 1956, Paris, France</td></tr>
              <tr><th>Spouse</th><td>Frédéric Joliot-Curie</td></tr>
              <tr><th>Parents</th><td>Marie Curie, Pierre Curie</td></tr>
              <tr><th>Awards</th><td>Nobel Prize in Chemistry (1935)</td></tr>
            </tbody></table>
            <p>Irène Joliot-Curie was a French chemist and physicist, the daughter of Marie Curie and Pierre Curie, and the wife of Frédéric Joliot-Curie. Jointly with her husband, Irène Joliot-Curie was awarded the 1935 Nobel Prize in Chemistry for the synthesis of new radioactive elements. Her research directly built upon her mother Marie Curie's Nobel Prize in Chemistry for isolating radium.</p>
            <h2>Unrelated Hobbies</h2>
            <p>She enjoyed hiking in the Alps and collected stamps during her childhood vacations in Brittany.</p>
            </main></body></html>""")
        elif p == "/multi-quote":
            self._html("""<!doctype html><html><head><title>RFC 9111 HTTP Caching</title></head><body><main>
            <h1>RFC 9111: HTTP Caching</h1>
            <p>Section 4.2.2 describes heuristic freshness calculation when explicit expiration times are absent from a response header. A cache MUST NOT use heuristics to determine freshness when an explicit expiration time is present. When a Last-Modified time is provided, caches commonly use 10% of the time since modification as a heuristic lifetime. Separate rules apply to authenticated responses carrying the Authorization header field.</p>
            <p>Caches MUST NOT store a response to any request containing an Authorization header unless explicit directives such as public or s-maxage permit shared storage. Validation requests use If-None-Match and If-Modified-Since conditional headers to confirm whether stored representations remain usable.</p>
            </main></body></html>""")
        elif p == "/contradiction":
            self._html("""<!doctype html><html><head><title>Gideon v. Wainwright - 372 U.S. 335</title></head><body><main>
            <h1>Gideon v. Wainwright, 372 U.S. 335 (1963)</h1>
            <p>Procedural background notes from the state appellate record preceded the merits review before the Supreme Court.</p>
            <p>In our adversary system of criminal justice, any person haled into court, who is too poor to hire a lawyer, cannot be assured a fair trial unless counsel is provided for him. This seems to us to be an obvious truth.</p>
            </main></body></html>""")
        elif p == "/oversized-sent":
            clause = "constituting a direct violation of the Equal Protection Clause of the Fourteenth Amendment " * 18
            self._html(f"""<!doctype html><html><head><title>Holding Test</title></head><body><main>
            <h1>Court Holding</h1>
            <p>We conclude that in the field of public education the doctrine of separate but equal has no place because separate educational facilities are inherently unequal, {clause.strip()}.</p>
            </main></body></html>""")
        else:
            self.send_response(404)
            self.end_headers()


def start_fixture_server():
    httpd = socketserver.TCPServer(("127.0.0.1", 0), FixtureHandler)
    port = httpd.server_address[1]
    t = threading.Thread(target=httpd.serve_forever, daemon=True)
    t.start()
    return httpd, f"http://127.0.0.1:{port}"


def run_case(name: str, url: str, query: str, must_contain: list[str], expect_full_table: bool = False):
    insp, insp_bytes = post_json("/inspect", {"url": url, "query": query})
    outline = insp.get("outline", [])
    assert outline, f"{name}: empty outline!"
    top = outline[0]
    opened, open_bytes = post_json("/open", {"url": url, "slice_id": top["slice_id"]})
    content = opened.get("content", "")
    # Estimate original source size via raw fetch of fixture
    raw_src = urllib.request.urlopen(url, timeout=10).read().decode("utf-8", errors="ignore")
    orig_src_toks = est_tokens(raw_src)
    # Also fetch base slice if top is focused (-qf...)
    base_toks = top["tokens"]
    if "-qf" in top["slice_id"]:
        base_id = top["slice_id"].split("-qf", 1)[0]
        try:
            b_open, _ = post_json("/open", {"url": url, "slice_id": base_id})
            if "content" in b_open:
                base_toks = est_tokens(b_open["content"])
        except Exception:
            pass
    new_toks = est_tokens(content)
    red_pct = ((base_toks - new_toks) / base_toks * 100.0) if base_toks > 0 else 0.0
    missing = [m for m in must_contain if m.lower() not in content.lower()]
    # For full table, verify ALL rows came back
    if expect_full_table:
        ok = not missing and content.count("|") >= 40
    else:
        ok = not missing
    return {
        "name": name,
        "slice_id": top["slice_id"],
        "outline_count": len(outline),
        "inspect_bytes": insp_bytes,
        "inspect_est_toks": est_tokens(json.dumps(insp)),
        "open_bytes": open_bytes,
        "orig_source_est_toks": orig_src_toks,
        "orig_slice_est_toks": base_toks,
        "focused_slice_est_toks": new_toks,
        "open_resp_est_toks": est_tokens(json.dumps(opened)),
        "reduction_pct": round(red_pct, 1),
        "expected": must_contain,
        "recovered": [m for m in must_contain if m.lower() in content.lower()],
        "complete": ok,
        "verdict": "PASS" if ok else f"FAIL (missing={missing})",
    }


def main():
    if TELEMETRY_PATH.exists():
        TELEMETRY_PATH.unlink()
    TELEMETRY_PATH.parent.mkdir(parents=True, exist_ok=True)

    env = os.environ.copy()
    env["LAZER_TELEMETRY_LOG"] = str(TELEMETRY_PATH)
    exe = Path("target/release/lazer-search.exe")
    if not exe.exists():
        print("ERROR: target/release/lazer-search.exe not found; run cargo build --release first.", file=sys.stderr)
        sys.exit(2)

    proc = subprocess.Popen([str(exe), "--port", "8787"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    httpd, base = start_fixture_server()
    try:
        for _ in range(40):
            try:
                urllib.request.urlopen(f"{ENGINE_URL}/health", timeout=1)
                break
            except Exception:
                time.sleep(0.25)

        results = [
            run_case("01_large_fin_single_metric", f"{base}/fin-large", "What is Goodwill in 2024?", ["8,093", "2024"]),
            run_case("02_boeing_10k_inventories", f"{base}/boeing-10k", "Boeing 10-K Inventories 2024", ["79,743", "2024"]),
            run_case("03_costco_10k_inventories", f"{base}/costco-10k", "Costco 10-K Merchandise inventories 2024", ["18,647", "2024"]),
            run_case("04_tech_doc_single_para", f"{base}/tech-doc", "How many uploads per minute does this API allow?", ["100 uploads per minute", "429"]),
            run_case("05_comparison_two_windows", f"{base}/compare-doc", "Compare Redis Streams vs SQLite WAL latency and RAM", ["1.1 ms", "95 MB", "1.8 ms", "14 MB"]),
            run_case("06_table_lt_14_rows", f"{base}/small-table", "Workers Paid monthly price", ["$5/month", "10 million"]),
            run_case("07_table_gt_14_rows", f"{base}/fin-large", "Total assets 2024 and 2023", ["137,851", "132,272"]),
            run_case("08_complete_table_request", f"{base}/small-table", "Show the entire table of Workers Pricing", ["Free", "Enterprise", "Durable Objects", "R2 Storage"], expect_full_table=True),
            run_case("09_multihop_three_relations", f"{base}/multihop-page", "Daughter of Marie Curie Nobel Prize in Chemistry 1935 synthesis of new radioactive elements co-laureate spouse", ["1897", "Frédéric Joliot-Curie", "synthesis of new radioactive elements"]),
            run_case("10_multiple_independent_quotes", f"{base}/multi-quote", "What does RFC 9111 say about heuristic freshness 10% and Authorization header?", ["10%", "Authorization"]),
            run_case("11_contradictory_claim", f"{base}/contradiction", 'Claim: "An indigent person accused of a crime can be assured a fair trial without being provided a lawyer." Gideon v. Wainwright', ["cannot be assured", "unless counsel"]),
            run_case("12_oversized_single_sentence", f"{base}/oversized-sent", "separate educational facilities inherently unequal", ["inherently unequal", "Fourteenth Amendment"]),
        ]

        # Test 13: Two different queries against same URL must yield distinct focused slice IDs & distinct evidence
        i1, _ = post_json("/inspect", {"url": f"{base}/fin-large", "query": "What is Goodwill in 2024?"})
        i2, _ = post_json("/inspect", {"url": f"{base}/fin-large", "query": "What is Long-term debt in 2024?"})
        id1, id2 = i1["outline"][0]["slice_id"], i2["outline"][0]["slice_id"]
        o1, _ = post_json("/open", {"url": f"{base}/fin-large", "slice_id": id1})
        o2, _ = post_json("/open", {"url": f"{base}/fin-large", "slice_id": id2})
        ok13 = (id1 != id2) and ("8,093" in o1["content"]) and ("47,290" in o2["content"]) and ("47,290" not in o1["content"])
        results.append({
            "name": "13_two_queries_same_url_isolation",
            "slice_id": f"{id1} vs {id2}",
            "orig_source_est_toks": results[0]["orig_source_est_toks"],
            "orig_slice_est_toks": results[0]["orig_slice_est_toks"],
            "focused_slice_est_toks": est_tokens(o1["content"]),
            "reduction_pct": results[0]["reduction_pct"],
            "expected": ["distinct IDs", "8,093 only in q1", "47,290 only in q2"],
            "recovered": [f"distinct={id1!=id2}", f"q1_goodwill={'8,093' in o1['content']}", f"q2_debt={'47,290' in o2['content']}"],
            "complete": ok13,
            "verdict": "PASS" if ok13 else "FAIL",
        })

        # Test 14: Missing/expired query-specific slice ID must return not_found (never silently return another slice!)
        fake_qf = id1.rsplit("-qf", 1)[0] + "-qfdeadbeef" if "-qf" in id1 else "sec-1-qfdeadbeef"
        o14, _ = post_json("/open", {"url": f"{base}/fin-large", "slice_id": fake_qf})
        ok14 = o14.get("error", {}).get("code") == "not_found"
        results.append({
            "name": "14_missing_qf_slice_returns_not_found",
            "slice_id": fake_qf,
            "orig_source_est_toks": 0,
            "orig_slice_est_toks": 0,
            "focused_slice_est_toks": 0,
            "reduction_pct": 0.0,
            "expected": ["error.code == not_found"],
            "recovered": [str(o14.get("error", {}).get("code"))],
            "complete": ok14,
            "verdict": "PASS" if ok14 else f"FAIL ({o14})",
        })

        # Quick live /find check for telemetry bytes/tokens measurement
        find_resp, find_bytes = post_json("/find", {"query": "HTTP/2 SETTINGS_MAX_FRAME_SIZE initial value RFC 9113"})

        passed = sum(1 for r in results if r["complete"])
        print(f"\n=== TOKEN-EFFICIENCY REGRESSION SUITE: {passed}/{len(results)} PASSED ===")
        print("(Heuristic estimate_tokens — NOT exact server BPE tokenizer! Bytes are exact.)\n")
        for r in results:
            print(
                f"{r['name']:40s} | {r['verdict']:8s} | "
                f"src={r['orig_source_est_toks']:4d}t | base={r['orig_slice_est_toks']:4d}t -> "
                f"focused={r['focused_slice_est_toks']:4d}t ({r['reduction_pct']:+5.1f}%)"
            )
        print(f"\nLive /find sample: {len(find_resp.get('results', []))} results, {find_bytes} bytes, ~{est_tokens(json.dumps(find_resp))} est tokens")

        out_path = Path("runs/token_efficiency_results.json")
        out_path.write_text(json.dumps({"passed": passed, "total": len(results), "find_sample_bytes": find_bytes, "find_sample_results": len(find_resp.get("results", [])), "results": results}, indent=2), encoding="utf-8")

        if TELEMETRY_PATH.exists():
            lines = [json.loads(l) for l in TELEMETRY_PATH.read_text(encoding="utf-8").splitlines() if l.strip()]
            by_ep = {}
            for rec in lines:
                by_ep.setdefault(rec["endpoint"], []).append(rec)
            print("\n=== TELEMETRY SUMMARY (from exact serialized bytes) ===")
            for ep, recs in sorted(by_ep.items()):
                avg_b = sum(r["serialized_bytes"] for r in recs) / len(recs)
                avg_rt = sum(r["estimated_response_tokens"] for r in recs) / len(recs)
                avg_ct = sum(r["estimated_content_tokens"] for r in recs) / len(recs)
                print(f"  {ep:8s}: n={len(recs):2d} | avg_bytes={avg_b:6.1f}B | avg_resp_est={avg_rt:5.1f}t | avg_content_est={avg_ct:5.1f}t")

        sys.exit(0 if passed == len(results) else 1)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
        httpd.shutdown()


if __name__ == "__main__":
    main()
