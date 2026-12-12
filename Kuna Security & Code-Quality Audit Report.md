# Kuna Security & Code-Quality Audit Report

| Field | Value |
| :--- | :--- |
| **Repository** | `Noelo-Lab/kuna` (`/content/kuna`, Apache-2.0, `HEAD ef9273bbd`) |
| **Audit Environment** | Google Colab `kuna-review` (Ubuntu x86_64, 8 vCPU, 50 GiB RAM, `rustc 1.99.0`) |
| **Audit Date** | December 12, 2026 |
| **Methodology** | Source-first defensive audit combining `cargo-audit`, Semgrep OSS, CodeQL CLI (Python, JavaScript, Rust, Java), `cargo clippy`, Ruff, Serena (`rust-analyzer` + `pyright`), and `trailofbits/skills` (`rust-review`, `variant-analysis`, `supply-chain-risk-auditor`, `fp-check`). |

---

## Executive Summary

`kuna` demonstrates solid baseline engineering discipline across its workspace: all 15 crates inherit `[lints] workspace = true`, `scripts.spec` and `scripts.repipe.counters --check` pass with zero drift, `jobs/scratch.rs` uses owner-locked `0o700` temporary directories, and `cargo-audit` confirms all dependencies resolve from `crates.io`.

The primary security and reliability risks concentrate in:
1. **Untrusted-input dependency CVEs** (`serde_json 1.0.151`, reachable in `kuna-cli`).
2. **Rust raw-pointer aliasing UB** (4 confirmed self-referential `&T` / `&mut T` overlap sites) and **panic/OOM-DoS surfaces** (`kuna_pdecode.rs:999` uncontrolled allocation size, `jobs/wire.rs:630` wire deserialization, and heavy `.unwrap()` density in core decompiler passes).
3. **CI lint blind spots** (`make lint` covers only 5 of 15 crates; `kuna-analysis` is blocked by 571+ `disallowed_types` `HashMap`/`HashSet` lint errors).
4. **Localized utility-script and integration defects** (`tempfile.mktemp` TOCTOU, default JAXP XML parser in Ghidra smoke test, `tarfile.extractall` missing `filter="data"`, unescaped `phase.id` in `dev-viz`, and Python Pyright/Ruff bugs).

### Severity Breakdown

| Severity | Confirmed | Needs Validation | Rejected / Non-Issue |
| :--- | ---: | ---: | :--- |
| **Critical / High** | 0 | 0 | — |
| **Medium** | 2 | 4 | — |
| **Low** | 7 | 4 | — |
| **Informational / Code Quality** | 5 | 3 | 19+ triaged noise clusters (incl. 9 test-only CodeQL hits) |

> **Threat Model Note:** `kuna` is a local CLI/WASM binary decompiler rather than a network-facing service. Severities reflect a local operator running `kuna` or its helper scripts on untrusted binaries, archives, JSON/XML manifests, or shared multi-user Unix hosts.

---

## Scope & Tooling Coverage

