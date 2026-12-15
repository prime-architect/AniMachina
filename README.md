# AniMachina

**AniMachina** lets an AI agent (an MCP client) on **another machine** see
and operate a real Windows desktop — screenshots, mouse, keyboard,
window management — reached **only over Tailscale**, while the person
at the PC always knows it is happening and can stop it instantly.

Design principles:

- **Visible.** While the agent operates, a glowing frame and a hint banner ("ESC to cancel" while active),
  plus a live activity display of steps and effects, are shown on screen.
  Screenshots taken by the agent never contain the overlay, so the
  agent sees the clean desktop.
- **Stoppable.** Pressing **ESC** cancels the operation immediately.
  Action tools then refuse with `CANCELLED:` until the agent starts a
  new, user-approved operation.
- **Permissioned.** A profile system decides which apps the agent may
  touch. Denials return `REFUSED: <reason>` — distinct from cancels.
  There is no silent default: with no configuration, animachina starts
  in the read-only `observe` profile and says so.
- **Local.** One tray-resident Rust process with a native MCP server
  (no proxy). By default it binds the machine's Tailscale address
  (100.64.0.0/10) and loopback at the same time, never the LAN. A
  bearer token is required outside loopback-only mode, and
  OAuth-capable clients can negotiate one instead (step 4).

The original Python implementation is kept under `server/` as the
reference the Rust version was ported from; a dependency-light Python
client (`client/`) and an optional screenshot judge (`judge/`) are
included.

## Quickstart (download and run)

