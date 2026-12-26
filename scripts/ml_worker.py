#!/usr/bin/env python3
"""
Local zero-cost ML inference worker for LAZER Search Engine.
Speaks line-delimited JSON over stdin/stdout with lazy per-model initialization
so the Rust HTTP server binds immediately while heavy models load outside the
critical path (or pre-warm on demand).

Supported operations (all optional & local — zero external LLM APIs):
  - "ping": health check + list available backends/packages
  - "nli": cross-encoder/nli-deberta-v3-base (Apache-2.0) 3-way NLI
           returns {label: "entailment"|"contradiction"|"neutral", scores: {...}}
  - "embed_rerank": local dense semantic embeddings (BAAI/bge-small-en-v1.5,
           Apache-2.0 via fastembed or sentence-transformers) cosine similarity
  - "injection_classify": Horizon-Labs/prompt-injection-guard-base (Apache-2.0)
  - "docling_pdf": optional Docling (MIT) complex PDF/table/chart extraction
  - "playwright_fetch": optional Playwright authenticated browser fetch with
           persistent isolated host-scoped state (never logs credentials!)
"""

import base64
import io
import json
import os
import sys
import tempfile
import traceback
from pathlib import Path
from typing import Any, Optional

# Ensure UTF-8 stdio on Windows
try:
    sys.stdin.reconfigure(encoding="utf-8", errors="replace")
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

# Lazy-loaded singleton handles
_NLI_MODEL = None
_NLI_TOKENIZER = None
_NLI_ID2LABEL = None
_NLI_ERR: Optional[str] = None

_EMBED_MODEL = None
_EMBED_BACKEND: Optional[str] = None
_EMBED_ERR: Optional[str] = None

_INJ_PIPE = None
_INJ_ERR: Optional[str] = None

_RERANK_MODEL = None
_RERANK_ERR: Optional[str] = None

_DOCLING_CONVERTER = None
_DOCLING_ERR: Optional[str] = None

NLI_MODEL_ID = os.environ.get("LAZER_NLI_MODEL", "cross-encoder/nli-deberta-v3-base")
EMBED_MODEL_ID = os.environ.get("LAZER_EMBED_MODEL", "BAAI/bge-small-en-v1.5")
RERANK_MODEL_ID = os.environ.get("LAZER_RERANK_MODEL", "cross-encoder/ms-marco-MiniLM-L-6-v2")
INJ_MODEL_ID = os.environ.get("LAZER_INJ_MODEL", "Horizon-Labs/prompt-injection-guard-base")

PROFILE_ROOT = Path(os.environ.get("LAZER_PROFILE_DIR", str(Path.home() / ".lazer" / "profiles")))


def _pkg_available(name: str) -> bool:
    import importlib.util
    return importlib.util.find_spec(name) is not None


def _get_device() -> str:
    """Safely detect compatible CUDA device (guards against sm_120 RTX 5080 vs torch cu126 mismatch!)."""
    if os.environ.get("LAZER_FORCE_CPU", "0") == "1":
        return "cpu"
    try:
        import torch
        if not torch.cuda.is_available():
            return "cpu"
        # Probe an actual embedding kernel so incompatible arch (e.g. sm_120 on cu126) falls back cleanly to CPU!
        cap = torch.cuda.get_device_capability(0)
        if cap[0] >= 12 and "cu12" in (torch.version.cuda or ""):
            return "cpu"
        _ = torch.zeros(2, device="cuda") + 1
        return "cuda"
    except Exception:
        return "cpu"


def _load_reranker():
    global _RERANK_MODEL, _RERANK_ERR
    if _RERANK_MODEL is not None:
        return _RERANK_MODEL
    if _RERANK_ERR is not None:
        raise RuntimeError(_RERANK_ERR)
    try:
        from sentence_transformers import CrossEncoder
        _RERANK_MODEL = CrossEncoder(RERANK_MODEL_ID, device=_get_device())
        return _RERANK_MODEL
    except Exception as exc:
        _RERANK_ERR = str(exc)
        raise


def handle_cross_rerank(req: dict[str, Any]) -> dict[str, Any]:
    """
    Role-aware context-augmented cross-encoder reranking (Apache-2.0):
    Evaluates (Role: <role> | Query: <query>, <document>) via cross-encoder/ms-marco-MiniLM-L-6-v2
    following the AnswerDotAI/rerankers & UKPLab/sentence-transformers CrossEncoder pattern.
    """
    query = str(req.get("query") or "")
    role = str(req.get("role") or "").strip()
    docs = [str(d)[:1200] for d in (req.get("documents") or [])]
    if not query or not docs:
        return {"ok": True, "scores": [], "model": RERANK_MODEL_ID}
    ctx_q = f"Role: {role} | Query: {query}" if role else query
    model = _load_reranker()
    pairs = [[ctx_q, d] for d in docs]
    preds = model.predict(pairs)
    return {
        "ok": True,
        "model": RERANK_MODEL_ID,
        "device": _get_device(),
        "scores": [round(float(s), 4) for s in preds],
    }


