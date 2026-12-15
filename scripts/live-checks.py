#!/usr/bin/env python3
"""Live checks for the animachina supplement/addendum fixes (A1, C3, A3 visibility).

Runs against a live animachina server on this machine. By default it reads
the listen address from %LOCALAPPDATA%\\animachina\\status.json and a bearer
token (if any) from the sibling config.toml. Overrides: --host/--port/--token,
or environment ANIMACHINA_HOST / ANIMACHINA_PORT / ANIMACHINA_TOKEN.

Checks (in order):
  health        health tool answers
  a3-vis        health reports the operator `suspended` state
  setup         find or open Notepad, focus it, type the A1 probe text
  a1-uia        wait_for_text source=uia finds the probe text in one call
  a1-ocr        wait_for_text source=ocr finds the probe text in one call
  c3-window     screenshot marks:true on the Notepad window returns marks,
                and mouse_move by mark number works
  c3-desktop    screenshot marks:true on the virtual desktop returns marks
  u5-verify     verify_state choice falls through deterministically when no
                decision model is configured
  u4-recall     recall gate error (or ranked hits when configured)
  u6-browser    browser_status well-formed; unavailable stays a soft result
  w5-codes      every result ends with an Appendix A {"code": ...} block
  w5-review     session_review answers with sessions state
  w7-footprint  health footprint present; total equals sum of parts
  w7-diag       diagnostics_bundle writes a secrets-free bundle
  w7-delete     delete_my_data without confirm refuses; audit log survives
  w7-popup      operating popup visible during operation, hidden after
  w8-downscale  screenshot reports scale; width capped; no false degraded
  w8-frame      minimized Notepad capture returns flagged degraded (stale)
  w8-exec       exec timeout keeps partial output; oversized output
                complete (marked trimmed with raw retrievable, or intact)
  a3-self       only with --a3: send the suspend hotkey through key_press,
                confirm input refuses while suspended, send again to resume

Exit code is 0 only when every run check passes. A3-VIS and A3-SELF are
reported separately: A3 acceptance is a manual hotkey press by design, so
a3-self proves the end-to-end path with a synthetic chord when asked, but
the manual press remains the acceptance evidence.
"""

import argparse
import ctypes
import importlib.util
import json
import os
import re
import subprocess
import sys
import time

PROBE_TEXT = "hello-wait-a1"
HOTKEY = "ctrl+alt+f8"