| Tool / Pass | Version / Scope | Status | Key Output / Metrics |
| :--- | :--- | :--- | :--- |
| **`cargo-audit`** | `0.23.0` (`decompiler/Cargo.lock`, 106 deps, 1,641 advisories) | Complete | 3 `serde_json` CVEs, 1 `rustix` unsound warning, 4 yanked warnings |
| **Semgrep OSS** | `1.189.0` (`p/rust`, `p/python`, `p/javascript`, `p/java`; 3,178 files) | Complete (14 errors) | 90 hits (`4 ERROR`, `10 WARNING`, `76 INFO`); 3 timeouts, 5 Rust partial parses |
| **CodeQL Python** | `2.27.6` (`python-queries@1.9.2`, `scripts/`, `security-extended`) | Complete | 7 warnings (`/content/sec_audit/codeql/python.sarif`) |
| **CodeQL JavaScript** | `2.27.6` (`javascript-queries@2.5.2`, `integrations/web/`, `security-extended`) | Complete | 5 warnings excl. `dist/`/`vendor/` (`/content/sec_audit/codeql/javascript.sarif`) |
| **CodeQL Rust (default)** | `2.27.6` (`rust-queries@0.1.48`, `decompiler/`, 3,156 files, 1,040,952 LOC) | Complete | 0 findings under default `remote` threat model (`/content/sec_audit/codeql/rust.sarif`) |
| **CodeQL Rust (`local` rerun)** | `2.27.6` (`--rerun --threat-model=local`, 4 security queries) | Complete (13 key hits triaged) | **1,006 results** (`/content/sec_audit/codeql/rust_local_rerun.sarif`): `783` path-injection, `210` command-line-injection, `12` unsafe-deserialization (triaged below), `1` uncontrolled-allocation-size (triaged below) |
| **CodeQL Rust (`unusedentities`)** | `2.27.6` (`UnreachableCode`, `UnusedValue`, `UnusedVariable`) | Complete | **1,095 results** (`/content/sec_audit/codeql/rust_unused.sarif`): `692` unused-value, `328` dead-code, `75` unused-variable |
| **CodeQL Rust (`CWE-696`)** | `2.27.6` (`BadCtorInitialization.ql`) | Complete | 0 findings |
| **CodeQL Java** | `2.27.6` (`--build-mode=none`, `integrations/ghidra/`, 373 LOC, 120 rules) | Complete | 0 findings (`/content/sec_audit/codeql/java.sarif`) |
| **`cargo clippy` (excluded crates)** | All 10 crates outside `make lint` | Complete | `kuna-analysis` halted with 574 errors (571+ `disallowed_types`) + 195 warnings; `kuna-slacomp` (32), `kuna-sleigh` (9), `kuna-wasm` (5), `kuna-decomp` (4), `kuna-ghidra` (1); `kuna-console`, `kuna-dex`, `kuna-harness`, `kuna-lift-diff` (0) |
| **Serena (`rust-analyzer` + `pyright`)** | Targeted symbol, caller, and diagnostic checks | Complete | Verified callers for `check_input_trial_use`, `fills_before`, `ArchFlowEnv`; flagged Pyright errors |
| **Ruff & repo drift checks** | `ruff check scripts/`, `scripts.spec`, `scripts.repipe.counters --check` | Complete | 840 Ruff issues (204 auto-fixable); spec OK; 0 counter drift |
| **`trailofbits/skills` manual review** | `rust-review`, `variant-analysis`, `supply-chain-risk-auditor`, `fp-check` | Complete (targeted) | Identified `PrintC::emit_fd` panic-safety gap, `embedded_specs.rs` temp fallback, `WrappedStackStorage.java` XXE, `KunaCoreSwap.java` chmod |
| **Miri (dynamic UB check)** | Feasibility check | Not run | Only `stable 1.99.0` installed (no nightly/`miri`); requires `#[cfg(miri)]`-stubbed harnesses for OS FFI |

---

## Confirmed Findings

### `KUNA-01` — Vulnerable `serde_json 1.0.151` Dependency (Stack Overflow & Validation Advisories)
- **Severity:** Medium
- **Source:** `cargo-audit 0.23.0`
- **Trust Boundary:** Untrusted JSON input -> `kuna-cli` deserializers -> stack exhaustion / panic or malformed error string.
- **Evidence:** `decompiler/Cargo.lock` pins `serde_json 1.0.151` (direct dependency of `kuna-cli`; dev-dependency of `kuna-cli` and `kuna-wasm`):
  - **`RUSTSEC-2026-0650`** (2026-12-06): Parsing `serde_json::Value` from untrusted input can overflow the stack. **Fix:** `>=1.0.157`. Reachable via `serde_json::from_str` / `from_slice` / `Value` in `crates/kuna-cli/src/managed/toy.rs:151`, `crates/kuna-cli/src/rust_signatures.rs:92`, `crates/kuna-cli/src/test/baseline.rs:11`, `crates/kuna-cli/src/fid/query.rs`, and `crates/kuna-cli/src/bsim/reference.rs`.
  - **`RUSTSEC-2026-0649`** (2026-12-06): Deserializing `RawValue` from `Map` skips JSON validation. **Fix:** `>=1.0.157`. Low reachability (`functions_serialize.rs:130` uses `RawValue::from_string` only for serialization).
  - **`RUSTSEC-2026-0659`** (2026-12-06): Deserializing `bool` in a map key can produce a non-UTF-8 error message. **Fix:** `>=1.0.156`.
- **Remediation:** Update `serde_json` to `>=1.0.157` in `decompiler/Cargo.lock` and add `cargo audit` to CI.