def _load_nli():
    global _NLI_MODEL, _NLI_TOKENIZER, _NLI_ID2LABEL, _NLI_ERR
    if _NLI_MODEL is not None:
        return _NLI_MODEL, _NLI_TOKENIZER, _NLI_ID2LABEL
    if _NLI_ERR is not None:
        raise RuntimeError(_NLI_ERR)
    try:
        import torch
        from transformers import AutoModelForSequenceClassification, AutoTokenizer

        device = _get_device()
        tok = AutoTokenizer.from_pretrained(NLI_MODEL_ID)
        model = AutoModelForSequenceClassification.from_pretrained(NLI_MODEL_ID)
        model.to(device)
        model.eval()
        # Normalize label mapping from model config (deberta-v3-nli uses 0=contradiction, 1=entailment, 2=neutral)
        id2label = {}
        for k, v in (model.config.id2label or {}).items():
            id2label[int(k)] = str(v).lower()
        if not id2label:
            id2label = {0: "contradiction", 1: "entailment", 2: "neutral"}
        _NLI_TOKENIZER = tok
        _NLI_MODEL = model
        _NLI_ID2LABEL = id2label
        return _NLI_MODEL, _NLI_TOKENIZER, _NLI_ID2LABEL
    except Exception as exc:
        _NLI_ERR = str(exc)
        raise


def handle_nli(req: dict[str, Any]) -> dict[str, Any]:
    pairs = req.get("pairs") or []
    if not pairs:
        return {"ok": True, "results": [], "model": NLI_MODEL_ID}
    import torch

    model, tok, id2label = _load_nli()
    device = next(model.parameters()).device
    premises = [str(p.get("premise", ""))[:1500] for p in pairs]
    hypotheses = [str(p.get("hypothesis", ""))[:600] for p in pairs]

    results = []
    batch_size = 16
    with torch.no_grad():
        for i in range(0, len(premises), batch_size):
            bp = premises[i : i + batch_size]
            bh = hypotheses[i : i + batch_size]
            enc = tok(
                bp,
                bh,
                padding=True,
                truncation=True,
                max_length=512,
                return_tensors="pt",
            ).to(device)
            logits = model(**enc).logits
            probs = torch.softmax(logits, dim=-1).cpu().tolist()
            for row in probs:
                scores = {"entailment": 0.0, "contradiction": 0.0, "neutral": 0.0}
                for idx, val in enumerate(row):
                    lbl = id2label.get(idx, "neutral")
                    if "entail" in lbl:
                        scores["entailment"] = float(val)
                    elif "contradict" in lbl:
                        scores["contradiction"] = float(val)
                    else:
                        scores["neutral"] = float(val)
                best_lbl = max(scores, key=lambda k: scores[k])
                results.append({
                    "label": best_lbl,
                    "confidence": round(scores[best_lbl], 4),
                    "scores": {k: round(v, 4) for k, v in scores.items()},
                })
    return {"ok": True, "results": results, "model": NLI_MODEL_ID}


def _load_embed():
    global _EMBED_MODEL, _EMBED_BACKEND, _EMBED_ERR
    if _EMBED_MODEL is not None:
        return _EMBED_MODEL, _EMBED_BACKEND
    if _EMBED_ERR is not None:
        raise RuntimeError(_EMBED_ERR)
    # Prefer fastembed (ONNX) if installed, else sentence-transformers (already installed!)
    if _pkg_available("fastembed"):
        try:
            from fastembed import TextEmbedding
            _EMBED_MODEL = TextEmbedding(model_name=EMBED_MODEL_ID)
            _EMBED_BACKEND = "fastembed"
            return _EMBED_MODEL, _EMBED_BACKEND
        except Exception:
            pass
    try:
        from sentence_transformers import SentenceTransformer
        _EMBED_MODEL = SentenceTransformer(EMBED_MODEL_ID, device=_get_device())
        _EMBED_BACKEND = "sentence-transformers"
        return _EMBED_MODEL, _EMBED_BACKEND
    except Exception as exc:
        _EMBED_ERR = str(exc)
        raise


