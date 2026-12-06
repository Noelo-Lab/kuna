# Kuna

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./integrations/web/assets/img/kuna-mark-dark.svg">
    <img src="./integrations/web/assets/img/kuna-mark.svg" width="240" alt="Kuna Logo">
  </picture>
</p>

An agent-first decompiler designed to be refined by other agents.
Kuna is written in Rust and was originally ported from [Ghidra](https://github.com/nationalsecurityagency/ghidra), but has since diverged on multiple features and pipeline designs.
This project is an _experiment_ to establish how far the autonomous refinement of decompilers can push research in the field.
Learn more about this approach in this [post](https://noelo.org/blog/kuna-release/).

🏆 Kuna has held the top position on [DecBench](https://decbench.com) against most modern decompilers for optimized C. Kuna is also one of the _fastest_ decompilers on the planet, decompiling a 19MB binary in under [3 minutes](https://github.com/Noelo-Lab/kuna/issues/510#issuecomment-5645307854). These wins are only possible thanks to our growing contributors and [sponsors](#acknowledgement) who keep Kuna improving. 

**Questions? Join our Discord**:

[![Discord](https://img.shields.io/discord/1542982153912975470?label=Discord&logo=discord&logoColor=white&color=5865F2&style=flat)](https://discord.gg/vAQ8BKUPXv)
[![Featured on Made with REA](https://madewithrea.com/badges/featured.svg)](https://madewithrea.com/builds/kuna-agent-first-rust-decompiler-ported-from-ghidra)

## Install & Usage
Kuna is distributed as a single Rust binary and can be run on most systems.
It can be used either on the [CLI](#cli-usage), the [web browser](#web-browser-usage), or in the [Ghidra GUI](#ghidra-gui-usage) (as the decompiler backend), most found in [releases](https://github.com/Noelo-Lab/kuna/releases).

### CLI Usage
If building from source, you can find the `kuna` binary in `decompiler/target/release/kuna`.
Otherwise, you can find it in the latest [release](https://github.com/Noelo-Lab/kuna/releases) for your OS (Linux, Windows, MacOS supported). The release `kuna` is a single self-contained binary: the compiled SLEIGH specs are built in. 

```bash
kuna decompile ./a.out main
kuna decompile ./stripped.bin 0x401040 --addr
# decompiles a full binary, returning a .c, .h, and .asm file
kuna decompile-project ./a.out
# flip a feature internal to the decompiler (useful for LLMs)
kuna decompile ./a.out main --option compareform canonical
# JVM class files, jars and directories decompile to Java (Kotlin classes to Kotlin)
kuna decompile app.jar com.ex.Main
```

Find options by name or symptom with `kuna catalog --engine all --search "jump table"`. Read a match with `kuna catalog --option NAME --json`. Both commands use the catalog shipped in the binary.

When using it with an agent, install the built-in [skill](skills/kuna/SKILL.md) to inform your agent on its efficient usage.
It ships inside the binary, so `kuna install-skill` sets it up for Claude Code, Codex and OpenCode offline (`--dir DIR` for other agents, `--print` to just read it).

### Web Browser Usage
Since Kuna is written in Rust, you can also use it in the web browser through WebAssembly.
This will do all of the work on your machine, which means the binary remains private.

Visit [decompile.run](https://decompile.run) to use it.

The code for deploying your own site can be found in `./integrations/web`

### Ghidra GUI Usage
Since Kuna is originally a Ghidra port, the output format has remained largely compatible with Ghidra proper.
You can use the Kuna core as the Ghidra decompiler inside of the traditional Ghidra GUI.
You can either build the extension (`./integrations/ghidra`), or download the extension for the latest release.

The extension will work on all platforms Kuna is supported on.
To install and activate Kuna in Ghidra, do the following:
1. Download it from the [releases](https://github.com/Noelo-Lab/kuna/releases/download/v1.157/kuna-v1.157-KunaDecompiler-ghidra_12.1.2.zip) , named `kuna-version-KunaDecompiler-ghidra....zip`.
2. In Ghidra: File → Install Extensions… → + → select the zip → restart.
3. In Ghidra: File → Configure → Miscellaneous → check KunaDecompilerPlugin.

Now, when you decompile, you should see `/* Kuna v{version} */` in the decompilation.

![](./assets/kuna_ghidra.png)

All native Ghidra features are not yet supported, so please report them when you find issues.
To disable the Kuna backend, simply disable the plugin in `File -> Configure`.

### Ghidra Headless Usage

The Kuna extension swaps the decompiler from a CodeBrowser plugin, and headless Ghidra (`analyzeHeadless`, PyGhidra, or tools built on them like [REA](https://github.com/morluto/rea)) never loads GUI plugins.
To use Kuna as the decompiler backend there, swap the native decompiler binary directly.

1. Locate the stock Ghidra decompiler binary and back it up:
   ```bash
   cd "$GHIDRA_INSTALL_DIR/Ghidra/Features/Decompiler/os/linux_x86_64"
   cp decompile decompile.ghidra.orig
   ```
2. Replace it with the Kuna backend from the extension zip's `KunaDecompiler/os/linux_x86_64/` directory:
   ```bash
   cp /path/to/KunaDecompiler/os/linux_x86_64/kuna_ghidra decompile
   chmod +x decompile
   ```
3. Verify the swap: decompile a function and check for the `/* Kuna v<version> */` marker in the output.

No specs download is needed: `kuna_ghidra` gets the processor specs and p-code from Ghidra itself.
If `./decompile --version` fails instead of printing a version (``version `GLIBC_2.34' not found``, or `No such file or directory` on Alpine and NixOS), copy `kuna_ghidra_static` from the same directory instead: it is the same backend linked statically, and runs on any Linux.
On other platforms, use the matching `os/<platform>/` directory (`linux_arm_64`, `mac_x86_64`, `mac_arm_64`, or `win_x86_64`, where both files end in `.exe`).
To revert to the stock Ghidra decompiler, restore the backup with `cp decompile.ghidra.orig decompile`.
The [extension README](integrations/ghidra/KunaDecompiler/README.md#use-with-pyghidra-headless--scripting) also covers an in-script PyGhidra toggle and a drop-in that leaves the stock binary untouched.
This method was tested with Ghidra 12.1.2 and REA 3.1.0.

## Project Goals

LLM agents, like [Codex](https://chatgpt.com/codex/), have fundamentally changed how we reverse engineer and ultimately secure binaries.
Instead of humans looking directly at decompilers, LLMs are increasingly the ones using them, and humans instead read the agents' logs.
As such, it feels natural that decompilers should become oriented and optimized around agents.
Additionally, we can use those agents to automatically refine the tool they depend on.

Although agents should write most of the code in this project, insight into what should be written an how it should be designed is still needed at times.
This project takes two main stances on pipeline design and feature design based on other decompilers that have shown success.

In total, this projects aims for the following goals:

1. **Autonomous refinement**: we must design datasets, prompts, and tools for LLMs to continue to improve the decompiler while we are sleeping. This improvement should be based on science, and, ideally, solid metrics. Currently, [DecBench](https://decbench.com/) serves to facilitate the data and metrics needed for refinement. 
2. **Agent-first**: we muse prioritize the quality of the decompilation text over other (normally important) aspects of decompilers, like GUIs or visualization tools. This also means we should strike a balance between features and speed, since the bottleneck on big binaries will be the decompiler. Additionally, we will explore optimal ways to give LLMs access to the decompiler.
3. **Tunable**: when we instruct our LLMs to develop new features, either through human involvement or automation, we should make these features toggalable and configurable for different context. As an example, reversers may want high-level code, while pwners want low-level code. This discrepancy means uses have different goals of decompilation, and our feature implementation style should match that.

## Design

On the engineering side, the decompiler design aims to align with two other aspects:

1. **Phase based**: each phase of the decompiler should be well defined to give LLMs a better chance at finding features and code when they need to make changes. This also makes it easier to debug and improve.
2. **Natural language spec**: every impactful feature and algorithm should be described, at least in part, in the natural language specification of the decompiler (`./docs/spec`). This is closely aligned with the stage-based model, and should provide a way for humans to audit high-level ideas in the decompiler. 

The phases are described in the following files:
- `docs/phases.md` — the stage model at a glance (the runtime registry is queryable via the `stage list/map/catalog` console commands).
- `docs/options.md` — the tiered option catalog (transforms = the LLM control surface,
  with a generated symptom index)

## Development

The majority of code analysis and creation is expected to be done with frontier LLMs in an agentic framework like Codex or Claude Code.
The agent-facing guidance lives in [`AGENTS.md`](AGENTS.md) (a symlink to `docs/agents.md`), which holds the enforced rules for contributing features and a doc map to everything else.

### Building from Source
You only need a **Rust toolchain** (`cargo`).

```bash
make binaries   # cargo-build the decompiler (decomp_dbg, decomp_test_dbg),
                # the SLEIGH compiler (slacomp), and the `kuna` CLI
make specs      # compile every SLEIGH .slaspec -> .sla with slacomp (the decoder needs these)
make            # = binaries + specs
cd decompiler && cargo build --release -p kuna-cli --features embed-specs
                # after `make specs`: a `kuna` that carries the specs, as releases do
```

Everything lands in `decompiler/target/release/`. For development, work in the cargo workspace
directly: `cd decompiler && cargo build` / `cargo test --workspace`.

### Test
Five gates, all expected green before every commit:

```bash
make test        # the 675/675 decompiler regression parity (tests/datatests/ vs docs/baseline.json)
make test-stages # the kuna-owned issue testcases (tests/stages/ vs docs/baseline-stages.json)
make test-jvm    # the JVM engine's Vineflower-derived corpus (decompiler/managed/kuna-jvm/corpus/: every case matches)
make rust-test   # the full cargo workspace suite (ported unit tests, golden differential
                 # vectors, SLEIGH-compiler .sla content-parity, docs/options.md freshness, ...)
make check-spec  # docs/spec/ honesty: anchors and inline code paths resolve, and each
                 # phase folder is owned by exactly one spec chapter
```

`make test` compiles the specs with the Rust SLEIGH compiler and decodes the XML regression
corpus (`tests/datatests/`, 83 files / 675 assertions) with the Rust decompiler.

### Layout

| Path | What it is |
|---|---|
| `decompiler/` | The engine — a cargo workspace. `kuna-decomp` (the decompiler, phase-foldered `p0_knowledge/`…`p9_emit/`), `kuna-analysis` (the loader/analyzer tier), `kuna-sleigh`/`kuna-slacomp` (SLEIGH runtime + compiler, binary `slacomp`), `kuna-console` (the `decomp_dbg`/`decomp_test_dbg` binaries), `kuna-cli` (the `kuna` binary), `kuna-ghidra`/`kuna-wasm` (the Ghidra and browser front-ends), plus support crates |
| `decompiler/managed/` | Non-native engines: `kuna-jvm`, a Rust port of [Vineflower](https://github.com/Vineflower/vineflower) 1.12.0 and its bundled plugins that decompiles JVM class files and jars to Java, and Kotlin classes to Kotlin (`docs/jvm.md`) |
| `tests/datatests/` | Upstream XML decompilation regression tests (83 files → 675 assertions); the corpus `make test` runs |
| `tests/stages/` | kuna-owned issue testcases; the corpus `make test-stages` runs |
| `tests/golden/` | Differential golden vectors for the workspace suite (`make rust-test`) |
| `decompiler/managed/kuna-jvm/corpus/` | The JVM engine's regression corpus: class files and Vineflower's exact output for each; the corpus `make test-jvm` runs |
| `specs/Ghidra/Processors/` | Vendored SLEIGH processor specs; `.sla` are build artifacts produced by `slacomp` |
| `integrations/` | Front-ends embedding the engine: `ghidra/` (kuna as stock Ghidra's decompiler core) and `web/` (the project site + in-browser decompiler) |
| `scripts/` + `tools/` | Python helpers and drivers for the improvement pipeline (`docs/improvement-pipeline.md`) and the decbench campaign (`docs/decbench-loop.md`) |
| `Makefile` | Top-level build/test driver (Rust-only) |
| `docs/history.md` | The project history, incl. the C++→Rust port and its validation |

## Acknowledgement
Kuna is only possible through the support it receives from the community and sponsors.
We are especially grateful to the generous sponsorship from the [Air Force Research Lab](https://www.afrl.af.mil/) (VRFP, SA10032026051342),
[Metalware](https://www.metalware.com/) (VRFP), and the Department of Defense.

---

Need to get in touch? Contact the lead maintainer [Zion Basque](https://zionbasque) through email: zionbasque@uga.edu.