---

### `KUNA-02` — Self-Referential Whole-Struct Raw-Pointer Aliasing UB (4 Production Sites)
- **Severity:** Medium
- **Source:** Manual Rust audit + Semgrep `unsafe-usage` + Serena reference tracing
- **Trust Boundary:** Internal Rust memory-safety invariant (`noalias` / Stacked & Tree Borrows).
- **Evidence:** Four production `unsafe` sites derive a raw pointer from a live struct and materialize overlapping whole-struct `&T` and `&mut T` references:
  1. `decompiler/crates/kuna-decomp/src/infra/decompile_drive.rs:72, 1312` — `ArchFlowEnv` stores `arch: *const Architecture` and returns `&Architecture` via `arch()`, while `run_jt_pipeline` creates `unsafe { &mut *arch_ptr }` concurrently inside `flow.generate_ops_with_jumptables` (called from `generate_flow_once:1263` and `run_jumptable_pipeline:1444`).
  2. `decompiler/crates/kuna-sleigh/src/sleigh.rs:1566-1569` — `manager_ptr: *const AddrSpaceManager` is passed as `unsafe { &*manager_ptr }` into `FormatDecode::new` while `base.decode(&mut decoder, register_context)` mutably borrows `base` (including `base.manager`).
  3. `decompiler/crates/kuna-harness/src/corpus.rs:414-416` — `manager_ptr` borrowed from `arch.sleigh().base().unwrap().manage()` is dereferenced as `unsafe { &*manager_ptr }` during `arch.open_image(&mut self, ...)`.
  4. `decompiler/crates/kuna-console/src/engine.rs:4614` — Identical `open_image` self-referential raw-pointer pattern as `corpus.rs:416`.
- **Remediation:**
  - `ArchFlowEnv`: split borrows at the field level (pass read-only subcomponents or wrap mutated `allacts` state in `RefCell`).
  - `sleigh.rs`: pass `&AddrSpaceManager` only at `read_space` call time (after `decode_sla_spaces`).
  - `corpus.rs` & `engine.rs`: resolve the manager inside `Architecture::open_image` from `self` rather than accepting a self-referential `&AddrSpaceManager` parameter.

---

### `KUNA-03` — Insecure Temporary File Creation (`tempfile.mktemp` TOCTOU)
- **Severity:** Low
- **Source:** CodeQL `py/insecure-temporary-file` (CVSS `7.0`)
- **Evidence:** `scripts/decbench/rescore.py:141-142` calls deprecated `tempfile.mktemp(suffix=".c")` followed by `tmp.write_text(spliced)` and `tmp.unlink(missing_ok=True)`.
- **Remediation:** Replace with `tempfile.NamedTemporaryFile("w", suffix=".c", delete=False)` inside `try`/`finally`, or `tempfile.TemporaryDirectory()`.

---

### `KUNA-04` — Predictable Temp Cache Fallback Without Ownership Check
- **Severity:** Low
- **Source:** Manual review of Semgrep `temp-dir` findings
- **Evidence:** `decompiler/crates/kuna-cli/src/embedded_specs.rs:69-115` falls back to `std::env::temp_dir().join(format!("kuna-{user}"))` (or `"kuna"` if `$USER`/`$USERNAME` are empty), creates directories and lockfiles without `0o700` permissions or UID ownership verification, and calls `fs::remove_dir_all`. By contrast, `decompiler/crates/kuna-cli/src/jobs/scratch.rs:17-75` already uses `tempfile::Builder` (`0o700`) and file locking.
- **Remediation:** On Unix, create the fallback directory with `DirBuilderExt::mode(0o700)` and verify existing directories are owned by the current UID (or reuse `tempfile::Builder`).

---

### `KUNA-05` — Default XML Parser Configuration in Ghidra Smoke Script (XXE Risk)
- **Severity:** Low (test harness only, not production `KunaDecompilerPlugin`)
- **Source:** Manual Java audit
- **Evidence:** `integrations/ghidra/live-smoke/WrappedStackStorage.java:16-17` calls `DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(new File(getScriptArgs()[0]))` with DTDs and external entities enabled by default.
- **Remediation:** Enable `XMLConstants.FEATURE_SECURE_PROCESSING`, set `http://apache.org/xml/features/disallow-doctype-decl` to `true`, and disable external general/parameter entities before `newDocumentBuilder()`.

