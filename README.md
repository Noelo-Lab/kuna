# Kuna

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./integrations/web/assets/img/kuna-mark.svg">
    <img src="./integrations/web/assets/img/kuna-mark.svg" width="240" alt="Kuna Logo">
  </picture>
</p>

Kuna is an agent-optimized decompiler built to explore the scientific limits of agentic development and use.
The [Noelo Lab](https://noelo.org) at the University of Georgia leads the project.
Kuna is written in Rust. It was originally based on [Ghidra](https://github.com/nationalsecurityagency/ghidra) and has since diverged in several features and [design choices](#design).
It builds on decades of [traditional decompiler research](https://docs.google.com/spreadsheets/d/13QUqON6cwNADk-2E1hwiKxXeCd0ESXUmkA9_dweCESM/edit?usp=sharing) and aims to advance the field.

People use Kuna to understand programs, and companies use it to secure software at scale. Its GitHub releases have been downloaded tens of thousands of times.
Kuna holds the top 🏆 position among modern decompilers for perfect C recovery on [DecBench](https://decbench.com).
It can decompile a 19 MB binary in [under three minutes](https://github.com/Noelo-Lab/kuna/issues/510#issuecomment-5645307854).
These wins are only possible thanks to our growing contributors and [sponsors](#acknowledgement) who keep Kuna improving.

In October 2026, Noelo Lab reported about 2,000 monthly users of Kuna's browser demo. Read more about the project's approach, goals, and adoption in the [October update](https://noelo.org/blog/kuna-pipeline/).

**Questions? Join our Discord.**

[![Discord](https://img.shields.io/discord/1542982153912975470?label=Discord&logo=discord&logoColor=white&color=5865F2&style=flat)](https://discord.gg/vAQ8BKUPXv)
[![Featured on Made with REA](https://madewithrea.com/badges/featured.svg)](https://madewithrea.com/builds/kuna-agent-first-rust-decompiler-ported-from-ghidra)
[![Total GitHub release downloads](https://img.shields.io/github/downloads/Noelo-Lab/kuna/total?label=release%20downloads)](https://github.com/Noelo-Lab/kuna/releases)

## Install & Usage

Kuna is distributed as a single Rust binary and is supported on Linux, macOS, and Windows.
Use the [CLI](#cli) with an agent, or run Kuna in a [web browser](#web-browser) or the [Ghidra GUI](#ghidra-gui).

### CLI

**Linux and macOS** (x86-64 and ARM64)

```bash
curl -fsSL https://raw.githubusercontent.com/Noelo-Lab/kuna/main/scripts/install.sh | bash
```

**Windows** (PowerShell on x64 or Windows 11 on ARM with x64 emulation)

```powershell
irm https://raw.githubusercontent.com/Noelo-Lab/kuna/main/scripts/install.ps1 | iex
```

Rerun the installer to update Kuna, or download the binary from [GitHub Releases](https://github.com/Noelo-Lab/kuna/releases).
On Linux and macOS, add `~/.local/bin` to your `PATH` if needed, or run `~/.local/bin/kuna --version` to check the install.
On Windows, the installer adds the install directory to your user `Path`.

After installing Kuna, you or your agent can run these commands.

```bash
kuna decompile ./stripped.bin 0x401040 --addr
# Decompile an entire binary and write .c, .h, and .asm files.
kuna decompile-project ./a.out
# Set a decompiler option.
kuna decompile ./a.out main --option compareform canonical
# Install the official Kuna skill for agents.
kuna install-skill
```

Kuna uses a CLI for agent integration because we found MCP slower and less efficient for this workflow.
Use `decompile-project` to generate the source once and give it to your agent to analyze.

### Web Browser

Kuna runs locally in your browser through WebAssembly, so your binary stays on your machine.

Visit [decompile.run](https://decompile.run) to use it.

### Ghidra GUI

Kuna's output format remains largely compatible with Ghidra's GUI, where Kuna can serve as the decompiler backend.
The extension works on every platform Kuna supports. Build it from [`integrations/ghidra/`](integrations/ghidra/) or install a prebuilt copy.

1. Download the [`KunaDecompiler` extension ZIP](https://github.com/Noelo-Lab/kuna/releases/download/v1.157/kuna-v1.157-KunaDecompiler-ghidra_12.1.2.zip) for Ghidra 12.1.2.
2. In Ghidra, go to **File → Install Extensions…**, click **+**, select the ZIP, and restart.
3. Go to **File → Configure → Miscellaneous** and enable `KunaDecompilerPlugin`.

Now, when you decompile, you should see `/* Kuna v{version} */` in the decompilation.

![](./assets/kuna_ghidra.png)

Support for native Ghidra features is still in progress. Please report any issues you encounter.
To switch back to Ghidra's decompiler, disable the plugin under **File → Configure**.

### Ghidra Headless Usage

To use Kuna as the decompiler backend for headless Ghidra through PyGhidra or REA, replace the native decompiler binary directly.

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
3. Decompile a function and look for the `/* Kuna v<version> */` marker to verify the swap.

## Project Goals

LLM agents, like [Codex](https://chatgpt.com/codex/), have fundamentally changed how we reverse engineer and ultimately secure binaries.
LLM agents increasingly use decompilers directly, and humans read the agents' logs.
As such, it feels natural that decompilers should become oriented and optimized around agents.
Additionally, we can use those agents to automatically refine the tool they depend on.

Although agents should write most of the code in this project, people still help decide what to build and how to design it.
The project's approach to pipeline and feature design draws on other successful decompilers.

The project has three goals.

1. **Autonomous refinement** requires us to design datasets, prompts, and tools for LLMs to continue to improve the decompiler while we are sleeping. This improvement should be grounded in scientific evidence and, where possible, measurable results. Currently, [DecBench](https://decbench.com/) provides data and metrics for that work.
2. An **agent-first design** prioritizes the quality of the decompilation text over other (normally important) aspects of decompilers, like GUIs or visualization tools. We balance features with speed because decompilation can become a bottleneck on large binaries. Additionally, we will explore optimal ways to give LLMs access to the decompiler.
3. **Tunable features** let users and agents turn options on and off or configure them for different tasks. For example, reverse engineers may want high-level code for one task and low-level detail for another.

## Design

Two principles guide the decompiler's design.

1. A **phase-based design** defines clear responsibilities so LLMs can locate the relevant code when making changes. This also makes it easier to debug and improve.
2. A **natural language specification** describes important decompiler features and algorithms (`./docs/spec`). It follows the stage-based model so readers can review the design phase by phase.

The phase model and its options are documented in these files.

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

Everything lands in `decompiler/target/release/`. For development, work in the Cargo workspace
directly: `cd decompiler && cargo build` / `cargo test --workspace`.

### Tests

```bash
make test        # the 675/675 decompiler regression parity (tests/datatests/ vs docs/baseline.json)
make test-stages  # the kuna-owned issue testcases (tests/stages/ vs docs/baseline-stages.json)
make test-jvm    # the JVM engine's Vineflower-derived corpus (decompiler/managed/kuna-jvm/corpus/: every case matches)
make rust-test   # the full cargo workspace suite (ported unit tests, golden differential
                 # vectors, SLEIGH-compiler .sla content-parity, docs/options.md freshness, ...)
make check-spec  # docs/spec/ honesty: anchors and inline code paths resolve, and each
                 # phase folder is owned by exactly one spec chapter
```

`make test` compiles the specs with the Rust SLEIGH compiler and decodes the XML regression
corpus.

## Acknowledgement

Kuna is only possible through the support it receives from the community and sponsors.
We are especially grateful for the support of the [Air Force Research Laboratory](https://www.afrl.af.mil/) (VRFP, SA10032026051342),
[Metalware](https://www.metalware.com/) (VRFP), and the Department of Defense.

---

Contact lead maintainer [Zion Basque](https://www.zionbasque.com/) at [zionbasque@uga.edu](mailto:zionbasque@uga.edu).
