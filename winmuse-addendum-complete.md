# winmuse — Addendum (Consolidated)

**Status:** The single addendum to the winmuse core build, consolidating
Add-On Supplement v1 (Parts A and B) and Add-On Supplement 2 (Part C) into
one document. The two supplements remain on file as the record of how the
additions arrived; this is the addendum of record. The integrated build
document (`winmuse-complete-build-spec.md`) folds the core and this entire
addendum into one build specification.

**Scope rules (unchanged from the core):**

- Universal and comprehensive. No machine-specific facts are baked in: no
  hardcoded IPs, drive paths, monitor layouts, or app-specific workarounds.
  Anything machine-derived becomes a generic mechanism or a config option.
- Agent policy (file placement, install ledgers, iteration retention,
  operating rules) lives in agent instructions, never in this tool.
- Each feature ships with its acceptance check. A feature is not done until
  its check passes live.
- Host configuration (elevation policy, auto-logon, power/lock settings)
  is the operator's business and lives in a separate document
  (`winmuse-host-setup.md`). It is not part of this build spec; build
  nothing for it.

---

## Part A — Priority additions

### A1. Wait primitives

Server-side waiting, so a client agent never has to poll screenshots in a
loop to notice that something finished.

New tools:

- `wait_for_window` — a window matching a title/process appears or closes.
- `wait_for_text` — text (OCR or UIA) appears or disappears in a region or
  window.
- `wait_for_change` — a screen region's pixels change (or stop changing for
  N seconds: "settled").
- `wait_for_process` — a process starts or exits.

All take a timeout and return what satisfied the condition (or a timeout
result that includes a fresh capture). Waits are cancellable by the client.

**Acceptance:** with a slow-loading app, one `wait_for_text` call returns
when the target text appears; the client issues no screenshot calls in
between. A wait that times out returns a capture of the final state.

### A2. Foreground truth + input confirmation

- Every snapshot/capture result includes the **actual foreground window**
  (process + title) at the moment of capture.
- Every input action result reports whether the intended target window held
  the true foreground when the input was delivered, and flags a mismatch
  instead of reporting plain success.

**Acceptance:** with window B deliberately covering/focused over target
window A, an input action aimed at A reports the focus mismatch and names
B as the true foreground owner.

### A3. Operator override (tray + hotkey)

- Tray icon state is honest at a glance: **idle**, **agent acting**,
  **suspended**, plus the last action taken (tooltip / menu).
- A configurable global hotkey **suspends agent input instantly**; input
  calls return a distinct `suspended` error while suspended. A second press
  (or tray menu) resumes.
- Suspension never kills the server and never blocks read-only tools
  (capture, UIA snapshot, health) unless configured to.

**Acceptance:** press the hotkey mid-sequence; the next input call fails
with `suspended`, captures still work, and the tray shows the suspended
state until resumed.

### A4. Visual audit log

- Extend the existing audit log: each **action** entry records a small
  before-frame and after-frame (downscaled JPEG) alongside the action and
  its result.
- Frames are stored next to the log with a retention cap (count or days,
  configurable); text-only/read-only calls log no frames by default.
- A log-viewing export (single HTML file, frames inline) renders the log as
  a visual replay.

**Acceptance:** run a 5-action sequence, export the log, and the HTML shows
all 5 actions in order with legible before/after frames.

### A5. User-activity gate (presence-aware control)

Computer use must never fight the person sitting at the machine. Before a
GUI input sequence begins, the server checks for recent local user
activity (keyboard/mouse input recency, e.g. via last-input timing).