---

### `KUNA-06` — `tarfile.extractall()` Missing Extraction Filter
- **Severity:** Low (defense-in-depth; archive is SHA-256 pinned to `P.JDK25_SHA256`)
- **Source:** CodeQL `py/tarslip` (CVSS `7.5`)
- **Evidence:** `scripts/javabench/fetch.py:106-109` checks `m.name.startswith("/")` and `".." in PurePosixPath(m.name).parts`, then calls `tf.extractall(target)` without rejecting symlinks/hardlinks.
- **Remediation:** Pass `filter="data"` to `tf.extractall(target, filter="data")`.

---

### `KUNA-07` — Unescaped `phase.id` Interpolation in `dev-viz` DOM Sink
- **Severity:** Low
- **Source:** Semgrep `react-unsanitized-method`
- **Evidence:** `integrations/web/dev-viz/app.js:201, 204` escapes `phase.name` and `phase.description` via `esc()`, but interpolates `phase.id` raw into `innerHTML` / `insertAdjacentHTML`.
- **Remediation:** Wrap `${phase.id}` with `${esc(phase.id)}` at both lines.

---

### `KUNA-08` — World-Executable `chmod` in Ghidra Core Binary Self-Heal
- **Severity:** Low (defense-in-depth on multi-user hosts)
- **Source:** Manual Java audit
- **Evidence:** `integrations/ghidra/KunaDecompiler/src/main/java/kuna/KunaCoreSwap.java:236` calls `file.setExecutable(true, false)` (`ownerOnly = false`).
- **Remediation:** Change to `file.setExecutable(true, true)` unless group/world execution is explicitly required.

---

### `KUNA-09` — Supply-Chain Hygiene: Unsound `rustix 1.1.5` & Yanked Crates
- **Severity:** Low (`rustix` unsoundness likely unreached)
- **Source:** `cargo-audit 0.23.0`
- **Evidence:**
  - `rustix 1.1.5` (`RUSTSEC-2026-0486`, 2026-10-27): `xattr` functions mark unwritten bytes initialized on zero-length buffers (transitive via `tempfile 3.27.0`; `xattr` in `kuna` appears only as syscall-table strings in `kuna_linuxsyscall.rs`). **Fix:** `>=1.1.6`.
  - Yanked crates: `serde 1.0.229`, `serde_core 1.0.229`, `serde_derive 1.0.229`, and `pin-project-lite 0.2.17`.
- **Remediation:** Run `cargo update -p serde_json -p rustix -p serde` (and check `--target all` for `pin-project-lite`), then re-verify with `cargo audit`.

---

## Triage of CodeQL `rust_local_rerun.sarif` (12 Deserialization + 1 Allocation Alert)

### 1. `rust/uncontrolled-allocation-size` (1 Alert — High-Priority Verification)
| Location | Severity | Verdict & Recommended Action |
| :--- | :--- | :--- |
| `crates/kuna-analysis/src/listing/kuna_pdecode.rs:999` | **Medium (Needs Validation)** | **Actionable production binary-parser hit.** An allocation size in `kuna-analysis` is derived from a user/binary-provided value without an upper bound. Inspect line 999 to verify whether malformed binary input can trigger an OOM abort; cap the allocation against remaining input length or use `Vec::try_reserve` with a sane maximum. |

