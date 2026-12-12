# winmuse — Addendum 3 (final delta)

**What this is:** every addition and change made to the complete build
document (`winmuse-complete-build-spec.md`) after Addendum 2 — the
four-slot simplification, the five review additions, the browser-module
clarification, and the corrections pass of 2026-12-11. Where this
addendum and Addendum 2 conflict, this addendum wins. The complete build
document already contains all of it; this file is the delta of record
for reconciling an implementation built from Addendum 2.

---

## 1. The model slots, final form (replaces the §9.5 slot design)

Local deterministic perception is the first resort and the core's only
machinery: UIA and OCR return *measured* coordinates and text, and
**grounding is the server's own job** — there is no grounding model.
The cloud escalation has exactly four slots, each a real model category
in the provider's catalog. No model runs on the operator's machine.

- `escalation.vision_model` — a chat **vision model** (text+image →
  text). Hard reads: text OCR cannot recover, scene questions,
  verification of what a region shows, and document pages that defeat
  local OCR. Fires on OCR low confidence / miss, or explicit client
  request.
- `escalation.decision_model` — a **non-image decision model** (text →
  decisions): classification, scores, yes/no judgments with calibrated
  probabilities over *text state* (UIA trees, command output, log text)
  for fast verification inside action loops.
- `escalation.image_decision_model` — an **image decision model**
  (text+image → decisions): visual yes/no and choice questions over
  screen regions, and **box questions** ("where in this image is the
  described thing" → bounding box + confidence). The box answer is the
  pixel-grounding fallback for structureless surfaces (canvas, games)
  where UIA/OCR have nothing to measure: click point is the box center,
  and box output is marked model-estimated, never measured.
- `escalation.embedding_model` — an **embedding model**, powering
  semantic recall.

Shared settings: `escalation.enabled` (default off; a slot left
unconfigured while escalation is on is simply off for that slot);
`escalation.provider` — OpenRouter, base URL prefilled and changeable to
any OpenAI-compatible endpoint; `escalation.api_key` in Windows
Credential Manager only; live per-category model pickers (chat models
from `/models`, decision models by filtering for decision outputs split
by image input, embedding models from the embeddings catalog; manual ID
entry always available); `escalation.triggers`;
`escalation.region_only` (default on).

**Removed slots — do not build them.** There is no System-1 grounding
slot, no document-OCR slot, and no distillation slot; they named tasks,
not model categories. **Document reading:** local OCR first, the vision
slot is its escalation. **Result trimming:** oversized tool results are
trimmed deterministically by the server itself (filtered by role,
visibility, and relevance; raw retrievable on request; trimmed output
marked); an operator option (`escalation.assist_trimming`) may route
trimming through the configured vision model — a setting on an existing
slot, not a slot.

**Decision-slot behavior** is unchanged from Addendum 2's D6 as split by
this addendum into the two decision slots above: probability-scored
results in the tool result and audit log, advisory only, fallthrough to
ordinary verification on low confidence or provider failure. **Change
narration** is a consumer of the image decision slot. Capability records
(D5) and the per-slot test connection (D7) are unchanged and apply to
all four slots.

**Per-slot custom endpoint (new).** Each slot's settings tab carries its
own endpoint field, defaulting to the shared provider base URL. An
operator may point any single slot at a different provider or a local
OpenAI-compatible endpoint without moving the others — the embedding
slot at one provider and the vision slot at another is a supported
configuration. A slot with a custom endpoint uses its own API key field
(also Credential Manager only); its picker, capability record, and test
connection all run against the endpoint actually configured for that
slot.

**Model identifications:** the named models anywhere in the documents
are reference examples only. Nothing model-specific is hardcoded;
capability records govern what each slot accepts.

## 2. Appendix A — result and refusal codes (new)

Every refusal or degraded result carries one of these codes, so a client
can act on it without parsing prose. The list is closed: a builder does
not invent new codes without extending this table.

| Code | Meaning | Legitimate next step |
|---|---|---|
| `user_active` | The activity gate refused input: the operator used the machine recently. | Wait for idleness, or retry with `confirm_takeover`. |
| `suspended` | The operator has suspended agent input. | Read-only work continues; wait for the operator to resume. |
| `controlled_by_other` | Another client session holds the input lock; the holder is named. | Wait, or work read-only. |
| `stale_ref` | A reference, mark, or display target no longer resolves. | Take a fresh snapshot or capture. |
| `protected_path` | The protected-paths wall refused a file operation; the tier is named. | Tier 1 may pass with an explicit per-call override; Tier 0 never passes. |
| `permission_denied` | The active profile or token scope forbids the action. | Do not retry unchanged; the operator must widen the profile or token. |
| `foreground_mismatch` | Input was delivered but the intended target did not hold the true foreground; the actual owner is named. | Re-focus the target and verify, or use a non-foreground delivery method. |
| `degraded` | The action completed with a named capability degraded (e.g. the GDI capture fallback). | Proceed knowing the limit, or wait for the capability to recover. |
| `module_unavailable` | An optional module (browser module, a model slot) is disabled, unconfigured, or unreachable. | Use the fallback path the spec names for that module. |
| `timed_out` | A wait or command exceeded its timeout; the result carries the final state or partial output. | Inspect the returned state and decide; do not blind-retry. |
| `focus_expired` | The holder's focus/lock lease lapsed under the 45-second inactivity auto-cancel (§10 of this addendum). | Re-acquire explicitly; the interrupted sequence is not resumed. |

## 3. Updates and uninstall (new, §3)

- **Updates are operator-initiated.** The server never updates itself
  silently, and it cannot modify itself through its own file tools (the
  protected-paths wall forbids it); a new version is installed by the
  operator, or by an agent acting for the operator through the exec
  channel.
- **Uninstall leaves operator data alone.** The audit log, recall index,
  configuration, and captures cache live in the server's data folder, are
  the operator's property, and are not deleted by uninstalling; settings
  offers an export and an explicit delete-my-data action for an operator
  who wants them gone.

## 4. Response-size discipline (new, §4.1)

If a capture (or any other single result) exceeds the transport's
practical size limit, the server downscales it automatically and reports
the scale factor actually applied — the result is never silently
truncated, and the client can re-request a region at full resolution.

## 5. Exec channel limits (new, §4.4)

One-shot commands run under a default timeout (configurable; the client
may set a longer or shorter one per call); a timed-out command is
terminated and reported as timed out, with the output captured so far.
Oversized output is trimmed under the same discipline as §1's result
trimming — marked as trimmed, raw retrievable on request.

## 6. Subscription backpressure (new, §5.3)

Each event subscription has a bounded queue: if events outpace a slow
consumer, the oldest queued events are dropped and the client receives a
dropped-events notice with the count — events never accumulate without
bound, and a lagging client is told it lagged.

## 7. Browser module precondition (clarified, §4.9)

The CDP browser module is an optional, late-phase module; it does not
replace GUI/UIA browser driving, which remains the default path.
Attaching requires a Chromium instance that already exposes a debug
port, or one the operator has explicitly launched for agent use with
debugging enabled; a normally launched browser exposes no debug port and
is unreachable. The server never launches, relaunches, or reconfigures
the operator's browser to obtain one — when no debug-enabled instance is
available, the module reports itself unavailable (`module_unavailable`)
and browser work falls back to the GUI tools.

## 8. Decisions confirmed (no design change)

- **OpenRouter stays** as the named default provider in the escalation
  settings (base URL changeable; per-slot custom endpoints per §1).
- **Tailscale stays** named in §3 as the binding example ("LAN/Tailscale
  binding is an operator configuration choice").

## 10. Focus lifecycle (new, §7.5)

**Focus is a lease, never a possession.** Every function that takes
focus or control — acquiring the input lock, a `confirm_takeover`,
focusing a window for input — must complete the loop and revoke that
focus when its operation or sequence ends: on success, on failure, and
on cancellation alike. No function leaves focus held as a side effect of
having run.

**Fallback auto-cancel:** an inactivity timer runs while any client
holds focus or the lock. After **45 seconds** (configurable) with no
call from the holder, the server cancels the focus automatically: the
lock is released, any held inputs are released (the stuck-input
failsafe), and the auto-release is audit-logged. The former holder's
next input call returns `focus_expired` (added to the §2 table) rather
than silently re-acquiring — a lapsed lease is re-acquired explicitly,
and the interrupted sequence is not resumed.

Acceptance: a completed input sequence leaves no focus held; a holder
that goes silent loses focus to the auto-cancel at the configured 45
seconds (audit-logged, held inputs released), and its next input call
returns `focus_expired`.

## 11. Display topology (expanded, §9.1 and §9.3)

- **Launch verification.** At startup the server enumerates the full
  topology once and proves it: for every attached display it records
  position, orientation/rotation, and source adapter, and takes a test
  capture from each display. The result is the health report's baseline.
  A display that enumerates but will not capture is reported degraded at
  launch, not discovered mid-task.
- **Stable identity.** A display is identified by its monitor identity
  (EDID) combined with its adapter and connector path — never by
  enumeration index, which Windows may renumber across reboots and
  topology changes. Anything addressed to a display that has vanished
  goes stale (`stale_ref`) rather than landing on whatever now occupies
  its slot. Where identity is ambiguous — some KVMs clone or spoof EDID —
  the server reports identity as uncertain for that display instead of
  pretending stability it does not have. The health report carries each
  display's source adapter and identity certainty.
- **Topology is dynamic, and the current topology is the truth.**
  Displays behind a KVM cease to exist when it switches away and
  reappear when it switches back, possibly renumbered, possibly with a
  different primary; the server treats the smaller topology as the
  desktop, not as a fault, fires the layout-changed event, and
  re-verifies on change as at launch.
- **One cable can be several displays.** A single DisplayPort connection
  through an MST hub or KVM can carry multiple logical displays, so
  enumeration walks display paths, never physical connectors. A tiled
  panel presenting as two paths for one physical screen is reported as
  the OS presents it.
- **Multiple GPUs.** Each display path names its source adapter, and
  capture health is per-display: a capture-backend failure on one
  adapter's display falls back for that display only. Coordinates are
  unaffected by which adapter drives a display.

Acceptance: at launch the health report lists every attached display
with position, orientation, and source adapter, each with a passing test
capture; removing a display (or switching a KVM away) shrinks the
topology with no fault reported, and an action addressed to the vanished
display returns `stale_ref`; after a reboot that renumbers the displays,
each display's stable identity still names the same physical panel.

## 12. Corrections (no design change)

Applied during the review pass, for implementers navigating by section
number: the status header now reflects Addendum 2 and Part D; five
cross-references were corrected (foreground truth is §5.2;
act-by-reference is §8.1; UIA is §4.3; snapshot diffing is §8.5; the
health report is §9.3); the build order no longer lists scoped tokens
twice (step 1 carries basic token auth, step 7 the scoped hardening);
the escalation acceptance check now names the decision slots and the
trimming check reflects §1.

## 13. Operating popup restored; pause hotkey named (§7.2, §7.3)

This section reverses part of the earlier toast removal. What was meant
to be removed was only the *custom* toast text — the settings fields for
its title/subtitle. The removal as implemented also took out the
operating popup itself; that was an overshoot.

- The indicator is the glow frame **plus** an operating popup that
  appears while the agent is acting: a small fixed notice stating that
  the agent is operating the machine and naming the operator's controls
  — **Escape** stops the current sequence, **Ctrl+Alt+F8** pauses the
  server. The popup's wording is fixed product text, identical for every
  operator, **not customizable**; settings carries no text fields for
  it. It never takes focus, never receives input, and clears with the
  frame when the sequence ends.
- §7.3 now names the defaults the spec previously left open: Escape
  stops the current input sequence immediately, and the suspend/pause
  hotkey is **Ctrl+Alt+F8** by default (configurable). (Neither key was
  named in the spec before this addendum — the spec said only "a
  configurable global hotkey"; the popup and Escape-to-stop are inherited
  from the original winmuse design.)

Acceptance: the operating popup appears with the frame during an input
sequence, showing the fixed notice with the Escape and Ctrl+Alt+F8
controls, and settings contains no fields for its text; Ctrl+Alt+F8
pressed mid-sequence suspends input (`suspended` on the next call) until
resumed.

## 14. Use cases defined, the quality gate, and per-slot use-case tests (§9.5)

**Use cases, defined.** Each slot has a closed set of jobs; a slot is
never invoked outside them. *Vision:* (1) adjudication of text regions
the quality gate flags, sent as the smallest useful crop with the
specific question the ambiguity raises; (2) hard reads — text local OCR
returns nothing usable for, and document pages that defeat local OCR;
(3) scene questions — an explicit client question about what a region
shows. *Decision (non-image):* verification of text state inside action
loops (does this UIA tree / output / log contain the expected dialog,
state, or error) and classification/scoring of text against named
options; output is a choice or score with its probability. *Image
decision:* visual yes/no and choice questions over regions; box
questions as the grounding fallback; change narration. *Embedding:*
indexing and querying the server's own history for recall — no other
job.

**The quality gate — what invokes the vision slot.** Invocation is
decided by a deterministic gate inside the server, not by a model and
not by client guesswork. Signals: OCR character or word confidence below
a configurable threshold; **confusable characters in a low-confidence
context** (`1/l/I`, `0/O`, `5/S`, `8/B`, `rn/m`, `cl/d`) — the escalation
sends the crop with the specific question ("is this character 1 or
l?"), never a bare "read this"; disagreement between OCR text and UIA
text for the same element; an empty OCR result for a region that pixel
analysis shows contains text-like structure. Clean, high-confidence
local results never escalate. The gate can be set to manual-only, its
thresholds are configurable, and every firing — and every client
override — is audit-logged with its signal. No model judges another
model's invocation.

**Testing — connection, then use case.** The per-slot test of Addendum
2's D7 becomes two levels, synthetic content only. *Test connection*
stands as written in D7. *Use-case tests* add a fixed battery per slot,
each case with a known answer and a stated pass bar: vision transcribes
a synthetic test card exactly (a sentence plus a confusables string with
`l`, `1`, `I`, `0`, `O` in known positions) and answers one scene
question about a synthetic image of known content; the non-image
decision model answers text cases with known answers (clear positives
and negatives), agreeing above the fallthrough threshold; the image
decision model passes a visual yes/no with a known answer and a box
question whose returned box must contain the known target's center; the
embedding model scores a known-similar probe pair closer than a
known-dissimilar pair. Results report per case (pass/fail, latency,
actual vs known answer). A slot that has never passed its use-case
battery says so beside the model name, next to its connection-test
state; the health report may surface the last results, labeled as test
results. The capability record is the provider's claim; the connection
test proves the wire; the use-case battery proves the model.

Acceptance: each configured slot passes its use-case battery with
per-case results shown in settings; clean high-confidence OCR triggers
no escalation and no network call, while a rendered string ambiguous
between `1` and `l` in a low-confidence word fires the vision slot with
that specific question (gate signal in the audit log), as does an
OCR/UIA text disagreement.

## 15. Generated-artifact deletion (new principle; §9.6 expanded)

**Anything generated during computer use is deleted promptly once it is
no longer needed.** This is now a stated principle (§2.7, "Nothing
accumulates") and §9.6 is expanded from captures to everything the
server generates in the course of operation: temporary and working
files, transfer chunks (deleted on completion, or when the resume
window expires), trimming intermediates and held raw results (deleted
on retrieval or TTL), model-call payloads (never retained after the
call completes), slot-test artifacts, and dropped subscription queues.
The only deliberate retentions are the audit log (under its own cap),
the recall index (derived and deletable), and configuration — each
bounded, visible in settings, and named in the spec. The health report
reports the server's total generated-data footprint so an operator can
verify nothing is piling up. Scope limit, stated in the spec: this
governs the server's own artifacts; files the agent creates or modifies
at the client's direction are the client's work product, not the
server's to delete.

Acceptance: after a session exercising transfers, trimming, and slot
tests, the server's directories hold no orphaned generated files beyond
the audit log and recall index under their caps, and the health report's
generated-data footprint matches what is actually on disk.

## 16. Verification runbook and defect correction (§12); client-agnostic (§3)

**Client-agnostic, stated in §3:** the server is driven over MCP by any
model or harness that can invoke MCP tools; nothing in the tool surface,
protocol behavior, or results assumes a particular client, model, or
vendor.

**Running the suite (new §12 preamble).** The verifier is independent
of the builder and drives the server through the same MCP surface a real
client uses — no back doors, no test-only hooks. Use a **larger, more
capable model** than the one that built (or normally drives) the server
where one is available: verification is where capability headroom buys
the most, and a verifier that merely repeats the builder's assumptions
verifies nothing. Preconditions: a clean install on a current Windows
build, default configuration except where a check states otherwise, and
the model slots configured (with models that have passed their §9.5
batteries) for the checks that exercise them. Run the groups in order;
record every result against the exact build version — pass, fail, or
not-run, with the observed behavior for anything that did not pass.

**When a check fails (new §12 guidance).** Classify before fixing:
an **implementation defect** (the spec defines it, the build does
otherwise) is fixed in the layer that owns the behavior, never worked
around in another layer; a **spec gap** (behavior the spec never
defined) is fixed by a spec decision recorded as an addendum first, then
implementation — the verifier does not silently invent the missing
behavior; an **environment fault** (the machine or Windows state, not
the build) is evidenced, the environment repaired, and the check
re-run — it counts as neither a pass nor a defect. Retest discipline: a
fix re-runs its failed check **and its neighboring checks in the same
group**. The suite passes whole or not at all; a partial pass is
reported as a partial pass with the failing checks named. A check that
cannot pass as written is reported back as a spec question — never
silently skipped, and never quietly weakened to fit the build.

## 17. Picker filters: VL-only vision fetch; "free models only" on every slot (§9.5)

- The vision slot's "fetch models" list is limited to **VL models
  only** — models whose catalog record shows image input (e.g. modality
  `text+image→text`). A text-only chat model never appears in its list,
  even unfiltered. (This tightens the existing "image-capable" wording
  into a hard filter.)
- Every slot's picker — vision, both decision slots, and embedding —
  carries a **"free models only" checkbox**: when checked, the list
  shows only models the catalog prices at zero (prompt and completion
  both free). The checkbox is a display filter on the picker, not a
  restriction on the slot: manual ID entry still accepts any model, and
  the capability record and the §14 tests remain the authority on what
  a chosen model can do. The picker notes next to the checkbox that
  free models are commonly rate-limited and can be withdrawn by their
  providers.

Acceptance: the vision slot's fetched list contains only image-input
models; with "free models only" checked, every slot's list shows only
zero-priced models, and unchecking restores the full category list.

## 18. Test result display: one line, overwritten (§9.5)

A slot's displayed test state in settings is a **single line — PASS or
FAIL with the run time — overwritten by each new run, never appended
to.** Re-running a test connection replaces the previous connection
message instead of adding another line; the settings display never
accumulates a history of test messages. The full detail of a run
(latency, the answering model, a failure's verbatim error) is shown in
that run's result view, not in the persistent settings entry. The same
overwrite rule applies to the use-case battery's displayed summary.

## 19. Decision fetches isolated by input modality (§9.5)

Correction of an overstatement in how this was first framed: the model
fetches do pull their categories. The requirement is only about the
decision split. The decision-model fetch serves both decision slots,
filtered per slot: **text-only decision models are isolated for the
non-image decision slot's fetch, and excluded from the image decision
slot's fetch**; image-capable decision models appear only in the image
decision slot's fetch. Neither decision fetch mixes the two kinds.

Acceptance: the non-image decision fetch contains only text-only
decision models, and the image decision fetch contains none of them.

## 20. Uptime values: take them as-is; headline is the 1-day window (§9.5)

Bug found live (2026-12-11): the settings display showed 0% uptime for
one free model and 10000% for another. Both trace to the OpenRouter
`/endpoints` data, verified against the live API that day:

- The API reports uptime **already as a percentage** on a 0–100 scale
  (`uptime_last_30m`, `uptime_last_5m`, `uptime_last_1d`). **Never
  rescale it** — multiplying by 100 is what produced 10000% from a raw
  value of 100.
- The short windows mislead: the model showing 0% had
  `uptime_last_30m: 0` and `uptime_last_5m: 0` but
  `uptime_last_1d: 71.39`. The card's **headline uptime is the 1-day
  value, labeled with its window**; short-window values are secondary
  detail only.
- A **null** uptime (the second model's `uptime_last_5m` was null)
  renders as "no data", never as 0%.
- A non-zero provider `status` code (the first model's endpoint
  carried `status: -5`) is surfaced on the capability card, not hidden.

## 21. Fallback models per slot (§9.5)

Under each slot's model selector, an **"add fallback model"** button
adds another model to that slot, forming an ordered chain: the primary
first, then its fallbacks in the order shown. Each entry is a full slot
entry of the same category — its own picker (with the slot's category
filters and the free-only checkbox), capability record, optional custom
endpoint and key, and test state (the §18 single-line overwrite display
applies per entry). When a call fails — provider error, unavailability,
or timeout — the slot tries the next model in its chain before giving
up; for the decision slots, a result below the fallthrough probability
threshold also advances the chain, and only when the chain is exhausted
does the ordinary fallthrough apply. Every attempt is audit-logged, and
results name the model that actually answered, never just the slot.
Entries can be reordered and removed; a chain of one is the primary
alone, exactly as before.

Acceptance: with a slot's primary pointed at a broken endpoint, a call
succeeds through its fallback, the result names the fallback as the
answering model, and the audit log shows both attempts; a
below-threshold decision result on the primary likewise advances the
chain before falling through.

## 22. Final five, and the verification display format

**The final five additions:**

1. **Coordinate model (§4 preamble).** One virtual-desktop coordinate
   space in physical pixels, origin at the primary display's top-left;
   displays left of or above the primary legitimately have negative
   coordinates. The server is per-monitor DPI-aware, and every layout
   report gives each display's origin, physical size, and scale factor,
   so client math and server math cannot drift apart.
2. **Layout-independent text entry (§4.2).** Characters a keyboard
   layout would alter, drop, or compose (non-US layouts, dead keys, IME
   composition, any non-ASCII text) are delivered by Unicode injection,
   so the string produced is the string requested, on any layout.
3. **Clipboard restore guard (§8.3).** `paste_text` restores the prior
   clipboard **only if the clipboard still holds what the server put
   there** (checked by sequence number). If the operator or another app
   copied something in the meantime, their clipboard is left untouched.
4. **Frame honesty (§4.1).** A capture that is all-black (protected
   content) or stale (a minimized window's last frame) is returned
   flagged `degraded` with the reason named — never as an ordinary
   picture of a desktop that is not there.
5. **Diagnostics bundle (§9.3).** A settings export packaging the
   health report, a recent audit excerpt, and the configuration
   summary into one file, tokens and API keys redacted — the artifact a
   §12 failure report attaches.

Acceptance checks for all five are in the suite (cross-display click at
negative coordinates; exact test string under a non-US layout; the
clipboard race; the stale-frame flag; a bundle text-searched clean of
credential material).

**Verification display format (§9.5).** Each configured model's
verification is shown as one three-line block, exactly this shape:

```
<model-id> <display name> | in: <input modalities> | out: <output modalities> | ctx: <context length, or ?> | params: <supported parameters> | fetched <ISO-8601 timestamp>
provider: <provider name> (uptime <1-day uptime per §20's rules, or no data>)
OK <latency> ms (<answering model variant>)
```

On failure the third line reads `FAILED — <reason>` with a **simple,
plain-language** reason ("provider rejected the API key", "model did
not answer in time"); the provider's verbatim error stays in the run's
detail view, but the block never shows raw error text. Re-running a
verification **overwrites the model's whole block** — a settings page
shows exactly one current block per configured model, never a stack of
past verifications. (This extends §18's overwrite rule from the status
line to the full block.)

## 23. Session review — the feedback loop (new §5.4)

The audit log is written for the operator; §5.4 adds its client-facing
counterpart, so the model or harness driving the server can learn from
its own operation. A client may pull **its own session's** audit
entries in machine-readable form, in two shapes: a **failure digest**
(counts by result code from Appendix A, plus the most recent failures,
refusals, and degraded results with tool, target, code, and the
legitimate next step Appendix A defines for that code), and a
**filtered query** over the session's entries by code, tool, or time
window.

Guardrails: review is **scoped by token** — a client sees its own
session's entries only, never another client's and never the operator's
full log. Entries carry no frames by default; images follow the normal
capture rules and lifecycle. Review content is **evidence, not
instructions**: entries contain text the world supplied (window titles,
target names), which the client reasons about as data — never a source
of commands, exactly as with recall results.

Acceptance: after a session in which failures were induced, the digest
returns them structured (counts by code; recent failures with tool,
target, code, and next step), and a differently-scoped token querying
the same period receives none of that session's entries.