def load_client_class(repo_root):
    path = os.path.join(repo_root, "client", "client.py")
    spec = importlib.util.spec_from_file_location("animachina_client", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod.McpClient


def server_addr_from_status():
    status = os.path.join(
        os.environ.get("LOCALAPPDATA", ""), "AniMachina", "status.json"
    )
    try:
        with open(status, encoding="utf-8") as f:
            addr = json.load(f).get("addr", "")
        m = re.match(r"https?://([^:/]+):(\d+)", addr)
        if m:
            return m.group(1), int(m.group(2))
    except Exception:
        pass
    return "127.0.0.1", 18081


def token_from_config():
    cfg = os.path.join(
        os.environ.get("LOCALAPPDATA", ""), "AniMachina", "config.toml"
    )
    try:
        with open(cfg, encoding="utf-8") as f:
            text = f.read()
        m = re.search(r'auth_token\s*=\s*"([^"]+)"', text)
        if m:
            return m.group(1)
    except Exception:
        pass
    return None


class Harness:
    def __init__(self, client):
        self.client = client
        self.results = []

    def call(self, name, args=None, timeout=120):
        result = self.client.call_tool(name, args or {}, timeout=timeout)
        texts = []
        has_image = False
        for block in result.get("content", []):
            if block.get("type") == "text":
                texts.append(block.get("text", ""))
            elif block.get("type") == "image":
                has_image = True
        return result.get("isError", False), texts, has_image

    def call_json(self, name, args=None, timeout=120):
        _, texts, has_image = self.call(name, args, timeout)
        joined = "\n".join(texts)
        # Results may append extra text blocks after the JSON
        # payload (e.g. the Appendix A result-code block).
        # Parse the first complete JSON document instead of
        # requiring the joined text to be exactly one document.
        for end in range(len(texts), 0, -1):
            try:
                return json.loads("\n".join(texts[:end])), joined, has_image
            except Exception:
                continue
        return None, joined, has_image

    def report(self, check, ok, detail):
        status = "PASS" if ok else "FAIL"
        self.results.append((check, ok))
        print(f"{status} {check}: {detail}", flush=True)

    def find_notepad_hwnd(self):
        data, raw, _ = self.call_json("window_list")
        if isinstance(data, list):
            for w in data:
                title = str(w.get("title", "")).lower()
                if "notepad" in title or "untitled" in title:
                    return w.get("hwnd"), w.get("title")
        return None, raw[:200]

    def setup_notepad(self):
        hwnd, title = self.find_notepad_hwnd()
        if hwnd is None:
            subprocess.Popen(["notepad.exe"])
            time.sleep(2.0)
            hwnd, title = self.find_notepad_hwnd()
        if hwnd is None:
            self.report("setup", False, f"no Notepad window found ({title})")
            return None
        _, texts, _ = self.call(
            "window_op",
            {"op": "focus", "hwnd": hwnd, "confirm_takeover": True},
        )
        time.sleep(0.4)
        err, texts, _ = self.call(
            "type_text",
            {"text": PROBE_TEXT + "\r\n", "confirm_takeover": True},
        )
        time.sleep(0.4)
        if err:
            self.report("setup", False, f"type_text failed: {' '.join(texts)[:200]}")
            return None
        self.report("setup", True, f"hwnd={hwnd} title={title!r} typed probe text")
        return hwnd


def popup_state():
    # [(visible, [child texts])] for every AniMachinaOperatingPopup.
    user32 = ctypes.windll.user32
    found = []
    WNDENUMPROC = ctypes.WINFUNCTYPE(
        ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p
    )

    def cb(hwnd, _):
        cls = ctypes.create_unicode_buffer(256)
        user32.GetClassNameW(hwnd, cls, 256)
        if cls.value == "AniMachinaOperatingPopup":
            texts = []

            def ccb(ch, __):
                t = ctypes.create_unicode_buffer(512)
                user32.GetWindowTextW(ch, t, 512)
                if t.value:
                    texts.append(t.value)
                return True

            user32.EnumChildWindows(hwnd, WNDENUMPROC(ccb), 0)
            found.append((bool(user32.IsWindowVisible(hwnd)), texts))
        return True

    user32.EnumWindows(WNDENUMPROC(cb), 0)
    return found


def wait_popup(want_visible, tries=12):
    seen = []
    for _ in range(tries):
        seen = popup_state()
        if any(v == want_visible for v, _ in seen):
            return True, seen
        time.sleep(0.5)
    return False, seen


def main():
    parser = argparse.ArgumentParser(description="animachina live checks (A1/C3/A3, W5-W8)")
    parser.add_argument("--host", default=os.environ.get("ANIMACHINA_HOST"))
    parser.add_argument("--port", type=int, default=None)
    parser.add_argument("--token", default=os.environ.get("ANIMACHINA_TOKEN"))
    parser.add_argument(
        "--a3",
        action="store_true",
        help="also run the synthetic suspend-hotkey self-test (sends the chord twice)",
    )
    parser.add_argument(
        "--skip-desktop",
        action="store_true",
        help="skip the virtual-desktop marks check (run it last; on old builds it can wedge UIA)",
    )
    args = parser.parse_args()

    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    host, port = server_addr_from_status()
    if args.host:
        host = args.host
    if args.port:
        port = args.port
    token = args.token or token_from_config()
    McpClient = load_client_class(repo_root)
    client = McpClient(host, port, token=token)
    client.initialize()
    h = Harness(client)
    print(f"server {host}:{port}", flush=True)

    # health + A3 visibility
    data, raw, _ = h.call_json("health", timeout=60)
    if data is None:
        h.report("health", False, f"unparsable health reply: {raw[:200]}")
    else:
        h.report("health", True, f"status={data.get('status')} uia={data.get('uia', {}).get('status')}")
        if "suspended" in data:
            h.report("a3-vis", True, f"suspended={data.get('suspended')}")
        else:
            h.report("a3-vis", False, "health has no `suspended` field")

    hwnd = h.setup_notepad()
    if hwnd is not None:
        # A1 via UIA
        t0 = time.time()
        data, raw, img = h.call_json(
            "wait_for_text",
            {"text": PROBE_TEXT, "source": "uia", "hwnd": hwnd, "timeout_s": 10},
            timeout=60,
        )
        ok = bool(data and data.get("satisfied"))
        detail = f"elapsed={time.time()-t0:.1f}s reply={raw[:220]}"
        h.report("a1-uia", ok, detail)

        # A1 via OCR (the path that misread hello-wait-a1 as hello-wait-al)
        t0 = time.time()
        data, raw, img = h.call_json(
            "wait_for_text",
            {"text": PROBE_TEXT, "source": "ocr", "hwnd": hwnd, "timeout_s": 20},
            timeout=90,
        )
        ok = bool(data and data.get("satisfied"))
        detail = f"elapsed={time.time()-t0:.1f}s image={img} reply={raw[:300]}"
        h.report("a1-ocr", ok, detail)

        # C3 window-scoped marks
        t0 = time.time()
        _, texts, _ = h.call("screenshot", {"hwnd": hwnd, "marks": True}, timeout=90)
        joined = "\n".join(texts)
        count = None
        m = re.search(r'"mark_count":\s*(\d+)', joined)
        if m:
            count = int(m.group(1))
        err_m = re.search(r'"marks_error":\s*"([^"]*)"', joined)
        ok = count is not None and count > 0 and err_m is None
        detail = f"elapsed={time.time()-t0:.1f}s mark_count={count}"
        if err_m:
            detail += f" marks_error={err_m.group(1)[:160]}"
        h.report("c3-window", ok, detail)
        if ok:
            _, mtexts, _ = h.call(
                "mouse_move", {"mark": 1, "confirm_takeover": True}, timeout=60
            )
            h.report(
                "c3-window-act",
                not any("STALE_REF" in t for t in mtexts),
                " ".join(mtexts)[:200],
            )

    # C3 desktop marks last: on a wedged build this can block the UIA worker.
    if not args.skip_desktop:
        t0 = time.time()
        _, texts, _ = h.call(
            "screenshot", {"virtual_desktop": True, "marks": True}, timeout=120
        )
        joined = "\n".join(texts)
        count = None
        m = re.search(r'"mark_count":\s*(\d+)', joined)
        if m:
            count = int(m.group(1))
        err_m = re.search(r'"marks_error":\s*"([^"]*)"', joined)
        ok = count is not None and count > 0 and err_m is None
        detail = f"elapsed={time.time()-t0:.1f}s mark_count={count}"
        if err_m:
            detail += f" marks_error={err_m.group(1)[:160]}"
        h.report("c3-desktop", ok, detail)

    # U5: verify_state falls through cleanly with no decision model
    # configured (and still answers when one is).
    data, raw, _ = h.call_json(
        "verify_state",
        {"kind": "choice", "question": "Which word?",
         "options": ["alpha", "beta"], "text": "beta was chosen"},
        timeout=60,
    )
    ok = bool(data) and data.get("source") in ("fallthrough", "decision_text")
    if ok and data.get("source") == "fallthrough":
        ok = data.get("deterministic_answer") == "beta"
    h.report("u5-verify", ok, f"source={(data or {}).get('source')} reply={raw[:200]}")

    # U4: recall gate is well-formed either way (gate error when the
    # embedding slot is off, ranked hits when it is not).
    err, texts, _ = h.call("recall", {"query": "probe", "limit": 3}, timeout=60)
    joined = "\n".join(texts)
    ok = ('"hits"' in joined) or ("semantic recall requires" in joined)
    h.report("u4-recall-gate", ok, f"err={err} reply={joined[:200]}")

    # U6: browser module reports state; unavailable is a soft result,
    # never a tool error, so GUI fallback stays silent.
    data, raw, _ = h.call_json("browser_status", timeout=60)
    ok = bool(data) and isinstance(data.get("available"), bool)
    if ok and not data.get("available"):
        err2, texts2, _ = h.call("browser_tabs", {}, timeout=60)
        joined2 = "\n".join(texts2).replace(" ", "")
        ok = (not err2) and ('"available":false' in joined2)
    h.report("u6-browser", ok, f"available={(data or {}).get('available')} reply={raw[:200]}")

    # W5: Appendix A result codes ride on every result.
    _, texts, _ = h.call("health", timeout=60)
    code_val = None
    for t in texts:
        try:
            obj = json.loads(t)
        except Exception:
            continue
        if isinstance(obj, dict) and "code" in obj:
            code_val = obj.get("code")
    h.report("w5-codes", code_val is not None, f"code={code_val!r}")

    # W5: session_review answers with session state.
    data, raw, _ = h.call_json("session_review", timeout=60)
    sess = (data or {}).get("sessions")
    h.report(
        "w5-review",
        isinstance(sess, list),
        f"sessions={len(sess) if isinstance(sess, list) else 'n/a'} reply={raw[:160]}",
    )

    # W12: session_review includes this session's own failure digest
    # and filtered audit entries (cross-session isolation is covered
    # by the staged two-token acceptance run).
    review_marker = "review-harness-9c31"
    h.call("wait_for_window", {"title": review_marker, "timeout_s": 0}, timeout=60)
    data, raw, _ = h.call_json(
        "session_review", {"contains": review_marker, "limit": 10}, timeout=60
    )
    review = (data or {}).get("review") or {}
    h.report(
        "w12-review",
        any(review_marker in str(e) for e in review.get("entries") or [])
        and review.get("entry_count", 0) > 0,
        f"entries={len(review.get('entries') or [])} failures={review.get('failure_count')}",
    )

    # W7: health footprint present and internally consistent.
    data, raw, _ = h.call_json("health", timeout=60)
    fp = (data or {}).get("footprint", {})
    parts = [
        "audit_log_bytes", "audit_frames_bytes", "captures_bytes",
        "recall_index_bytes", "capabilities_bytes", "model_usage_bytes",
        "diagnostics_bytes", "quarantine_bytes",
    ]
    fp_ok = all(isinstance(fp.get(k), int) for k in parts + ["total_bytes"]) and (
        fp.get("total_bytes") == sum(fp.get(k, 0) for k in parts)
    )
    h.report("w7-footprint", fp_ok, f"total={fp.get('total_bytes')}")

    # W7: diagnostics bundle is complete and secrets-free.
    data, raw, _ = h.call_json("diagnostics_bundle", timeout=60)
    bpath = (data or {}).get("path", "")
    bundle = {}
    btext = ""
    if bpath and os.path.exists(bpath):
        with open(bpath, encoding="utf-8", errors="replace") as f:
            btext = f.read()
        try:
            bundle = json.loads(btext)
        except Exception:
            bundle = {}
    bundle_ok = (
        bool(bundle)
        and all(
            k in bundle
            for k in [
                "version", "profile", "control", "sessions", "monitors",
                "footprint", "config_summary", "audit_tail",
            ]
        )
        and "api_key" not in btext.lower()
        and (not token or token not in btext)
    )
    h.report("w7-diag", bundle_ok, f"path={bpath} keys={sorted(bundle.keys())[:6]}")

    # W7: delete_my_data refuses without confirm; audit log survives.
    err, texts, _ = h.call("delete_my_data", {}, timeout=60)
    joined = " ".join(texts)
    audit_path = os.path.join(
        os.environ.get("LOCALAPPDATA", ""), "AniMachina", "audit.jsonl"
    )
    h.report(
        "w7-delete",
        "REFUSED" in joined and os.path.exists(audit_path),
        joined[:160],
    )

    # W7: operating popup shows while physical input is being
    # delivered (Prompt 12: in input_only mode the glow/popup no
    # longer show for a bare operation), hides after. Hold input
    # active with a delay step in a background thread while polling.
    import threading

    h.call("operation_begin", {"label": "live-checks"}, timeout=60)
    batch_thread = threading.Thread(
        target=lambda: h.call(
            "input_batch",
            {
                "steps": [
                    {
                        "tool": "mouse_move",
                        "args": {"x": 10, "y": 10, "real_coordinates": True},
                    },
                    {"tool": "delay", "args": {"seconds": 5}},
                ],
                "confirm_takeover": True,
            },
            timeout=60,
        )
    )
    try:
        batch_thread.start()
        okv, seen = wait_popup(True)
        alltexts = [t for _, ts in seen for t in ts]
        h.report(
            "w7-popup",
            okv and any("live-checks" in t for t in alltexts),
            str(seen)[:180],
        )
    finally:
        batch_thread.join(timeout=30)
        h.call("operation_end", {}, timeout=60)
    okh, seen_after = wait_popup(False, tries=8)
    h.report("w7-popup-hide", bool(seen_after) and okh, str(seen_after)[:120])

    # W8: screenshot downscale reporting; no false degraded flag.
    _, texts, _ = h.call("screenshot", {}, timeout=90)
    joined = "\n".join(texts)
    m = re.search(r"real=(\d+)x(\d+) scaled=(\d+)x(\d+) scale=([0-9.]+)", joined)
    fg_obj = None
    for t in texts:
        try:
            obj = json.loads(t)
        except Exception:
            continue
        if isinstance(obj, dict) and "foreground" in obj:
            fg_obj = obj
    ds_ok = False
    if m:
        rw, sw = int(m.group(1)), int(m.group(3))
        ds_ok = (sw <= 1280 if rw > 1280 else sw == rw) and float(m.group(5)) > 0
    h.report(
        "w8-downscale",
        ds_ok and fg_obj is not None and "degraded" not in fg_obj,
        (m.group(0) if m else joined[:160]),
    )

    # W8: minimized-window capture is flagged degraded (stale).
    if hwnd is not None:
        user32 = ctypes.windll.user32
        try:
            user32.ShowWindow(ctypes.c_void_p(int(hwnd)), 6)  # SW_MINIMIZE
            time.sleep(0.8)
            _, texts, _ = h.call("screenshot", {"hwnd": hwnd}, timeout=90)
            joined = "\n".join(texts)
            h.report(
                "w8-frame-stale",
                '"degraded"' in joined and "stale" in joined,
                joined[:220],
            )
        finally:
            user32.ShowWindow(ctypes.c_void_p(int(hwnd)), 9)  # SW_RESTORE
            time.sleep(0.4)
    else:
        h.report("w8-frame-stale", False, "no Notepad hwnd (see setup)")

    # W8: exec timeout keeps partial output.
    data, raw, _ = h.call_json(
        "exec",
        {"command": "echo w8early & ping -n 31 127.0.0.1 > nul", "timeout_s": 1.5},
        timeout=60,
    )
    h.report(
        "w8-exec-timeout",
        bool(data)
        and data.get("timed_out") is True
        and "w8early" in str(data.get("stdout", "")),
        f"timed_out={(data or {}).get('timed_out')} reply={raw[:160]}",
    )

    # W8: oversized exec output complete (marked trimmed with raw
    # retrievable, or intact when the configured threshold is larger).
    data, raw, _ = h.call_json(
        "exec",
        {
            "command": '1..600 | ForEach-Object { "line-$_-padding-padding-padding" }',
            "shell": "powershell",
            "timeout_s": 30,
        },
        timeout=120,
    )
    complete = False
    if data:
        if data.get("trimmed") and data.get("result_id"):
            _, rtexts, _ = h.call(
                "fetch_raw_result", {"result_id": data["result_id"]}, timeout=60
            )
            rjoined = "\n".join(rtexts)
            complete = "line-1-" in rjoined and "line-600" in rjoined
        else:
            out = str(data.get("stdout", ""))
            complete = "line-1-" in out and "line-600" in out
    h.report(
        "w8-exec-oversized",
        complete,
        f"trimmed={(data or {}).get('trimmed')} reply={raw[:160]}",
    )

    # W6: every monitor in screen_info carries a stable identity.
    data, raw, _ = h.call_json("screen_info", timeout=60)
    mons = (data or {}).get("monitors", [])
    h.report(
        "w6-edid",
        bool(mons) and all(m.get("identity") for m in mons)
        and all(m.get("identity") != m.get("device") for m in mons)
        and all(m.get("identity_certain") for m in mons),
        f"monitors={len(mons)} identities={[m.get('identity') for m in mons][:4]}",
    )

    if args.a3:
        suspended = None
        try:
            h.call("key_press", {"keys": HOTKEY, "confirm_takeover": True}, timeout=60)
            time.sleep(0.6)
            data2, _, _ = h.call_json("health", timeout=60)
            suspended = data2.get("suspended") if data2 else None
            _, mtexts, _ = h.call(
                "mouse_move", {"x": 20, "y": 20, "confirm_takeover": True}, timeout=60
            )
            refused = any("SUSPENDED" in t for t in mtexts)
            h.report(
                "a3-self",
                bool(suspended) and refused,
                f"suspended={suspended} input_refused={refused}",
            )
        finally:
            # Always try to resume, even on failure above.
            try:
                h.call(
                    "key_press",
                    {"keys": HOTKEY, "confirm_takeover": True},
                    timeout=60,
                )
                time.sleep(0.6)
                data3, _, _ = h.call_json("health", timeout=60)
                after = data3.get("suspended") if data3 else None
                print(f"a3-resume: suspended after second chord = {after}", flush=True)
                if after:
                    print(
                        "WARNING: still suspended. Resume manually with the "
                        f"hotkey ({HOTKEY}) or the tray Resume menu.",
                        flush=True,
                    )
            except Exception as exc:
                print(f"a3-resume failed: {exc}", flush=True)

    # W11: launch baseline present in health (spec 9.1 launch verification).
    data, raw, _ = h.call_json("health", timeout=60)
    baseline = (data or {}).get("launch_baseline") or {}
    base_mons = baseline.get("monitors") or []
    cap_mons = ((data or {}).get("capture") or {}).get("monitors") or []
    h.report(
        "w11-baseline",
        len(base_mons) == len(cap_mons) and len(base_mons) > 0
        and all("identity_certain" in m for m in cap_mons),
        f"baseline={len(base_mons)} monitors={len(cap_mons)}",
    )

    # W11: unknown monitor_id is stale, never a silent primary capture.
    err, texts, _ = h.call("screenshot", {"monitor_id": "NO-SUCH-DISPLAY-W11"}, timeout=60)
    joined = " ".join(texts)
    h.report("w11-stale", err and "STALE_REF" in joined, joined[:180])

    # W11: recall index delete refuses without confirm; audit survives.
    err, texts, _ = h.call("recall_delete_index", {}, timeout=60)
    joined = " ".join(texts)
    h.report(
        "w11-recall-delete-gate",
        "REFUSED" in joined and os.path.exists(audit_path),
        joined[:160],
    )

    failed = [name for name, ok in h.results if not ok]
    if failed:
        print(f"SUMMARY FAIL: {', '.join(failed)}")
        return 1
    print("SUMMARY PASS: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