### 2. `rust/unsafe-deserialization` (12 Alerts — 1 Production IPC, 1 CLI Helper, 1 Build Script, 9 Tests)
| Location | Category | Severity | Verdict & Recommended Action |
| :--- | :--- | :--- | :--- |
| `crates/kuna-cli/src/jobs/wire.rs:630` *(6 dataflow paths)* | Production IPC / worker wire | **Medium (Needs Validation)** | **Primary production deserialization site.** Processes local-tainted data across 6 paths on the job-worker wire boundary. Verify bounded frame/message size limits, reject malformed payloads cleanly, and ensure `serde_json >= 1.0.157` (`KUNA-01`). |
| `crates/kuna-cli/src/test/baseline.rs:11` | CLI test-baseline helper | **Low** | Local JSON baseline parser (already covered under `KUNA-01` for `RUSTSEC-2026-0650`). Fixed by bumping `serde_json >= 1.0.157`. |
| `managed/kuna-jvm/build.rs:51` | Build script | **Low (Needs Validation)** | Build-time only (not runtime untrusted binary input). Include in the `build.rs` supply-chain review to confirm it only reads trusted in-repo metadata. |
| `crates/kuna-cli/tests/indirect_dispatch.rs:136, 181` *(2)* | Integration tests | **Non-Issue** | Test harness deserializing CLI output/fixtures; no production attack surface. |
| `crates/kuna-cli/tests/nullable_relocations.rs:30` *(1)* | Integration tests | **Non-Issue** | Test harness deserializing CLI output/fixtures; no production attack surface. |
| `crates/kuna-cli/tests/rust_signature_summary.rs:194, 444, 925` *(3)* | Integration tests | **Non-Issue** | Test harness deserializing CLI output/fixtures; no production attack surface. |
| `crates/kuna-cli/tests/wide_shift_emission.rs:13` *(1)* | Integration tests | **Non-Issue** | Test harness deserializing CLI output/fixtures; no production attack surface. |
| `crates/kuna-cli/tests/wrap_add_emission.rs:23` *(1)* | Integration tests | **Non-Issue** | Test harness deserializing CLI output/fixtures; no production attack surface. |
| `crates/kuna-cli/tests/decompile_project_cli.rs:942` *(1, 3 paths)* | Integration tests | **Non-Issue** | Test harness deserializing CLI output/fixtures; no production attack surface. |

---

## Code Quality, Logic & Reliability Findings

### 1. CI Lint Coverage Gap & `kuna-analysis` `HashMap`/`HashSet` Debt
- `decompiler/Cargo.toml:43` denies `std::collections::{HashMap, HashSet}` workspace-wide for deterministic output ordering, but `Makefile:127` runs `cargo clippy --release` on only 5 of 15 crates (`kuna-cli`, `kuna-base`, `kuna-num`, `kuna-jvm`, `kuna-managed`).
- Running `cargo clippy --no-deps` on the 10 excluded crates revealed:
  - **`kuna-analysis`:** 574 errors (`571` matched `disallowed_types` lines: **321 `HashMap`**, **250 `HashSet`**; top files: `loader/elf_plt.rs` 40, `loadimage_object.rs` 31, `analyzers/rtti/kuna_itaniumrtti.rs` 25, `listing/xrefs.rs` 22, `analyzers/rtti/kuna_itaniumctors.rs` 21) + **195 warnings**.
  - **`kuna-slacomp`:** 32 warnings (including identical `if`/`else if` blocks in `slgh_compile.rs:1818` `shift_unique_handle`).
  - **`kuna-sleigh`:** 9 warnings.
  - **`kuna-wasm`:** 5 warnings (auto-deref `&*bytes` -> `&bytes` in `crates/kuna-wasm/src/lib.rs:322, 335, 342, 517, 621`).
  - **`kuna-decomp`:** 4 warnings.
  - **`kuna-ghidra`:** 1 warning.
  - **`kuna-console`, `kuna-dex`, `kuna-harness`, `kuna-lift-diff`:** 0 warnings/errors.

### 2. Compiler & Serena `rust-analyzer` Warnings (9 Items)
- `kuna-decomp/src/p4_calls/funcdata_callsite.rs:70`: `private_interfaces` (`pub fn check_input_trial_use` exposes `pub(crate) struct Contenders`; sole caller is `ActionActiveParam::check_call_trials` in `coreaction_protos.rs:1310,1337` -> narrow to `pub(crate)`).
- `kuna-decomp/src/p4_calls/kuna_argkeep.rs:511`: unused `size` parameter in `fills_before` (sole caller `release_carried:643`); doc comment specifies `[addr, addr+size)` range check—verify whether range overlap was omitted accidentally.
- `kuna-sleigh/src/slghpatexpress.rs:1705`: dead assignment `endbit -= 8` in `build_single` (safe to delete).
- Unused imports/variables: `kuna_callresult.rs:10`, `kuna_fatstr.rs:56`, `kuna_sharedbytes.rs:20`, `printc/tests.rs:3545,3558`, `mips_elf_selection.rs:2,4`, `jsonfmt.rs:10`.

