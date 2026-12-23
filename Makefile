# kuna top-level build driver (Rust).
#
# The decompiler and the SLEIGH compiler are a Rust port of Ghidra's C++
# originals (see docs/history.md); the vendored C++ tree was removed once the
# port reached parity. Everything below builds and tests the Rust engine under
# decompiler/. The decompiler binaries keep the upstream names
# (decomp_dbg / decomp_test_dbg); the SLEIGH compiler is `slacomp`.

ROOT   := $(abspath $(dir $(lastword $(MAKEFILE_LIST))))
SPECS  := $(ROOT)/specs
ENGINE := $(ROOT)/decompiler
PROFILE ?= release
BINDIR  := $(ENGINE)/target/$(PROFILE)
SLACOMP := $(BINDIR)/slacomp
PYTHON  ?= python3
# Where `test-ghidra` tees its output for the two false-green canaries below
# (inside target/, which is gitignored, so a failed run leaves no repo litter).
GHIDRA_SIM_LOG := $(ENGINE)/target/ghidra-sim.log
# The JVM tests run only when a change touches the Java section (scripts/jvm_scope.py):
# test-jvm, the JVM crates and jvm_cli in rust-test, the JVM crates in lint and the JVM
# cases in test-cli. JVM=1 runs them and JVM=0 skips them.
JVM ?= auto
JVM_ON = $(PYTHON) $(ROOT)/scripts/jvm_scope.py --jvm "$(JVM)"
JVM_CRATES := kuna-jvm kuna-dex kuna-managed

.PHONY: all binaries specs test test-stages test-jvm verify-corpus test-cli test-tools test-diffverify-tools test-ghidra rust rust-test lint clean check-spec version observatory coverage

all: binaries specs

# Build the decompiler console binaries (decomp_dbg, decomp_test_dbg), the
# SLEIGH compiler (slacomp), and the user-facing `kuna` CLI (kuna-cli).
# Cargo manages parallelism + incrementality. (decomp_test_dbg lives in
# kuna-harness; kuna-cli pulls it in as a sibling at build time.)
binaries:
	cd $(ENGINE) && cargo build --$(PROFILE) -p kuna-console -p kuna-harness -p kuna-slacomp -p kuna-cli

rust: binaries

# Compile every vendored .slaspec -> .sla (next to the spec, gitignored) with the
# SLEIGH compiler. End-to-end correctness is `make test` (the built specs decode
# the corpus to 675/675).
specs: $(SLACOMP)
	$(SLACOMP) -a $(SPECS)

$(SLACOMP):
	cd $(ENGINE) && cargo build --$(PROFILE) -p kuna-slacomp

# Run the datatest harness (decomp_test_dbg) over the vendored XML regression
# tests, with baseline parity checking. Builds binaries/specs if missing. Driven
# by the `kuna` CLI; exit code is nonzero on any failure or baseline regression.
test: $(BINDIR)/kuna
	@test -x $(BINDIR)/decomp_test_dbg || $(MAKE) binaries
	@test -n "$$(find $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	cd $(ROOT) && $(BINDIR)/kuna test --datatests --baseline docs/baseline.json

# Same harness over the kuna-owned stage-model issue testcases (tests/stages/).
test-stages: $(BINDIR)/kuna
	@test -x $(BINDIR)/decomp_test_dbg || $(MAKE) binaries
	@test -n "$$(find $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	cd $(ROOT) && $(BINDIR)/kuna test --datatests \
	  --datatests-dir tests/stages --baseline docs/baseline-stages.json

# The JVM engine's regression corpus (decompiler/managed/kuna-jvm/corpus/README.md): every case must print its
# pinned text. Needs no SLEIGH specs and no JDK (the corpus pins its own options).
test-jvm:
	@[ "$$($(JVM_ON))" = 1 ] || exit 0; \
	set -ex; test -x $(BINDIR)/kuna || $(MAKE) $(BINDIR)/kuna; \
	cd $(ROOT) && $(BINDIR)/kuna test --jvm

# diffverify (docs/features/diffverify/): kuna-verify over both corpora, every
# verdict compared with docs/baseline-verify.json, function by function even
# where a file's function list changed. Fails only on a function that now
# differs (a new one included) or a file that can no longer be checked; lost
# coverage and other changes are listed, with the count of AGREES before/after.
# Re-record: make verify-corpus VERIFY_ARGS='--save-baseline docs/baseline-verify.json'
verify-corpus:
	cd $(ENGINE) && cargo build --$(PROFILE) -p kuna-verify
	@test -n "$$(find $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	cd $(ROOT) && $(BINDIR)/kuna-verify corpus tests/datatests tests/stages --trace \
	  --sleighpath $(SPECS) --baseline docs/baseline-verify.json $(VERIFY_ARGS) > /dev/null

$(BINDIR)/kuna:
	cd $(ENGINE) && cargo build --$(PROFILE) -p kuna-cli

