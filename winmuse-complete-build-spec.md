# winmuse — Complete Build Specification

**Status:** The complete build specification, self-contained: the full
tool surface, permission model, model slots, and one acceptance suite,
in build order. Build from this document. The tool surface is
89 tools: §15 records the Prompts 1–12 improvement program that
grew the original 70-tool surface, under the same backward-
compatibility rules the program was written under.

**Audience:** whoever builds winmuse. Host configuration for the operator
is a separate document (`winmuse-host-setup.md`) and is not part of this
spec — build nothing for it.

---

## 1. Mission

winmuse is a computer-use server for Windows: a single tray-resident
process that gives an AI agent client the ability to **see** a Windows
desktop, **act** on it, and **verify** what its actions did — through a
native MCP tool surface — while keeping the human operator informed, in
control, and never fought for the machine.

It is a universal product: it must work identically for any operator, on
any Windows machine that can run it, installed fresh by a stranger.

## 2. Principles

1. **Universal and comprehensive.** No machine-specific facts are baked
   in: no hardcoded IPs, drive paths, monitor layouts, tailnet names, or
   app-specific workarounds. Anything machine-derived becomes a generic
   mechanism or a configuration option.
2. **No agent policy in the tool.** File placement rules, install
   ledgers, operating procedures, and a particular operator's workflows
   live in agent instructions, never in winmuse.
3. **The operator is a principal, not an obstacle.** The person at the
   machine can always see what the agent is doing, pause it instantly,
   and take the machine back. The agent never fights the operator for
   input.
4. **Honest results.** Tool results state what actually happened —
   including degradation, mismatches, and refusals — rather than reporting
   plain success. A degraded capability is reported as degraded.
5. **Local first.** Everything runs on the machine itself. No capability
   requires a cloud service; the single optional exception is off by
   default and operator-configured (§9.5).
6. **Every feature ships with an acceptance check** (§12). A feature is
   not done until its check passes live.
7. **Nothing accumulates.** Anything the server generates in the course
   of operation is deleted promptly when it is no longer needed.
   Retention is always the deliberate, bounded, visible exception —
   never the default (§9.6).

## 3. Architecture

- **One process:** a single Rust executable, resident in the system tray.
  It shows in the tray/taskbar and opens its window only when the operator
  opens it. The tray icon is self-healing at cold logon: if the shell's
  notification area does not accept it yet, or Explorer restarts
  and drops it, winmuse retries and re-adds it automatically.
- **MCP server** over a local endpoint (the tailnet address and
  loopback are bound at the same time by default (auto primary:
  the tailnet address, loopback added second), so local clients and
  `tailscale serve` work alongside direct tailnet access.
  `[server] serve_loopback = false` drops the second bind;
  `[server] loopback_only = true` binds loopback only and makes the
  token optional there. The Settings Bind host / Port fields write
  `[server] host` / `[server] port`; LAN/0.0.0.0 binding is an
  explicit operator choice in Settings/config, never an
  auto-detected one, is logged with a warning, and the token still
  applies. The status heartbeat lists every bound address. Bind
  changes apply on a server Stop/Start or restart, not by hot
  reload; when the bind is automatic (no explicit host set and
  loopback-only off), each serve start waits up to 15 seconds for
  the Tailscale adapter to appear before falling back to loopback
  with the `no Tailscale address found` warning; if the adapter
  appears after that fallback, the supervisor rebinds to the
  dual binds automatically within seconds, instead of staying
  loopback-only until a manual restart), authenticated by bearer
  token (§6.3). The server is **client-agnostic**: any MCP client — any
  model, any harness that can invoke MCP tools — can drive it, and
  nothing in the tool surface, protocol behavior, or results assumes a
  particular client, model, or vendor.
