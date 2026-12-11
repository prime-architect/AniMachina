# Sanitization report (Appendix S)

One-time hygiene pass over this repo: remove or generalize references to
earlier projects and to one specific machine. No features, behavior, or
architecture were changed. Method: case-insensitive sweep of every file
in the repo (excluding `.git/`, `target/`, `Cargo.lock`, and the
addendum document itself, which quotes the search terms by design) for
every term listed in Appendix S section 1, plus a manual walk of the
settings-page strings in `winmuse/src/gui.rs` (English and Japanese).

## Hits in the product tree and their disposition

| File | Hit | Disposition |
|---|---|---|
| `winmuse/src/gui.rs:59` | field `bridge_heading` | renamed to `server_heading` |
| `winmuse/src/gui.rs:104` | JA settings heading value (katakana "bridge") | generalized to katakana "server" |
| `winmuse/src/gui.rs:149` | EN settings heading `"Bridge"` | generalized to `"Server"` |
| `winmuse/src/gui.rs:479` | usage `t.bridge_heading` | renamed with the field |
| `winmuse/src/gui.rs:134` | EN profile text "(same as the legacy Python bridge)" | removed; text now ends at "unrestricted" |
| `winmuse/src/gui.rs:89` | JA profile text, same legacy parenthetical | removed |
| `winmuse/src/status.rs:3` | comment "to show bridge state" | generalized to "server state" |
| `winmuse/config.example.toml:19-20` | comment citing a legacy token env name | clause removed; the Rust server never read that name |
| `README.md:118` | sentence citing legacy env names | clause removed |
| `README.md:299` | "non-elevated bridge (Windows UIPI)" | generalized to "non-elevated server process" |
| `SECURITY.md:8` | "the Python bridge in server/" | generalized to "the Python server in server/" |
| `server/bridge.log` | leftover log artifact | deleted |
| `winmuse/config.example.toml` ([files] example) | commented example root naming a developer-machine drive path | generalized to an env-var example (`%USERPROFILE%\shared`) |

## Kept, with justification

- `100.64.0.0/10` mentions (`README.md:23`, `CHANGES.md:114,121`,
  `winmuse/config.example.toml:70,73`, `winmuse/src/server.rs` bind-range
  comments and refusal message, `scripts/setup-firewall.ps1`,
  `scripts/setup-openssh.ps1`): this is the generic CGNAT range
  definition used for tailnet detection, not a specific machine address.
  No specific `100.x` host address exists anywhere in the tree.
- `LegacyIAccessible` (`winmuse/src/uia.rs:702`): a genuine Windows
  UI Automation API name (LegacyIAccessiblePattern), not project legacy.

## No hits

All other section-1 terms (prior project and agent names, the specific
hostname, person/machine names, specific IPs, drive-letter paths, the
legacy port, and similar) have zero occurrences in the scanned tree.
No committed secrets were found: the only token-shaped value in the
repo is the commented placeholder in `config.example.toml`. The live
token exists only in the operator's local config outside the repo.

## Unsure — left unchanged for the operator to decide

- `server/` — the predecessor Python implementation (`server.py`,
  `start-bridge.cmd`, `register-task.ps1`, `requirements.txt`,
  `server/README.md`). It is reference code for the pre-1.0 server, as
  `SECURITY.md` states. Deleting or renaming it is a product decision,
  not a names-and-comments cleanup, so it is untouched. If the operator
  wants it gone, deleting the folder (and the `SECURITY.md` row) makes
  the legacy sweep fully clean.
- `client/client.py` — `CU_BRIDGE_*` environment-variable fallbacks
  (lines 13, 214, 225, 230, 234). Removing them would break any client
  still configured with those names. Untouched pending operator
  decision.

## Verification

- Re-sweep of the product tree (everything except `server/`, `client/`,
  `.git/`, `target/`, and the addendum itself) for every section-1 term:
  zero hits.
- Settings strings walked explicitly (EN and JA): no legacy entries.
- `cargo test --bin winmuse`: 43 passed.
- Diff note: the working tree also contains the earlier, uncommitted
  Supplement v1 work relative to HEAD. The sanitation delta itself is
  limited to the files listed above (settings strings, two comments,
  the example-config comment, two README lines, one SECURITY.md line,
  one deleted log artifact). Nothing was committed.