# Changes vs upstream winmuse

This repository is a fork of [winmuse](https://github.com/Maguro-Tsukiji/winmuse)
(MIT; see `LICENSE` — the upstream copyright and permission notice are
kept), grown into a universal computer-use package for Windows per the
fork spec of 2026-12-09. Governing principle: nothing machine-shaped
(no hardcoded IPs, paths, monitor layouts, DPI values, or app-specific
workarounds) is baked in; such values are discovered at runtime or are
config options with sane defaults.

This file grows phase by phase; each entry lands with the git commit
that implements it.

## Supplement and addendum (post-core additions)

- Supplement v1: A1 wait primitives, A2 foreground truth, A3 operator
  override (tray state plus hotkey), A4 visual audit frames and HTML
  export, A5 user-activity gate, A6 on-screen activity indicator, and
  B1 act-by-reference with staleness, B2 delivery methods, B3
  paste_text, B4 live display enumeration, B5 read_window, B6 health,
  B7 rich clipboard.
- Addendum: C1 stuck-input failsafe, C2 control lock, C3
  set-of-marks captures, C4 event subscriptions, C5 snapshot diffs,
  C6 input_batch, C7 scoped client tokens, C8 transfer integrity and
  resume, C9 protected paths, C10 capture lifecycle, and B8 optional
  vision escalation (settings-controlled, API key in Credential
  Manager). The Step 0 session registry underpins C1/C2/C4/C5.
- Each item landed with unit tests and a live acceptance script.
  The core live checks (A1 by UIA and OCR, C3 window and desktop
  marks, A3 visibility) ship as `scripts/live-checks.py`; `--a3`
  adds a synthetic suspend-hotkey self-test. Tool count: 50.
- Follow-up fixes from live-check failures: C3 marks enumerate
  the windows intersecting a window or monitor capture (desktop
  walk kept as fallback for virtual_desktop) behind an
  8-second deadline that returns partial results
  (`marks_truncated`, `marks_scope`); a UIA roundtrip timeout
  respawns the wedged worker thread instead of queueing every
  later call behind it (cached refs then resolve as STALE_REF).
  A1 OCR matching gained the confusable-folding fallback and
  timeout `last_ocr_text` diagnostics. Health reports the
  operator `suspended` state.
- Addendum 2 integration (units U1-U7): A6 amendment (frame-only
  indicator; toast settings removed, legacy keys ignored) and B9
  `open_path` (documents/folders/URLs in every profile; program and
  script targets are exec-class, full profile only like `exec`).
  The original standalone B8 `[vision]` escalation is discarded and
  replaced by the unified `[escalation]` settings: exactly four
  cloud slots (vision chat, text decision, image decision,
  embedding) behind one master switch, each with a live
  per-category catalog picker, capability record/card, and test
  connection (D5/D7); a legacy `[vision]` section is ignored. There
  are no System-1, document-OCR, or distillation slots. Oversized
  tool results are trimmed deterministically (marked, raw
  retrievable via `fetch_raw_result`, optional vision routing) and
  change narration rides the vision slot (U3). D4 semantic `recall`
  indexes window titles, audit entries, and snapshot digests
  through the embedding slot (U4). D6 decisions land as the
  advisory `verify_state` tool plus image-decision `judgment-box`
  grounding fallback in `find_text`, both with fallthrough below
  0.6 confidence or on provider failure (U5). D1 browser module:
  attach-only CDP (`browser_*` tools) to an operator-launched
  Chromium debug endpoint; the server never launches a browser and
  unavailability is a soft result with silent GUI fallback (U6).
  The control lock now releases when an operation completes
  instead of idling out (backstop `control_idle_s` default 20s).
  Tool count: 65. Unit tests: 93.

## Kept from upstream

- MCP server on the official `rmcp` SDK (Streamable HTTP), tokio/axum stack.
- Tray application + Settings GUI (eframe); config at
  `%LOCALAPPDATA%\winmuse\config.toml`, hot-reloaded.
- Permission profiles `observe` / `guided` / `full` with the guided
  per-process allowlist; no silent default (starts in `observe`).
- Operation model (`operation_begin` / `operation_end` /
  `operation_status`), ESC cancels, idle operation times out.
- Audit log (JSONL): every tool call with profile + decision;
  text-bearing calls logged as character count + SHA-256 prefix.
- UIA module (`uia.rs`): element refs, `list_elements`,
  `get_element_text` (never password values), `invoke_element`,
  `set_element_value`.
- Overlay and action-preview window (retained, configurable).
- Logon scheduled-task install/uninstall scripts.

## Phase 1 — fork baseline

- Overlay and preview now default **OFF** (`Config::default` and
  `config.example.toml`); both remain configurable in Settings.
- `scripts/install-task.ps1` registers the logon task at **Highest**
  run level (pre-elevated, interactive session), falling back to
  Limited with a warning when the script itself is not elevated.

## Replaced

- (Phase 2) Capture engine: GDI `BitBlt` of the primary monitor
  (`SM_CXSCREEN`) is replaced by DXGI Desktop Duplication, one
  duplication per output enumerated at runtime (`monitors.rs`:
  geometry in virtual-desktop pixels plus effective DPI per
  output). `screenshot` targets a monitor index, a window
  (`PrintWindow`, as before), or the full virtual desktop
  (stitched); `screen_info` reports all monitors. Coordinates are
  real virtual-desktop pixels: the downscaled return is
  parameterised (`scale_down`, default on) and mapping is explicit
  per target (`origin + coord/scale`, reported on every capture;
  `real_coordinates=true` passes real pixels through). Mouse
  absolute mapping uses the whole virtual desktop
  (`MOUSEEVENTF_VIRTUALDESK`). DXGI failures (including all-black
  first frames and `E_INVALIDARG` from outputs on a non-default
  adapter) fall back to a per-monitor GDI region capture.
  Verified live on a 4-output layout (including a portrait
  288-DPI output): per-monitor and virtual-desktop screenshots,
  geometry match, window target via `PrintWindow`.

## Added

- (Phase 3) Tool groups, all through the same profile/permission
  checks and audit logging (text-bearing arguments redacted):
  - Exec: `exec` (cmd or PowerShell, timeout, stdout/stderr/exit
    code), persistent named sessions `shell_open` / `shell_send` /
    `shell_list` / `shell_close` in the interactive session.
  - Files: `read_file` / `write_file` (base64, chunked by
    offset+length) and `list_dir`, jailed to the user profile plus
    `[files] roots` from config; refusals are hard errors.
  - Clipboard: `clipboard_get` / `clipboard_set` (text);
    `type_text` now restores the prior clipboard contents.
  - OCR: `find_text` (Windows.Media.Ocr) over a screenshot target
    or a real-pixel region, returning real-pixel coordinates.
  - Windows: `window_list` (alias of `list_windows`, kept) and
    `window_op` (minimize/maximize/restore/close/move/resize/focus
    by HWND or title substring).
  - Virtual desktops: `desktop_list` / `desktop_switch` /
    `desktop_move_window` via the undocumented internal
    `IVirtualDesktopManagerInternal` (per-build IID table,
    ImmersiveShell `QueryService` activation), falling back to
    the public `IVirtualDesktopManager` subset. The public API
    cannot enumerate empty desktops, switch by index, or move
    windows owned by other processes (verified live:
    `MoveWindowToDesktop` returns `ACCESS_DENIED`), so listing,
    switching (right at the end creates a desktop) and moving
    (via `MoveViewToDesktop` on the window's `IApplicationView`)
    go through the internal manager; `desktop_list` reports
    which path answered in its `source` field. Injected
    Ctrl+Win+arrow chords do not switch desktops on current
    builds and are only a last-resort fallback.
  - Presence: `presence` (idle seconds, session-lock state by
    desktop name, foreground window/process).
- (Phase 4) Presence gate: `gui_gate = auto|on|off` (default
  `auto`) with `gui_gate_idle_seconds` (default 600), hot-reloaded
  like the rest of the config. In `auto` the gate refuses GUI
  action tools (`mouse_move`, `click`, `drag`, `scroll`,
  `key_press`, `type_text`, `focus_window`, `invoke_element`,
  `set_element_value`, `clipboard_set`, `window_op`,
  `desktop_switch`, `desktop_move_window`) while the session is
  locked or the user was active within the idle threshold;
  `on` always refuses them; `off` never does. Refusals return a
  distinct `GATED:` error (audit decision `gated`), parallel to
  `REFUSED:`/`CANCELLED:`, so the agent falls back to non-GUI
  tools (exec, shells, files). Read tools are never gated, and
  profile refusals still take precedence in `observe`.
- (Phase 5) Security hardening (spec section 6):
  - The bearer token is now mandatory: without `auth_token` the
    server refuses to serve at all (and per-request auth returns
    503), except in the explicit loopback-only opt-in
    (`[server] loopback_only = true`, Settings checkbox), which
    binds 127.0.0.1 only and makes the token optional. The GUI
    generates 32-byte random hex tokens.
  - Bind hosts are validated: only loopback and the Tailscale
    CGNAT range 100.64.0.0/10 are ever bound (0.0.0.0 and LAN
    addresses from env/config are refused with a warning and
    fall back). With no tailnet address the server binds
    loopback and logs a visible warning (also in status.json
    and the Settings status line, along with the no-token
    refusal reason).
  - `scripts/setup-firewall.ps1` adds an inbound firewall rule
    for the listen port scoped to 100.64.0.0/10.
  - `scripts/setup-openssh.ps1` (separate and optional; the app
    does not depend on it) installs Microsoft's Win32-OpenSSH
    server from the official GitHub release, key-only auth, and
    a tailnet-scoped firewall rule for port 22.

## Addendum 2/3 implementation stages W4-W9 (post-core)

- W4: four-slot model picker with per-slot free-only filtering,
  capability records, uptime/latency/cost/token display, and
  per-slot use-case batteries with pass/fail results.
- W5: Appendix A result codes, expiring focus lease
  (`focus_expired`), `session_review`.
- W6: EDID-based display identity, identity-keyed layout
  signatures, post-launch window verification.
- W7: operating popup, `diagnostics_bundle`, `delete_my_data`,
  health data `footprint`.
- W8: response-size discipline (pixel ceiling beside the width
  cap), frame honesty (`degraded` flags), exec output through
  marked trimming, bounded subscription queues with
  dropped-event notices, clipboard sequence-number restore guard.
- W9: `scripts/live-checks.py` extended with W5-W8 check groups
  (result codes, session review, footprint, diagnostics bundle,
  delete guard, operating popup, downscale reporting, stale-frame
  flag, exec timeout partial output and oversized completeness);
  CI now runs `cargo test` and syntax-checks the harness;
  README tool table updated (68 tools; 69 after section 4.9 below).
- Section 4.9: per-instance browser policy (gui_only / attach /
  cdp_preferred, keyed by browser + profile directory, set in
  Settings only), browser_authorize task/session grants bound by
  policy and audit-logged, module_unavailable preference detail
  for CDP-shaped tasks, immediate mid-task channel switching.

## W10 gate fixes

- Fallback rows persist verbatim through save and load (no
  empty-row compaction), so per-fallback credential indices
  never shift after a save.
- Live decision calls (both decision slots and box questions)
  now record token usage like vision and embedding calls.
- Dead client sessions are evicted (on send failure and by the
  600s age prune), clearing their subscriptions, event queues,
  marks, and browser grants.
- `screen_info` monitors now carry the EDID `identity` field
  (layout reports already did); the harness gained a w6-edid
  check.