### 3. Production `.unwrap()` Panic Surfaces (DoS on Malformed Binaries)
- `kuna-decomp/src/p2_lift/jumptable.rs`: **273 production `.unwrap()`** (0 in tests) across 7,444 lines.
- `kuna-decomp/src/p3_dataflow/kuna_stackalloc.rs`: **197 production `.unwrap()`** (1,783 in tests) across 13,655 lines.
- By contrast, `kuna-analysis/src/loader/reloc_apply.rs`, `loadimage_object.rs`, and `heritage.rs` have 0–1 production `.unwrap()` calls.

### 4. Python Tooling Bugs (Serena Pyright + Ruff + CodeQL)
- `scripts/javabench/cfg.py:460`: `fin_clause.named_children` accessed without `None` narrowing (Pyright `reportOptionalMemberAccess`).
- `scripts/javabench/cfg.py:196`: `if kind == "return" or True:` always connects to `EXIT` (Ruff `SIM222`).
- `scripts/javabench/tests/test_metrics.py:300`: no-op `assert ... or True` (Ruff `SIM222`).
- `scripts/javabench/projects.py:99, 300`: `DATASET_DIR` / `RESULTS_DIR` injected via `globals()` inside `configure()` (raw `NameError` if called early; Pyright `reportUndefinedVariable` / Ruff `F821`).
- Loop-closure captures (`B023`): `decbench/status.py:34`, `port_status.py:90`, `test_repipe_mergecheck.py:106, 115`.
- ReDoS-prone regex: `scripts/observatory/schedule.py:23-24` (`(?:[\w:]+::)*` -> `(?:[A-Za-z0-9_]+::)*`; runs on trusted in-repo `universalaction.rs`).
- Total Ruff backlog: **840 issues** (204 auto-fixable, including 16 `SIM115`, 9 `S112`, 7 `S110`).

### 5. JavaScript Regex Precedence Bug
- `integrations/web/decompile/arch.js:29`: `/thumb|t$/i` (CodeQL `js/regex/missing-regexp-anchor`, CVSS `7.8`) leaves `thumb` unanchored; verify whether `/(?:thumb|t)$/i` or `/^thumb|t$/i` is intended.

---

## Remaining Validation Items

| Item | Location | Verification Needed |
| :--- | :--- | :--- |
| **`PrintC::emit_fd` panic-safety** | `kuna-decomp/src/p9_emit/printc.rs:1580, 2322, 2893, 3007` | Pointer cleared without a `Drop` guard; `decompile_drive.rs` has 7 `catch_unwind` sites. Confirm whether `PrintC` is ever reused after unwind without `clear()`, and add a `Drop` guard regardless. |
| **`renderStringList` HTML escaping** | `integrations/web/decompile/app.js:701` | Verify `renderStringList` escapes extracted binary strings before assigning `els.strList.innerHTML`. |
| **5 `build.rs` scripts** | `fid/build.rs`, `kuna-cli/build.rs`, `kuna-console/build.rs`, `kuna-decomp/build.rs`, `kuna-jvm/build.rs` | Line-by-line supply-chain / build-time execution review (including `kuna-jvm/build.rs:51`). |
| **`memmap2::map_copy_read_only`** | `kuna-analysis/src/image_bytes.rs:34` | Document/confirm handling of concurrent external file truncation (`SIGBUS` caveat). |
| **Remaining `rust_local_rerun.sarif` hits** | `783` `path-injection`, `210` `command-line-injection` | Expected high CLI noise; spot-check non-test `Command::new` sites (`jobs.rs:1074`, `paths.rs:261`, `armember.rs:330`, `kuna_cheader.rs:171`, `project.rs:2744`). |
| **`rust_unused.sarif` (1,095 hits)** | `/content/sec_audit/codeql/rust_unused.sarif` | Optional dead-code cleanup (`692` unused-value, `328` dead-code, `75` unused-variable). |

---

## Rejected / Non-Issue Triage

