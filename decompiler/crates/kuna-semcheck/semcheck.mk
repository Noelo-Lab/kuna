# kuna-semcheck (decompiler/crates/kuna-semcheck/README.md), included by the top
# Makefile. `hooks` is given only here, in builds of this crate alone, so no other
# binary is linked with an engine that carries the hooks.

SEMCHECK_DIR   := $(ENGINE)/crates/kuna-semcheck
SEMCHECK_CARGO  = cd $(ENGINE) && cargo $(1) --$(PROFILE) -p kuna-semcheck --features hooks

.PHONY: semcheck test-semcheck semcheck-corpus

semcheck:
	$(call SEMCHECK_CARGO,build)

# The Rust tests, then the script tests. The Rust ones run one at a time: a datatest's
# load options go through the process environment (a `sourcelang go` would reach a
# test loading beside it). The script tests need `unicorn==2.1.2` in $(PYTHON)
# (3.11 or later), z3, clang, ld.lld, llvm-nm and llvm-objdump; CLANG, LD_LLD,
# LLVM_NM and LLVM_OBJDUMP name versioned ones.
test-semcheck: semcheck
	@test -n "$$(find -L $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	cd $(ENGINE) && cargo build --$(PROFILE) -p kuna-slacomp
	$(call SEMCHECK_CARGO,test) -- --test-threads=1
	PYTHONPATH=$(SEMCHECK_DIR)/scripts $(PYTHON) -m unittest discover -s $(SEMCHECK_DIR)/scripts -p 'test_*.py'

# Every function tests/datatests and tests/stages decompile, each verdict compared
# with baseline.json. Fails only on a function that now differs or a file that can no
# longer be checked. To re-record: SEMCHECK_ARGS='--save-baseline FILE'.
semcheck-corpus: semcheck
	@test -n "$$(find -L $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	cd $(ROOT) && $(BINDIR)/kuna-semcheck corpus tests/datatests tests/stages --trace \
	  --sleighpath $(SPECS) --baseline $(SEMCHECK_DIR)/baseline.json $(SEMCHECK_ARGS) \
	  > $(ENGINE)/target/semcheck-corpus.md
