# kuna-semcheck (decompiler/crates/kuna-semcheck/README.md), included by the top
# Makefile. `hooks` is given only here, in builds of this crate alone, so no other
# binary is linked with an engine that carries the hooks.

SEMCHECK_DIR   := $(ENGINE)/crates/kuna-semcheck
SEMCHECK_CARGO  = cd $(ENGINE) && cargo $(1) --$(PROFILE) -p kuna-semcheck --features hooks

.PHONY: semcheck test-semcheck semcheck-unit semcheck-integration semcheck-corpus

semcheck:
	$(call SEMCHECK_CARGO,build)

# All of the tool's tests. README.md lists what the script tests need installed.
test-semcheck: semcheck-unit semcheck-integration

# The tests run one at a time: a datatest's load options go through the process
# environment (a `sourcelang go` would reach a test loading beside it).
semcheck-unit: semcheck
	@test -n "$$(find -L $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	$(call SEMCHECK_CARGO,test) --lib --bins -- --test-threads=1

# The Rust integration tests, then the script tests. They decompile, so a change in
# the engine can move them: see the workflow.
semcheck-integration: semcheck
	@test -n "$$(find -L $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	cd $(ENGINE) && cargo build --$(PROFILE) -p kuna-slacomp
	$(call SEMCHECK_CARGO,test) --test '*' -- --test-threads=1
	PYTHONPATH=$(SEMCHECK_DIR)/scripts $(PYTHON) -m unittest discover -s $(SEMCHECK_DIR)/scripts -p 'test_*.py'

# Every function tests/datatests and tests/stages decompile, each verdict compared
# with baseline.json. Fails only on a function that now differs or a file that can no
# longer be checked. To re-record: SEMCHECK_ARGS='--save-baseline FILE'.
semcheck-corpus: semcheck
	@test -n "$$(find -L $(SPECS) -name '*.sla' -print -quit)" || $(MAKE) specs
	cd $(ROOT) && $(BINDIR)/kuna-semcheck corpus tests/datatests tests/stages --trace \
	  --sleighpath $(SPECS) --baseline $(SEMCHECK_DIR)/baseline.json $(SEMCHECK_ARGS) \
	  > $(ENGINE)/target/semcheck-corpus.md