- **Runs in the interactive session**, elevated where the operator has so
  configured it (see the host-setup document — operator's business, not
  the tool's). The server must function, degraded honestly, when not
  elevated (e.g. it cannot act on windows of a higher integrity level, and
  says so).
- **Capture:** Windows Graphics Capture as the primary backend, with a GDI
  fallback; the active backend is always reportable (§9.3).
- **Configuration:** a config file plus a settings page in the tray app.
  Secrets (API keys, token hashes) are stored in Windows Credential
  Manager or hashed — never in plaintext config, never in logs.
- **Audit log** (§10) records agent actions; the operator's own input is
  never recorded.
- **Updates are operator-initiated.** The server never updates itself
  silently, and it cannot modify itself through its own file tools (the
  §6.4 wall forbids it); a new version is installed by the operator, or
  by an agent acting for the operator through the exec channel.
- **Uninstall leaves operator data alone.** The audit log, recall index,
  configuration, and captures cache live in the server's data folder,
  are the operator's property, and are not deleted by uninstalling;
  settings offers an export (§10) and an explicit delete-my-data action
  for an operator who wants them gone.

## 4. Core tool surface

The core capabilities. **Coordinate model:** one virtual-desktop
coordinate space in physical pixels, origin at the primary display's
top-left — displays left of or above the primary legitimately have
negative coordinates. The server is per-monitor DPI-aware, and every
layout report gives each display's origin, physical size, and scale
factor, so client math and server math cannot drift apart. Every result
that involves displays uses a freshly enumerated layout (§9.1).

### 4.1 Capture

- Screenshot of the full desktop, a single display, a window, or a
  region. Captures are downscaled by default to at most **1280 px
  wide** (when downscaling is on), and a **hard ceiling on total
  pixels** applies inside the same downscale path — a width-only cap
  leaves tall windows and multi-display stitches nearly untouched, and
  the ceiling closes that. The **applied scale factor is always
  reported**, so coordinates can be mapped back. An explicit
  full-resolution request bypasses both caps.
- Every capture result includes: the display layout used, and the actual
  foreground window (process + title) at capture time (§5.2).
- If a capture (or any other single result) still exceeds the
  transport's practical size limit, the server downscales it further
  and reports the factor applied — the result is never silently
  truncated, and the client can re-request a region at full resolution.
- **Frame honesty:** a capture that is all-black (protected content)
  or stale (a minimized window's last frame) is **returned as a
  picture flagged `degraded`, with the reason named** — never as an
  ordinary picture of a desktop that is not there. Returning the frame
  keeps dimensions and coordinate mapping valid, so capture-then-act
  flows do not break. A hard error is returned only when there is no
  picture to flag — the window is gone or degenerate. Minimized state
  is detected at capture time; all-black detection samples the frame
  (any channel above a near-black threshold counts as light).
- **Capture-scoped coordinates (Prompt 2).** Every screenshot result
  also carries a typed capture block with a pinnable `capture_id`
  (target, origin, real and scaled sizes, scale), registered for
  every capture — file-backed captures reuse the same id — and
  valid for the captures TTL (`[captures] ttl_seconds`, default
  900 s). Pointer tools (`mouse_move`, `click`, `drag`, `scroll`)
  accept `capture_id`: coordinates are then interpreted in that
  capture's frame, so a later capture cannot move the reference
  frame. An unknown, expired, or mismatched `capture_id` is a
  `STALE_CAPTURE` error, never a silent conversion through the most
  recent screenshot.
- **Region screenshots at native resolution (Prompt 4).** An
  optional `region` {x, y, width, height} in real virtual-desktop
  pixels takes precedence over monitor/hwnd targeting, may span
  monitors, is clipped to the virtual desktop (the actual rect is
  reported), and is a typed error when fully outside. The region
  is captured at full resolution unless `scale_down` applies.

### 4.2 Input — mouse and keyboard

- Mouse: move, click (left/right/middle, single/double), drag with path
  points, scroll (vertical/horizontal) at a point.
- Keyboard: key presses and chords, and text entry in two distinct forms —
  `type_text` (keystroke by keystroke) and `paste_text` (clipboard-
  mediated, one operation, prior clipboard contents restored afterward;
  §8.3). Text entry is **layout-independent**: characters a keyboard
  layout would alter, drop, or compose (non-US layouts, dead keys, IME
  composition, any non-ASCII text) are delivered by Unicode injection,
  so the string produced is the string requested, on any layout.
- Input delivery method is selectable per action (§8.2).

### 4.3 UI Automation

- `uia_snapshot`: the accessibility tree of a window or the desktop —
  elements with names, roles, states, bounds, and stable references
  (§8.1). Supports diff mode (§8.5).
- `uia_act`: invoke patterns on an element (invoke, toggle, set value,
  expand, select) by reference.
- `find_element` (Prompt 1): server-side search of a window's tree
  returning only matching elements, so deep trees never need a
  capped full dump filtered client-side. Criteria combine with AND
  and at least one is required (else `invalid_request`): `name`,
  role, `automation_id`, value-contains; targeted by `hwnd` or
  `title` substring like the other tree tools, with `max_results`.
  Matches are flat and carry live refs in the same system as
  §8.1. Read-only; allowed under `observe`.
- **Longer-lived refs (Prompt 3).** Element refs live 15 minutes.
  After expiry a ref is re-resolved — by AutomationId, then tree
  path, then name+type+rect (unique matches only) — when
  `refs_allow_re_resolve` is on (default) and the per-call
  `allow_re_resolve` is not false. An ambiguous re-resolution is a
  `STALE_REF`, never a guess; strict refs (no re-resolve) behave
  exactly as before.

### 4.4 Commands and processes

- One-shot command execution (PowerShell/cmd) in the interactive session,
  returning output and exit code. Commands run under a default timeout
  (configurable; the client may set a longer or shorter one per call); a
  timed-out command is terminated and reported as timed out, with the
  output captured so far. Oversized stdout and stderr flow through the
  **standard result trimming** (§9.5) — marked as trimmed, with the full
  raw output retrievable by result id. The exec channel keeps no silent
  internal tail-cap of its own; its capture buffer has a cap only as a
  high safety bound against runaway memory, set far above the trim
  threshold, so ordinary oversized output is always marked and
  retrievable.
- Persistent named shell sessions (create, send, read, kill).
- Process tools: list, launch an application (visible or hidden), wait
  for start/exit, terminate.
- **Jobs (Prompt 5).** `job_start` runs a shell command in the
  background and returns immediately with a `job_id`; `job_poll`
  reports state, `job_output` returns output by cursor offset,
  `job_list` lists jobs, `job_kill` terminates the whole tree.
  `job_start` is exec-class: full profile only, refused under
  `observe` and `guided` exactly like `exec`. Poll/output/list are
  read-only and work under `observe`. Jobs sit beside `exec` and
  `shell_*`; they do not replace either.
- **Structured PC-health tools (Prompt 8).** Native read-only
  tools, all allowed under `observe`, implemented with Win32,
  registry, WMI, and COM APIs only — never shell scraping:
  `process_list` (pid, name, session, CPU seconds, memory,
  start time; name filter, sort, limit; fields the caller cannot
  open are null, never fabricated zeroes), `disk_info` (every logical drive, each with its own
  fields and an explicit per-drive `error` when that drive
  cannot be read, so partial enumeration is distinguishable
  from complete; physical disks via storage WMI with fallback
  to `Win32_DiskDrive` in `root\cimv2`, `physical_disks_source`
  naming the source that supplied the data, and a per-source
  `physical_disks_error` only when every source fails), `service_list` (SCM
  state and start type), `startup_list` (Run/RunOnce keys plus
  Startup folders), `event_log_query` (System/Application/Security
  via WMI with typed `invalid_request` validation), `windows_update_status`
  (pending-reboot registry indicators plus WUA COM pending/history,
  explicit unavailable object when the API is absent), and
  `installed_programs` (Uninstall registry keys, deduplicated,
  sorted).

### 4.5 Windows and desktops

- Window management: list, focus, minimize, maximize, restore, close,
  move, resize.
- Virtual desktops: list, switch, move a window to a desktop.
- `open_path`: open a file, folder, or http/https URL with the OS
  default handler, reporting what was launched. Opening an executable,
  script, or installer is an exec-class action, gated exactly as the
  exec channel is under the active profile; opening a document, folder,
  or URL is an ordinary action.
- `read_window`: a window's UIA tree and text even when the window is
  occluded (§9.2).

### 4.6 Files

- Read/write file transfer between client and machine, byte-exact,
  including multi-MB files — with content-hash verification and resumable
  chunked transfer for large files (§11).
- **File maintenance (Prompt 9).** `find_files` searches the jail
  by glob or case-insensitive substring, optionally recursive and
  including directories, capped by `max_results`; symlinked
  directories are not followed, results are sorted. `file_stat`
  reports size, times, and SHA-256. `dir_size` totals a tree
  recursively with entry counts and a `truncated` flag when the
  visited cap cuts the walk short. All three are read-only and
  jail-bounded like the other file tools.
- **Atomic writes (Prompt 10, §11).** `write_file` accepts
  `atomic: true` (assemble beside the target, rename on the
  completing chunk) and `backup: true` (copy the previous target
  to `<path>.bak` before the completing overwrite).

### 4.7 Clipboard

- Get/set in three formats: text, image (PNG), and file list; a get
  reports which format was present (§9.4).

### 4.8 OCR and find-text

- Local OCR only (Windows built-in engine): extract text from a capture
  or region, with measured word bounds.
- `find_text`: locate text on screen and return its measured coordinates.
- Optional cloud escalation exists only as a settings feature (§9.5),
  invoked through the quality gate defined there.

### 4.9 Browser module (Chromium, via CDP)

An optional module for browser work, where GUI driving is weakest. It
attaches to a Chromium-family browser (Chrome, Edge, Brave) over the
Chrome DevTools Protocol and provides:

- **Tab tools:** list, switch, open, close tabs.
- **Navigation:** go to a URL, back, forward, reload — by command, not
  by typing into the address bar.
- **Page snapshots:** the page's accessibility/DOM tree with element
  references; click and type act on those references (the §8.1 model
  applied to the page), with the same stale-reference behavior.
- **Page text extraction:** the readable text content of the current
  page.
- **Browser-aware waits:** wait for page load and for network quiet
  (§5.1 semantics).

Rules: CDP access is control of the browser including its logged-in
sessions, so the module is gated by the permission profiles like the
exec channel (§6.1) and is off under observe. Browsers without CDP, and
anything the module cannot reach, fall back to the general GUI tools —
the module is an accelerator, never the only path. Attaching requires a
Chromium instance that already exposes a debug port, or one the operator
has explicitly launched for agent use with debugging enabled; a normally
launched browser exposes no debug port and is unreachable. The server
never launches, relaunches, or reconfigures the operator's browser to
obtain one — when no debug-enabled instance is available, the module
reports itself unavailable and browser work falls back to the GUI tools.
The operator enables the module in settings.

**Per-instance policy.** Browser instances are **auto-discovered**:
the server identifies a running instance from its debug endpoint and
the listening process's `--user-data-dir`, and Settings lists
discovered instances with a per-instance policy dropdown. Policies
persist keyed by browser + profile directory (an identity that
survives restarts). An instance with a saved policy remains listed —
marked not running — when the browser is closed, so its policy can be
reviewed and changed without launching it. Each instance has a mode:

- **GUI only** — the server never attaches to this instance, even if it
  exposes a debug port.
- **Attach when available** — if this instance is running with a debug
  port, the server may use CDP on it (subject to the grant rules
  below); otherwise GUI.
- **CDP preferred** — browser work aimed at this instance uses CDP
  first, GUI as fallback; no grant is needed.

An instance with **no policy entry defaults to "attach when
available"** — the default is the grantable state, and policy entries
narrow from there.

**Preference signal and authorization.** The server judges whether a
browser task is CDP-shaped — multi-step flows, form entry, text or
table extraction, waits on page state — versus GUI-shaped. When a task
is CDP-shaped but no attachable instance is available, the result is
the Appendix A `module_unavailable` code carrying a detail that the
browser module would be preferred for this task (no new code; the
taxonomy stays closed). Grants work as follows:

- A client activates a grant through a **`browser_authorize` tool**,
  scoped to **this task** or **this session**. The operator's consent
  for the grant comes through the driving client's conversation with
  the operator — the server never prompts on its own.
- A grant can be activated only against an instance whose policy is
  **"attach when available."** A "CDP preferred" instance needs no
  grant. A **"GUI only" instance can never be granted at runtime**, by
  any client, at any scope.
- **Permanent policy is operator-only:** "always for this profile" is
  set by the operator in the Settings UI, never through the tool
  surface — no client call can write the per-instance policy, so a
  grant can never silently become a setting.

Authorization permits the server to *attach*; the debug-enabled
instance itself remains operator-launched (an operator-clicked
"launch the agent browser" action in the operator's own UI is the
operator launching it, not the server). The same signal can fire
mid-task when GUI browser work degrades (repeated stale references,
OCR failures, a flow longer than it first appeared); on an approved
grant the task switches channels immediately, carrying over at
minimum the current page address. Every grant and every channel
switch is audit-logged.

## 5. Awareness and verification

### 5.1 Wait primitives

Server-side waiting tools, each with a timeout and client cancellation; a
timeout returns a fresh capture of the final state:

- `wait_for_window` — a window appears or closes.
- `wait_for_text` — text (OCR or UIA) appears or disappears.
- `wait_for_change` — a region's pixels change, or settle (unchanged for
  N seconds).
- `wait_for_process` — a process starts or exits.

### 5.2 Foreground truth and input confirmation

- Every capture/snapshot result names the true foreground window.
- Every input result reports whether the intended target held the true
  foreground when input was delivered, and flags a mismatch (naming the
  actual foreground owner) instead of reporting plain success.

### 5.3 Event subscriptions

Clients may subscribe to: window opened/closed, foreground changed,
display layout changed, process started/exited, region changed (with a
threshold). Events are pushed as they occur, carrying the facts a poll
would have returned. Subscriptions are per-client, listed in the health
report, and dropped on disconnect. Each subscription has a bounded
event queue: if events outpace a slow consumer, the oldest queued
events are dropped and the client receives a dropped-events notice
with the count — events are never allowed to accumulate without
bound, and a lagging client is told it lagged. **Sessions age out:**
a client session idle beyond a bounded lifetime (default 600 seconds)
is pruned, and its event queues and subscription state are dropped
with it; dropping a subscription likewise evicts its session. Dead
sessions never accumulate.

Pollable catch-up (Prompt 6): `events_since` returns retained
watcher/narration events with `seq` greater than a required
`cursor` (starting at 0), oldest first, up to `limit` (default
100, max 1000), plus `latest_cursor` and a `truncated` flag when
events between the cursor and the oldest retained were dropped.
Retention is the newest 1000 events, in memory; the log resets on
server restart. It is the polling counterpart of the push queue
above and does not change subscription behavior.

### 5.4 Session review — the feedback loop

The audit log (§10) is written for the operator; this tool is its
client-facing counterpart, so the model or harness driving the server
can learn from its own operation. A client may pull **its own
session's** entries in machine-readable form, in two shapes:

- **Failure digest:** counts by result code (Appendix A), plus the
  most recent failures, refusals, and degraded results with their
  context — tool, target, code, and the legitimate next step Appendix
  A defines for that code.
- **Filtered query:** the session's entries filtered by code, tool, or
  time window, for inspecting a pattern the digest surfaces. As built,
  the query takes `tool`, `outcome` (`failure` or `success`), `contains`
  (case-insensitive text), and `limit` arguments; audit entries are
  recorded with the caller identity and a hashed session reference,
  and scoping matches on that reference.

Guardrails: review is **scoped by token** — a client sees its own
session's entries only, never another client's and never the
operator's full log, which stays operator-side. Entries carry no
frames by default; images follow the normal capture rules and
lifecycle (§9.6). And review content is **evidence, not
instructions**: entries contain text the world supplied (window
titles, target names), which the client reasons about as data — it is
never a source of commands, exactly as with recall results (§9.7).

## 6. Permission model

### 6.1 Profiles

Three permission profiles, inherited from the original winmuse design:

- **Observe** — read-only: captures, snapshots, health, waits. No input,
  no commands, no writes.
- **Guided** — the agent may act, but only in applications on the guided
  allowlist ("Allows apps (guided)"), with the safer action set.
- **Full** — unrestricted within the server's capabilities.

### 6.2 Per-app profiles

Recurring per-application behavior is data, not code: a per-app profile
may set the guided-allowlist membership and the preferred input delivery
method (§8.2). No application is hardcoded anywhere in the server.

### 6.3 Scoped client tokens

- Each connection token carries a maximum profile (§6.1). An
  observe-scoped token's input calls are refused by the server as a
  permissions failure, regardless of what the client attempts.
- Tokens are issued, listed, and revoked in the tray settings; values are
  shown once at issue and stored hashed. The legacy token field in
  Settings carries a Copy button, so a token reaches a client by
  clipboard from the operator's own machine and is never printed
  into a chat transcript or a log by the server or its tooling.
- MCP clients can also negotiate a token instead of being
  pre-loaded with one: the server is its own OAuth 2.1
  authorization server. Unauthenticated `/mcp` requests answer
  `401` with a `WWW-Authenticate` header naming protected-resource
  metadata (RFC 9728); the metadata documents are served at
  `/.well-known/oauth-protected-resource[/mcp]` and
  `/.well-known/oauth-authorization-server`. Clients register
  dynamically (public clients, no secret), the operator approves
  the client and one profile scope (observe/guided/full) on a
  browser consent page, and the code exchange is PKCE S256 only.
  The endpoints are `/oauth/register`, `/oauth/authorize`,
  `/oauth/token`, and `/oauth/revoke` (`200` always, per RFC 7009).
  Redirect URIs must be HTTPS, or HTTP on a loopback host, with no
  fragment. Authorization errors are redirected to the client
  only after the client and redirect URI have been validated;
  before that they are plain `400` responses. A code is
  single-use and lives 120 seconds; any exchange attempt consumes
  it, including a failed PKCE check. The consent page offers at
  most the scope the client requested, so the operator can
  approve a lower profile than asked for, never a higher one.
  The token endpoint accepts an RFC 8707 `resource` value only
  when it matches the canonical MCP resource. Access tokens live
  one hour with a rotating 30-day refresh token; only hashes are
  stored (`oauth.toml`). The canonical issuer/resource base URL
  is `[server] public_url` when set (the Settings Public URL
  field writes it), else the Tailscale DNS name over HTTPS, else
  the primary bind. The `401` challenge also carries
  `error="invalid_token"` when a presented token is rejected.
  Static legacy and scoped tokens remain accepted as a fallback,
  and carry the same profile caps as granted scopes.
- The legacy `Authorization` scheme match is case-insensitive, and
  a bare token with no scheme is also accepted. An
  unauthenticated `GET /health` liveness route reports only serving
  state and version; the detailed `health` tool stays on `/mcp`
  behind the token. The MCP host allowlist is built at router
  build time from the bind host, the loopback names, the detected
  tailnet IPv4 address, the tailnet DNS name, and the
  `[server] public_url` host (each bare and with the bind port),
  so direct tailnet access and `tailscale serve` HTTPS proxying
  to loopback are accepted, not refused as a foreign Host. The
  DNS name is probed with a brief retry, and a serve start that
  fell back to loopback because the tailnet address was missing
  (automatic bind only) rebinds dual automatically when the
  address appears, rebuilding the router and this allowlist. A
  one-shot probe that races Tailscale startup in older builds
  locked the server's own public name out of the list until the
  next restart, which surfaced as `403` on `/mcp` only (valid
  token; `/health` and discovery unaffected, since they are not
  behind the transport host check).

### 6.4 Protected paths (the walled garden)

The file tools must not be able to destroy the machine, the operator's
recovery options, or the server itself. All locations are resolved from
the environment (`%SystemRoot%`, `%ProgramFiles%`, `%ProgramData%`, the
system volume, per-volume enumeration) — nothing is hardcoded to a drive
letter or machine.

- **Tier 0 — never writable, no override exists, any profile:** the boot
  chain (EFI System Partition contents incl. the BCD store, `bootmgr`);
  the recovery environment (`\Recovery`, WinRE); live registry hives
  (`System32\config\*`, every profile's `NTUSER.DAT`/`UsrClass.dat`);
  `System Volume Information` on every volume (restore points, shadow
  copies); `pagefile.sys`/`hiberfil.sys`/`swapfile.sys` on every volume;
  and the server's own executable, configuration, token store, and audit
  log.
- **Tier 1 — denied by default; explicit per-call override (guided/full
  only) passes and is audit-logged; the operator may set Tier 1 to
  hard-deny:** the rest of `%SystemRoot%` (System32/SysWOW64 generally,
  WinSxS, `Windows\Installer`, the driver store); `%ProgramFiles%` and
  `%ProgramFiles(x86)%`; per-machine `%ProgramData%` subtrees; the
  `\Users\Default` template; other users' profiles; the current profile's
  credential stores (DPAPI `Protect` keys, Vault, Credentials).
- **Tier 2 — operator additions** in settings, at either tier. Nothing
  operator-specific ships as a default.

Mechanics: the check covers write/delete/move/rename and transfer
destinations; **reads are never blocked**. Paths are canonicalized first
(junctions, symlinks, 8.3 names, `\\?\` prefixes, UNC resolved), so the
wall cannot be bypassed by a link into a protected folder. Refusals return
a distinct `protected_path` result naming the tier. An optional quarantine
mode turns Tier 1 deletes into moves to a holding folder with restore. A
mass-destruction guardrail — a single call deleting/overwriting more than
a configurable file count or total size, or targeting a drive root or
profile root — is treated as Tier 1 anywhere. Honest scope: the wall
governs the file tools; the exec/shell channel cannot be policed by path
rules, so the wall layers under §6.1–6.3 and the server account's
privileges rather than replacing them.

## 7. Coexistence with the operator

### 7.1 User-activity gate

Before a GUI input sequence begins, the server checks recent local user
activity (keyboard/mouse recency):

- `auto` (default): activity within the idle threshold (configurable,
  default 60 s) refuses the input with a distinct `user_active` result.
  Control is taken only on an explicit `confirm_takeover` retry, or when
  activity stops.
- `always_confirm`: any detected activity requires the confirmation step.
- `off`: no gate (operator's choice for unattended machines).

Read-only tools are never gated. Gate decisions and confirmed takeovers
are audit-logged.
Lock detection is separate from recency: the foreground
process is the primary signal (LockApp.exe or LogonUI.exe is
foreground only on the lock/logon screen), cross-checked
against the Winlogon input desktop. OpenInputDesktop returns
the Default desktop for server threads even while locked
(live probe 2026-12-14), so it can corroborate but never
veto. Either positive signal counts as locked, disagreements
log a throttled warning, and a locked session refuses GUI
actions under auto regardless of idle time.
An explicit `operation_begin` adds a second, prompt-based layer
on the same activity signal: an active operator is asked on
screen to hand over control before the operation arms (§7.2),
rather than being refused silently.

### 7.2 On-screen agent-activity indicator

While the agent delivers input, a visible highlight (border/glow frame)
shows on the display(s) being driven, naming the controlling
client/session where the surface allows (tooltip or tray text). It
renders from the live display layout, never takes focus, never receives
input, and clears shortly after the sequence ends. Configurable: on/off,
color, linger time. Its rendering is a thin, even frame inset slightly from the screen edges in the calm blue accent (amber while awaiting arm, red for the ESC-cancel flash) with a short soft falloff, replacing the earlier wide glow falloff; the policy above is unchanged.

**Glow means input control (Prompt 12).** The frame is shown only
while winmuse is accessing the operator's mouse or keyboard. The
physical-input tools are `mouse_move`, `click`, `drag`, `scroll`,
`key_press`, `type_text`, `paste_text`, and `input_batch` — by
tool, not method: `sendinput` uses the physical input queue,
`message` posts synthetic input messages to a window, and `uia`
delivers through UIA patterns; all three are input delivery
(§8.2). Everything else — screenshots, reads, files, `exec`,
shells, jobs, UIA reads and non-input UIA actions
(`invoke_element`, `set_element_value`), window management, all
`browser_*` tools (CDP injection is not the operator's physical
devices), clipboard, waits, and `operation_begin`/`operation_end`
by themselves — never raises the glow. `[overlay] mode` selects
the policy: `input_only` (default, the behavior above), `always`
(the legacy any-operation glow), or `off` (never). Precedence:
`[overlay] enabled = false` wins over every mode; `mode` then
gates the glow. The action preview (§4, separate feature) is
unaffected: non-input actions may still be previewed and audited
without raising glow or banner. The preview window carries
clickable **Bring to front** (raises the last targeted window)
and **Close** buttons, never takes focus, and auto-dismisses
after `[preview] timeout_seconds` (default 30; `0` disables)
so it cannot stick on screen. It sits at the top-right of the primary screen as a rounded dark-glass card with a **Preview** header, the action caption, and a subtle progress shimmer under the thumbnail while an action is in flight; its window capture is
time-bounded so a hung target cannot wedge the preview worker. While the glow is on — and only
then — a click-through hint banner sits at the top-centre of the
primary screen as a slim dark-glass pill with a status dot, followed by two hint lines: "winmuse is using your mouse & keyboard — Press
ESC to cancel" and "<operator hotkey> to pause", rendered from the
configured `operator_hotkey` (§7.3), re-centring on the primary
geometry if the layout changes, and suppressed by
`[overlay] input_hint_banner = false`. It appears inside agent
screenshots only while input is active (the frame itself stays
hidden during captures, as before). `operation_status` reports
the typed fields `glow_visible`, `glow_reason`
(`input` | `operation` | `none`; `operation` only in `always`
mode), `input_active`, and `hint_banner_visible` alongside the
existing fields; `overlay_visible` always equals `glow_visible`.
No glow or banner ever leaks past the operation lifecycle: ESC
cancel, explicit end, idle timeout, and session close all clear
them through the same machinery as the frame.

The user-presence handoff gate arms at `operation_begin`
(`handoff_result` = `pending` in status) and evaluates lazily
at the operation's first input-class tool call — `click`,
`drag`, `scroll`, `mouse_move`, `key_press`, `type_text`,
`paste_text`, or `input_batch` with an input step (the single
classification point is `PHYSICAL_INPUT_TOOLS` /
`handoff_gate_trigger` in `src/server.rs`). Every other tool
(exec, shell, jobs, files, reads, screenshots, UIA queries)
never triggers the gate. When the operator is active
(`idle_seconds` below `[overlay] handoff_idle_threshold_s`,
default 60) and no approval happened within
`[overlay] handoff_cooldown_s` (default 300), winmuse shows
its own borderless topmost prompt — only the verification
box itself (status line, question, live countdown, Proceed /
Cancel), no title bar or system menu and no chrome-level
dismiss — stating that winmuse is about to take control, with
clickable **Proceed** and **Cancel** buttons and Enter/Esc
keyboard answers, and a live countdown of
`[overlay] handoff_timeout_s` seconds (default 30). Proceed
records `approved`; expiry records `timeout` and proceeds
(timeout is consent, so a remote instruction cannot
deadlock); Cancel records `declined`, fails the input call
with the typed `user_declined_handoff` error, delivers no
input, and marks the operation declined: later input calls
in the same operation fail the same way without prompting
again, while non-input tools keep working. Approvals
(explicit or by timeout) start the cooldown across
operations; a decline does not, and the server adds no retry
loop of its own. Idle-past-threshold, locked-session,
unknown-idle, and cooldown-suppressed first inputs resolve
as `not_required`; an operation that ends with the gate
never evaluated settles to `not_required` with
`handoff_prompt_shown` false and no audit entry;
`[overlay] handoff_prompt = "off"` disables the gate
(`disabled`), and `observe` is never gated. Every resolution
audit-logs the decision with the resolving (trigger) tool's
name and its idle reading, and `operation_status` reports
`handoff_prompt_shown`, `handoff_result` (`pending` |
`approved` | `declined` | `timeout` | `not_required` |
`disabled`, null before any begin), and
`handoff_idle_seconds`. Invalid handoff values (unknown
prompt mode, zero timeout) are typed config errors at load.
The pre-existing F9 local-arm flow after a successful begin
is unchanged.

Alongside the frame, an **operating popup** appears while the agent is
acting: a small fixed notice stating that the agent is operating the
machine and naming the operator's controls — **Escape** stops the
current sequence, **Ctrl+Alt+F8** pauses the server (§7.3). The popup's
wording is fixed product text, identical for every operator: it is
**not customizable**, and the settings UI carries no text fields for it
(no title/subtitle). What was removed from the design is the *custom*
toast text, never the notice itself. The popup never takes focus, never
receives input, and clears with the frame when the sequence ends.

### 7.3 Operator override

- Tray state is honest at a glance: idle / agent acting / suspended, with
  the last action taken.
- **Escape** stops the current input sequence immediately. A global
  hotkey — **Ctrl+Alt+F8** by default, configurable — suspends agent
  input instantly (pause); input calls
  return a distinct `suspended` error until resumed (hotkey or tray).
  Read-only tools keep working while suspended. Suspension never kills
  the server.
- The operator override outranks the input lock (§7.5) and the activity
  gate: the operator's suspension is final until the operator resumes.

### 7.4 Stuck-input failsafe

- The server tracks held keys/buttons per client session. On client
  disconnect or a configurable silence window (default 10 s), it releases
  all of that session's held inputs and audit-logs the release.
- A `release_all_inputs` tool lets clients release defensively.

### 7.5 Control arbitration

- One client session holds the input lock at a time; the holder is named
  in the health report, tray state, and the activity indicator.
- Non-holders' input calls return `controlled_by_other`, naming the
  holder — input is never interleaved between clients.
- The lock releases explicitly, on disconnect (with §7.4), or on a
  configurable idle expiry. In this build it also releases when the
  holding call completes — a finished action never holds the lock
  against the next session — and the idle expiry remains only as a
  backstop for sessions that never complete a call. Read-only tools
  are never locked.
- **Operation lifecycle is server-owned and session-scoped.** The
  operation (overlay + preview) has exactly one owner session: the
  one that began it or most recently drove it with an acting call
  (acting tools implicitly begin one). Only the owner can end it
  with `operation_end`; an end attempt from any other session is
  refused. `operation_status` reports the owner (`owner_session`)
  and, after an end, why (`end_reason`). The server ends it on its
  own -- overlay and preview hidden and cleared, task-scoped
  grants and the control lock released, audit-logged with the
  reason -- when the owning session closes (`session_closed`;
  transport DELETE, disconnect, and session expiry all count),
  when no acting call arrives for `control_idle_expiry_seconds`
  (`idle_timeout`; the name and key now cover operation auto-off
  as well as lock expiry, the reaper runs on the watchdog tick
  and lazily on status reads, and read-only polls do not extend
  the idle clock), after ESC cancellation (`esc_cancelled`), or
  when the operator suspends input (`operator_suspend`). A
  one-shot client that acts once and disconnects therefore leaves
  nothing behind. Session-scoped browser grants survive an idle
  end but not a session close. Auto-ended operations re-arm
  implicitly on the next acting call; explicit ends and ESC latch
  until the next `operation_begin`.
- **Focus is a lease, never a possession.** Every function that takes
  focus or control — acquiring the input lock, a `confirm_takeover`
  (§7.1), focusing a window for input — must complete the loop and
  revoke that focus when its operation or sequence ends: on success,
  on failure, and on cancellation alike. No function leaves focus held
  as a side effect of having run.
- **Fallback auto-cancel:** an inactivity timer runs while any client
  holds focus or the lock. After **45 seconds** (configurable) with no
  call from the holder, the server cancels the focus automatically:
  the lock is released, any held inputs are released (§7.4), and the
  auto-release is audit-logged. The former holder's next input call
  returns `focus_expired` (Appendix A) rather than silently
  re-acquiring — a lapsed lease is re-acquired explicitly, and the
  interrupted sequence is not resumed.

## 8. Acting accurately and efficiently

### 8.1 Act-by-reference

UIA snapshots issue element references; action tools accept a reference in
place of coordinates. A moved/changed/vanished element resolves at its new
position or returns an explicit `stale_ref` error — the server never acts
at the reference's old coordinates blindly.

### 8.2 Selectable input delivery methods

Input actions accept a `method`: `sendinput` (default), `uia` (accessibility
patterns), or `message` (window messages). Results name the method actually
used. Per-app profiles (§6.2) may set a preferred method.

### 8.3 Paste-text vs type-text

`paste_text` and `type_text` are distinct tools (§4.2). Tool descriptions
carry the guidance: long text → paste; short text and shortcuts → type.
The clipboard restore (§4.2) is guarded by the clipboard sequence
number: the prior contents are restored **only if the clipboard still
holds what the server put there**. If the operator (or another app)
copied something in the meantime, their clipboard is left untouched —
the restore never clobbers a newer clipboard.

### 8.4 Set-of-marks captures

`capture` accepts a `marks` option: numbered boxes are drawn over the UIA
elements in the captured region (on the client's copy — never on the
operator's screen) and a mark → element map is returned. Actions accept a
mark number from the client's most recent marked capture, with the same
staleness discipline as references (§8.1).

### 8.5 Snapshot diffing

`uia_snapshot` accepts a `diff` mode against the client's previous snapshot
of the same window, returning only added/removed/changed elements and
naming the base snapshot. A missing or mismatched base returns a full
snapshot instead of an error.

### 8.6 Action batching

`input_batch` executes an ordered list of input steps (moves, clicks, keys,
text, delays, waits from §5.1) server-side. Execution stops at the first
failed step; the result reports per-step outcomes, and unexecuted steps
report not-run. A batch counts as one input sequence for the activity gate
(§7.1), the indicator (§7.2), and the input lock (§7.5).

`batch` (Prompt 7) generalizes the same idea to any tool: `steps`
is an ordered array of {tool, args}; each step is dispatched
exactly as if called directly — same profile, presence, control,
and audit handling, because steps run through the one recursive
dispatch path (the parity guarantee: one implementation, two
facades). `operation_begin`/`operation_end`/`operation_status`,
`batch` itself, and `input_batch` are refused as steps; unknown
tools fail their step. Execution stops at the first failed step
unless `stop_on_error: false`; results report per-step outcomes
including not-run steps. A batch whose steps are all read-only
may run under `observe`, like the read-only tools themselves.

## 9. Reading the machine honestly

### 9.1 Live display enumeration and topology

The display layout is enumerated fresh on every capture — never cached for
the life of the process. A layout change since the client's previous
capture is flagged `display_layout_changed` with the new layout included.

- **Launch verification.** At startup the server enumerates the full
  topology once and proves it: for every attached display it records
  position, orientation/rotation, and source adapter, and takes a test
  capture from each display. The result is the health report's baseline
  (§9.3). A display that enumerates but will not capture is reported
  degraded at launch, not discovered mid-task.
- **Stable identity.** A display is identified by its monitor identity
  (EDID) combined with its adapter and connector path — never by
  enumeration index, which Windows may renumber across reboots and
  topology changes. Clients address displays by that identity or by
  position in the current layout. Anything addressed to a display that
  has vanished (a reference, a queued action) goes stale rather than
  landing on whatever now occupies its slot. Where identity is
  ambiguous — some KVMs clone or spoof EDID, so two panels can present
  identical identities — the server reports identity as uncertain for
  that display instead of pretending stability it does not have.
- **Topology is dynamic, and the current topology is the truth.**
  Displays behind a KVM cease to exist when it switches away and
  reappear when it switches back, possibly renumbered, possibly with a
  different primary; the server treats the smaller topology as the
  desktop, not as a fault, fires the layout-changed event (§5.3), and
  re-verifies on change as at launch.
- **One cable can be several displays.** A single DisplayPort connection
  through an MST hub or KVM can carry multiple logical displays, so
  enumeration walks display paths, never physical connectors. The
  mirror case — a tiled panel presenting as two paths for one physical
  screen — is reported as the OS presents it; the server does not try
  to outsmart the OS's own topology.
- **Multiple GPUs.** Each display path names its source adapter, and
  capture health is per-display: a capture-backend failure on a display
  attached to one adapter falls back (§9.3) for that display only and
  does not degrade capture on displays attached to others. Coordinates
  are unaffected by which adapter drives a display.

### 9.2 Occluded-window reading

`read_window` (§4.5) returns a covered window's UIA tree and text. Pixel
capture of a covered window is out of scope by nature: it can only show
the covering application.

**Elevated targets.** Before delivering click, drag, scroll, or
keyboard input, the server compares the target window's process
integrity level with its own. When the target outranks the server,
the call fails with an `ELEVATED_TARGET` message (result code `error`)
instead of letting Windows silently drop the input (UIPI).

### 9.3 Capability health report

One call reports what is actually live: capture backend in use (WGC vs GDI
fallback), per-display capture status with each display's source adapter
and identity certainty (§9.1), UIA health, available input
methods, input-lock holder, active subscriptions, server version, and the
configuration in effect. Degraded capabilities are reported as degraded.
Settings also offers a **diagnostics bundle** export: one file packaging
the health report, a recent audit excerpt, and the configuration
summary, with tokens and API keys redacted — the artifact a failure
report (§12) attaches.

### 9.4 Rich clipboard

As §4.7: text, image, and file-list formats, with the present format
reported on read.

### 9.5 Cloud model slots — four, by model category (settings only)

Local deterministic perception is the first resort and the core's only
machinery: UIA (§4.3) and OCR (§4.8) return *measured* coordinates and
text, and **grounding is the server's own job** — there is no grounding
model. As an operator option, the server may call **cloud** models
through exactly four slots, each corresponding to a real model
category in the provider's catalog. No model runs on the operator's
machine. There are no other slots: features that sound like slots but
name a *task* rather than a category are built-in features or
consumers of these four (see the end of this section).

- `escalation.vision_model` — a chat **vision model** (text+image →
  text). Hard reads: text OCR cannot recover, scene questions,
  verification of what a region shows, and document pages that defeat
  local OCR. Fires on OCR low confidence / miss, or explicit client
  request.
- `escalation.decision_text_model` — a **non-image decision model** (text
  → decisions): classification, scores, yes/no judgments with
  calibrated probabilities over *text state* (UIA trees, command
  output, log text) for fast verification inside action loops.
- `escalation.decision_image_model` — an **image decision model**
  (text+image → decisions): visual yes/no and choice questions over
  screen regions, and **box questions** ("where in this image is the
  described thing" → bounding box + confidence). The box answer is
  the pixel-grounding fallback for structureless surfaces (canvas,
  games) where UIA/OCR have nothing to measure: click point is the
  box center, and box output is marked model-estimated, never
  measured.
- `escalation.embedding_model` — an **embedding model**, powering
  semantic recall (§9.7).

Settings common to all four:

- `escalation.enabled` — default **off**. Off = no network calls,
  local-only behavior, no degraded mode. A slot left unconfigured while
  escalation is on is simply off for that slot.
- `escalation.provider` — **OpenRouter**; the base URL is prefilled
  with OpenRouter's API address and may be changed to any
  OpenAI-compatible endpoint. (Decision models may live on a non-chat
  surface — e.g. a decisions API; the slot reads its surface from the
  capability record, and an unadapted surface is reported at
  selection time, not call time.)
- `escalation.api_key` — Windows Credential Manager only.
- **Per-slot custom endpoint (checkbox opt-in):** each slot's settings
  tab carries a custom-endpoint checkbox with its own endpoint and key
  fields. **Checked:** the slot uses *only* its custom endpoint and
  key — an empty custom box fails loudly, never silently falling back
  to the shared endpoint. **Unchecked:** the custom boxes are ignored
  entirely and the slot uses the shared endpoint and key, and the
  custom endpoint and key boxes are **greyed out** (shown disabled) so
  their inactive state is visible. The same toggle and greying apply
  to **every fallback entry** in the slot: each fallback row carries
  its own custom-endpoint checkbox, and its endpoint and key boxes are
  greyed out whenever its toggle is off. An operator
  may point any single slot at a different provider or a local
  OpenAI-compatible endpoint without moving the others — the embedding
  slot at one provider and the vision slot at another is a supported
  configuration. A slot on a custom endpoint uses its own API key
  field (also Credential Manager only); its picker, capability record,
  and test connection all run against the endpoint actually configured
  for that slot.
- **Live model pickers, per catalog:** each slot's "fetch models"
  action queries the catalog appropriate to its category — chat
  models from `/models`, decision models by filtering for decision
  outputs (`output_modalities=decisions`), embedding models from the
  provider's embeddings catalog. **The model field is always a
  dropdown** populated by the fetch; the GUI offers no typed manual
  model entry. A fetched list is a UI convenience, not a capability
  claim.
- **The decision fetches are isolated by input modality.** The
  decision-model fetch serves both decision slots, filtered per slot:
  text-only decision models are isolated for the **non-image decision**
  slot's fetch, and are **excluded from the image decision slot's
  fetch**; image-capable decision models appear only in the image
  decision slot's fetch. Neither decision fetch mixes the two kinds.
- **Picker filters.** The vision slot's fetch lists **only models with
  a standalone "VL" token in the model id or name** — capability
  acceptance alone would admit any image-input/text-output model, and
  that is broader than intended; a text-only chat model never appears
  in its list, even unfiltered. Every picker entry also carries its
  own **"free models only" checkbox**: the primary entry's checkbox
  filters only the primary list, and each fallback row has its own
  checkbox filtering only its own list. When checked, the list shows
  only models the catalog prices at zero (prompt and completion both
  free). The checkbox is a display filter on the picker, not a
  restriction on the slot, and the capability record and tests (§9.5)
  remain the authority on what a chosen model can do. Free models are
  commonly rate-limited and can be withdrawn by their providers; the
  picker says so next to the checkbox.
- `escalation.triggers` — miss / low-confidence / manual-only, per
  slot where applicable.
- **Fallback models.** Under each slot's model selector, an **"add
  fallback model"** button adds another model to that slot, forming an
  ordered chain: the primary first, then its fallbacks in the order
  shown. Each entry in the chain is a full slot entry of the same
  category — its own picker (with the slot's category filters and its
  own free-only checkbox), capability record, optional custom endpoint
  and key, and test state. Fetch and test errors surface **in the
  entry's own row**, not only in a window-level note. When a call to a
  model fails — provider error, unavailability, or timeout — the slot
  tries the next model in its chain before giving up; for the decision
  slots, a result below the fallthrough probability threshold also
  advances the chain, and only when the chain is exhausted does the
  ordinary fallthrough (§9.5, decision-slot behavior) apply. Every
  attempt is audit-logged, and results name the model that actually
  answered, never just the slot. Entries can be reordered and removed;
  a chain of one is the primary alone, exactly as before. **Blank rows
  are preserved on save:** a fallback row left empty stays in place as
  an empty row, so a stored key can never shift onto a different model
  silently; an empty row sends nothing and harms nothing.
- `escalation.region_only` — default on: the relevant **region** is
  sent, never the full screen unless configured.

**Use cases, defined.** Each slot has a closed set of jobs; a slot is
never invoked outside them.

- *Vision:* (1) **adjudication** — a text region the quality gate below
  flags as ambiguous or low-confidence, sent as the smallest useful crop
  with the specific question the ambiguity raises; (2) **hard reads** —
  text local OCR returns nothing usable for, and document pages that
  defeat local OCR; (3) **scene questions** — an explicit client
  question about what a region shows. Vision results that resolve text
  are marked vision-sourced and carry the gate signal that invoked them.
- *Decision (non-image):* verification of **text state** inside action
  loops — does this UIA tree / command output / log text contain the
  expected dialog, state, or error; classification and scoring of text
  against named options. Input is text plus a question or option set;
  output is a choice or score with its probability.
- *Image decision:* visual yes/no and choice questions over screen
  regions; **box questions** as the grounding fallback of the slot list
  above; change narration for region-change events (below). Input is
  a region plus a question; output is a decision with its probability,
  or a box with its confidence.
- *Embedding:* indexing and querying the server's own history for
  recall (§9.7) — no other job.

**The quality gate — what invokes the vision slot.** Invocation is
decided by a deterministic gate inside the server, not by a model and
not by client guesswork. The gate examines local results and escalates
only on a named signal:

- OCR character or word confidence below a configurable threshold.
- **Confusable characters in a low-confidence context** — glyphs that
  OCR commonly confuses (`1/l/I`, `0/O`, `5/S`, `8/B`, `rn/m`, `cl/d`)
  appearing in a word whose confidence is not high: the classic case is
  a string that reads equally well as `1` or `l`. The escalation sends
  the crop with the specific question ("is this character 1 or l?"),
  never a bare "read this."
- Disagreement between OCR text and UIA text for the same element.
- An empty or near-empty OCR result for a region that pixel analysis
  shows contains text-like structure (a hard read).

Clean, high-confidence local results never escalate. The gate can be
set to manual-only (escalation only on explicit client request), its
thresholds are configurable, and every firing — and every client
override of a firing — is audit-logged with its signal. Gate decisions
are deterministic and testable (§12); no model judges another model's
invocation.

Decision-slot results are advisory accelerators: low confidence,
provider errors, or unavailability fall through to the ordinary
verification path, and every result carries its probability and its
source slot into the tool result and the audit log. Calls are shaped
to the decision surface's documented request format — state text
items are sent as **plain strings**, not structured text parts — and
box answers are normalized from whatever scale the surface returns
(the decisions surface answers in fractions of the image) to the
server's 0–1000 convention before anything consumes them. **Change
narration** works as follows. A UIA diff (§8.5) needs no model: its
facts (elements added, removed, changed, with names) compose directly
into the event's description. A **region-change** event (§5.3) knows
only that pixels changed, so — when narration is enabled for that
subscription — the changed region goes to the image decision slot as
a **choice question** over a closed category set: `dialog_appeared`,
`text_changed`, `content_changed`, `media_changed`, `layout_moved`,
`progress_changed`, `something_else`. The server then **composes**
the event's one-line narration from the winning category plus facts
it already holds (the owning app and window, the region, element
names where known) — e.g. "Dialog appeared in Settings." No free
prose is ever requested from a decision model; its answers stay
typed. A low-confidence answer, or `something_else`, delivers the
event **undescribed** rather than inventing a description —
narration is advisory, exactly like every other decision result.
Images sent to any slot fall under the capture lifecycle (§9.6): the
server retains no copy after the call.

**Not slots — built-in features.** Two capabilities are deliberately
*not* model slots, because they name tasks, not model categories. **Document reading:** local OCR (§4.8) first;
the vision slot is its escalation — no document-OCR slot exists.
**Result trimming:** oversized tool results (large UIA trees, long
command output) are trimmed deterministically by the server itself —
filtered by role, visibility, and relevance, with the raw result
retrievable on request and trimmed results marked as trimmed. An
operator option (`escalation.trim_via_vision`) may route trimming
through the configured vision model for semantic compression; that
is a setting on an existing slot, not a slot of its own. **JSON
guard:** when the original result is JSON, vision-routed trimming
must return parseable JSON; output that fails to parse falls back to
the deterministic trimming path — a model is never allowed to return
a malformed version of a structured result.

**Capability records.** Selecting a model for any slot fetches and
stores its full capability record from the provider — for OpenRouter,
the `/models` record plus the per-provider `/endpoints` record:
input/output modalities, context length, max completion tokens,
supported parameters (tools, structured outputs, reasoning and its
efforts, seed, logprobs), pricing, the API surfaces served, and
per-provider health (uptime, latency, quantization, status). Settings
shows a capability card per configured model, refreshed on change or
on demand and labeled with its fetch time. **Uptime values are taken
as-is:** OpenRouter reports them already as percentages on a 0–100
scale (`uptime_last_30m`, `uptime_last_5m`, `uptime_last_1d`) — they
are never rescaled. The card's headline uptime is the **1-day** value,
labeled with its window; the short windows can legitimately read 0
for a healthy model and are shown only as secondary detail. A null
uptime renders as "no data", never as 0%. A non-zero provider
`status` code is surfaced on the card, not hidden. The server acts on the
record: pickers filter and warn by capability (a text-only model
cannot be saved into an image slot without an explicit override
warning; a model with no adapted API surface is flagged at
selection, not at call time), and calls are shaped to it — no image
payloads to text-only models, no unsupported parameters, output
capped at the model's max. The record is published metadata, a
configuration aid rather than a guarantee; failures report the
provider's actual error. Metadata details: a missing context length
falls back to the per-provider endpoint values; cache-read pricing
is parsed at list, capability, and provider level; per-token prices
display **per million**; provider aliases (e.g. tilde-prefixed ids)
resolve through the single-model lookup; and the capability cache
warms on settings open for models seeded from the saved config.

**Testing — connection, then use case.** Every slot is testable from
its settings tab, at two levels, always with synthetic content only
(never screen or user data). The slot test action is labeled **Test
Model** (the shared endpoint's own test, below, is **Test
Connection**); every settings button label is title-cased. Typed API
keys are stored when the Fetch, Test Model, Battery, and capability
actions run — the operator never has to press Save first for those
actions to use a freshly typed key. Synthetic test and battery
images are sized to satisfy the model's recorded image constraints
(default 512 px per side).

- **Test connection** — the smallest real call of the slot's own kind:
  a minimal completion with a small synthetic test image for the
  vision slot (so image input itself is proven), one trivial yes/no
  question for each decision slot through its own API surface, one
  short string for the embedding slot (embeddings calls send their
  input in the surface's documented array form). It reports
  success/failure, latency, the model that actually answered
  (embeddings: the vector dimension), and on failure the provider's
  verbatim error. The **shared primary endpoint and key carry their
  own Test Connection button**, proving the shared configuration
  independently of any slot.
- **Use-case tests** — a fixed battery per slot proving the model can
  do its defined job, each case with a known answer and a stated pass
  bar. **The battery judge is lenient by design:** reasoning blocks
  are stripped before judging, prose answers count, and transcription
  passes on a contained match — the battery tests comprehension, not
  output-format compliance.
  - *Vision:* transcribe a synthetic test card — a sentence plus a
    confusables string (`l`, `1`, `I`, `0`, `O` in known positions) —
    and answer one scene question about a synthetic image whose
    content is known. A failed vision case retries with **150 more
    output tokens per attempt, from 1024 up to a 4096 ceiling**.
  - *Decision (non-image):* a battery of text cases with known
    answers (does this snippet contain the named dialog/state — clear
    positives and clear negatives). The bar is agreement with the
    known answers, with probability above the fallthrough threshold
    on the clear cases.
  - *Image decision:* a visual yes/no with a known answer, and a box
    question over a synthetic image whose target sits at known
    coordinates — the returned box must contain the target's center
    (overlap tolerance stated in the test), which is the same property
    a real grounding click relies on. **The box case is gated on the
    capability record:** only models whose record shows box-answer
    support run it; for any other model the case is skipped, never
    failed.
  - *Embedding:* embed a fixed probe set; the known-similar pair must
    score closer than the known-dissimilar pair.

  Results report per case: pass/fail, latency, and the model's actual
  answer against the known one. Battery detail lives in a **View
  Results popup** beside the Last Battery line; there is no separate
  bottom summary line, and **each battery run overwrites the stored
  result**. A slot that has never passed its use-case battery says so
  beside the model name, next to its connection-test state; the
  health report (§9.3) may surface the last test results per slot,
  labeled as test results, not health claims.
  **Displayed test state is a single line, overwritten, never
  appended:** a slot's settings entry shows its latest test outcome as
  one line — PASS or FAIL with the run time — and re-running a test
  replaces that line rather than adding a new one. The full detail of
  a run (latency, the answering model, a failure's verbatim error, the
  battery's per-case results) is shown in that run's result view; the
  persistent settings display never accumulates a history of test
  messages. The same overwrite rule applies to the use-case battery's
  displayed summary.

**Verification display format.** Each configured model's verification
is shown as one three-line block, in exactly this shape:

```
<model-id> <display name> | in: <input modalities> | out: <output modalities> | ctx: <context length, or ?> | params: <supported parameters> | fetched <ISO-8601 timestamp>
provider: <provider name> (uptime <1-day uptime per §9.5's uptime rules, or no data>)
OK <latency> ms (<answering model variant>)
```

The third line is the verification result. On failure it reads
`FAILED — <reason>`, where the reason is **simple and plain-language**
("provider rejected the API key", "model did not answer in time") —
the provider's verbatim error stays available in the run's detail
view for diagnosis, but the block itself never shows raw error text.
Re-running a verification **overwrites the model's whole block**; a
settings page shows exactly one current block per configured model,
never a stack of past verifications.
  The capability record is the provider's claim; the connection test
  proves the wire; the use-case battery proves the model.

**Model Status block.** Each configured model shows a status block
with: **Last Test** (date, m/d/yyyy), **Last Battery** (date and
results, with the View Results popup beside it), **Uptime** (the
provider percentage per the uptime rules), **Latency** and
**Throughput**, **Cost per million** (including cache-read pricing),
and cumulative **Tokens used**. Token counters accumulate from tests,
batteries, and live calls of every slot — vision, decision, and
embedding alike — persisted across runs in a usage file beside the
configuration.

**Settings layout.** Every settings section uses a uniform bordered
box. Each model category gets its own bordered box; fallback rows
are stacked identically to the primary row, with separator lines
between fallback entries. The Settings window is single-instance:
invoking it again focuses the already-open window. The window is tabbed (General, Profiles & Access, Control & Presence, Overlay & Feedback, Cloud Models, Privacy & Audit, Advanced) from one data-driven registry in `src/gui.rs` (`SECTIONS` for tabs; `SETTING_META` keyed by setting id carrying EN/JA label, description, and tooltip, enforced by registry tests so a registered setting cannot lack tooltip text). Every row is label + one muted description line + right-aligned control, numerics always shown with units; Ctrl+Tab / Ctrl+Shift+Tab cycle tabs, and opening/closing without Save leaves the config file byte-identical. Part B rows bind existing config keys (presence gate, handoff timers, operation idle auto-off, escalation trim/cache/budgets, audit/capture retention, protected mass-operation limits, transfer chunk/resume, file roots, default input method, capture backend); no key names or defaults changed. Group frames fill the available width and label columns wrap within a capped width (controls stay right-aligned), so every tab keeps its bounded frame at the minimum window size and when resized.

**Slot self-tests, telemetry, caching, budgets (Prompt 11).**
`verify_slots` probes each configured slot with a minimal live
request — uncached, and charged to no budget — returning per-slot
`ok`, `latency_ms`, `model`, `detail`, and `tested_at`; an unknown
slot name is an `invalid_request` error listing the valid slots.
The same one-shot probes run once at startup when escalation is
enabled, so a dead slot is distinguishable from a quiet one in the
health report. Live replies are cached by exact match only (slot
kind + model + full payload hash): `[escalation]
cache_ttl_seconds` (default 300) and `cache_max_entries` (default
128, oldest evicted); `no_cache: true` bypasses the cache on
`verify_state` and `recall`, and `delete_my_data` clears it.
Budgets bound live calls: a sliding per-minute window
(`max_calls_per_minute`, default 60) refuses further calls with
`BUDGET_EXCEEDED` while local fallbacks continue;
`max_calls_per_operation` (default 50) counts model-backed calls
in the automatic paths (`find_text` escalation, `recall`
embeddings, region narration) in the operation state — when it is
exhausted the automatic path skips the model and reports
`escalation_skipped: "budget"`; manual `verify_state` counts only
against the per-minute window and returns `BUDGET_EXCEEDED` as an
error result. Cached hits do not consume budget. Model-backed
results carry telemetry — `model_slot`, `model`, `latency_ms`,
`cached`, and `confidence` where available (`find_text`,
`verify_state`, `recall`, narration events). **Privacy guard:**
before any automatic `find_text` escalation the server checks the
focused element with UIA `IsPassword` (restricted to the find
region when one is given); a password field — or an unknown
answer, fail-closed — skips escalation entirely and reports
`escalation_skipped: "sensitive"`. The operating doctrine behind
this (§15, Prompt 11): cloud slots are the top rung, never the
first; escalate on failure with the smallest evidence; sensitive
content is never escalated; model conclusions are tiebreakers
closed by a deterministic check, never gates on destructive
actions.

### 9.6 Capture and generated-artifact lifecycle — what the server makes, it cleans up

The rule covers everything the server generates in the course of
operation, not only screenshots: **anything generated during computer
use is deleted promptly once it is no longer needed.** Temporary and
working files, transfer chunks (deleted on completion, or when the
resume window of §11 expires), trimming intermediates and held raw
results (deleted on retrieval or TTL), model-call payloads (never
retained after the call completes), slot-test artifacts, and dropped
subscription queues all live under the same discipline. The only
deliberate retentions are the audit log (§10, under its own cap), the
recall index (§9.7, derived and deletable), and configuration — each
bounded, visible in settings, and named here. The health report (§9.3)
reports the server's total generated-data footprint so an operator can
verify nothing is piling up. This governs the server's own artifacts;
files the agent creates or modifies at the client's direction are the
client's work product, not the server's to delete.

For captures specifically, a capture exists only as long as it is
needed, and the server can prove none are piling up:

- **In-memory by default:** captures are delivered inline and never
  written to disk in the normal path; the server holds no copy after the
  response completes.
- **Bounded cache for exceptions** (very large captures, marked captures
  awaiting action, transfers): one dedicated cache directory, named
  captures with IDs, governed by delete-on-acknowledgement, a configurable
  TTL (default 15 minutes), a configurable size cap with LRU eviction,
  and a startup sweep that clears crash leftovers. A `discard_capture`
  tool lets clients release a capture immediately.
- **The only deliberate retention** is the audit log's downscaled
  before/after frames (§10), under their own configurable cap — bounded
  and visible in settings.
- **Observable:** the health report (§9.3) includes capture-cache
  statistics (count, total bytes, oldest age).
- Deletion is ordinary file deletion; on SSDs, per-file overwrite wiping
  is not meaningful and is not claimed. The protection is
  non-accumulation.

### 9.7 Semantic recall (embedding model, settings only)

The embedding slot of §9.5 (`escalation.embedding_model`, same
OpenRouter provider and live-list picker pattern) powers
`recall(query)`:
natural-language semantic search over the server's own history —
window titles and owning apps, session and audit-log entries, action
summaries, snapshot text digests. Embeddings are computed through the
configured cloud endpoint; the index is stored locally beside the audit
log. Results are ranked matches with timestamps and live references
(raise the window, open the audit segment), returned with their source
entries so the agent verifies before acting — retrieval, not fact. The
index is derived data: deletable (`recall_delete_index`, confirm-gated
and refused under observe, with the same delete offered beside the
recall warning in Settings) and rebuildable from the audit log,
inheriting its retention, and inside the §6.4 wall. Off by default;
the settings page states plainly, next to the toggle, that indexing
sends window titles and audit text to the embedding endpoint.

## 10. Audit log

- Every agent action is logged: client/session, tool, target, method,
  result — including refusals (gate, lock, permissions, suspension) and
  failsafe releases.
- Text typed by the agent is logged as length + hash prefix, never raw
  (inherited from the original winmuse design).
- Action entries carry small before/after frames (downscaled JPEG) with a
  configurable retention cap; read-only calls log no frames by default.
- Export renders the log as a single self-contained HTML file with frames
  inline — a visual replay of everything the agent did.
- The log file itself is capped (`[audit] max_bytes`, default
  100 MiB): below the cap nothing is touched; past it, the oldest
  lines are removed first, keeping the newest 80%.
- The operator's own input is never logged.

## 11. Transfer integrity

- Every completed file transfer returns a server-computed content hash
  (SHA-256) for client verification.
- Transfers above a configurable size are chunked with per-chunk
  acknowledgement; an interrupted transfer resumes from the last
  acknowledged chunk within a configurable window. On write, the
  client may state the expected `chunk_sha256`: the server verifies
  it before writing and acknowledges progress only for the verified
  chunk — .
- **Atomic writes (Prompt 10).** `write_file` with `atomic: true`
  assembles chunks in a temporary file beside the target — the
  temp file is the resume target — and renames over the target
  only on the completing chunk, so the target is never observed
  partially written; an abandoned atomic transfer leaves the
  pre-existing target byte-identical. `backup: true` copies the
  existing target to `<path>.bak` (overwriting an older `.bak`)
  immediately before the completing overwrite. Both are reported
  in the result (`atomic`, `completed`, `backup_path`) and
  audit-logged through the call arguments. With `atomic: false`
  (default) behavior is exactly as before.

## 12. Acceptance suite

The build is done when all of the following pass live.

**Running the suite.** The verifier is independent of the builder and
drives the server through the same MCP surface a real client uses — no
back doors, no test-only hooks. Use a **larger, more capable model**
than the one that built (or normally drives) the server where one is
available: verification is the step where capability headroom buys the
most, and a verifier that merely repeats the builder's assumptions
verifies nothing. Preconditions: a clean install on a current Windows
build, the server at its default configuration except where a check
states otherwise, and the model slots configured (with models that have
passed their §9.5 batteries) for the checks that exercise them. Run the
groups in the order given; record every result against the exact build
version — pass, fail, or not-run, with the observed behavior for
anything that did not pass. A run with unrecorded results did not
happen.

**When a check fails.** Classify before fixing; the class decides the
response.

- **Implementation defect** — the spec defines the behavior and the
  build does something else. Fix in the layer that owns the behavior;
  do not work around it in another layer.
- **Spec gap** — the check (or the situation) exposes behavior the spec
  never defined. The fix is a spec decision first, recorded in this
  document, then implementation. The verifier does not silently invent
  the missing behavior.
- **Environment fault** — the failure traces to the machine or Windows
  state, not the build. Record the evidence, repair the environment,
  re-run; an environment fault is not a pass and not a defect.

Retest discipline: a fix re-runs its failed check **and its neighboring
checks in the same group** — a change in the input path can break the
gate, the lock, or the failsafe, and only the neighbors show it. The
suite passes whole or not at all; a partial pass is reported as a
partial pass, with the failing checks named. A check that cannot pass
as written is reported back as a spec question — never silently
skipped, and never quietly weakened to fit the build.

**Core**
- [ ] Health report returns the full capability list with the true capture
      backend named.
- [ ] Captures identify every connected display at native resolution;
      window list matches what is visibly open.
- [ ] Clipboard round-trips in all three formats, unchanged.
- [ ] A multi-MB file transfers byte-exact, verified by matching hashes.
- [ ] A UIA snapshot of a real window returns its control tree, and one
      UIA action lands on the intended control.
- [ ] An elevated window refuses a non-elevated server's input, and the
      result says so honestly (when tested in that configuration).

**Awareness**
- [ ] One `wait_for_text` call returns when a slow app's text appears,
      with no client polling in between; a timed-out wait returns a final
      capture.
- [ ] With window B focused over target A, an input to A reports the focus
      mismatch and names B.
- [ ] A foreground-changed subscription delivers one event per manual app
      switch, with no polls in between.

**Coexistence**
- [ ] Mouse moved, then a click issued immediately: refused
      `user_active`; confirmed retry lands; after the idle threshold, an
      unconfirmed click lands.
- [ ] The activity indicator appears on the driven display for the
      duration of an input sequence and clears after, never taking focus;
      the operating popup appears with it, showing the fixed notice with
      the Escape and Ctrl+Alt+F8 controls, and settings contains no
      fields for its text.
- [ ] Ctrl+Alt+F8 pressed mid-sequence: next input fails `suspended`,
      captures still work, tray shows suspended until resumed.
- [ ] Client killed mid-drag: held button released server-side within the
      silence window and the release is in the audit log.
- [ ] Two clients: non-holder's input returns `controlled_by_other`
      naming the holder; after release, the second client's input lands.
- [ ] Focus lifecycle: a completed input sequence leaves no focus held;
      a holder that goes silent loses focus to the auto-cancel at the
      configured 45 seconds (audit-logged, held inputs released), and
      its next input call returns `focus_expired`.

**Accuracy and efficiency**
- [ ] Act on a reference after moving its window: resolves at the new
      position or returns `stale_ref` — never clicks the old coordinates.
- [ ] The same click issued with all three delivery methods reports the
      method used; a per-app profile preference is honored.
- [ ] A 1,000+ character paste lands exactly once, byte-identical, with
      the prior clipboard restored.
- [ ] A marked capture's button clicked by mark number is the correct
      button.
- [ ] A snapshot diff after one control changes returns that change
      without re-sending the tree.
- [ ] A 5-step batch with an impossible step 3: steps 1–2 succeed, step 3
      fails with its reason, steps 4–5 report not-run and leave no side
      effects.

**Permissions and reading**
- [ ] An observe-scoped token's click is refused as a permissions failure
      while its captures succeed.
- [ ] In guided profile, input lands in an allowlisted app and is refused
      in a non-allowlisted one.
- [ ] A delete inside `System32\config` is refused for a full-profile
      client, and no override flag changes that (Tier 0).
- [ ] A delete routed through a junction pointing into System32 is
      canonicalized and refused.
- [ ] A write into `%ProgramFiles%` without the override returns
      `protected_path`; with the override it succeeds and the audit log
      records the override (Tier 1). In quarantine mode, a Tier 1 delete
      lands in the holding folder and restores byte-identical.
- [ ] A recursive delete of 10,000 files in an unprotected folder trips
      the mass-destruction guardrail.
- [ ] The server refuses a file-tool call that would modify its own
      executable, config, token store, or audit log.
- [ ] Display layout changed between captures: the second capture shows
      the new layout with `display_layout_changed` set.
- [ ] Topology: at launch the health report lists every attached display
      with position, orientation, and source adapter, each with a passing
      test capture. Removing a display (or switching a KVM away) shrinks
      the topology with no fault reported, and an action addressed to
      the vanished display returns `stale_ref` instead of landing on a
      different screen. After a reboot that renumbers the displays, each
      display's stable identity still names the same physical panel.
- [ ] A fully covered window's text is returned by `read_window`.
- [ ] `open_path` opens a document in its default editor and an https
      URL in the default browser, naming what launched; under the
      observe profile it refuses an `.exe` as an exec-class action
      while a document still opens.
- [ ] Browser module: against a running Chrome it lists tabs, opens a
      URL by command, clicks a page link by snapshot reference, and
      extracts page text; under the observe profile it refuses to
      attach.
- [ ] Trimming: an oversized UIA snapshot returns marked, trimmed
      content at a fraction of the raw size, produced by the server
      itself with no model configured, and the raw tree remains
      retrievable on request. With vision trimming on, a JSON result
      whose vision-trimmed output is not parseable JSON is delivered
      via the deterministic path instead.
- [ ] Result codes: a sampling of early-exit results — a read-only
      result, a suspended refusal, a permission-denied refusal, a
      presence-gate refusal — each carries its Appendix A code block.
- [ ] Recall on: "the window where I was editing the budget" returns
      the spreadsheet window's entry ranked first with its timestamp;
      deleting the index leaves the audit log intact.
- [ ] Capability records: selecting a text-only model for the vision
      slot warns before saving; the settings card shows modalities,
      limits, supported parameters, API surface, and provider health
      for a configured model.
- [ ] Fallback chain: with a slot's primary pointed at a broken
      endpoint, a call succeeds through its fallback model, the result
      names the fallback as the answering model, and the audit log
      shows both attempts; a decision call that scores below threshold
      on the primary likewise advances the chain before falling
      through.
- [ ] Picker filters: the vision slot's fetched list contains only
      image-input (VL) models; the non-image decision fetch contains
      only text-only decision models, and the image decision fetch
      contains none of them; with "free models only" checked, every
      slot's list shows only zero-priced models, and unchecking it
      restores the full category list.
- [ ] Decision slots: a verify step over UIA text returns a
      probability-scored answer; with the endpoint unavailable, the
      same step completes via the ordinary path and the audit log
      records the fallthrough. With an image-capable decision model,
      a box question over a screen region returns a bounding box whose
      center lands the click, marked model-estimated.
- [ ] Test connection: every configured slot's test reports success
      with latency and the answering model's ID (embedding: vector
      dimension); with a broken API key it fails with the provider's
      verbatim error; a text-only model in the vision slot fails the
      test on its image payload.
- [ ] Use-case tests: each configured slot passes its battery — the
      vision model transcribes the confusables test card exactly; the
      decision model agrees with the known answers above threshold;
      the image decision model's box contains the synthetic target's
      center; the embedding model's similar pair scores closer than
      its dissimilar pair — with per-case results shown in settings.
- [ ] Quality gate: clean, high-confidence OCR text triggers no
      escalation and no network call; a rendered string ambiguous
      between `1` and `l` in a low-confidence word fires the vision
      slot with that specific question, and the audit log records the
      gate signal; an OCR/UIA text disagreement fires it too.
- [ ] With the GDI fallback forced, the health report names GDI and the
      server keeps working.
- [ ] Escalation off: a find-text miss makes no network calls. The
      settings model pickers fetch the live catalog per slot category
      and save the chosen IDs. The vision slot reads text local OCR
      cannot; the image decision slot's box answer grounds a canvas
      target UIA/OCR missed (marked model-estimated). On,
      with an endpoint configured: unreadable-by-OCR text returns marked
      vision-sourced, and the escalation is in the audit log.
- [ ] A large transfer interrupted mid-way resumes from the interruption
      point and completes with matching hashes.
- [ ] Coordinates and text: a click addressed in virtual-desktop
      coordinates lands on a non-primary display, including at negative
      coordinates; with a non-US keyboard layout active, typing a test
      string containing dead-key and non-ASCII characters produces it
      exactly.
- [ ] Clipboard race: copying new content as the operator during a
      paste operation leaves the operator's new clipboard intact — the
      restore does not clobber it.
- [ ] Frame honesty: capturing a minimized window's region returns the
      frame flagged `degraded` (stale), not an ordinary capture.
- [ ] Diagnostics bundle: the export produces one file containing the
      health report, audit excerpt, and configuration summary, and a
      text search of it finds no token or API-key material.
- [ ] Browser module authorization: a CDP-shaped task with no
      attachable instance returns `module_unavailable` with the
      preference detail; a task-scoped grant via `browser_authorize`
      permits attachment for that task only and does not alter
      settings; a grant attempt against a GUI-only instance is
      refused; no tool call can write the per-instance policy; grants
      appear in the audit log.
- [ ] Change narration: a region-change event with narration enabled
      returns a one-line description composed from the category set
      (e.g. "Dialog appeared in <window>"); an ambiguous change the
      model scores low-confidence is delivered undescribed, with no
      invented prose.
- [ ] Config round-trip: saving settings and reloading them yields
      identical values for every field, endpoint and key lines
      included (a save that corrupts the config file fails this).
- [ ] Session review: after a session in which failures were induced,
      the failure digest returns them structured — counts by code, the
      recent failures with tool, target, code, and next step — and a
      differently-scoped token querying the same period receives none
      of that session's entries.
- [ ] The audit export renders a 5-action sequence in order with legible
      before/after frames.
- [ ] Twenty captures in the normal path leave the captures cache empty
      and no image files anywhere in the server's directories;
      file-backed captures are deleted on acknowledgement, the rest on
      TTL expiry, and a kill-and-restart leaves the cache swept clean,
      with the health report's cache statistics at zero.
- [ ] Generated-artifact hygiene: after a session exercising transfers,
      trimming, and slot tests, the server's directories hold no
      orphaned generated files — no leftover chunks, intermediates, or
      test artifacts — beyond the audit log and recall index under
      their caps, and the health report's generated-data footprint
      matches what is actually on disk.

## 13. Out of scope

- Agent policy and operator workflows (§2.2) — including any specific
  operator's system-management tooling, projects, or machine names.
- Host configuration (elevation policy, scheduled-task setup, auto-logon,
  power/lock) — the operator's separate document; the tool requests and
  changes none of it.
- Hardcoded per-application fixes; recurring app behavior is per-app
  profile data (§6.2).
- Multi-machine federation or relay; the server serves its own machine.
- Crossing the lock screen or the UAC secure desktop — no legitimate
  mechanism exists, and the tool does not pretend otherwise; it reports
  the state honestly when it encounters them.
- Recording operator input for any purpose.
- A dedicated reranker model slot — considered and deferred. The
  server's retrieval workloads (semantic recall §9.7, element finding)
  are small-N and already ordered by measured signals or served by the
  decision slots. If recall quality ever requires it, a
  reranker bolts onto §9.7 as an option over the same provider
  plumbing; it is not a slot, and builders should not add one on spec.

## 14. Build order (integrated)

1. Core surface (§4) with permission profiles (§6.1–6.2) and basic token
   auth, protected paths
   (§6.4), the capture lifecycle (§9.6), and the audit log (§10, text
   form). The wall and the capture discipline go in with the tools they
   govern, not after them.
2. Foreground truth (§5.2) and wait primitives (§5.1).
3. Live display enumeration (§9.1) — before any long-running deployment.
4. Coexistence set: activity gate (§7.1), indicator (§7.2), operator
   override (§7.3), stuck-input failsafe (§7.4), control arbitration
   (§7.5) — before the agent shares a desk with its operator or a second
   client exists.
5. Accuracy set: act-by-reference (§8.1), delivery methods (§8.2),
   paste-text (§8.3), set-of-marks (§8.4).
6. Efficiency set: event subscriptions (§5.3), snapshot diffing (§8.5),
   action batching (§8.6).
7. Hardening: scoped tokens (§6.3), transfer integrity (§11), visual audit
   frames (§10), health report completeness (§9.3).
8. Options: the four cloud model slots (§9.5) — last, and off by default.
9. Semantic recall (§9.7) and the browser module (§4.9), each behind
   its own operator switch.

Builder process note: during development iterations, the operator's
existing settings are **preserved** across rebuilds and reinstalls —
take a backup copy of the configuration before a rebuild, and restore
it after; a rebuild never resets the operator to defaults.

## 15. Tool improvement program (Prompts 1–12)

The 89-tool surface grew from 70 by a twelve-prompt program
(2026-12-13, requested by the operator, authored from a day of
live client use). Every prompt ran under global constraints that
remain in force for future work:

1. **Server-side only** — no client wrappers, scripts, scheduled
   tasks, or other external infrastructure.
2. **Backward compatible — coexistence, not overwrite.** No tool
   removed or renamed; no existing argument changed meaning. New
   behavior arrives alongside the old (new tools, optional
   arguments, additive response fields, config-gated modes), and
   parallel paths are two facades over one implementation with a
   parity expectation between them. Deprecation is expressed in
   descriptions, never by removal. The one deliberate overwrite is
   the default glow policy (§7.2, Prompt 12), which is itself
   config-reversible to the legacy behavior.
3. **Profile gating parity.** Read-only tools work under
   `observe`; acting/executing/writing tools refuse under
   `observe`, and exec-class tools under `guided` too, exactly
   like their existing siblings. Each tool states its gating in
   its description.
4. **Audit everything; no lifecycle leaks.** New tools audit like
   existing ones; acting tools never leave an operation, overlay,
   or preview active after returning or after disconnecting.
5. **Structured, typed results.** Typed fields over prose;
   fully-typed input schemas (Prompt 10 enforces mechanically).
6. **Verify live.** Unit tests necessary, live checks on the
   running server sufficient; report actual output, and confirm
   the tested build is the listening process.
7. **Operator standing rules.** Test writes only to harmless jail
   paths; never disrupt the foreground session during tests;
   always end operations begun.

Each subsection below records the problem, the behavior as built
(the normative statement going forward), where it lives in code,
and its verification. Section references point at the chapter
that owns the standing rule.

### 15.1 Prompt 1 — server-side element search (`find_element`)

Problem: a deep tree forced a capped `list_elements` dump and
client-side filtering. As built (§4.3): server-side AND-criteria
search with live refs, read-only under every profile. Code:
`uia.rs` (bounded walk issuing refs only for matches),
`server.rs` dispatch arm. Verified by unit tests over the
match/filter logic and live search against a real window.

### 15.2 Prompt 2 — capture-scoped coordinates (`capture_id`)

Problem: coordinates were interpreted against the most recent
screenshot, so any intervening capture silently moved the frame.
As built (§4.1): every capture registers a typed `capture_id`
frame (file-backed captures reuse the cache id); pointer tools
accept `capture_id` and refuse expired/unknown/mismatched ids
with `STALE_CAPTURE`. The implicit most-recent-screenshot path is
unchanged for clients that never pass an id. Code: `captures.rs`
registry, `server.rs` coordinate resolution.

### 15.3 Prompt 3 — longer-lived, identity-based refs

Problem: refs died with the snapshot, and `STALE_REF` after any
UI change made long flows brittle. As built (§4.3): 15-minute
ref TTL, then identity re-resolution (AutomationId → tree path →
unique name+type+rect), config- and per-call-gated, ambiguous
matches refusing. Code: `uia.rs` identity store and re-resolve
chain, `config.rs` `refs_allow_re_resolve`.

### 15.4 Prompt 4 — region screenshots at native resolution

Problem: small targets needed full-monitor captures downscaled
past legibility. As built (§4.1): `region` targeting in real
pixels with virtual-desktop clipping, explicit out-of-bounds
errors, and the actual clipped rect reported. Code:
`captures.rs`/`capture.rs` region path, `screenshot` arm.

### 15.5 Prompt 5 — a job model (`job_*`)

Problem: `exec` blocks, so multi-minute work (DISM, SFC,
installers) needed polling hacks. As built (§4.4): background
jobs with ids, state polling, cursor-based output, listing, and
tree kill; start is exec-class full-only, reads are observe-safe.
Code: `jobs.rs`, dispatch arms, `READ_ONLY` classification
(job_poll/job_output/job_list).

### 15.6 Prompt 6 — pollable events (`events_since`)

Problem: push-only subscriptions gave a client that reconnected
or lagged no catch-up path. As built (§5.3): a sequenced,
bounded (newest 1000, in-memory) event log with cursor-based
polling and explicit truncation signalling. Code: `events.rs`
retention log, `events_since` arm.

### 15.7 Prompt 7 — generalized `batch`

Problem: only input sequences could batch; mixed read/act flows
paid a round-trip and re-gating per step. As built (§8.6): any
tool as a step through the recursive dispatch path, so parity
with direct calls is structural, not reimplemented; all-readonly
batches run under `observe`. Code: `server.rs` `batch` arm and
the `batch_all_readonly`/`step_result_value` helpers.

### 15.8 Prompt 8 — structured PC-health tools

Problem: health questions (processes, services, update state,
event logs) needed shell scraping with fabricated-looking
values. As built (§4.4): seven native read-only tools over
Win32/registry/WMI/COM, honest nulls and explicit unavailable
objects instead of invented numbers. Code: `sysinfo.rs`
(Toolhelp processes, drive/volume APIs, SCM, registry, WMI,
hardcoded-WUA-CLSID COM activation).

### 15.9 Prompt 9 — file maintenance tools

Problem: no server-side file search/stat/size inside the jail.
As built (§4.6): `find_files`, `file_stat`, `dir_size`, all
jail-bounded and read-only. Code: `files.rs`.

### 15.10 Prompt 10 — typed schemas, structured results, atomic writes

Problem: untyped schema arguments (`tab`, `options`), JSON
double-parsing by clients, a duplicate window-list tool, and
torn in-place writes. As built:

- **Typed schemas.** Every property in every tool's input schema
  carries an explicit `type` (or a union for `tab`:
  string target-id | integer index; and for `verify_state`
  `options`: string array | string map). Accepted values did not
  change — annotation only. A unit test
  (`schema_audit_every_property_typed`) iterates the full tool
  list and fails on any untyped property, so regressions are
  mechanical failures.
- **Structured results.** Any result whose text block parses as
  a JSON object or array is ALSO returned as MCP
  `structuredContent`, byte-identical text retained for
  text-only clients; error results are never mirrored. Tool
  definitions declare `outputSchema` for fixed-shape results
  (precise shapes for core tools, generic object schemas
  elsewhere; `screenshot` (image plus text) and `shell_list`
  (a bare JSON array, which pre-2026-07-28 peers cannot carry as
  an outputSchema) declare none).
- **Alias deprecation.** `window_list` is marked deprecated in
  its description ("Alias of list_windows; use list_windows");
  documentation points at `list_windows` only. Not removed.
- **Atomic writes.** `write_file` `atomic`/`backup` (§11).

Code: `server.rs` (`add_structured_content` at the `call_tool`
funnel, `output_schema_for`, audit test), `files.rs` atomic path.

### 15.11 Prompt 11 — cloud model slots: self-tests, telemetry, caching, budgets

Problem: slot health was invisible (all tests null), identical
questions paid repeatedly, and nothing bounded spend. As built
(§9.5): `verify_slots` live probes plus startup probes, exact-
match reply cache, per-minute/per-operation budgets with
`BUDGET_EXCEEDED`, per-result telemetry, and the fail-closed
password privacy guard on automatic escalation. The usage
doctrine this serves is recorded in §9.5. Code: `escalation.rs`
(WinRT HTTP is serialized and its MTA anchored on the main thread
with per-thread apartment init — a process-wide Once left the
cached HttpClient activation factory dangling after short-lived
threads exited, crashing the process; cache/budget/telemetry
infrastructure inside the three chain
functions; `test_slot` probes bypass cache and budgets),
`state.rs` `OpState.esc_calls`, `uia.rs` `focused_password`,
`events.rs` narration accounting, `main.rs` startup probes.
Note: the slot count is four (`vision`, `decision_text`,
`decision_image`, `embedding`), matching `SlotKind::ALL`.

### 15.12 Prompt 12 — glow only during input, with hint banner

Problem: the glow lit for everything, including reads that
cannot disturb the operator, so it warned about nothing. As
built (§7.2): `overlay_mode` (`input_only` default | `always` |
`off`) with `overlay_enabled` precedence, the physical-input
tool classification, the top-centre cancel/pause hint banner
rendered from the configured hotkey and tied to the glow
lifecycle (including inside screenshots during input, where the
frame itself stays hidden), `[overlay] input_hint_banner`
toggle, GUI exposure beside the existing overlay settings, and
the typed `operation_status` glow fields. Code: `overlay.rs`
(policy in the poll loop, banner window beside the operating
popup), `state.rs` `InputActiveGuard`, `server.rs` dispatch
classification and status fields, `config.rs`, `gui.rs`.

### 15.13 Settings & overlay UI overhaul

One design language across the settings window and every
operator-facing surface; behaviour and tool surface unchanged
(89 tools; no config key renamed; no default changed):

- Settings (`gui.rs`): seven tabs (General, Profiles & Access,
  Control & Presence, Overlay & Feedback, Cloud Models, Privacy
  & Audit, Advanced) from one registry — `SECTIONS` plus
  `SETTING_META` (60 settings; EN/JA label, description, tooltip;
  registry tests enforce exact inventory cover and tooltip text).
  Ctrl+Tab / Ctrl+Shift+Tab cycle tabs; every row is label +
  muted description + right-aligned control with units on
  numerics, the label column capped so descriptions wrap.
  Group frames fill the available width, keeping a bounded
  frame at any window size. Open/close without Save leaves
  the config file byte-identical.
- Part B rows bind pre-existing keys that had no UI: presence
  gate idle window, handoff idle threshold/timeout/cooldown,
  operation idle auto-off, escalation trim threshold, model
  cache TTL/entries, per-minute and per-operation call budgets,
  audit frame/log and capture retention bounds, protected
  mass-operation count/bytes, transfer chunk size and resume
  window, file roots, default input method, capture backend.
  Deferred (still constants): job retention/TTL, recall index
  cap, events internal cap, input-method profiles map, protected
  tier path lists.
- Surfaces: thin inset glow frame in the calm blue accent
  (amber/red semantics kept); top-centre dark-glass hint pill
  with status dot, two lines (cancel hint, then the pause
  hotkey) so the pause hint never ellipsises; operating popup
  in the same pill family; preview card at the top-right of
  the primary screen with a Preview header and an in-flight
  shimmer (it sat bottom-right briefly during the overhaul and
  was moved back); handoff prompt restyled to the same palette
  (blue Proceed, red Cancel, accent inner frame).
- `winmuse settings` launch fix: the main thread no longer
  initialises COM as MTA before the settings branch, so
  winit's STA `OleInitialize` cannot fail with
  `RPC_E_CHANGED_MODE` (WinRT init runs below the branch;
  worker threads init their own apartments).

## Appendix A. Result and refusal codes

Every refusal or degraded result carries one of these codes, so a
client can act on it without parsing prose. The list is closed: a
builder does not invent new codes without extending this table.
**No exit path is exempt:** every tool result carries its code block,
including early exits — read-only results, the suspended and
permission-denied refusals, presence-gate refusals, and cancellation
exits. A result returned without its code block is a defect, whatever
path produced it.

| Code | Meaning | Legitimate next step |
|---|---|---|
| `user_active` | The activity gate (§7.1) refused input: the operator used the machine recently, or the session is locked (§7.1). | Wait for idleness or unlock, or retry with `confirm_takeover`. |
| `user_declined_handoff` | The operator present at the PC clicked Cancel on the handoff prompt (§7.2); the pending input call failed with this typed error, no input was delivered, and the operation is marked declined. | Stop asking for now; do not retry the input unchanged. Non-input tools still work in the operation. |
| `suspended` | The operator has suspended agent input (§7.3). | Read-only work continues; wait for the operator to resume. |
| `controlled_by_other` | Another client session holds the input lock (§7.5); the holder is named. | Wait, or work read-only. |
| `stale_ref` | A reference, mark, or display target no longer resolves (§8.1, §8.4, §9.1). | Take a fresh snapshot or capture. |
| `protected_path` | The §6.4 wall refused a file operation; the tier is named. | Tier 1 may pass with an explicit per-call override; Tier 0 never passes. |
| `permission_denied` | The active profile or token scope forbids the action (§6.1, §6.3). | Do not retry unchanged; the operator must widen the profile or token. |
| `foreground_mismatch` | Input was delivered but the intended target did not hold the true foreground (§5.2); the actual owner is named. | Re-focus the target and verify, or use a non-foreground delivery method (§8.2). |
| `degraded` | The action completed with a named capability degraded (e.g. the GDI capture fallback, §9.3). | Proceed knowing the limit, or wait for the capability to recover. |
| `module_unavailable` | An optional module (browser §4.9, a model slot §9.5) is disabled, unconfigured, or unreachable. | Use the fallback path the spec names for that module. |
| `timed_out` | A wait or command exceeded its timeout (§5.1, §4.4); the result carries the final state or partial output. | Inspect the returned state and decide; do not blind-retry. |
| `focus_expired` | The holder's focus/lock lease lapsed under the 45-second inactivity auto-cancel (§7.5). | Re-acquire explicitly; the interrupted sequence is not resumed. |
| `stale_capture` | A `capture_id` frame expired or no longer matches the request (§4.1, Prompt 2). | Take a fresh screenshot and use its `capture_id`. |
| `budget_exceeded` | The escalation per-minute budget refused a model call (§9.5, Prompt 11); local fallbacks continue where they exist. | Proceed locally, or wait for the window to slide. |
| `invalid_request` | Arguments are malformed or fail validation (e.g. `find_element` without criteria, an unknown `verify_slots` slot, `event_log_query` log/since). | Fix the arguments as the message names them; do not retry unchanged. |