def handle_embed_rerank(req: dict[str, Any]) -> dict[str, Any]:
    import numpy as np

    query = str(req.get("query") or "")
    docs = [str(d)[:1200] for d in (req.get("documents") or [])]
    if not query or not docs:
        return {"ok": True, "scores": [], "model": EMBED_MODEL_ID}

    model, backend = _load_embed()
    if backend == "fastembed":
        vecs = list(model.embed([query] + docs))
        mat = np.asarray(vecs, dtype=np.float32)
    else:
        mat = model.encode([query] + docs, normalize_embeddings=True, convert_to_numpy=True)

    norms = np.linalg.norm(mat, axis=1, keepdims=True)
    norms[norms == 0] = 1.0
    mat = mat / norms
    qv = mat[0]
    dv = mat[1:]
    sims = (dv @ qv).tolist()
    return {
        "ok": True,
        "backend": backend,
        "model": EMBED_MODEL_ID,
        "scores": [round(float(s), 4) for s in sims],
    }


def _load_inj():
    global _INJ_PIPE, _INJ_ERR
    if _INJ_PIPE is not None:
        return _INJ_PIPE
    if _INJ_ERR is not None:
        raise RuntimeError(_INJ_ERR)
    try:
        from transformers import pipeline
        dev = 0 if _get_device() == "cuda" else -1
        _INJ_PIPE = pipeline(
            "text-classification",
            model=INJ_MODEL_ID,
            tokenizer=INJ_MODEL_ID,
            device=dev,
            truncation=True,
            max_length=512,
        )
        return _INJ_PIPE
    except Exception as exc:
        _INJ_ERR = str(exc)
        raise


def handle_injection_classify(req: dict[str, Any]) -> dict[str, Any]:
    texts = [str(t)[:1500] for t in (req.get("texts") or [])]
    if not texts:
        return {"ok": True, "results": [], "model": INJ_MODEL_ID}
    pipe = _load_inj()
    raw = pipe(texts, batch_size=8)
    results = []
    for item in raw:
        lbl = str(item.get("label", "")).lower()
        score = float(item.get("score", 0.0))
        is_inj = ("inj" in lbl or "malicious" in lbl or "attack" in lbl or lbl in ("label_1", "1"))
        results.append({
            "label": lbl,
            "is_injection": is_inj,
            "score": round(score, 4),
        })
    return {"ok": True, "results": results, "model": INJ_MODEL_ID}


def _load_docling():
    global _DOCLING_CONVERTER, _DOCLING_ERR
    if _DOCLING_CONVERTER is not None:
        return _DOCLING_CONVERTER
    if _DOCLING_ERR is not None:
        raise RuntimeError(_DOCLING_ERR)
    try:
        from docling.document_converter import DocumentConverter
        _DOCLING_CONVERTER = DocumentConverter()
        return _DOCLING_CONVERTER
    except Exception as exc:
        _DOCLING_ERR = str(exc)
        raise


def handle_docling_pdf(req: dict[str, Any]) -> dict[str, Any]:
    b64 = req.get("pdf_b64") or ""
    if not b64:
        return {"ok": False, "error": "missing pdf_b64"}
    if not _pkg_available("docling"):
        return {"ok": False, "error": "docling not installed (optional fallback)"}
    conv = _load_docling()
    raw = base64.b64decode(b64)
    tmp_path = None
    try:
        with tempfile.NamedTemporaryFile(suffix=".pdf", delete=False) as tf:
            tf.write(raw)
            tmp_path = tf.name
        result = conv.convert(tmp_path)
        doc = result.document
        md = doc.export_to_markdown()
        tables = []
        for idx, tbl in enumerate(getattr(doc, "tables", []) or []):
            try:
                t_md = tbl.export_to_markdown(doc=doc)
                prov = getattr(tbl, "prov", None)
                page_no = prov[0].page_no if prov else None
                tables.append({"index": idx + 1, "page": page_no, "markdown": t_md})
            except Exception:
                continue
        return {
            "ok": True,
            "backend": "docling",
            "markdown": md[:180_000],
            "tables": tables[:40],
        }
    finally:
        if tmp_path:
            try:
                os.unlink(tmp_path)
            except OSError:
                pass