- **Modes (configurable, per server or per session):**
  - `auto` (default): if user input was detected within the idle threshold
    (configurable, default 60 seconds), the input call does **not**
    proceed. It returns a distinct `user_active` result, and control is
    taken only when the caller confirms the takeover (an explicit
    `confirm_takeover` on the retry) or activity stops.
  - `always_confirm`: every input sequence after any detected activity
    requires the confirmation step.
  - `off`: no gate (operator's choice, e.g. an unattended machine).
- Read-only tools (capture, UIA snapshot, health) are never gated.
- The gate decision and any confirmed takeover are written to the audit
  log (A4).
- This is a generic mechanism: the signals, the threshold, and the modes
  are configuration — no machine- or person-specific presence heuristics
  are built in.

**Acceptance:** move the mouse, then immediately issue a click: in `auto`
mode the click is refused with `user_active`. Retry with the takeover
confirmation: the click lands. Wait past the idle threshold with no local
input and issue a click: it lands with no confirmation needed.

### A6. On-screen agent-activity indicator

While the agent is delivering input, the screen shows it — so the person
at the machine can see at a glance that the computer is being driven and
should not be interrupted.

- A visible highlight (e.g. a colored border frame on the active
  display(s), or an equivalent overlay) appears when an agent input
  sequence starts and disappears shortly after it ends.
- The indicator names the controlling client/session where the surface
  allows it (overlay text or tooltip).
- It renders on the display(s) being acted on, enumerated live (B4) —
  never from a cached display list.
- Configurable: on/off, color, and linger time. It is an overlay only: it
  never takes focus and never receives input.

**Acceptance:** start an input sequence on a second monitor: the highlight
is visible on that monitor for the duration and clears afterward, focus
never leaves the target window, and the audit log (A4) shows the same
sequence the indicator marked.

---

## Part B — Supporting additions

### B1. Act-by-reference with staleness reporting

UIA snapshots issue element references. Action tools accept a reference in
place of raw coordinates. If the element has moved, changed, or vanished,
the result is an explicit `stale_ref` error — never a click at the old
coordinates.

**Acceptance:** snapshot a window, move the window, act on a ref: the
server either resolves the element at its new position or returns
`stale_ref`; it never clicks the original coordinates blindly.

### B2. Selectable input delivery methods

Input actions accept a `method` option: `sendinput` (default), `uia`
(accessibility patterns), or `message` (window messages). The result names
the method actually used. Per-app profiles may set a preferred method;
profiles stay data, not code.

**Acceptance:** the same click issued with each of the three methods
reports the method used, and a profile-level preference is honored without
code changes.

### B3. Paste-text as a distinct action

`paste_text` (clipboard-mediated, one operation, restores the prior
clipboard contents afterward) is a separate tool from `type_text`
(keystroke-by-keystroke). Guidance in the tool description: long text →
paste; short text and shortcuts → type.

**Acceptance:** pasting a 1,000+ character string lands exactly once,
byte-identical, and the user's previous clipboard content is restored.

### B4. Live display enumeration

Monitor layout is enumerated fresh on every capture call — never cached
for the life of the process. If the layout changed since the previous
capture, the result flags `display_layout_changed` and includes the new
layout.

**Acceptance:** change the display configuration (or disconnect a monitor)
between two captures; the second capture reflects the new layout and
carries the change flag.

### B5. Occluded-window reading

`read_window` returns a window's UIA tree and text content even when the
window is covered by another window. (Pixel capture of a covered window is
explicitly out of scope — it can only ever show the covering app.)

**Acceptance:** cover a text-bearing window completely with another app;
`read_window` still returns the covered window's text.

### B6. Capability health report

One call reports what is actually live: capture backend in use (WGC vs GDI
fallback), per-monitor capture status, UIA health, input methods
available, server version, and config in effect. Degraded capabilities are
reported as degraded, not hidden.

**Acceptance:** force the GDI fallback; the health report names GDI as the
active backend while the server keeps working.

### B7. Rich clipboard

Clipboard get/set supports three formats: text, image (PNG), and file
list. Getting the clipboard reports which format was present.

**Acceptance:** copy an image in an app, read it back through the tool as a
PNG; copy files in Explorer, read back the same file list.

### B8. Optional vision escalation (settings-controlled)

Local OCR stays the only OCR engine in the core. As an option, when local
OCR confidence is low or a find-text search misses, the server may pass the
relevant screen **region** (never the full screen by default) to a vision
model for a second read. This is entirely a settings feature:

- **Settings (tray app settings page + config file):**
  - `vision_escalation.enabled` — on/off, **default off**.
  - `vision_escalation.endpoint` — an OpenAI-compatible vision endpoint
    URL, entered by the operator. No provider is built in or endorsed.
  - `vision_escalation.model` — model name at that endpoint.
  - `vision_escalation.api_key` — stored in Windows Credential Manager,
    never in the config file, never in logs.
  - `vision_escalation.triggers` — any of: on low OCR confidence, on
    find-text miss, manual-only (the client must ask explicitly).
  - `vision_escalation.region_only` — default on: only the region that
    failed local OCR is sent.
- Escalated results are marked as vision-sourced in the tool result and in
  the audit log, so estimated coordinates are never confused with OCR's
  measured ones.
- With the setting off (or no endpoint configured), behavior is exactly
  the local-only core — no network calls, no degraded mode.

**Acceptance:** with escalation off, a find-text miss returns a plain miss
and the server makes no network calls. Turn it on with a configured
endpoint, repeat against text local OCR cannot read (e.g. a stylized game
font): the result returns the text, marked vision-sourced, and the audit
log records the escalation.

---

---

## Part C — Robustness additions

### C1. Stuck-input failsafe

If a client disconnects, crashes, or goes silent mid-action, the server
releases every held input on its own.

- The server tracks all currently held keys and mouse buttons per client
  session.
- A client heartbeat (or transport liveness) is monitored; on disconnect
  or a configurable silence window (default 10 seconds), the server
  releases **all** held inputs for that session and logs the release to
  the audit log.
- An explicit `release_all_inputs` tool is also exposed for clients to
  call defensively.

**Acceptance:** start a drag (button held), then kill the client process
without releasing: within the silence window the button is released
server-side, the pointer is free, and the audit log records the failsafe
release.

### C2. Control arbitration (single-driver lock)

Only one client session drives input at a time.

- The server grants an **input lock** to one client session; the holder is
  named in the health report (B6), the tray state (A3), and the on-screen
  indicator (A6).
- Input calls from a non-holder return a distinct `controlled_by_other`
  result naming the current holder — they are never interleaved with the
  holder's input.
- The lock is released explicitly, on disconnect (with C1's failsafe), or
  on a configurable idle expiry. Read-only tools are never locked.
- The operator override (A3) outranks every lock holder.

**Acceptance:** connect two clients; client 1 takes the lock and clicks
successfully; client 2's click returns `controlled_by_other` naming
client 1; after client 1 releases, client 2's click lands.

### C3. Set-of-marks captures

A capture mode that makes screenshots directly actionable.

- `capture` gains a `marks` option: the server overlays numbered boxes on
  the UIA elements found in the captured region and returns the capture
  plus a map of mark number → element (name, role, bounds, ref per B1).
- Actions accept a mark number from the most recent marked capture in
  place of coordinates; stale marks resolve or fail exactly like refs
  (B1's `stale_ref` discipline).
- Marks are drawn on a copy for the client; the operator's actual screen
  is never drawn on (A6's indicator is the only operator-facing overlay).

**Acceptance:** take a marked capture of a dialog; click a button by its
mark number; the correct button activates, and the mark map in the result
matches the elements visibly numbered in the image.

### C4. Event subscriptions

The general form of A1's wait primitives: subscribe once, be told.

- A client may subscribe to: window opened / closed, foreground changed,
  display layout changed (B4), process started / exited, and region
  changed (with a change threshold).
- Events are pushed to subscribed clients as they occur; each event
  carries the same facts a poll would have returned (window identity,
  foreground owner, new layout).
- Subscriptions are per-client, listed in the health report, and dropped
  on disconnect.

**Acceptance:** subscribe to foreground-changed, then switch apps by hand:
the client receives one event per switch, naming each new foreground
window, with no capture or poll calls in between.

### C5. Snapshot diffing

UIA snapshots can be large; agents usually need only what changed.

- `uia_snapshot` gains a `diff` mode: against the client's previous
  snapshot of the same window, the server returns only elements added,
  removed, or changed (name, state, bounds, value).
- A diff result states the base snapshot it was computed against; a
  missing or mismatched base returns a full snapshot instead of an error.

**Acceptance:** snapshot a window, change one control's state, request a
diff: the result contains that control's change and does not re-send the
unchanged tree.

### C6. Action batching

Multi-step input as one server-side operation.

- An `input_batch` tool accepts an ordered list of input steps (moves,
  clicks, keys, text, delays, and waits per A1) executed by the server in
  order.
- Execution stops at the first failed step; the result reports per-step
  outcomes, including which step failed and why. Steps after the failure
  do not run.
- A batch counts as one input sequence for the A5 activity gate, the A6
  indicator, and the C2 input lock.

**Acceptance:** run a 5-step batch whose step 3 targets a window that does
not exist: steps 1–2 report success, step 3 reports its failure, steps 4–5
report not-run, and no partial side effects from steps 4–5 are visible.

### C7. Scoped client tokens

The permission profiles (observe / guided / full) are enforced by the
connection credential, not by client good behavior.

- Each issued token carries a maximum profile. A token scoped `observe`
  cannot send input even if the client calls input tools — the server
  refuses with a permissions result.
- The guided profile's app allowlist applies per token where configured.
- Tokens are issued, listed, and revoked from the tray app's settings;
  token values are stored hashed server-side and shown once at issue.

**Acceptance:** connect with an observe-scoped token and call a click: the
server refuses it as a permissions failure while captures from the same
token succeed.

### C8. Transfer integrity and resume

File transfer that is provable and survivable.

- Every completed transfer returns a content hash (e.g. SHA-256) computed
  by the server, so the client verifies byte-exactness against its own
  hash rather than trusting the transfer.
- Transfers above a configurable size are chunked with per-chunk
  acknowledgement; an interrupted transfer can be resumed from the last
  acknowledged chunk within a configurable window instead of restarting.

**Acceptance:** transfer a multi-hundred-MB file, interrupt it mid-way,
resume it: the transfer completes from the interruption point, and the
server's returned hash matches the client's hash of the received file.

### C9. Protected paths — the walled garden

A computer-control layer with file tools must not be able to destroy the
machine it runs on, its operator's recovery options, or itself. The wall
is a generic mechanism with OS-derived defaults — nothing is hardcoded to
a drive letter or a particular machine; all locations are resolved from
the environment (`%SystemRoot%`, `%ProgramFiles%`, `%ProgramData%`, the
system volume, and per-volume enumeration) on the machine it runs on.

**Tier 0 — Never writable. No override exists.** Writes, deletes, moves,
and renames are refused outright, for every profile including full:

- The boot chain: the EFI System Partition's contents (including
  `\EFI\Microsoft\Boot\BCD`), `bootmgr`, and the BCD store wherever it
  lives — damage here means the machine does not start.
- The recovery environment: `\Recovery` and the WinRE image — the
  operator's way back when something else breaks.
- Live registry hives: `%SystemRoot%\System32\config\` (SYSTEM, SOFTWARE,
  SAM, SECURITY, DEFAULT) and every profile's `NTUSER.DAT` / `UsrClass.dat`
  — deleting one destroys the OS configuration or that account's sign-in.
- `System Volume Information` on every volume — System Restore points and
  shadow copies live there; deleting them silently removes the safety net.
- `pagefile.sys`, `hiberfil.sys`, `swapfile.sys` on every volume — these
  are managed through Windows settings, never by file deletion.
- **The server itself:** winmuse's executable, its configuration, its
  token store, and its audit log. An agent must never be able to
  reconfigure its own permissions or erase the record of its actions.

**Tier 1 — Protected. Denied by default; an explicit per-call override
(§ below) may pass, and every override is audit-logged:**

- The rest of `%SystemRoot%` — including System32 and SysWOW64 generally,
  WinSxS (the component store; only DISM may shrink it), `Windows\Installer`
  (the MSI cache; deleting it breaks uninstall/repair of installed apps),
  and the driver store (`System32\DriverStore\FileRepository`).
- `%ProgramFiles%` and `%ProgramFiles(x86)%` — deleting app folders by
  hand orphans services, registry entries, and shared components. Gated,
  not hard-denied: installing software is a legitimate full-profile act.
- Per-machine data under `%ProgramData%` (notably `Microsoft\` subtrees and
  package caches) and the `\Users\Default` template profile.
- Other users' profile folders, and the current profile's credential
  stores: DPAPI master keys (`AppData\Roaming\Microsoft\Protect`), the
  Vault and Credentials folders — destroying these locks the operator out
  of every saved secret on the machine.

**Tier 2 — Operator additions.** Settings let the operator protect any
further paths, at either tier. Nothing operator-specific ships as a
default.

**Mechanics (these decide whether the wall is real):**

- The check applies to file write, delete, move, and rename calls, and to
  file-transfer destinations. **Reads are never blocked** — agents
  legitimately read system files.
- Paths are **canonicalized before checking**: junctions, symlinks, 8.3
  short names, `\\?\` prefixes, and UNC forms are resolved to the real
  target first, so the wall cannot be bypassed by pointing a link into a
  protected folder.
- A refused call returns a distinct `protected_path` result naming the
  tier — never a generic failure.
- Tier 1 overrides: the call must carry an explicit override flag; only
  guided/full profiles may use it (observe never); the operator may set
  Tier 1 to hard-deny in settings, removing overrides entirely.
- Optional **quarantine mode**: Tier 1 deletes move files to a holding
  folder with a restore operation, instead of deleting outright.
- **Mass-destruction guardrail, independent of tiers:** any single call
  that would delete or overwrite more than a configurable count of files
  or total size — or that targets a drive root or a profile root — is
  treated as Tier 1 even in unprotected territory.
- **Honest scope:** the wall governs the file tools. The exec/shell
  channel cannot be reliably policed by path rules (a shell can do
  anything the server's account can), so the wall is defense against
  accidents and direct misuse — layered under the permission profiles
  (C7) and the server's account privileges, not a replacement for them.

**Acceptance:** (1) a delete inside `%SystemRoot%\System32\config` is
refused for a full-profile client, and no override flag changes that;
(2) a junction created in a temp folder pointing into System32 is
canonicalized and the delete through it is refused; (3) a write into
`%ProgramFiles%` without the override is refused `protected_path`, with
the override it succeeds and the audit log shows the override; (4) in
quarantine mode, a Tier 1 delete lands in the holding folder and restores
byte-identical; (5) a recursive delete of 10,000 files in an unprotected
folder trips the mass-destruction guardrail.

### C10. Capture lifecycle — screenshots are destroyed after use

Screenshots are among the most sensitive data the server touches and the
easiest to accumulate silently. The rule: **a capture exists only as long
as it is needed, and the server can prove none are piling up.**

- **In-memory by default.** Captures are delivered to the client inline
  and are not written to disk at all in the normal path. Once the response
  completes, the server holds no copy.
- **A bounded cache for the exceptions.** Where a capture must exist as a
  file (very large captures, marked captures awaiting action, transfers),
  it lives in one dedicated captures cache directory — never scattered —
  as a named capture with an ID, and is governed by all of:
  - **Delete on acknowledgement:** the client confirms receipt (or acts on
    the capture), and the server deletes the file immediately.
  - **TTL expiry:** any capture not acknowledged within a configurable
    time-to-live (default 15 minutes) is deleted automatically.
  - **Size cap with LRU eviction:** the cache has a configurable maximum
    total size; the oldest captures are evicted first when it is hit.
  - **Startup sweep:** leftovers from a crashed or killed server are
    cleared (or expired per TTL) when the server next starts — a crash
    must not become a permanent archive.
- **Explicit release:** a `discard_capture` tool lets a client release a
  capture the moment it is done with it, without waiting for the TTL.
- **The one deliberate exception is the audit log's frames** (Supplement 1,
  A4): downscaled before/after frames are retained under that feature's
  own configurable retention cap — bounded, visible in settings, and the
  only screenshots the server keeps on purpose.
- **Visibility:** the capability health report (Supplement 1, B6) includes
  capture-cache statistics — current count, total bytes, oldest capture
  age — so accumulation is observable, not a matter of trust.
- Honest note: deletion is ordinary file deletion. On modern SSDs,
  overwrite-style "secure erase" of individual files is not meaningful,
  and the spec does not pretend otherwise; the protection here is
  *non-accumulation* — sensitive images not existing at all — plus the
  bounded, operator-visible audit exception.

**Acceptance:** (1) take 20 captures in the normal path: the captures
cache stays empty and no image files appear anywhere in the server's
directories; (2) force file-backed captures, acknowledge half: exactly
those are deleted immediately, and after the TTL passes the rest are gone
too; (3) kill the server mid-capture, restart it: the startup sweep
leaves the cache empty; (4) the health report's cache statistics return
to zero and match the directory's actual contents.

---
---

## Consolidated build order (suggested)

**Part A first, in its order** (waits, foreground truth, live display
enumeration, the activity gate + indicator pair, operator override, visual
audit log), **then the load-bearing Part C items** (C1 stuck-input
failsafe, C9 protected paths, C2 control arbitration, C10 capture
lifecycle), **then the efficiency items** (C6 action batching, C3
set-of-marks, C4 event subscriptions, C5 snapshot diffing), **then the
hardening items** (C7 scoped tokens, C8 transfer integrity), with the
remaining Part B items (B1, B2, B3, B5, B6, B7, B8) in any order — each is
independent.

## Explicitly out of scope

- No agent policy or user-specific operating rules in the tool.
- No per-application hardcoded fixes; recurring app behavior belongs in
  per-app profiles (data) via B2's method preference.
- No changes to the core capture, UIA, exec/shell, file-transfer, or MCP
  surface beyond the additions above.
- No multi-machine federation or remote relay: the server serves the
  machine it runs on.
- No recording of operator input for training or analytics; the audit log
  records agent actions only.

---

## Appendix S — Sanitation pass (include in the build)

**Scope note:** unlike the rest of this addendum, this appendix is a
one-time hygiene pass over a build that was developed alongside other
projects. It ships with the addendum because the current build needs it;
a from-scratch build that never absorbed legacy material has nothing to
sanitize. Run it once, review the report, and it is done.

The following is a ready-to-run prompt for Muse Code in the winmuse
repo:

---

Your task: **sanitize the winmuse codebase.** winmuse is a universal,
publishable product. During development it absorbed references to the
developer's earlier, unrelated projects and to one specific machine. A
leftover reference to an old "python-bridge" has been spotted in the
settings. Assume there are more. Find all of them and remove or generalize
them. Do not change winmuse's features, behavior, or architecture — this is
a cleanup of names, defaults, comments, and configuration, nothing else.

## 1. Audit the whole repo

Search **everything**: source code, config files and their default values,
settings-page strings, comments, doc files, examples, test fixtures, and
build scripts. Search case-insensitively for at least:

- Bridge and harness legacy: `python-bridge`, `python_bridge`, `bridge`,
  `pc-harness`, `pc_harness`, `harness` (when it refers to a prior
  project rather than a generic concept), `daemon.js`, `worker.cs`,
  `MediaBridge`, `Phone Bridge`, `Pi relay`, `Pi Desktop`
- Prior projects and agents: `System Manager`, `SystemManager`,
  `Desmond`, `Roundtable`, `Strata`, `Caveling`, `Agent Dashboard`,
  `Pomodoro`
- Machine and person specifics: `DESKTOP-LH01DDI`, `Denver`, `Admin`
  (as a username in paths), `Denve`, `100.111.159.114`, any other
  `100.x` Tailscale address, `D:\Tools`, `D:\Knowledge`, `E:\Projects`,
  `F:\`, port `18789`, `KVM`, `FFXIV`, `Final Fantasy`
- Secrets and identifiers: anything that looks like a real token, API
  key, password, machine ID, or account name committed as a default or
  example value.
- Any other string that only makes sense on the original developer's
  machine or in their earlier work. Use your judgment; when in doubt,
  list it in the report (§3) rather than silently keeping it.

## 2. Disposition for each hit

- **Legacy config/settings entries** (like the python-bridge reference):
  delete the entry, its default value, its settings UI row, and any code
  that reads it. If real functionality was hiding behind the legacy name,
  re-expose it under a generic name with a neutral default — and flag it
  in the report as load-bearing.
- **Hardcoded machine values** (paths, IPs, ports, monitor assumptions):
  replace with the generic mechanism — environment variables, OS APIs,
  discovery, or a config option with a neutral default (loopback binding,
  no assumed drive letters, live display enumeration).
- **Names in code, comments, examples, and docs:** rename or rewrite to
  generic terms (`example`, `sample-app`, `user`). Example configs must
  read correctly to a stranger installing winmuse fresh.
- **Test fixtures** built from real machine state (real window titles,
  real paths, real process lists): replace with synthetic fixtures.
- Do not rename anything that is a genuine public interface of winmuse
  itself without flagging it in the report first.

## 3. Deliverable: sanitization report

End your work with a report in the repo at `SANITIZATION-REPORT.md`:

- Every hit found: file, line, the string, and its disposition —
  `removed`, `generalized` (say to what), or `kept` (only with a written
  justification that it is generic and belongs in a universal product).
- A final section: anything you were unsure about, listed for the
  operator to decide, left unchanged.

## 4. Verification (all must hold)

- The full build passes and the existing test suite passes.
- A fresh case-insensitive search of the repo for every term in §1 comes
  back clean (excluding the sanitization report itself, which may quote
  the terms as findings).
- The settings page and the default config contain no legacy entries —
  walk the settings UI strings explicitly and confirm.
- `git diff --stat` shows changes confined to names, defaults, comments,
  docs, fixtures, and dead-config removal — no feature or behavior
  changes. If you believe a behavior change is unavoidable, stop and put
  it in the report's unsure section instead of making it.

Do not commit; leave the working tree and the report for review.