# The ghidra-mode differential harness (kuna-ghidra's ghidra-sim tests,
# docs/ghidra-integration.md §11): drives the decompile-process wire protocol
# in-process against real vendored ELFs and pins the GUI-path quality numbers.
# Release profile (the dev profile costs minutes for the same answer);
# --include-ignored picks up the heavier sort/grep breadth test.
#
# Missing or unusable specs fail the tests. The breadth check also verifies
# that the normally ignored sort/grep test actually ran.
test-ghidra:
	@test -n "$$(find $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	@bash -c 'set -o pipefail; cd $(ENGINE) && \
	  cargo test --$(PROFILE) -p kuna-ghidra -- --include-ignored --nocapture \
	    2>&1 | tee $(GHIDRA_SIM_LOG)'
	@grep -qE 'test (ghidra_sim_e2e::)?ghidra_sim_sort_grep_breadth \.\.\. ok' $(GHIDRA_SIM_LOG) || { \
	  echo "ERROR: the sort/grep breadth test did not RUN (needs --include-ignored) -- false green"; \
	  exit 1; \
	}

# Spec honesty gate: docs/spec/ anchors resolve, every phase folder is owned by
# exactly one chapter, and (strict) every settable option is mentioned.
check-spec:
	$(PYTHON) -m scripts.spec

# The RE-friction loop's regression corpus: every gap it closes leaves the acceptance probe
# that proved the fix in tests/cli/ (docs/re-pipeline.md sec.3). Without a runner they are
# inert -- a regression would be found a round later by a tester instead of a minute later
# here. Every case is `in-repo` targeted, so this needs no dataset. An empty corpus passes.
test-cli:
	PYTHONPATH=$(ROOT) python3 -m scripts.repipe.clitests $$([ "$$($(JVM_ON))" = 1 ] || echo --skip-jvm)

test-tools:
	$(PYTHON) $(ROOT)/scripts/check_test_layout.py
	PYTHONPATH=$(ROOT) $(PYTHON) -m unittest discover -s $(ROOT)/scripts/tests -p 'test_*.py'

# diffverify's oracle, replay and proof scripts (scripts/diffverify/). They need
# `unicorn==2.1.2` in $(PYTHON), `z3`, `clang`, `ld.lld` and `llvm-nm` on PATH, and
# the release kuna-verify and slacomp; CI installs all of them (docs/features/diffverify/function-oracle.md).
test-diffverify-tools:
	cd $(ENGINE) && cargo build --$(PROFILE) -p kuna-verify -p kuna-slacomp
	PYTHONPATH=$(ROOT)/scripts/diffverify $(PYTHON) -m unittest discover -s $(ROOT)/scripts/diffverify -p 'test_*.py'

# Print the repo version as MAJOR.MINOR (VERSION file + release count -- the
# scheme release CI tags with; see docs/release.md).
version:
	@bash scripts/version.sh

# The local codebase observatory: self-contained pages + raw JSON under
# observatory/ (gitignored). See docs/observatory.md.
observatory:
	@test -x $(BINDIR)/kuna || $(MAKE) binaries
	@test -n "$$(find $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	PYTHONPATH=$(ROOT) $(PYTHON) -m scripts.observatory.generate --out $(ROOT)/observatory --kuna $(BINDIR)/kuna

# Merged line coverage (workspace suite + datatests + stages + tests/cli)
# through instrumented binaries via cargo-llvm-cov. Heavy: a full separate
# build tree + every suite, ~30-60 min. See docs/observatory.md for caveats.
coverage:
	bash $(ROOT)/scripts/coverage.sh $(ROOT)/observatory
	PYTHONPATH=$(ROOT) $(PYTHON) -m scripts.observatory.generate --out $(ROOT)/observatory --render-only

# The Rust workspace's own unit/integration tests (the ported TEST() suites, the
# golden differential vectors, the SLEIGH-compiler .sla content-parity tests, ...).
# Without the JVM tests it leaves out the JVM crates and kuna-cli's jvm_cli module.
rust-test:
	$(PYTHON) $(ROOT)/scripts/check_test_layout.py
	cd $(ENGINE) && if [ "$$($(JVM_ON))" = 1 ]; then \
	  cargo test --workspace --no-fail-fast; else \
	  cargo test --workspace $(JVM_CRATES:%=--exclude %) --no-fail-fast -- --skip jvm_cli::; fi

# One invocation: a crate an earlier `--no-deps` run checked only as a dependency
# is fresh to a later run, which then passes without linting it.
lint:
	cd $(ENGINE) && cargo clippy --release -p kuna-cli -p kuna-base -p kuna-num \
	  $$([ "$$($(JVM_ON))" = 1 ] && echo -p kuna-jvm -p kuna-managed) --no-deps -- -D warnings

clean:
	cd $(ENGINE) && cargo clean
	find $(SPECS) -name '*.sla' -delete
	find $(SPECS) -name '*.sla.lock' -delete
