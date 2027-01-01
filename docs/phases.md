# Decompiler Phases

> **The phase model at a glance.** The normative, live description of what each phase
> actually computes — algorithms, thresholds, failure modes, provenance — is the chaptered
> spec under **`docs/spec/`** (start at `docs/spec/00-overview.md`). This page is the
> one-screen map; the original 2026-06 derivation study (Ghidra/angr/Reko) is summarized
> in `docs/history.md` (full text in git history).

The kuna phase model: **ordered phases + explicit typed feedback edges**, with one
orthogonal plane and one fixed-point band. This is the model kuna is organized around —
the runtime registry (queryable via the `phase list`/`phase map`/`phase catalog` console
commands; `stage ...` still works as a deprecated alias), the option catalog
(`docs/options.md`), and the issue testcases (`tests/stages/`) all speak it.

A decompiler is not a feed-forward pipeline: phases fire in order on the *first* pass, but
information learned later routinely rewinds or modifies earlier phases (the feedback-edge
model; `docs/spec/00-overview.md` §0.7 has the live edge inventory).

## Phases

| | Phase | Artifact owned |
|---|---|---|
| P0 | Knowledge & Configuration Plane *(orthogonal — read by every phase on (re-)entry; survives every rewind)* | assertion store (Symbol DB + Override in Ghidra) + pipeline configuration |
| P1 | Image & Code Partition | bytes + segments + symbol/data map + code-vs-data partition |
| P2 | Flow & Op-Graph Recovery | lifted ops + CFG (`bblocks`) + jump tables (`jumpvec`) + work queues |
| P3 | Definition Web *(Band B)* | SSA-as-property over the op-graph; heritage state; dead-definition gate |
| P4 | Call & Prototype Model *(Band B)* | call specs / prototypes / calling conventions |
| P5 | Value & Type Facts *(Band B)* | ranges, consume bits, type lattice |
| P6 | Variable & Storage Model *(Band B)* | HighVariables, stack-frame layout, alias sets |
| P7 | Region Hierarchy | region tree (`sblocks` — physically distinct from the CFG) |
| P8 | Structured AST & Goto Quality | statement tree + goto set (the quality signal) |
| P9 | Surface Rendering & Refinement | text + position maps |

**Band B (P3–P6)** is a *mutual fixed-point band*: in Ghidra these four artifacts co-evolve
inside one repeating `mainloop` (no inter-phase boundary exists in the code); angr and Reko
run them as ordered passes with types as a terminal solver. Within-band order is a
per-decompiler scheduling regime, not part of the model.

## Source layout (the phases on disk)

The decompiler source is **physically organized by phase**: every module file under
`decompiler/crates/kuna-decomp/src/` lives in a phase-named folder (the folder name carries the phase code `pN` so it greps against this doc and the registry, plus a plain word so the tree reads to a newcomer). Module *names* stay flat (`kuna_decomp::flow`) via re-exports in
`lib.rs`, so the layout is documentation, not an API change. The live group→phase
registry is `phases.toml`; the option rows are `phases.d/`.

| Phase | Folder | Reads as |
|---|---|---|
| — (substrate) | `substrate/` | shared IR & containers used by every phase (`varnode`/`op`/`block`/`funcdata*`, `dtype`, rewrite helpers) |
| P0 | `p0_knowledge/` | knowledge & configuration plane (symbol DB, options, overrides, the phase registry) |
| P1 | `p1_partition/` | image & code partition (architecture/loader binding) |
| P2 | `p2_lift/` | flow & op-graph recovery (lift, CFG, jump tables, p-code injection) |
| P3 | `p3_dataflow/` | definition web (SSA/heritage + the simplification rule pools) |
| P4 | `p4_calls/` | call & prototype model |
| P5 | `p5_types/` | value & type facts (type system + inference) |
| P6 | `p6_variables/` | variable & storage model (HighVariables, merge, stack layout) |
| P7 | `p7_regions/` | region hierarchy (the angr RegionIdentifier port) |
| P8 | `p8_structure/` | structured AST & goto quality (the structuring engine, `blockaction`) |
| P9 | `p9_emit/` | surface rendering & refinement (PrintC, casts, strings, naming) |
| Infra | `infra/` | orchestration & framework (the schedule, the Action/Rule engine) |
| — (deobf) | `deobf/` | deobfuscation plane: deobfuscators acting at stage hooks (before flow, after flow, the rule pool, the final audit) and the recovered-body contract the phases read |

