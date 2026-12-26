#!/usr/bin/env python3
"""
Local zero-cost open-source helper worker for lazer-search.
Speaks line-delimited JSON over stdin/stdout so the Rust engine keeps one warm
worker process (no per-request startup latency).

Capabilities:
  1. "search": Multi-backend web search via ddgs (powered by Rust primp TLS),
     unwrapping Yahoo/Bing redirect URLs and filtering ad clicks.
  2. "fetch": Fallback TLS-impersonated HTTP fetch via primp for sites that
     block standard HTTP clients (403/429 TLS fingerprinting).
  3. "pdf": Layout-preserving PDF text extraction via pypdf.
"""

import base64
import io
import json
import sys
import traceback
import urllib.parse
from typing import Any

# Ensure UTF-8 stdio on Windows
try:
    sys.stdin.reconfigure(encoding="utf-8", errors="replace")
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

_DDGS_CLS = None
_PRIMP_CLIENT = None


def _get_ddgs():
    global _DDGS_CLS
    if _DDGS_CLS is None:
        from ddgs import DDGS
        _DDGS_CLS = DDGS
    return _DDGS_CLS()


def _get_primp():
    global _PRIMP_CLIENT
    if _PRIMP_CLIENT is None:
        import primp
        # Support both primp 0.x (impersonate="chrome_131") and primp 2.x (default/chrome)
        for kwargs in (
            {"impersonate": "chrome", "follow_redirects": True, "timeout": 14},
            {"follow_redirects": True, "timeout": 14},
            {"impersonate": "chrome_131", "follow_redirects": True, "timeout": 14},
        ):
            try:
                _PRIMP_CLIENT = primp.Client(**kwargs)
                break
            except Exception:
                continue
        if _PRIMP_CLIENT is None:
            _PRIMP_CLIENT = primp.Client()
    return _PRIMP_CLIENT


AD_URL_MARKERS = (
    "bing.com/aclick",
    "ad.doubleclick.net",
    "googleadservices.com",
    "r.search.yahoo.com",
    "clickserve.dartsearch.net",
    "bat.bing.com",
    "ads.yahoo.com",
    "duckduckgo.com/y.js",
)


def _clean_url(raw: str) -> str:
    if not raw:
        return ""
    url = raw.strip()
    if "/RU=" in url:
        try:
            part = url.split("/RU=", 1)[1]
            part = part.split("/RK=", 1)[0].split("/RS=", 1)[0]
            url = urllib.parse.unquote_plus(part)
        except Exception:
            pass
    if "uddg=" in url and "duckduckgo.com" in url:
        try:
            qs = urllib.parse.parse_qs(urllib.parse.urlparse(url).query)
            if "uddg" in qs and qs["uddg"]:
                url = qs["uddg"][0]
        except Exception:
            pass
    return url


def _is_ad_url(url: str) -> bool:
    low = url.lower()
    if not (low.startswith("http://") or low.startswith("https://")):
        return True
    return any(m in low for m in AD_URL_MARKERS)


def handle_search(req: dict[str, Any]) -> dict[str, Any]:
    query = (req.get("query") or "").strip()
    max_results = int(req.get("max_results") or 10)
    timelimit = req.get("timelimit")  # None, "d", "w", "m", "y"
    backends = [b for b in (req.get("backends") or ["yahoo", "bing"]) if b != "auto"]
    if not backends:
        backends = ["yahoo", "bing"]

    if not query:
        return {"ok": True, "results": []}

    collected = []
    seen = set()
    errors = []

    for backend in backends:
        if len(collected) >= max_results:
            break
        try:
            d = _get_ddgs()
            kwargs: dict[str, Any] = {
                "max_results": max_results + 8,
                "backend": backend,
            }
            if timelimit in ("d", "w", "m", "y"):
                kwargs["timelimit"] = timelimit
            rows = list(d.text(query, **kwargs))
            for r in rows:
                href = _clean_url(r.get("href") or r.get("link") or "")
                if _is_ad_url(href):
                    continue
                norm = href.rstrip("/")
                if norm in seen:
                    continue
                seen.add(norm)
                collected.append({
                    "url": href,
                    "title": (r.get("title") or "").strip(),
                    "snippet": (r.get("body") or r.get("snippet") or "").strip(),
                    "engine": backend,
                })
                if len(collected) >= max_results:
                    break
            if len(collected) >= min(3, max_results):
                break
        except Exception as exc:
            errors.append(f"{backend}: {exc}")
            continue

    return {"ok": True, "results": collected, "errors": errors}


def handle_fetch(req: dict[str, Any]) -> dict[str, Any]:
    url = (req.get("url") or "").strip()
    if not url:
        return {"ok": False, "error": "empty url"}
    headers = req.get("headers") or {}
    try:
        client = _get_primp()
        resp = client.get(url, headers=headers)
        content_type = ""
        for k, v in (resp.headers or {}).items():
            if k.lower() == "content-type":
                content_type = v
                break
        raw_bytes = resp.content
        if len(raw_bytes) > 8 * 1024 * 1024:
            raw_bytes = raw_bytes[: 8 * 1024 * 1024]
        return {
            "ok": True,
            "status": resp.status_code,
            "final_url": str(getattr(resp, "url", url)),
            "content_type": content_type,
            "body_b64": base64.b64encode(raw_bytes).decode("ascii"),
        }
    except Exception as exc:
        return {"ok": False, "error": str(exc)}


def handle_pdf(req: dict[str, Any]) -> dict[str, Any]:
    b64 = req.get("pdf_b64") or ""
    if not b64:
        return {"ok": False, "error": "missing pdf_b64"}
    try:
        from pypdf import PdfReader
        raw = base64.b64decode(b64)
        reader = PdfReader(io.BytesIO(raw))
        total_pages = len(reader.pages)
        # Layout mode is great for short tables/papers (<=15 pages), but very slow on 100+ page proceedings front-matter PDFs.
        use_layout = total_pages <= 15
        max_pages = min(total_pages, int(req.get("max_pages") or 30))
        pages = []
        for idx in range(max_pages):
            page = reader.pages[idx]
            text = ""
            if use_layout:
                try:
                    text = page.extract_text(extraction_mode="layout") or ""
                except Exception:
                    text = page.extract_text() or ""
            else:
                text = page.extract_text() or ""
            pages.append({"page": idx + 1, "text": text})
        meta = {}
        try:
            if reader.metadata:
                for k, v in reader.metadata.items():
                    meta[str(k)] = str(v)
        except Exception:
            pass
        return {
            "ok": True,
            "num_pages": total_pages,
            "pages": pages,
            "metadata": meta,
        }
    except Exception as exc:
        return {"ok": False, "error": str(exc)}


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        req_id = None
        try:
            req = json.loads(line)
            req_id = req.get("id")
            op = req.get("op")
            if op == "ping":
                out = {"ok": True, "pong": True}
            elif op == "search":
                out = handle_search(req)
            elif op == "fetch":
                out = handle_fetch(req)
            elif op == "pdf":
                out = handle_pdf(req)
            else:
                out = {"ok": False, "error": f"unknown op: {op}"}
        except Exception as exc:
            out = {"ok": False, "error": f"{exc}", "trace": traceback.format_exc()[-500:]}
        if req_id is not None:
            out["id"] = req_id
        sys.stdout.write(json.dumps(out, ensure_ascii=False) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
