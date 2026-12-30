# Kuna

<p align="center">
  <img src="./assets/kuna-readme.svg" width="240" alt="Kuna Logo">
</p>

Kuna is an agent-optimized decompiler built to explore the scientific limits of agentic development and use.
It is led by the [Noelo Lab](https://noelo.org) at the University of Georgia.
Kuna is written in Rust and was originally based on [Ghidra](https://github.com/nationalsecurityagency/ghidra) but has since diverged in multiple features and [designs](#design).
It is built on decades of [traditional decompiler research](https://docs.google.com/spreadsheets/d/13QUqON6cwNADk-2E1hwiKxXeCd0ESXUmkA9_dweCESM/edit?usp=sharing) and aims to improve the field.

Kuna is used by [thousands](https://img.shields.io/github/downloads/Noelo-Lab/kuna/total) of people monthly to understand programs and by various companies to secure software at scale.
It is highly performant, holding the top 🏆 position on [DecBench](https://decbench.com) against modern decompilers for perfect C recovery.
It is also fast, decompiling a 19MB binary in under [3 minutes](https://github.com/Noelo-Lab/kuna/issues/510#issuecomment-5645307854).
These wins are only possible thanks to our growing contributors and [sponsors](#acknowledgement) who keep Kuna improving.

Learn more about the approach, goals, and science of Kuna in this [post](https://noelo.org/blog/kuna-pipeline/).

**Questions? Join our Discord**:

[![Discord](https://img.shields.io/discord/1542982153912975470?label=Discord&logo=discord&logoColor=white&color=5865F2&style=flat)](https://discord.gg/vAQ8BKUPXv)
[![Total GitHub release downloads](https://img.shields.io/github/downloads/Noelo-Lab/kuna/total?label=release%20downloads)](https://github.com/Noelo-Lab/kuna/releases)
[![Featured on Made with REA](https://madewithrea.com/badges/featured.svg)](https://madewithrea.com/builds/kuna-agent-first-rust-decompiler-ported-from-ghidra)


## Install & Usage
Kuna is distributed as a single Rust binary and is supported on Linux, macOS, and Windows.
The recommended usage of Kuna is the [CLI](#cli) as an agent tool, but it can also be used in the [web browser](#web-browser-usage) or in the [Ghidra GUI](#ghidra-gui-usage).

### CLI
**Linux and macOS**:
```bash
curl -fsSL https://raw.githubusercontent.com/Noelo-Lab/kuna/main/scripts/install.sh | bash
```

On Windows, it can be downloaded from the [release](https://github.com/Noelo-Lab/kuna/releases) page.
After installation, you or your agent can utilize it like so:

```bash
kuna decompile ./stripped.bin 0x401040 --addr
# decompiles a full binary, returning .c, .h, and .asm files
kuna decompile-project ./a.out
# flip a feature internal to the decompiler (useful for LLMs)
kuna decompile ./a.out main --option compareform canonical
# for agents: install the official kuna skill
kuna install-skill
```

Note: Kuna intentionally does not contain an MCP implementation, which we found to be categorically slower and more inefficient than a CLI.
The intended use of Kuna is to provide an agent with one-time source that can be generated using the `decompile-project` feature.

A demo from the talk at [Unprompted Con 2026](https://youtu.be/CQ1Pvkk-B0U?t=930) demonstrates how this design can benefit agents.

### Web Browser
Since Kuna is written in Rust, you can also use it in the web browser through WebAssembly.
This will do all of the work on your machine, which means the binary remains private in your browser.

Visit [decompile.run](https://decompile.run) to use it.


### Ghidra GUI
Since Kuna was originally a Ghidra port, the output format has remained largely compatible with Ghidra's GUI.
You can use the Kuna core as the Ghidra decompiler inside of the traditional Ghidra GUI.
You can either build the extension (`./integrations/ghidra`) or download the extension for the latest release.

The extension will work on all platforms Kuna is supported on.
To install and activate Kuna in Ghidra, do the following:
1. Download it from the [releases](https://github.com/Noelo-Lab/kuna/releases/download/v1.157/kuna-v1.157-KunaDecompiler-ghidra_12.1.2.zip), named `kuna-version-KunaDecompiler-ghidra....zip`.
2. In Ghidra: File → Install Extensions… → + → select the zip → restart.
3. In Ghidra: File → Configure → Miscellaneous → check KunaDecompilerPlugin.

Now, when you decompile, you should see `/* Kuna v{version} */` in the decompilation.

![](./assets/kuna_ghidra.png)

All native Ghidra features are not yet supported, so please report them when you find issues.
To disable the Kuna backend, simply disable the plugin in `File -> Configure`.

### Ghidra Headless Usage
To use Kuna as the decompiler backend for headless Ghidra (PyGhidra, REA), swap the native decompiler binary directly.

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

## Project Goals

LLM agents, like [Codex](https://chatgpt.com/codex/), have fundamentally changed how we reverse engineer and ultimately secure binaries.
Instead of humans looking directly at decompilers, LLMs are increasingly the ones using them, and humans instead read the agents' logs.
As such, it feels natural that decompilers should become oriented and optimized around agents.
Additionally, we can use those agents to automatically refine the tool they depend on.

Although agents should write most of the code in this project, insight into what should be written and how it should be designed is still needed at times.
This project takes two main stances on pipeline design and feature design based on other decompilers that have shown success.

In total, this project aims for the following goals:

1. **Autonomous refinement**: we must design datasets, prompts, and tools for LLMs to continue to improve the decompiler while we are sleeping. This improvement should be based on science and, ideally, solid metrics. Currently, [DecBench](https://decbench.com/) serves to facilitate the data and metrics needed for refinement.
2. **Agent-first**: we must prioritize the quality of the decompilation text over other (normally important) aspects of decompilers, like GUIs or visualization tools. This also means we should strike a balance between features and speed, since the bottleneck on big binaries will be the decompiler. Additionally, we will explore optimal ways to give LLMs access to the decompiler.
3. **Tunable**: when we instruct our LLMs to develop new features, either through human involvement or automation, we should make these features toggleable and configurable for different contexts. As an example, reversers may want high-level code, while pwners want low-level code. This discrepancy means users have different goals of decompilation, and our feature implementation style should match that.

## Design

On the engineering side, the decompiler design aims to align with two other aspects:

1. **Phase-based**: each phase of the decompiler should be well defined to give LLMs a better chance at finding features and code when they need to make changes. This also makes it easier to debug and improve.
2. **Natural language spec**: every impactful feature and algorithm should be described, at least in part, in the natural language specification of the decompiler (`./docs/spec`). This is closely aligned with the stage-based model and should provide a way for humans to audit high-level ideas in the decompiler.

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

Everything lands in `decompiler/target/release/`. For development, work in the Cargo workspace
directly: `cd decompiler && cargo build` / `cargo test --workspace`.

### Test
```bash
make test        # the 675/675 decompiler regression parity (tests/datatests/ vs docs/baseline.json)
make test-stages # the kuna-owned issue testcases (tests/stages/ vs docs/baseline-stages.json)
make test-jvm    # the JVM engine's Vineflower-derived corpus (decompiler/managed/kuna-jvm/corpus/: every case matches)
make rust-test   # the full cargo workspace suite (ported unit tests, golden differential
                 # vectors, SLEIGH-compiler .sla content-parity, docs/options.md freshness, ...)
                 # The JVM tests in both run only for a change to the Java section
                 # (scripts/jvm_scope.py); JVM=1 runs them anyway.
make check-spec  # docs/spec/ honesty: anchors and inline code paths resolve, and each
                 # phase folder is owned by exactly one spec chapter
```

`make test` compiles the specs with the Rust SLEIGH compiler and decodes the XML regression
corpus.

## Acknowledgement
Kuna is only possible through the support it receives from the community and sponsors.
We are especially grateful for the generous sponsorship from the [Air Force Research Lab](https://www.afrl.af.mil/) (VRFP, SA10032026051342),
[Metalware](https://www.metalware.com/) (VRFP), and the Department of Defense.

---

Need to get in touch? Contact the lead maintainer [Zion Basque](https://zionbasque) through email: zionbasque@uga.edu.