The **deobfuscation plane** (`deobf/`) cuts across the phases instead of being one, because
obfuscation is undone at the stage whose representation can undo it. A deobfuscator acts at the
stage hooks it needs: the front (before P2's flow follower, where it can hand over a recovered
body in place of the function's bytes), after the plain flow, the P3 rule pool, and a final
audit. The phases after the flow read one contract, the recovered body's facts and analysis
policy, and never ask which deobfuscator produced it. Its members are techniques of `option
deobfuscate`: the VM devirtualizer (`devirtualize`), the mixed boolean-arithmetic simplifier
(`mba`, opt-in: run only when `mba` or `devirtualize` is named there, or by `option mba on`,
the CLI's `--mba`), and the removal of control-flow flattening (`deflatten`, run only when
named). Spec: `docs/spec/10-deobfuscation.md`.

The **program-prep analyses** that sit *outside* this phase model (the loader/analyzer tier
Ghidra runs as "Run Analysis": PLT/GOT markup, strings, DWARF, demangling, function-start
discovery, …) live in their own crate, `kuna-analysis` (P0/P1), organized as `loader/`
(image-format markup) + `analyzers/` (one module per pass). See `docs/missing-analyses.md`.

## Non-native engines

`decompiler/managed/` holds engines for managed bytecode, which never becomes p-code.
The one today is `kuna-jvm` (JVM class files and jars to Java, Kotlin classes to Kotlin, a
port of Vineflower and its bundled plugins; `docs/jvm.md`). It **shares the taxonomy, not the schedule**: its source folders carry
the same phase names, so a stage is found by its phase, but the order its passes run in
is its own (`infra/method_processor.rs` per method, `p0_knowledge/context_unit.rs` per
class; `docs/spec/11-jvm.md` section 11.1), and none of the Band B, feedback-edge or registry
machinery above applies to it. Its decision points are the `jvm_*` options of
`docs/options-jvm.md`.

| Folder (`kuna-jvm/src/`) | Vineflower stages it holds |
|---|---|
| `substrate/` | the Java-level IR: exprents, statements, edges, `VarType`, the fast set/map containers |
| `p0_knowledge/` | `Fernflower`, `DecompilerContext`, options, `StructContext` and the class sources, the renamer, the JDK reader (kuna) |
| `p1_classfile/` | `StructClass` and the attributes, `ClassesProcessor` (class nesting), `ClassWrapper` (the per-class method loop) |
| `p2_lift/` | `ControlFlowGraph`, `DeadCodeHelper`, `ExceptionDeobfuscator`, `ExprProcessor` (stack to expressions) |
| `p3_dataflow/` | `SSAConstructorSparseEx`, `SSAUConstructorSparseEx`, `StackVarsProcessor`, `SimplifyExprentsHelper`, `SecondaryFunctionsHelper` |
| `p4_calls/` | `LambdaProcessor`, `NestedMemberAccess`, `CondyHelper`, `ClasspathHelper` |
| `p5_types/` | `VarTypeProcessor`, generic signatures, `GenericsProcessor`, intersection casts |
| `p6_variables/` | `VarProcessor`, `VarVersionsProcessor`, `VarDefinitionHelper`, naming |
| `p7_regions/` | `DomHelper`, `FastExtendedPostdominanceHelper`, `IrreducibleCFGDeobfuscator`, `FinallyProcessor` |
| `p8_structure/` | `MergeHelper`, `IfHelper`, `LabelHelper`, `SwitchHelper`, pattern matching, try-with-resources, `NestedClassProcessor`, initializers, enums, records |
| `p9_emit/` | `ClassWriter`, `ImportCollector`, `TextBuffer`, bytecode-to-line mapping |
| `infra/` | `MethodProcessor.codeToJava` (the schedule), pass hooks and the plugin API, and kuna's parallel driver, spans, tracer and plugin bundle |
| `plugins/` | the VariableRenaming and IdeaNotNull plugins |
| `kotlin/` | the Kotlin plugin: `KotlinChooser` and the metadata decoder, its pass schedule, the `K*` expressions and statements, `KotlinWriter` |
| `rt/` | (kuna) the Java-runtime kernel the port stands on: arenas, JDK-order hash collections, UTF-16 strings, exceptions |

## Sub-phases

A **sub-phase** is a named decision point inside a phase where a different choice — by
heuristic, human, or LLM agent — changes the phase's artifact and everything downstream.
Every sub-phase names the **assertion** that overrides it, with strength **HARD** (blocks
inference, e.g. typelock) or **HINT** (biases it), a **re-run scope**, and a **LATENT**
flag when the decision is hardcoded with no override today (the LATENT set is the kuna
roadmap). The machine-readable,
flippable subset is `docs/options.md` (`kuna catalog --json`).

## Feedback mechanisms

Eight mechanism types (+2 grain annotations), each edge carrying trigger, rewind scope, and
surviving state:

- **(a)** local fixed-point (rule pools, simplifier loops)
- **(b)** staged re-entry (later edit re-runs an earlier analysis in the same run)
- **(c)** global restart with persisted hints (`setRestartPending` + Override; budgeted, gated)
  — *observable in kuna via the `restarts` console command*
- **(c′)** reduced-pipeline sub-query (`stageJumpTable`: a recursive sub-decompilation with
  the `jumptable` group set on a cloned function) — *drivable in kuna via the `pipeline`
  console command*
- **(d)** knowledge-store re-decompilation (the outer human/agent loop; parameterized by
  scope — full clear-and-replay vs scoped reflow)
- **(e)** speculate-validate-rollback (SAILR: edit → re-structure → measure gotos → accept
  or roll back; absent in Ghidra/Reko — kuna's `quality` command is the measurement half)
- **(h)** automatic fallback re-run (error → retry the whole function under a degraded
  pipeline variant; angr's preset fallback)
- **(f)** worklist re-enqueue (address-grain) and **(g)** lazy-dirty recompute
  (object-grain) as edge annotations

## Interventions

All interventions are durable typed assertions written to P0 and consulted on (re-)run —
never imperative mid-pipeline edits: `assert(phase, anchor, type, value, strength)`. An
LLM agent is just another assertion writer driving the feedback edges deliberately.
For symptom→sub-phase navigation use `docs/options.md`'s symptom index (caveat from practice: a
symptom's phase is not always its decision's phase — wrong-looking constants in the
rendered C are usually destroyed in Band B, not mis-rendered at P9).

In kuna this is concrete: `kassert <phase> <substage> <args> [hard|hint]` at the console
(reports the computed minimal rewind scope), `--option NAME VALUE` / `--kassert "<args>"`
on `kuna decompile`, and discovery via `kuna catalog`.

## Implementation state

The model is physical in kuna:

- **Registry & console**: every action/rule group, console surface, and settable
  assertion is phase-addressed in `kuna_phases.rs`; `phase list/map/status/catalog`,
  `kassert`, `pipeline`, `quality`, `restarts` operate it. The P7 region tree is
  directly observable via `region tree/blocks/walk` (the angr RegionIdentifier
  port — `docs/spec/07-regions.md`).
- **Issues fixed through the model** (each pinned by a `tests/stages/` testcase
  asserting both directions of the decision): GH-558, 2786, 8471, 6930, 6990, 1282,
  7190, 8817, 8913, 9230, 1537.
- **Defaults**: eight sub-phase fixes are kuna defaults (DIV-2); the destructive ones
  stay opt-in per the ablation evidence. Record: `docs/history.md`.