1. Download `animachina-v2.0.0-windows-x64.zip` from the
   [latest release](https://github.com/prime-architect/AniMachina/releases/latest)
   and unzip it anywhere (for example `C:\Tools\AniMachina`).
2. Run `animachina.exe`. On first launch the Settings wizard opens
   (until setup finishes, the server binds loopback only):
   1. pick a permission profile;
   2. pick how clients reach this PC — this PC only, your local
      network, or your mesh VPN (Tailscale, ZeroTier, and NetBird
      are detected automatically; missing ones offer a download
      button);
   3. generate the server token, or choose OAuth-only;
   4. optional: connect cloud models (one key suggests and
      verifies a model per slot);
   5. press **Start serving** and copy the Client URL;
   6. in your MCP client, add a server with that URL. AniMachina's
      approval page opens in your browser — approve it once and
      the client signs itself in from then on. (Token alternative:
      the same URL with header `Authorization: Bearer <token>`.)
   7. optional: start at sign-in.
3. Stop it from the tray menu (**Exit**), or run
   `scripts\stop-animachina.ps1`. Remove the sign-in task with
   `scripts\uninstall-task.ps1`.

> **SmartScreen:** this build is unsigned, so Windows may show
> "Windows protected your PC" on first run. If you downloaded it
> from the releases page, choose **More info → Run anyway**.

Prefer building from source? See [Quick start](#quick-start) below.

## Architecture

```
 agent machine (any OS, on your tailnet)          Windows PC
 ┌───────────────────────────────┐                 ┌──────────────────────────────┐
 │ client/client.py              │  Streamable     │ animachina.exe (tray-resident)  │
 │  - or any MCP client          │  HTTP / MCP     │  native MCP server (:18081,  │
 │                               │ ───────────────▶│  bound to the tailnet IP)    │
 │ judge/judge.py (optional)     │                 │  overlay + ESC/F9 watch      │
 │  - Jev screenshot gate        │                 │  permission profiles, audit  │
 │  - calls api.typesafe.ai      │                 │  runs in the interactive     │
 └───────────────────────────────┘                 │  desktop session (logon task)│
                                                   └──────────────────────────────┘
```

## Quick start

> **Installing with an AI agent?** Point it at
> [`AGENT_SETUP.md`](AGENT_SETUP.md). It will check the
> prerequisites, build, interview you about the initial settings
> (profile, allowed apps, token, autostart), write the config, and
> verify the install — you only answer the questions.

### Prerequisites

- A **Windows 10 or 11** PC (the machine being driven). animachina only
  runs on Windows.
- **Rust** on that PC — install via [rustup](https://rustup.rs/)
  (the default MSVC toolchain is fine).
- **Tailscale** installed and signed in on both the PC and the
  agent machine, on the same tailnet.
- **Python 3** on the agent machine (for the bundled client;
  standard library only). Any other MCP client works too.

### 1. Build and first run (on the PC)

```powershell
cd animachina
cargo build --release
.\target\release\animachina.exe
```

The first build downloads dependencies and can take several
minutes. On first run (no config yet) the Settings window opens
automatically and the server starts in `observe`.

### 2. Choose a profile

Nothing can be *operated* until you pick a profile — `observe` is
read-only by design. Either:

- **Settings GUI** — (tabbed; hover any control for a tooltip explaining it) — pick a profile, tick the apps the agent may
  control (for `guided`), and save. The resident process picks the
  new config up within seconds, no restart needed.
- **Config file** — copy `animachina/config.example.toml` to
  `%LOCALAPPDATA%\AniMachina\config.toml` and edit it. Same hot-reload.

For a personal PC you fully control, `full` is the classic
behavior; `guided` with your browser ticked is the safer default.
See [Permission profiles](#permission-profiles) below.

### 3. Start automatically at logon (optional)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\install-task.ps1
Start-ScheduledTask -TaskName AniMachina   # to start it right away
```

The task matters: animachina must run in your **interactive session**.
A session-0 service cannot see or drive the desktop. To remove it
later: `scripts\uninstall-task.ps1`.

### 4. Connect an LLM or harness to the MCP server

Any MCP client that speaks Streamable HTTP (protocol version
2025-03-26) can drive animachina. There are two ways to authenticate,
and the URL you choose decides which one fits.

**First, confirm the server is up and pick a URL.** On the PC,
`%LOCALAPPDATA%\AniMachina\status.json` lists every bound address.
On any tailnet machine, this should answer `200`:

```bash
curl http://<tailscale-ip-of-the-pc>:18081/health
# {"serving":true,"status":"ok","version":"1.2.1"}
```

| Where the client runs | URL to configure |
|---|---|
| Same PC as animachina | `http://127.0.0.1:18081/mcp` |
| Another machine on your tailnet | `http://<tailscale-ip>:18081/mcp` (`tailscale ip -4` on the PC) |
| A client that needs HTTPS (required for OAuth) | `https://<pc-name>.<tailnet>.ts.net/mcp`, after running `tailscale serve --bg http://127.0.0.1:18081` on the PC |

Loopback stays bound alongside the tailnet address by default
(`serve_loopback`), which is what `tailscale serve` needs. If you
set `loopback_only`, the direct tailnet address stops answering.

#### Path A — an OAuth-capable harness (preferred, no token to paste)

If your harness supports MCP authorization (OAuth), configure
**only the HTTPS URL** — no token anywhere:

```json
{
  "mcpServers": {
    "animachina": { "url": "https://<pc-name>.<tailnet>.ts.net/mcp" }
  }
}
```

(Some harnesses spell the key `servers` or ask for a
"streamable HTTP" server type; the URL is the same.) On first
connect the harness discovers animachina's authorization server,
registers itself, and opens a browser consent page on the PC's
animachina server. Approve there and pick the lowest access level
that fits: `observe` (look only), `guided` (act in allowed apps),
or `full`. The page never offers more than the harness requested.
animachina then issues the harness a token automatically; a
compliant client refreshes it on its own. If a client cannot
complete the browser flow, use Path B for that client instead.

#### Path B — a harness without OAuth (static token)

Issue one scoped token per client in **Settings → Server →
Tokens**: name it after the harness, choose its maximum profile
(`observe`/`guided`/`full`, plus a per-token app allowlist for
`guided`), and copy the shown-once value with the Copy button.
Then give it to the harness as a header, for example:

```json
{
  "mcpServers": {
    "animachina": {
      "url": "http://<tailscale-ip>:18081/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

The legacy token in Settings (Generate → Copy → Save) works the
same way and is simpler for a single client. Copy tokens
clipboard-to-clipboard from Settings into the harness's own
settings — never paste a token into an LLM chat.

For the bundled Python client:

```bash
python client/client.py --host <tailscale-ip-of-the-pc> list-tools
python client/client.py --host <tailscale-ip-of-the-pc> screenshot --out shot.png
python client/client.py --host <tailscale-ip-of-the-pc> --token <token> list-tools
```

`--host` / `--port` / `--token` can also come from the
`ANIMACHINA_HOST` / `ANIMACHINA_PORT` / `ANIMACHINA_TOKEN` environment
variables.

**Verify the connection.** From the harness, list tools (89) or
call the `health` tool: it reports the effective profile actually
in force. Remember that profile is the *more restrictive* of the
server profile and the token's approved scope, so a perfectly
connected client still cannot act until both sides allow it
(`observe` is read-only). A bare `401` with a `WWW-Authenticate`
header means the harness found the server but has not completed
authorization yet — finish Path A, or send a token on Path B.
Connection refused means the chosen address is not bound: check
`status.json` on the PC and see [Troubleshooting](#troubleshooting).

## Tools (89)

| Tool | Kind | Notes |
|---|---|---|
| `screenshot` | read | PNG (optionally file-backed, marked, or a native-resolution `region`); foreground truth included; typed capture block with `capture_id` every call |
| `screen_info` | read | real size, scaled size, scale, cursor position, foreground |
| `list_windows` / `window_list` | read | visible windows with hwnds and titles (`window_list` is a deprecated alias; prefer `list_windows`) |
| `list_elements` | read | UIA tree; issues element refs (15-min TTL, identity re-resolution); `diff: true` returns snapshot diffs (C5) |
| `find_element` | read | server-side UIA search (name/role/automation_id/value, AND criteria); flat matches with live refs |
| `get_element_text` | read | element Value/Text content (never a password value) |
| `read_window` | read | covered windows included: UIA tree plus text (B5) |
| `find_text` | read | OCR search; `escalate: true` requests a vision-slot read when escalation is enabled; structureless misses can fall back to image-decision box grounding (`source: "judgment-box"`) |
| `presence` | read | local input idle time and lock state |
| `health` | read | live capabilities: capture backend per monitor, UIA, input methods, config, sessions, data footprint (B6) |
| `diagnostics_bundle` | read | secrets-free JSON bundle (health, sessions, monitors, footprint, config summary, audit tail) written to the diagnostics folder; no keys or tokens in the file |
| `session_review` | read | this session's operation state: holder, mode, recent calls, idle time |
| `desktop_list` | read | virtual desktops |

| Tool | Kind | Notes |
|---|---|---|
| `mouse_move`, `click`, `drag`, `scroll` | action | coords, element `ref` (B1), or pinned `capture_id` frame; `method`: sendinput/uia/message (B2) |
| `key_press` | action | `+`-separated combos, e.g. `ctrl+shift+esc` |
| `type_text` | action | keystroke-by-keystroke (short text, shortcuts) |
| `paste_text` | action | clipboard-mediated; restores the prior clipboard only if untouched since (section 8.3 guard; long text, B3) |
| `focus_window` | action | by `hwnd` (preferred) or title substring |
| `window_op` | action | minimize/maximize/restore/close/move/resize by hwnd or title |
| `invoke_element` | action | Invoke/Toggle/Select/Expand by ref: no focus, no cursor |
| `set_element_value` | action | set element text by ref: no clipboard, no focus |
| `clipboard_get` / `clipboard_set` | read/action | text, image (PNG) and file list formats (B7) |
| `desktop_switch`, `desktop_move_window` | action | virtual desktop switching |

| Tool | Kind | Notes |
|---|---|---|
| `read_file` / `write_file` | files | chunked by offset; per-chunk and whole-file SHA-256; resumable transfers (C8); `write_file` optional `atomic`/`backup` (below) |
| `delete_file`, `restore_quarantined` | files | protected-paths wall applies; quarantine restore (C9) |
| `list_dir` | read | directory listing inside the jail |
| `find_files` / `file_stat` / `dir_size` | read | jail file search (glob/substring), stat with SHA-256, recursive directory size |
| `exec`, `shell_open`/`shell_send`/`shell_list`/`shell_close` | system | commands and persistent shells |
| `job_start`/`job_poll`/`job_output`/`job_list`/`job_kill` | system | background jobs with cursor-based output (start: full profile only; reads allowed under observe) |
| `process_list`, `disk_info`, `service_list`, `startup_list`, `event_log_query`, `windows_update_status`, `installed_programs` | read | native PC-health reads (Win32/registry/WMI/COM, no shell scraping); honest nulls and explicit unavailable objects; `disk_info` lists every logical drive (per-drive `error` when one cannot be read) and names its physical-disk source in `physical_disks_source` |
| `open_path` | action | open a document, folder, or URL with the default handler (B9); program/script targets are exec-class (full profile) |

| Tool | Kind | Notes |
|---|---|---|
| `operation_begin`/`operation_end`/`operation_status` | op | operation lifecycle; the glow shows only during physical input by default (`[overlay] mode`), with typed `glow_visible`/`glow_reason`/`input_active`/`hint_banner_visible` in status, plus typed `handoff_prompt_shown`/`handoff_result`/`handoff_idle_seconds` |
| `delete_my_data` | action | deletes audit log/frames, captures, recall, caches, diagnostics and quarantine (config preserved); requires `confirm: true` and the local arm |
| `wait_for_window`/`wait_for_text`/`wait_for_change`/`wait_for_process` | wait | server-side waits with timeout captures (A1) |
| `input_batch` | action | a whole input sequence as one gated, locked unit (C6) |
| `batch` | action | any tools as steps in one call, each dispatched exactly as if called directly; all-readonly batches run under observe |
| `subscribe`/`unsubscribe` | read | push notifications for window, foreground and clipboard changes (C4) |
| `events_since` | read | pollable event catch-up by cursor (newest 1000 retained in memory; `truncated` flags dropped ranges) |
| `release_control` | op | releases the C2 input lock |
| `release_all_inputs` | op | releases every held key and button for the session (C1 failsafe) |
| `discard_capture` | read | deletes a file-backed capture early (C10) |
| `audit_export` | read | visual audit replay as one HTML file (A4) |
| `fetch_raw_result` | read | retrieve the raw text of a trimmed tool result by its `result_id` |
| `recall` | read | semantic recall over indexed window titles, audit entries, and snapshots (D4; needs the embedding slot) |
| `recall_delete_index` | action | delete the recall index only (confirm-gated); audit log untouched, index rebuilds from it |
| `verify_state` | read | probability-scored yes/no, choice, score, or box questions via the decision slots (D6); advisory, with fallthrough on low confidence; `no_cache: true` bypasses the reply cache |
| `verify_slots` | read | live-probe the escalation model slots (uncached, unbudgeted); slots are also probed once at startup when escalation is on |

| Tool | Kind | Notes |
|---|---|---|
| `browser_status` | read | D1 browser module state: settings opt-in, debug-endpoint reachability, tab count |
| `browser_tabs` / `browser_open` / `browser_switch` / `browser_close` | browser | tab management by command in the attached Chromium instance |
| `browser_navigate` | browser | go to a URL, back, forward, or reload by command |
| `browser_snapshot` / `browser_click` / `browser_type` | browser | page accessibility tree with element refs; act by reference (stale refs refuse) |
| `browser_text` / `browser_wait` | browser | readable page text; wait for load without polling |

**Browser module (D1, attach-only, off by default).** With
`[browser] enabled = true` in settings and a Chromium instance you
launched yourself with `--remote-debugging-port=<port>`, the
`browser_*` tools drive that instance over the Chrome DevTools
Protocol. The server never launches, relaunches, or reconfigures a
browser. When no debug endpoint answers, the module reports
`available: false` as a normal result (never a tool error) and
browser work falls back silently to the GUI tools above. Attach
tools are full-profile only, gated like `exec`, and refuse under
`observe`.

**Two control paths.** The coordinate tools above drive the real
cursor and need the target window in front. The UI Automation tools
(`list_elements` and friends) act on the control tree instead:
they work on background windows, leave the user's cursor and focus
alone, and are the better choice whenever the app exposes a decent
accessibility tree (most Win32/WPF/UWP apps and Office do; games
and canvas-drawn UIs generally do not — the coordinate path remains
for those). In the `guided` profile, UIA actions are judged by the
process owning the element's window, not by the foreground app.

**Coordinate convention:** screenshots are scaled to at most 1280 px wide
and at most 1920x1080 pixels (a pixel ceiling for tall or stitched
captures; the applied scale is always reported). All mouse coordinates are given in that scaled image's pixel
space; the server converts them back to real pixels using the scale
of the most recent screenshot. The server is DPI-aware, so this
holds under Windows display scaling ≠ 100%. Pass a screenshot's `capture_id` to mouse tools to pin coordinates to that capture's frame instead of the most recent screenshot (valid for the captures TTL, 15 minutes by default; expired ids refuse with `STALE_CAPTURE`).

Any tool call implicitly begins an operation. The blue glow overlay appears only while physical input is delivered (`[overlay] mode = "input_only"`, the default; `mode = "always"` restores the legacy any-operation glow and `mode = "off"` disables it), with a top-centre hint banner — “animachina is using your mouse & keyboard — Press ESC to cancel” on the first line and “<hotkey> to pause” on the second — while it is on (`[overlay] input_hint_banner`, default on). An idle operation ends itself after 2 minutes.

Under `guided` or `full`, `operation_begin` itself never prompts: the handoff gate arms at begin (`operation_status` reports `handoff_result = "pending"`) and evaluates lazily at the operation's first input-class tool call (`click`, `drag`, `scroll`, `mouse_move`, `key_press`, `type_text`, `paste_text`, or `input_batch` with an input step). Non-input work (exec, shell, files, screenshots) never prompts, so a shell-only operation settles to `not_required` with no prompt and no audit entry. When that first input arrives, animachina checks whether you are active at the PC: if you typed or clicked within the last minute (`[overlay] handoff_idle_threshold_s`, default 60), a borderless topmost animachina prompt — just the verification box, no window header, and no way to dismiss it except its own buttons — asks whether to hand over control, with **Proceed** and **Cancel** buttons (Enter/Esc work too) and a countdown. Not answering within 30 seconds (`handoff_timeout_s`) hands over automatically, so a remote instruction never deadlocks; **Cancel** fails that input call with `user_declined_handoff`, delivers no input, and marks the operation declined (later input calls in it fail the same way without prompting again; non-input tools keep working). An approval suppresses further prompts for 5 minutes (`handoff_cooldown_s`, default 300). Idle or locked sessions skip the prompt, `observe` is never gated, and `[overlay] handoff_prompt = "off"` restores the legacy behaviour exactly. `operation_status` reports `handoff_prompt_shown`, `handoff_result`, and `handoff_idle_seconds` for the current operation.

### Activity display

While an operation runs, a small window at the top-right of the
primary screen shows what the agent is doing: the operation
label, elapsed time, and a scrolling feed of plain-language
steps and effects (files written or deleted, shell commands,
processes started). The current step is shown prominently. The
display stays up for the whole operation and hides itself while
the agent takes a screenshot, so agent screenshots stay clean.
Typed text is described by length only, never by content.

The window never steals focus (`WS_EX_NOACTIVATE`). It carries two
buttons the person at the PC can click: **Bring to front** raises
the window the last action targeted, and **Close** dismisses the
display until the next step. Disable it with
`[preview] enabled = false` in the config or in the Settings GUI.

## Permission profiles

Set in `%LOCALAPPDATA%\AniMachina\config.toml` or via the Settings GUI.
Example: [`animachina/config.example.toml`](animachina/config.example.toml).

| Profile | Behavior |
|---|---|
| `observe` | Read-only tools work. Every action tool returns `REFUSED`. |
| `guided` | Pointer actions are allowed only when the window under the target point belongs to an allowlisted process. Keyboard actions are checked against the foreground window's process. `focus_window` refuses non-allowlisted targets. |
| `full` | Everything is allowed (the classic behavior). |

Options:

- `block_win_keys` (default `true`) — in `guided`, key presses
  containing the Windows key are refused: the Start menu / shell
  belongs to no allowlisted process.
- `require_local_arm` (default `false`) — `operation_begin` shows a
  "waiting for your OK" overlay; the person at the PC presses **F9**
  to arm the operation (ESC denies it). Until armed, actions return
  `REFUSED`.
- `handoff_prompt` (default `"auto"`) — `[overlay]` keys
  `handoff_prompt`, `handoff_idle_threshold_s` (60),
  `handoff_timeout_s` (30), and `handoff_cooldown_s` (300)
  control the on-screen ask before an explicit
  `operation_begin` arms control. It runs before the F9 arm
  above when both are on. `"off"` restores the legacy begin
  with no prompt.
- **Audit log** — every tool call is appended as one JSON line to
  `%LOCALAPPDATA%\AniMachina\audit.jsonl` with the profile and the
  decision (`ok` / `refused` / `cancelled`). `type_text` and
  `set_element_value` are logged as a character count plus a short
  SHA-256 prefix, never as raw text. Screenshots are not stored.

## Waits, foreground truth, and the operator override

- Waits (A1): `wait_for_window`, `wait_for_text`, `wait_for_change` and `wait_for_process` block server-side until the condition holds or the timeout expires. A timeout returns a fresh capture. The client never polls screenshots to notice completion. OCR text matching is exact with a confusable-folding fallback (`1`, `l`, and `i` are equivalent, so a common OCR misread cannot fail a wait), and OCR wait timeouts report `last_ocr_text`: what OCR actually saw.
- Foreground truth (A2): every capture and snapshot names the real foreground window. Every input result reports whether the intended target actually held the foreground, and flags a mismatch.
- Operator override (A3): the tray icon shows idle, acting, and suspended states plus the last action. The default hotkey `ctrl+alt+f8` suspends input instantly (configurable); read-only tools keep working unless `suspend_scope = "all_actions"`. The `health` tool reports the current `suspended` state.
- User-activity gate (A5): with `gui_gate = "auto"`, GUI input refuses while the person at the PC was active within `gui_gate_idle_seconds` (default 60), unless the caller passes `confirm_takeover = true`. Modes: `auto`, `on`, `always_confirm`, `off`. Separately, the first input call of an operation asks an active operator through the handoff prompt instead of refusing silently; see the operation section above.
- On-screen indicator (A6): a thin blue glow frame (inset slightly from the screen edges) appears on every driven display and the operating popup shows during operations for the duration of an input sequence, naming the controlling session. It never takes focus. By default (`[overlay] mode = "input_only"`) the glow — and the top-centre two-line “Press ESC to cancel” / “<hotkey> to pause” hint banner under it — shows only while physical input is delivered; `mode = "always"` is the legacy any-operation glow, `mode = "off"` hides both (`enabled = false` wins over every mode). JSON results also arrive as MCP `structuredContent` beside the unchanged text block, and tool definitions declare `outputSchema` (`screenshot`/`shell_list` excepted). The handoff prompt is the one exception that takes focus, briefly, so the person at the PC can answer it.
- Visual audit (A4): actions log small before/after JPEG frames with a retention cap; `audit_export` renders the log as one HTML replay.

## Robustness additions

- Stuck-input failsafe (C1): held keys and buttons are tracked per session. Silence past `failsafe_silence_seconds` (default 10), or a client disconnect, releases them all and audit-logs the release. `release_all_inputs` does it on demand.
- Protected paths (C9): a generic walled garden built from the environment at runtime. Tier 0 (boot chain, recovery, live registry hives, System Volume Information and paging files on every volume, server files: exe, config, token store, audit log) is never writable. Tier 1 needs `confirm_protected = true` and is audit-logged; mass deletes escalate into Tier 1 rules, and quarantine mode moves Tier 1 deletes to a holding folder that `restore_quarantined` can undo.
- Control lock (C2): one session drives input at a time. Other sessions get `CONTROLLED_BY_OTHER` until the holder calls `release_control`, finishes its operation, or the lock idles out (`control_idle_s`, default 20). Read-only tools are never locked.
- Capture lifecycle (C10): normal captures stay in memory. File-backed and marked captures are cached with a TTL and size cap (`[captures]`), swept at startup, and removable via `discard_capture`.
- Set-of-marks (C3): `screenshot` with `marked: true` returns a PNG with numbered boxes over interactive elements. Act on a box with the `mark` argument (`mark: 3`) on `click` or `mouse_move`; the server resolves it through the stored UIA reference and reports staleness like any ref.
- Snapshot diffs (C5): `list_elements` with `diff: true` returns added, removed, and changed elements against the previous snapshot for that session, instead of the whole tree.
- Subscriptions (C4): `subscribe` pushes `winmuse/event` notifications (foreground changes, window open/close, clipboard writes) over the same connection, so clients need not poll.
- Batches (C6): `input_batch` runs up to 100 steps as one gated, locked sequence and stops at the first failure. `batch` generalizes this to any tool steps through the same dispatch path as direct calls (all-readonly batches run under observe).

## Addendum 2/3 disciplines (W4-W8)

- Result codes (Appendix A): every tool result ends with a
  `{"code": ...}` block (`ok`, `error`, `focus_expired`,
  `module_unavailable`, `controlled_by_other`).
- Focus lease: input focus and control expire after
  `control_idle_expiry_seconds` of silence (`focus_expired`);
  `operation_end` releases control immediately.
- Display identity: layout reports key on stable EDID-based
  display identity, and launches verify the opened window.
- Frame honesty: all-black (protected content) and minimized-window
  (stale) captures return flagged `degraded` with the reason named,
  never as ordinary pictures.
- Exec discipline: `exec` takes a per-call `timeout_s` (default
  60s); a timed-out command is killed and reports `timed_out`
  with the output captured so far. Oversized output goes through
  the standard marked trimming (raw retrievable), bounded only
  by an 8MB safety cap.
- Subscription backpressure: event queues are bounded (256 per
  session); overflow drops the oldest events and the next delivery
  leads with an `events_dropped` notice carrying the count.
- Data footprint and privacy tools: `health` reports a per-area
  `footprint`; `diagnostics_bundle` exports a secrets-free bundle;
  `delete_my_data` (confirm + arm gated) deletes local data while
  preserving the config. The operating popup has a Settings toggle
  (`[overlay] operating_popup`, default on).

## Scoped tokens, transfers, and vision

- Scoped tokens (C7): besides the legacy `auth_token` (still an implicit full token, capped by the server profile), Settings can issue per-client tokens capped at observe, guided, or full, with an optional guided allowlist per token. Only SHA-256 hashes are stored (`tokens.toml`); values show once at issue and apply without a restart. An observe-scoped token has its input calls refused while its reads keep working, and revocation takes effect immediately.
- MCP OAuth negotiation: unauthenticated `/mcp` calls answer `401` with a `WWW-Authenticate` header pointing at protected-resource metadata, and animachina acts as its own OAuth 2.1 authorization server (public clients, PKCE S256, browser consent page, one-hour access tokens with rotating refresh tokens, hashes only in `oauth.toml`). The consent page offers at most the profile scope the client requested, mapped onto the same observe/guided/full credential as scoped tokens. The issuer base URL is the `[server] public_url` setting when set, else the Tailscale DNS name over HTTPS. Static tokens keep working as a fallback, so headless clients need no change.
- Transfer integrity (C8): `read_file` and `write_file` chunks carry a per-chunk SHA-256, and completing chunks return the whole-file SHA-256 computed by the server. With a `transfer_id`, a transfer resumes from the last acknowledged chunk after an interruption; omit `offset` to resume. Chunk size and the resume window are `[transfer]` config. `write_file` also accepts `atomic: true` (chunks assemble in a temp file beside the target and rename over it only on the completing chunk, so the target is never observed partially written) and `backup: true` (previous target copied to `<path>.bak` before the completing overwrite).
- Unified cloud escalation (Addendum 2, off by default): exactly four model slots behind one master switch in `[escalation]` — a vision chat model, a text-only decision model, an image decision model, and an embedding model — each picked from the provider's live catalog with a capability record and a Test connection action in Settings. Nothing model-specific is hardcoded, and there is no System-1, document-OCR, or distillation slot: grounding stays local (UIA/OCR, measured), documents read locally first with the vision slot as escalation, and the image decision slot's box questions are the marked model-estimated fallback for structureless surfaces. Decision answers (D6) are advisory, probability-scored in results and the audit log, with fallthrough to ordinary verification below 0.6 confidence or on provider failure. Oversized results are trimmed deterministically (marked, raw retrievable via `fetch_raw_result`), optionally routed through the vision slot. Model calls are cached by exact match (`[escalation] cache_ttl_seconds`/`cache_max_entries`, bypassed per call with `no_cache: true` on `verify_state`/`recall`), budgeted (`max_calls_per_minute` default 60 → `BUDGET_EXCEEDED`; `max_calls_per_operation` default 50 for the automatic paths), and reported with telemetry (`model_slot`, `model`, `latency_ms`, `cached`) — `verify_slots` probes slots live, and automatic `find_text` escalation never fires while a password field is focused (`escalation_skipped: "sensitive"`). The API key lives in Windows Credential Manager and never in files or logs; with escalation off there are no network calls at all. A legacy `[vision]` section is ignored (clean break).

## Tray icon and Settings

The tray icon mirrors the state: gray = serving stopped, green =
idle, blue = operating, amber = waiting for local arm, red =
cancelled. Its menu offers Settings, Start/Stop serving, the audit
log, the config folder, and Quit. Double-clicking the icon — or
launching `animachina.exe` again while it is resident — opens Settings.
If Explorer's notification area is not ready yet when animachina
starts at logon, or Explorer restarts later, the icon re-adds
itself automatically; no restart of animachina is needed to get the
tray (and its Start/Stop control) back.

`animachina.exe settings` opens the Settings GUI directly (from a
repo checkout: `.\animachina\target\release\animachina.exe settings`). It edits the
profile, the allowlist (a checklist of *currently running apps* — no
typing executable names), the safety toggles, the audit log, the
optional bearer token (with a generator), cloud escalation, and the overlay (operating popup,
glow mode `input_only`/`always`/`off`, and the input hint banner toggle). The window is tabbed — General, Profiles & Access, Control & Presence, Overlay & Feedback, Cloud Models, Privacy & Audit, and Advanced — with one registered row per setting (label, one-line description, and a right-aligned control that shows its unit where numeric), a tooltip on every control explaining the consequence of changing it, and Ctrl+Tab / Ctrl+Shift+Tab to move between tabs. Granular values that previously lived only in the config file or code are first-class rows bound to the same keys: presence-gate and handoff timers, the operation idle auto-off, escalation budgets and cache bounds, protected-path mass-operation limits, capture retention, transfer chunk/resume, file roots, and the default input method and capture backend. The GUI and the resident process are
the same executable; they communicate through the config file
(hot-reloaded) and a `status.json` heartbeat in
`%LOCALAPPDATA%\AniMachina\`.

## The Jev gate (optional)

`judge/judge.py` sends a screenshot to TypeSafe AI's Jev — its
*System One* judgment model, not a generative LLM — with two
questions: *is the target visible?* (`noul`, a calibrated
probability) and *where is it?* (`box`, a region + confidence), and
prints a normalized JSON verdict `{present, box, center}`.

```
set TYPESAFE_API_KEY=<your key from console.typesafe.ai>
python client/client.py screenshot --judge "the pink New Chat button"
```

The key is read from the `TYPESAFE_API_KEY` environment variable or,
with `--key-stdin`, from one line of stdin. It is never written to
disk by this code.

The judge needs nothing beyond the Python standard library, with
one optional extra: if Pillow is installed it also reports the
box `center` in pixels; without Pillow, `center` is null.

Treat Jev as a **gate** ("worth looking here"), not as click
coordinates: measured box centers can be off by ~10 px. The judge is
a replaceable component — anything that emits the same JSON shape
can stand in for it.

> **Privacy:** judging sends the screenshot to `api.typesafe.ai`.
> Do not judge screenshots showing passwords or private content you
> have not agreed to send to a third party.

## ⚠ Security

- **Anything that can reach the endpoint can operate the PC** —
  mouse, keyboard, clipboard — within the active profile. That is
  the point of the tool, and why the default bind is the tailnet
  address plus loopback (`127.0.0.1`) at the same time, so local
  clients and `tailscale serve` work. Binding `0.0.0.0` is possible
  only when you type it yourself in Settings/config (a warning is
  logged and the bearer token still applies); never port-forward it.
- `full` profile + no token + a non-tailnet bind is effectively
  remote desktop control for the network. Don't.
- If no tailnet address exists at startup, the server falls back
  to `127.0.0.1`. With no `auth_token` set, any local process can
  then operate the PC without authentication — the server logs a
  warning when this happens. Set a token on shared PCs.
- Run it only on a tailnet you trust. Stop the `AniMachina` scheduled
  task (or Quit from the tray) to revoke access.
- The overlay is a notification, not a security boundary; the
  profile checks and the ESC cancel are the enforcement.
- Found a security problem? See [SECURITY.md](SECURITY.md) for
  how to report it privately.

## Troubleshooting

- **A local client cannot connect, but the tailnet address works.**
  animachina binds both by default; check that `serve_loopback` is not
  set to false in `[server]`, then Stop/Start the server from the
  tray so the bind is re-read. `curl.exe -i -X POST http://127.0.0.1:18081/mcp -H "Content-Type: application/json" --data "{}"`
  should return `401` (token required), not connection refused.
- **The client cannot connect.** On the PC, check the `addr` field
  of `%LOCALAPPDATA%\AniMachina\status.json`. If it says `127.0.0.1`,
  no tailnet address was found when animachina started and it fell
  back to loopback, which no other machine can reach. A serve
  start with an automatic bind waits up to 15 seconds for the
  Tailscale adapter before falling back, and if the adapter
  appears later the server rebinds to the dual binds on its own
  within seconds. So a start that stays loopback-only means
  Tailscale was down when animachina started — bring Tailscale up
  and it heals itself, or pin the address with `[server] host`
  in the config. Also make sure no other program
  is holding port 18081.
- **`401` on every request.** That is correct without a token.
  Either complete the OAuth browser approval (Path A in step 4),
  or send `Authorization: Bearer <token>` (the token from
  Settings, saved with Save, or `client.py --token ...`).
  `GET /health`
  needs no token and returns `{"status":"ok",...}`; the detailed
  health report is the `health` MCP tool on `/mcp`.
- **`403` over the `https://*.ts.net` Serve address, while
  `/health` and OAuth discovery return `200`.** The MCP transport
  host check refused the public hostname. The allowlist is built
  at serve start from the bind host, the detected tailnet address
  and DNS name, and the `[server] public_url` host, with a brief
  retry if Tailscale does not answer yet. Builds before the
  cold-logon self-heal probed Tailscale once, so a start that
  raced Tailscale coming up locked the public name out until the
  next restart; a server left loopback-only by that race now
  rebinds dual (rebuilding this allowlist) automatically once
  the tailnet address appears. Note the signature: no token
  returns `401`, a valid
  token returns `403`, because the host check runs after auth.
- **Every action returns `REFUSED`.** The active profile is
  `observe`, or (in `guided`) the target app is not on the
  allowlist. `operation_status` reports the live profile and
  allowlist.
- **The overlay/preview stayed on after a client disconnected.**
  Fixed: operations are owned by their session and auto-end on
  session close or after `control_idle_expiry_seconds` (default
  20) with no acting call. `operation_status` reports the owner
  and end reason. Restart animachina to pick up the fix.
- **Every action returns `CANCELLED`.** Someone pressed ESC at the
  PC. Start a new operation with `operation_begin` — with the PC
  user's approval.
- **The Settings window did not appear.** Run `animachina.exe settings`
  (from a repo checkout: `.\animachina\target\release\animachina.exe settings`),
  or launch `animachina.exe` again while it is resident.

## Limitations

- Cannot cross the Windows **lock screen** or **UAC** secure desktop.
- Elevated (administrator) windows do not accept input from the
  non-elevated server process (Windows UIPI).
- Primary monitor only.
- Your own mouse and keyboard compete with the agent while it drives.
- `type_text` pastes through the clipboard and **replaces its contents**.
- `focus_window` can occasionally fail with a Windows foreground-lock
  error; clicking a harmless visible area of the target window raises
  it just as well.

## Repository layout

```
animachina/   the Rust server (tray-resident, MCP over Streamable HTTP) + config example
client/    dependency-light Python client (stdlib only)
judge/     optional screenshot judge
server/    original Python implementation (reference only; see its README)
scripts/   logon-task install / uninstall / stop (PowerShell)
```

## License

MIT — see [LICENSE](LICENSE).