- **9 `rust/unsafe-deserialization` test hits:** `indirect_dispatch.rs`, `nullable_relocations.rs`, `rust_signature_summary.rs`, `wide_shift_emission.rs`, `wrap_add_emission.rs`, `decompile_project_cli.rs` — integration tests only.
- **Semgrep `dangerous-subprocess-use-tainted-env-args` (4 `ERROR`):** `scripts/huge_function_bench.py:94,96,107`, `scripts/javabench/roundtrip.py:107` — argument lists with no `shell=True`; intended local benchmark harness behavior.
- **Semgrep `insecure-hash-algorithm-sha1` (7 `WARNING`):** `scripts/decbench/{typescore,typesweep}.py`, `scripts/pipeline/select.py`, `scripts/repipe/{grade,needs,probe,webui}.py` — non-cryptographic truncated ID/fingerprint prefixes.
- **CodeQL `py/overly-permissive-file` (3 `WARNING`) & Semgrep `insecure-file-permissions` (2 `WARNING`):** `scripts/repipe/{verify.py:238, workspace.py:126,548}` — intentional executable bits on staged helper binaries.
- **CodeQL `js/missing-origin-check` (1 `WARNING`):** `integrations/web/kuna-worker.js:118` — dedicated Web Worker (`self.onmessage`), where `event.origin` is empty and only the spawning same-origin page can message it.
- **CodeQL `js/client-side-request-forgery` (3 `WARNING`):** `integrations/web/kuna-web.js:100,147,186` — fetches configured same-origin WASM/spec assets.
- **17 of 19 Semgrep non-`tests/` `temp-dir` hits:** Confirmed inside `#[cfg(test)]` test helper functions.
- **Scoped FFI & generated-code text:** `kuna_checkedarena.rs`, `kuna_hostmem.rs`, `kuna_allocrelease.rs:14`, `kuna_fnmemory.rs:326`, `managed/heap.rs:24`, and emitted Rust source strings in `kuna_rustfmtio.rs:208`, `kuna_ruststorewidth.rs:276`, `printc.rs:9672`.
- **Semgrep blind-spot scan:** `kuna_stackalloc.rs` and the 5 Rust partial-parse files (`funcdata_resolveflow.rs`, `dynamic.rs`, `kuna_storereach.rs`, `varmap.rs`, `region_structurer.rs`) contained 0 `unsafe {`, `Command::new`, or `std::fs::` calls.

---

## Prioritized Remediation Plan

1. **Immediate (Dependencies, Memory Soundness & OOM/Deserialization Bounds)**
   - Bump `serde_json >= 1.0.157`, `rustix >= 1.1.6`, `serde` (non-yanked), and check `pin-project-lite`; verify with `cargo audit`.
   - Inspect and bound the allocation at `crates/kuna-analysis/src/listing/kuna_pdecode.rs:999` and verify message framing/size limits at `crates/kuna-cli/src/jobs/wire.rs:630`.
   - Refactor the 4 whole-struct raw-pointer aliasing UB sites (`decompile_drive.rs`, `sleigh.rs`, `corpus.rs`, `kuna-console/src/engine.rs`) and add a `Drop` guard for `PrintC::emit_fd` (`printc.rs:2893`).
2. **Short Term (Concrete Bugs & Hardening)**
   - Fix `scripts/decbench/rescore.py:141` (`NamedTemporaryFile`), `scripts/javabench/fetch.py:109` (`filter="data"`), `integrations/ghidra/live-smoke/WrappedStackStorage.java:16` (disable DTDs/XXE), `integrations/ghidra/.../KunaCoreSwap.java:236` (`ownerOnly = true`), `integrations/web/dev-viz/app.js:201,204` (`esc(phase.id)`), and `decompiler/crates/kuna-cli/src/embedded_specs.rs:72` (`0o700` + UID ownership check).
   - Fix the 9 Rust compiler/LSP warnings (verify `kuna_argkeep.rs:511` range-check intent), `scripts/javabench/{cfg,projects}.py`, `test_metrics.py:300`, `arch.js:29`, and `B023` closures.
3. **CI & Structural Hardening**
   - Expand `make lint` (`Makefile:127`) incrementally across the remaining 10 crates after addressing the 571+ `HashMap`/`HashSet` sites in `kuna-analysis`.
   - Add `cargo audit` and a baseline `ruff check --select E,F,B,SIM` gate to `.github/workflows/tests.yml`.
   - Incrementally replace production `.unwrap()` calls in `jumptable.rs` (273) and `kuna_stackalloc.rs` (197) with `Option`/`KunaResult` propagation, and extract inline `#[cfg(test)]` modules.