def handle_playwright_fetch(req: dict[str, Any]) -> dict[str, Any]:
    """
    Optional authenticated / JS-rendered browser fetch using Playwright.
    Strictly host-scoped cookies, persistent isolated per-(host, profile_id) storage state,
    never writes passwords, cookies, or tokens to logs!
    """
    url = str(req.get("url") or "").strip()
    if not url:
        return {"ok": False, "error": "empty url"}
    if not _pkg_available("playwright"):
        return {"ok": False, "error": "playwright not installed (optional)"}

    import urllib.parse
    from playwright.sync_api import sync_playwright

    parsed = urllib.parse.urlparse(url)
    host = (parsed.hostname or "").lower()
    if parsed.scheme not in ("http", "https") or not host:
        return {"ok": False, "error": "invalid http/https url"}

    action = str(req.get("action") or "fetch")  # fetch | logout
    profile_key = str(req.get("profile_key") or "anon")
    # Sanitize profile_key strictly (opaque SHA-256 hex prefix from Rust)
    safe_key = "".join(c for c in profile_key if c.isalnum() or c in ("-", "_"))[:48] or "anon"
    PROFILE_ROOT.mkdir(parents=True, exist_ok=True)
    state_file = PROFILE_ROOT / f"{host}_{safe_key}.json"

    if action == "logout":
        try:
            if state_file.exists():
                state_file.unlink()
            return {"ok": True, "logged_out": True}
        except Exception as exc:
            return {"ok": False, "error": str(exc)}

    cookie_hdr = str(req.get("cookie") or "")
    login_url = str(req.get("login_url") or "")
    username = str(req.get("username") or "")
    password = str(req.get("password") or "")
    wait_ms = int(req.get("wait_ms") or 1200)

    # Reject cross-host login_url strictly
    if login_url:
        lp = urllib.parse.urlparse(login_url)
        if lp.hostname and lp.hostname.lower() != host:
            return {"ok": False, "error": "cross-host login_url rejected"}

    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        try:
            ctx_kwargs: dict[str, Any] = {"ignore_https_errors": False}
            if state_file.exists() and not cookie_hdr and not password:
                ctx_kwargs["storage_state"] = str(state_file)
            ctx = browser.new_context(**ctx_kwargs)

            if cookie_hdr:
                cookies_to_add = []
                for part in cookie_hdr.split(";"):
                    if "=" not in part:
                        continue
                    k, v = part.split("=", 1)
                    k, v = k.strip(), v.strip()
                    if k and k.lower() not in ("path", "domain", "expires", "max-age", "samesite", "secure", "httponly"):
                        cookies_to_add.append({
                            "name": k,
                            "value": v,
                            "domain": host,
                            "path": "/",
                        })
                if cookies_to_add:
                    ctx.add_cookies(cookies_to_add)

            page = ctx.new_page()
            page.set_default_timeout(15000)

            if login_url and (username or password):
                page.goto(login_url, wait_until="domcontentloaded")
                pw_input = page.locator('input[type="password"]').first
                if pw_input.count() > 0:
                    user_input = page.locator(
                        'input[type="email"], input[type="text"], input[name*="user" i], input[name*="handle" i], input[name*="login" i]'
                    ).first
                    if user_input.count() > 0 and username:
                        user_input.fill(username)
                    if password:
                        pw_input.fill(password)
                    submit_btn = page.locator('button[type="submit"], input[type="submit"]').first
                    if submit_btn.count() > 0:
                        submit_btn.click()
                    else:
                        pw_input.press("Enter")
                    page.wait_for_load_state("domcontentloaded")
                    page.wait_for_timeout(400)
                if safe_key != "anon":
                    ctx.storage_state(path=str(state_file))

            resp = page.goto(url, wait_until="domcontentloaded")
            page.wait_for_timeout(min(max(wait_ms, 0), 5000))
            status = resp.status if resp else 200
            final_url = page.url
            html = page.content()
            # Never store raw cookies/tokens in response!
            return {
                "ok": True,
                "status": status,
                "final_url": final_url,
                "content_type": "text/html; charset=utf-8",
                "html": html[:4_000_000],
                "session_saved": state_file.exists(),
            }
        finally:
            browser.close()


def handle_ping(_req: dict[str, Any]) -> dict[str, Any]:
    return {
        "ok": True,
        "pong": True,
        "device": _get_device(),
        "capabilities": {
            "nli": _pkg_available("transformers") and _pkg_available("torch"),
            "embed": _pkg_available("sentence_transformers") or _pkg_available("fastembed"),
            "fastembed": _pkg_available("fastembed"),
            "injection_ml": _pkg_available("transformers") and _pkg_available("torch"),
            "docling": _pkg_available("docling"),
            "playwright": _pkg_available("playwright"),
        },
        "models": {
            "nli": NLI_MODEL_ID,
            "embed": EMBED_MODEL_ID,
            "injection": INJ_MODEL_ID,
        },
    }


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
                out = handle_ping(req)
            elif op == "nli":
                out = handle_nli(req)
            elif op == "embed_rerank":
                out = handle_embed_rerank(req)
            elif op == "cross_rerank":
                out = handle_cross_rerank(req)
            elif op == "injection_classify":
                out = handle_injection_classify(req)
            elif op == "docling_pdf":
                out = handle_docling_pdf(req)
            elif op == "playwright_fetch":
                out = handle_playwright_fetch(req)
            else:
                out = {"ok": False, "error": f"unknown op: {op}"}
        except Exception as exc:
            out = {"ok": False, "error": str(exc), "trace": traceback.format_exc()[-400:]}
        if req_id is not None:
            out["id"] = req_id
        sys.stdout.write(json.dumps(out, ensure_ascii=False) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
