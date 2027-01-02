# The kuna site (and the in-browser decompiler)

**kuna.noelo.org** — the project site and its public development visualization — and
**decompile.run**, the decompiler that runs **entirely client-side in a web browser**: no
server, no backend, no upload. One static bundle, split into the two sites at deploy time
(paths below are the bundle's; `/decompile/` is the root of decompile.run once deployed):

| URL | Page |
|---|---|
| `/` | **Landing** — what kuna is, a side-by-side compare section, the three project goals. Inert: no wasm, no network. |
| `/dev-viz/` | **Development record** — phase activity, what each phase holds and the order its passes run in, commit cadence, option provenance, DecBench evidence, and the autonomous improvement loop. Generated from tracked repository evidence at build time. |
| `/decompile/` | **The decompiler** — full screen, in plain words, in the site's Noelo palette (dark by default, light on a toggle) with its own app type: open an ELF/PE/Mach-O, or the Intel HEX file of an AVR microcontroller (the page asks which processor it is for), with the *Open file* button or by dropping it anywhere, and read one function as its code (C or Rust), assembly, bytes and stack frame linked line by line, double-click a global to see its data, an Explain panel for whatever is selected, renames/retypes/prototypes/notes and byte patches the engine applies, a patched-program download, and a changes file the CLI replays. *Show hints* (off by default; `?student=true` turns it on) adds the teaching notes and the hover cards that explain what the pointer rests on. *Collaborate* starts a live session with no server: up to 8 people on one program, each other's edits, pointers and pings, the program sent to whoever joins (invite link, reply link; tabs of one browser need only the invite), on one network or, with *Connect across the internet* ticked, across it through Cloudflare's STUN server. |

The engine (Ghidra's decompiler, ported to Rust) compiles to `wasm32-wasip1` and runs in
the page under a pure-JS WASI shim; the SLEIGH specs and the binary you decompile live in
an in-memory virtual filesystem. This is a real in-browser decompiler, not a thin client to
a remote service. The architecture, seams, and design rationale are in
**`docs/web-integration.md`** (the site layout is §4.1).

The look shares the Noelo Lab site's palette and typefaces (`noelo.org`, BSD-2-Clause —
provenance note at the top of `assets/css/site.css`) but is laid out as a tool page: flat,
monospace throughout, ink + paper + the mark's red. The landing page follows the reader's
light or dark system theme.

## Quick start

```bash
# 1. Build the .sla specs once (they are gitignored build artifacts).
make specs

# 2. Build the wasm and assemble a self-contained static site into dist/.
integrations/web/build.sh

# 3. Serve it (any static server works — nothing talks to a backend).
integrations/web/build.sh --serve       # -> http://localhost:8000
#   or:  (cd integrations/web/dist && python3 -m http.server 8000)
```

Open the landing page, follow **Try it** to `/decompile/`, click **Open file**, and pick
any **ELF, PE, or Mach-O** binary (a small one is `integrations/web/test/fixtures/sample.elf`).
A module Worker inventories the functions without blocking the page and `main` opens by
itself: click a line to see its instructions, press `Space` for the assembly or `s` for
side by side, double-click a name to rename it, and `?` for help; add `?student=true` to
the address for the hints and hover cards. ⋯ → **Download C code (.zip)** exports the
whole binary as a recompile-oriented project — `<name>.c` / `<name>.h` / `<name>.asm` /
`README.md`, the `kuna decompile-project` artifacts — built into a ZIP inside the Worker;
only the final ZIP buffer crosses back to the page. It supports whatever the CLI supports
— every format and architecture kuna has a `.sla` for — with no per-format configuration
(the engine resolves each binary; the Worker fetches only the one `.sla` it needs). See
`docs/web-integration.md` §3.

WASI execution is synchronous once `wasi.start()` enters the WebAssembly module. The page
therefore cancels an inventory, function, or project operation by terminating the Worker,
not by sending it a message that cannot be processed until decompilation finishes. The RPC
client immediately creates a fresh Worker and retains the selected binary so the next
operation can rebuild the session. Cancellation is a responsiveness boundary, not a claim
that the underlying decompilation takes less time or memory.

The WASM front-end also selects a decompiler mode from the uploaded byte length: binaries
below 500 KiB use `aggressive`, binaries from 500 KiB through just below 2 MiB use
`reliable`, and binaries at or above 2 MiB use `fast`. The same automatic choice applies to
function listing, decompilation, and project export. The JavaScript glue requests
`--mode auto`; the Rust front-end owns the exact boundary policy.

## Hosted on GitHub Pages

`.github/workflows/pages.yml` builds this bundle and publishes it to GitHub Pages on every
push to `main` that touches `integrations/web/`, `decompiler/`, or `specs/` (and on manual
dispatch). The workflow builds the SLEIGH specs (`make specs`), runs `build.sh` and the
tests, then `split-sites.sh`, which divides `dist/` into the two sites:

- **`decompile.run`** — `dist-run/`: the decompiler at the root, with the wasm, specs,
  Worker and assets beside it. The workflow force-pushes it as a single commit to
  [`Noelo-Lab/decompile.run`](https://github.com/Noelo-Lab/decompile.run), whose Pages
  serves its `main` branch. The push uses the `DECOMPILE_RUN_DEPLOY_KEY` secret, the
  private half of a write deploy key on that repo. Its `README.md` and `CNAME` come from
  `decompile-run/` here.
- **`kuna.noelo.org`** — what is left in `dist/`: the landing page and `/dev-viz/`, with
  their decompiler links pointed at decompile.run, and `/decompile/` replaced by
  `decompile-run/redirect.html`, which forwards with the query and fragment intact so old
  invite and student links keep working. This repo's Pages deploys it via
  `actions/deploy-pages` (*Settings → Pages → Source = GitHub Actions*).

Nothing built is committed to this repo. Locally, `build.sh --serve` keeps the single
bundle with the decompiler at `/decompile/`, which is also what the tests serve.

## What's here

| Path | Role |
|---|---|
| `index.html` | The landing page: hero, the compare section, the three goals. Static — its only script wires the two dropdowns. |
| `dev-viz/` | The development record. `generate.py` exports full git history plus tracked option, triage, feature, and baseline evidence to `data.json`, and reuses the observatory's atlas generator (`scripts/observatory/atlas.py`, `docs/observatory.md`) for per-phase source sizes and the default pass schedule, so it needs `cargo` on the path; `app.js` renders the interactive charts. The generated JSON is ignored in source and assembled into `dist/` by `build.sh`. |
| `decompile/` | The decompiler: `index.html` + `decompile.css` (Noelo's palette as dark and light tokens, its own type and layout, no `site.css`) + `app.js` and DOM-free modules for the code and assembly panes (including the easy assembly spelling), the function list's groups, the hover card, the Explain panel, the edit session (`--assert` directives), bytes and patching, the stack frame, the Data tab (a global's data, decoded by type, and who uses it), instruction notes and help. `collab/` is *Working together*, loaded only when a session starts or an invite or reply link is opened: the controller and its dialogs, the group protocol, WebRTC and BroadcastChannel links, the shared registers, message checks and codes, pointers and pings. `docs/web-integration.md` §4.2 has the layout, the module table and *Working together*. |
| `compare-samples.js` | Data for the compare section: `SAMPLES` (kuna's output per function) × `RIVALS` (the right-hand pane), with each sample's measured DecBench GED. Adding a comparison is a data edit; the header documents the schema. Every pane must be **verbatim** tool output — mine and vet new ones with `python3 -m scripts.decbench.showcase` (`docs/decbench-loop.md` → *Finding good kuna examples*). |
| `assets/` | The shared design system: `css/site.css`, `fonts/` (Jost, Roboto Mono), `img/` (mark + favicon, derived from `assets/kuna.png`, and the mark's `-dark` version for dark backgrounds), `js/highlight-c.js` — the one C highlighter the landing page and the decompiler use — and `js/fnfilter.js`, the DOM-free matcher behind the /decompile function search. |
| `CNAME` | The custom domain (`kuna.noelo.org`); `build.sh` copies it into `dist/`. Repo *Settings → Pages → Custom domain* must agree. |
| `decompile-run/` | What `split-sites.sh` adds to the two sites: decompile.run's `README.md` and `CNAME`, and `redirect.html`, kuna.noelo.org's `/decompile/`. |
| `kuna-web.js` | The glue: loads the wasm, preloads the small spec bundle, lazily fetches each binary's `.sla` on demand (driven by the engine's own resolution), and runs the decompiler under the WASI shim with the automatic size-based mode policy; `list`/`decompile` return the `decompile-all --json` shape, `project` the whole-binary export. |
| `kuna-worker.js` | The module Worker: owns the binary and WASI handle, lists first, decompiles one selected address, and builds whole-project ZIPs off the UI thread. |
| `kuna-worker-client.js` | The page-side RPC client. Cancellation terminates/recreates its Worker and rehydrates the retained binary on the next request. |
| `zip.js` | Dependency-free STORE-only ZIP writer (CRC-32, UTF-8 names, fixed timestamp → deterministic), invoked inside the Worker for Download Binary Source. |
| `vendor/browser_wasi_shim/` | Vendored [`@bjorn3/browser_wasi_shim`](https://github.com/bjorn3/browser_wasi_shim) (MIT/Apache-2.0) — a pure-JS WASI **preview1** implementation. Pinned in `VERSION`. |

The development chart spaces active UTC days equally and marks omitted dates below
the axis. Ghidra’s two catalog source labels are combined in both the counts and
the source filter, and catalog sources are compared case-insensitively. Community counts come from `dev-viz/community.json`: a reviewed
list of merged outside PRs and merged PRs linked to outside issue reports. Each PR
counts once, only when it appears in the checked-out commit history. The list’s
review date is shown on the page; builds do not query GitHub. When updating it,
check PR authorship, merge status, and the report-to-fix link in the issue discussion;
closing an issue alone does not qualify. Timeline entries live in `generate.py`;
the August 8 benchmark date is maintainer-supplied and links to the live DecBench
site, not an archived score table.

For a page-only preview (Python 3.11+), without rebuilding WebAssembly:

```bash
python3 integrations/web/dev-viz/generate.py
node integrations/web/test/dev-viz.mjs ../
python3 -m http.server 8000 --directory integrations/web
```
| `build.sh` | Builds `kuna_wasm.wasm`, copies the full runtime SLEIGH tree + the shim + the pages + `assets/` into `dist/`, and bundles the small spec files into `specs-small.json`. `wasm-opt -Oz` is applied if present. |
| `split-sites.sh` | Run after `build.sh` at deploy time: moves the decompiler to the root of `dist-run/` (decompile.run) and leaves `dist/` as kuna.noelo.org with a forwarding `/decompile/`. |
| `test/` | Automated gates (below) + committed ELF/Mach-O fixtures. |
| `dist/`, `dist-run/` | Assembled output (gitignored — regenerate with `build.sh`, then `split-sites.sh`). |

The wasm module itself is the `kuna-wasm` crate (`decompiler/crates/kuna-wasm`), a thin
front-end over the `kuna-console` in-process path. It builds natively too — that native
build is the parity oracle for the tests.

## Tests

All run under Node. A through H need no browser; I and J drive headless Chrome and run
**locally only** (CI does not run them; each skips, exit 0, without Chrome):

```bash
# 0. Prereqs: `make specs`, then `integrations/web/build.sh`, and a native
#    kuna_wasm:  (cd decompiler && cargo build --release -p kuna-wasm)

# A. WASI parity — the wasm runs under Node's node:wasi and its output is
#    byte-identical to the native kuna_wasm build (the port is faithful).
node integrations/web/test/parity.mjs

# B. Browser-glue — the ACTUAL browser code path (kuna-web.js + the vendored
#    @bjorn3 shim) decompiling over HTTP against dist/.
node integrations/web/test/glue.mjs

# C. Zip writer — no build needed (zip.js has no wasm dependency).
node integrations/web/test/zip.mjs

# D. Automatic-mode argv wiring — no build needed.
node integrations/web/test/auto-mode.mjs

# E. Worker boundary — real module Worker, lazy address decompile, hard
#    cancellation/restart, and worker-side project ZIP.
node integrations/web/test/worker.mjs

# Worker startup failure behavior — no build needed.
node integrations/web/test/worker-errors.mjs

# Landing-page light/dark themes in headless Chrome — no build needed.
node integrations/web/test/site-theme.mjs

# F. Sidebar filter query semantics — no build needed.
node integrations/web/test/fnfilter.mjs

# G. The decompiler page's modules — no build needed.
node integrations/web/test/decompile-render.mjs
node integrations/web/test/decompile-wrap.mjs
node integrations/web/test/decompile-session.mjs
node integrations/web/test/decompile-bytes.mjs
node integrations/web/test/decompile-learn.mjs
node integrations/web/test/decompile-groups.mjs
node integrations/web/test/decompile-strings.mjs
node integrations/web/test/decompile-data.mjs
node integrations/web/test/decompile-words.mjs
node integrations/web/test/decompile-base64.mjs
node integrations/web/test/decompile-collab.mjs
node integrations/web/test/decompile-collab-cases.mjs
node integrations/web/test/decompile-collab-sync.mjs
node integrations/web/test/decompile-collab-fuzz.mjs [--runs 2000] [--seed 1]

# G2. Exported sessions replayed by the native CLI (skips without decompiler/target/release/kuna).
node integrations/web/test/decompile-replay.mjs

# H. The decompiler page's commands through the real Worker (inspect, read, xrefs, strings, --assert).
node integrations/web/test/decompile-worker.mjs

# I. The decompiler page in headless Chrome over the DevTools protocol (skips without Chrome).
node integrations/web/test/decompile-browser.mjs
node integrations/web/test/decompile-data-browser.mjs [--shots DIR]
node integrations/web/test/decompile-words-browser.mjs [--shots DIR]
node integrations/web/test/decompile-hex-browser.mjs [--shots DIR]

# J. Live sessions: tabs of one Chrome, then two Chrome processes over WebRTC.
node integrations/web/test/decompile-collab-browser.mjs [--shots DIR]   # COLLAB_TRACE=1 traces links on a failure
node integrations/web/test/decompile-collab-page.mjs [--only TEXT]
node integrations/web/test/decompile-collab-rtc.mjs [--late 60]
```

- **`auto-mode.mjs`** pins the argv the glue builds: both `--mode auto` and `--language
  auto` pass through as the literal `auto`, so the byte-size mode policy and the
  output-language policy are resolved by the engine and the browser cannot drift from the
  CLI on either.
- **`parity.mjs`** proves the decompiler *runs* under a WASI runtime and matches native
  byte-for-byte across `list` + several `decompile` cases + a whole-binary `project` export,
  and checks the automatic mode immediately below and at both size boundaries.
- **`glue.mjs`** proves the exact browser stack (the vendored WASI shim + `kuna-web.js`)
  works, minus the DOM — including the lazy-`.sla` mechanism across ELF + Mach-O, x86-64 +
  AArch64, and the `project` export the download button uses.
- **`zip.mjs`** validates `zip.js` structurally: it re-parses its own output (EOCD, central
  directory, local headers), recomputes every CRC-32 independently, asserts the archive is
  byte-deterministic, and (if a system `unzip` exists) runs `unzip -t` as a bonus check.
- **`auto-mode.mjs`** pins the explicit `--mode auto` WASM argv for all three browser
  operations and the programmatic explicit-mode override.
- **`worker.mjs`** runs the shipped module Worker and RPC client through Node's worker
  threads, proving inventory-first/lazy-address behavior, terminate-and-recreate
  cancellation, session rehydration, and transfer of a complete project ZIP without its
  intermediate artifact object, and that the build id a client asks for is the SHA-256
  of the exact wasm served, again after a restart; a restarted Worker runs the engine
  and spec files the page loaded, even after the site is deployed again.
- **`worker-errors.mjs`** simulates a content blocker stopping the Worker before its
  initialization reply, and pins the actionable error plus terminal behavior for later
  requests.
- **`fnfilter.mjs`** pins the sidebar filter: name/alias/address terms are AND and
  case-insensitive, `/regex/` runs case-insensitively unless it names flags, an
  unparseable regex reports its error and matches nothing, and the header/divider counts
  switch to `matched of total` while filtering. The DOM half (row hiding, `/` to focus,
  `Enter`/`Escape`/arrows) needs a browser — see the optional Chrome check below.
- **`run-wasm.mjs`** is a small reusable CLI runner (used by `parity.mjs`; also handy for
  driving the wasm by hand under `node:wasi`).
- **`decompile-words.mjs`** pins what the page shows of a program whose addresses count
  words, on the engine's recorded answers for an AVR memory image: places in the code and
  in other memories, bytes inside a word, pointers, uses and assembly links.
- **`decompile-data.mjs`** pins the Data tab's rows on what the native `kuna_wasm`
  prints for `fixtures/globals.elf` and its stripped twin: values decoded by type
  (integers, text, pointers, arrays and structs), bytes that start as zeros, unlabelled
  bytes, who uses an item, escaping.
- **`decompile-words.mjs`** pins programs whose addresses count words (AVR): places in
  the code and in data memory, byte rows, links, directives, and data the file does not
  hold.
- **`decompile-hex-browser.mjs`** opens an Intel HEX file of AVR flash by picking,
  dropping and pasting it: the processor question, a damaged file, calls, data memory,
  text in flash and the gap between its parts.
- **`decompile-render/session/bytes/learn/groups.mjs`** pin the decompiler page's pure
  modules from the source tree: the shared highlighter (`highlight*` output byte for
  byte), the token stream and its per-line fallback, the index and the assembly rows (as
  comments and as headings, easy and exact spelling), the settings and their migration,
  the function list's groups, the edit session's
  directives (merging, pinning, qualification, the `.kuna` file, undo), the stored
  sessions, file offsets and the patched file, no-op fills, the stack frame and the
  instruction notes. Their fixtures (`fixtures/inspect-*.json`, `list-sample.json`) are
  what the native `kuna_wasm` prints; regenerate them with
  `node integrations/web/test/make-inspect-fixtures.mjs`.
- **`decompile-collab.mjs`** pins live sessions without a browser: register
  convergence over the full key set (birth clocks too), the ops another page may not
  send, sessions as registers and back, the directive order (as made when alone, by birth
  when shared), undo that leaves what someone changed since, messages, codes and the
  cut-down SDP, the STUN/TURN setting (off by default), and whole groups over in-memory
  links (introductions, the program sent and checked, 8 people and no more, another
  build refused).
- **`decompile-collab-cases.mjs`** holds one case per defect a review found in the
  protocol and the registers (each fails on the code before its fix): joiners sending
  their registers, undo depth, reverts, per-field apply, a global's halves, the counter
  bound, UTF-8 batch sizes, the live-register cap, resync after dropped edits, route
  pruning, names and programs that cannot travel, the same-browser knock, the passive
  answer.
- **`decompile-collab-sync.mjs`** and **`decompile-collab-fuzz.mjs`** drive the
  page's real glue (`collab/sync.js`, `group.js`, a real `Session` per page) through
  `collab-sim.mjs`: in-memory links that can fail with edits in flight, and a virtual
  clock. The first holds one case per defect a second review found in the glue (a guest
  with the program open, leaving and joining again, an edit made inside another page's
  apply batch, an inviter that goes away mid-join, tabs of one browser, the shared
  order), and a third review's (two joiners bringing one field, a slow open of the
  received program, a join that fails while it opens). The second runs seeded random
  sessions and checks that linked pages agree, that each page's Session is what its
  registers make, that no page sends a change its student did not make, that adding a
  directive adds one, that applying others' changes keeps the outcomes of records they do
  not change, and that a page out of a session leaves the shared slot.
- **`decompile-replay.mjs`** exports sessions made alone and shared and replays each
  `.kuna` through the native CLI: a type used by a later type, the later of two
  prototypes, and a rename chain all apply.
- **`decompile-worker.mjs`** runs `inspect`, `read` and `--assert` through the shipped
  Worker (a rename applies, a size-changing retype and an unknown symbol are rejected with
  a body, a `bytes` overlay shows in `read`, a function rename reaches `list`, a qualified
  rename reaches the project export).

### Full-UI check in real Chrome

**`decompile-browser.mjs`** drives the real page in headless Chrome through the
DevTools protocol, with Node's built-in `WebSocket` (Node 22+) and no `puppeteer`
(`test/cdp-client.mjs` is the small driver): it checks the welcome screen, that hints
and hover cards are off by default and on with `?student=true`, that a toggle is
remembered across reloads, loads the committed fixture through the file input, checks
`main` opens by itself with only its name in the header, the order of the views, the
*Collaborate* button's tooltip and dialog, and the theme toggle, hovers a line, switches
to Assembly, renames a variable, patches a byte, checks 1024 and 820 px for horizontal
overflow, reloads to see the session restored, and checks that the nav links to
`/decompile/` and that the old `/decompile2/` address is gone. It fails on any uncaught page exception and skips when there is no Chrome (set
`CHROME=` to point at one). It is not run in CI: run it locally, followed by
**`decompile-collab-browser.mjs`** (a live session in tabs of one Chrome: joining,
shared edits, the shared decompiler effort, pointers at two widths, following, pings, a
third page over WebRTC through the reply-link hand-off, stale replies, undo, junk
messages, leaving),
**`decompile-collab-page.mjs`** (the page's side of the review's defects, one case
each: cancelled edits, joins after a re-index or a failed join, a newcomer's own changes
kept apart, following into a loading function, Undo and Cancel during someone else's
re-decompile, focus, the two-tab demo, connection errors; then a second review's: a guest
with the program open and changes of its own, leaving and joining again, an edit made
inside the other page's apply batch, an inviter that closes mid-join, a view setting
changed while a change waits, Stop during a reload, earlier versions' stored changes; and
a third review's: an unreadable directive twice without a re-decompile loop, a join that
fails while the program opens, a queued change behind a replaced open, a join whose build
id fails after connecting, the back/forward cache, a session's saved copy offered again) and
**`decompile-collab-rtc.mjs`** (two Chrome processes over WebRTC; SKIPPED only when
two peer connections in one page cannot connect on the machine; `--late 60` opens the
reply a minute late). Plain
`--headless --virtual-time-budget=… --dump-dom` does not work for these pages: the dump
happens while the status still reads `loading decompiler…`.

## Scope

The demo supports **whatever the CLI supports** — every format (ELF/PE/Mach-O/COFF) and
every architecture kuna ships a `.sla` for — **with nothing to configure**. `build.sh`
ships the full runtime SLEIGH tree and bundles the small files; `kuna-web.js` preloads that
bundle and lazily fetches each binary's `.sla` on demand, driven by the *engine's* own
language resolution (no `e_machine` parsing, no per-arch manifest). Adding a processor to
kuna automatically makes it available here once its `.sla` builds. See
`docs/web-integration.md` §3 for the mechanism.

## Payload

**~1.7 MB** wasm (gzipped) + a **~180 KB** gzipped spec bundle, once; then **~475 KB** per
distinct language (`.sla`, fetched on demand and cached). The full `.sla` tree (~15 MB) sits
on the server; only what a binary resolves to actually transfers. Cold decompile of a small
binary is well under a second.
