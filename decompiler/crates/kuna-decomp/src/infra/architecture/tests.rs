//! Porter in-module tests for `architecture.rs`.
//!
//! Two strands:
//!   1. **Defaults + flags + naming**: a minimal `Architecture` over a fresh
//!      (uninitialized) Sleigh — exercises the verbatim `resetDefaultsInternal`
//!      transcription, the kuna anchor flags, `nameFunction`, and the warning
//!      sink without needing a built `.sla`.
//!   2. **Real-`.sla` bootstrap**: builds an `Architecture` over a Sleigh with a
//!      decoded `.sla` (skips gracefully when specs are unbuilt), then lifts a
//!      `Funcdata` through it (the W3 boot seam).

use std::path::PathBuf;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;
use kuna_sleigh::translate::{Translate, UniqueLayout};

use super::*;
use crate::flow::flow_flags;
use crate::options::split_datatype;

struct DummyImg;
impl LoadImage for DummyImg {
    fn get_file_name(&self) -> &str {
        "dummy"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
        Err(KunaError::data_unavail("dummy"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

/// A bare (uninitialized) Sleigh — enough to construct an `Architecture` and
/// read its defaults; it has no spaces (no `.sla`), so it cannot lift.
fn bare_sleigh() -> Sleigh {
    Sleigh::new(Box::new(DummyImg), Box::new(ContextInternal::new()))
}

#[test]
fn decode_recipe_requires_both_bootstrap_inputs() {
    let mut arch = Architecture::new("test:LE:32", bare_sleigh());
    assert!(
        arch.decode_recipe().is_none(),
        "a bare engine has no recipe"
    );

    arch.set_decode_sla(std::sync::Arc::from(&b"sla"[..]));
    assert!(
        arch.decode_recipe().is_none(),
        "the .sla alone omits the language's active space truncations"
    );

    arch.set_decode_truncations(Vec::new());
    let recipe = arch
        .decode_recipe()
        .expect("both bootstrap inputs complete the recipe");
    assert_eq!(&*recipe.sla, b"sla");
    assert!(recipe.truncations.is_empty());
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

// --- Strand 1: defaults + flags + naming -----------------------------------

#[test]
fn reset_defaults_internal_matches_cpp() {
    let arch = Architecture::new("test:LE:32", bare_sleigh());
    // Verbatim from architecture.cc:1420 (kuna DIV-2/DIV-3 defaults).
    assert_eq!(arch.trim_recurse_max, 5);
    assert_eq!(arch.max_implied_ref, 2);
    assert_eq!(arch.max_term_duplication, 2);
    assert_eq!(arch.max_basetype_size, 10);
    assert_eq!(arch.flowoptions, flow_flags::error_toomanyinstructions);
    assert_eq!(arch.max_instructions, 100000);
    assert_eq!(arch.max_jumptable_size, 1024);
    assert_eq!(arch.alias_block_level, 2);
    assert_eq!(
        arch.split_datatype_config,
        split_datatype::OPTION_STRUCT | split_datatype::OPTION_ARRAY | split_datatype::OPTION_POINTER
    );
    // ctor one-offs.
    assert_eq!(arch.min_funcsymbol_size, 1);
    assert!(!arch.aggressive_ext_trim);
    assert_eq!(arch.funcptr_align, 0);
    // plain bools.
    assert!(arch.infer_pointers);
    assert!(!arch.readonlypropagate);
    assert!(arch.analyze_for_loops);
    assert!(!arch.nan_ignore_all);
    assert!(arch.nan_ignore_compare);
    assert!(!arch.loadersymbols_parsed);
}

#[test]
fn kuna_anchor_flags_default_to_div_values() {
    let arch = Architecture::new("test:LE:32", bare_sleigh());
    // DIV-2/DIV-3 default-on (architecture.cc:1430-1451).
    assert!(arch.memset_recover);
    assert!(arch.recover_array_stride);
    assert!(arch.recover_lowered_switch);
    assert!(arch.name_style_angr);
    assert!(arch.present_lessequal);
    // (kuna) signedness ships `auto` -- a declaration is re-signed when every
    // signedness-sensitive reader of the value agrees.
    assert_eq!(arch.signedness, crate::kuna_typeround::SignPolicy::Auto);
    // (kuna) DIV-13 default-on sweep: the 10 angr structuring/switch flags are now
    // default-on (per-test opt-out keeps the datatest/stage corpora at parity).
    assert!(arch.tail_call_jumps);
    assert!(arch.tail_call_tables);
    assert!(arch.switch_multi_pred);
    assert!(arch.region_loop_refine);
    assert_eq!(arch.goto_reduce, crate::p8_structure::kuna_gotoreduce::GotoReduceMode::Auto);
    assert!(arch.flatten_ifelse);
    assert!(arch.revert_cross_jumps);
    assert!(arch.dedup_ite_tail);
    assert!(arch.fold_call_returns);
    // (kuna) foldcallretphi default-on (docs/features/foldcallretphi/flip.md).
    assert!(arch.branch_flip);
    // (kuna) DIV-14 default-on sweep: 3 more flags default-on (2 of them REMOVE
    // CODE — stackguard/noreturn_propagate). Per-test opt-out
    // (stackguard on the 2 Partial-splitting datatests) keeps the corpora at
    // parity; noreturn_propagate is Listing-gated so it is inert on every gate.
    assert!(arch.strip_stack_guard); // stackguard (REMOVES CODE)
    assert!(arch.analysis_noreturn_propagate); // noreturn_propagate (REMOVES CODE, Listing-gated)
    assert!(arch.switch_shared_case); // switchsharedcase
    assert!(arch.sparc_struct_return); // sparcstructret (SPARC-gated)
    assert!(arch.v850_indirect_branch); // v850indirectbranch (V850-gated)
    // default-off (upstream byte-identical).
    assert!(!arch.return_single);
    assert!(!arch.switch_modulo_bound);
    assert!(!arch.unrolled_guard);
    assert!(!arch.stack_alias_deadstore);
}

#[test]
fn reset_defaults_is_idempotent_after_mutation() {
    let mut arch = Architecture::new("t", bare_sleigh());
    arch.max_instructions = 7;
    arch.signedness = crate::kuna_typeround::SignPolicy::Upstream;
    arch.reset_defaults();
    assert_eq!(arch.max_instructions, 100000);
    // (kuna) `signedness` ships `auto`: the struct literal holds the inert
    // `Upstream` arm, so only reset_defaults puts the shipped value in place.
    assert_eq!(arch.signedness, crate::kuna_typeround::SignPolicy::Auto);
}

#[test]
fn aggressive_program_overrides_flip_offdefault_flags_but_not_dwarf_lines() {
    let mut arch = Architecture::new("test:LE:32", bare_sleigh());
    // Off-by-default under the shipped defaults.
    assert!(!arch.analysis_listing);
    assert_eq!(arch.analysis_aif, crate::kuna_aif::AifMode::Off);
    assert!(!arch.analysis_fast_funcdisc);
    assert!(!arch.switch_guard_bound);
    assert!(!arch.analysis_dwarf_lines);

    let overrides = crate::modes::mode_overrides("aggressive").unwrap();
    for (name, value) in crate::modes::loaded_program_overrides(overrides) {
        arch.set_kuna_option(name, value).expect("aggressive preset option");
    }

    // Representative aggressive members turned on.
    assert!(arch.analysis_listing);
    assert_eq!(arch.analysis_aif, crate::kuna_aif::AifMode::Strict);
    assert!(arch.analysis_fast_funcdisc);
    assert!(arch.switch_guard_bound);
    // Listed by the preset even though DIV-54 makes it a shipped default, so the
    // preset re-enables it after an earlier `--option returndup off`.
    assert!(arch.duplicate_shared_returns);
    assert!(arch.returndup_record); // at its shipped value `auto`
    assert!(arch.sparc_struct_return); // SPARC-idiom-gated, safe to enable
    assert!(arch.v850_indirect_branch); // V850-gated, listed so the preset owns it
    // The exclusion: annotates every statement of a `-g` binary with a
    // `/* src.c:NNN */` comment — noise, not recovery.
    assert!(!arch.analysis_dwarf_lines);
}

#[test]
fn apply_mode_reliable_is_a_no_op() {
    let mut arch = Architecture::new("test:LE:32", bare_sleigh());
    arch.apply_mode("reliable").expect("reliable mode applies");
    // reliable == shipped defaults: nothing off-default gets flipped, and nothing
    // on-default gets cleared.
    assert!(!arch.analysis_listing);
    assert_eq!(arch.analysis_aif, crate::kuna_aif::AifMode::Off);
    assert!(arch.duplicate_shared_returns); // DIV-54 shipped default survives
    assert!(arch.returndup_record); // `returndup auto`
}

#[test]
fn apply_mode_fast_replaces_exhaustive_with_bounded_discovery() {
    let mut arch = Architecture::new("test:LE:32", bare_sleigh());
    arch.analysis_listing = true;
    arch.analysis_funcstart_patterns = true;
    arch.analysis_aif = crate::kuna_aif::AifMode::Strict;

    arch.apply_mode("fast").expect("fast mode applies");

    assert!(!arch.analysis_listing);
    assert!(!arch.analysis_funcstart_patterns);
    assert_eq!(arch.analysis_aif, crate::kuna_aif::AifMode::Off);
    assert!(arch.analysis_fast_funcdisc);
    assert!(arch.analysis_noreturn_propagate);
    assert!(!arch.switch_guard_bound);
}

#[test]
fn apply_mode_unknown_errors() {
    let mut arch = Architecture::new("test:LE:32", bare_sleigh());
    assert!(arch.apply_mode("turbo").is_err());
}

#[test]
fn apply_mode_auto_requires_frontend_binary_metadata() {
    let mut arch = Architecture::new("test:LE:32", bare_sleigh());
    let err = arch
        .apply_mode("auto")
        .expect_err("Architecture cannot resolve auto");
    assert!(err.explain().contains("requires input binary size"));
}

#[test]
fn name_function_angr_vs_upstream() {
    let mut arch = Architecture::new("t", bare_sleigh());
    // Need a space to make an address; use a constant-space address (any space
    // suffices for the textual default name).
    let ram = kuna_base::space::AddrSpace::new(
        kuna_base::space::spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        4,
        1,
        7,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    );
    let addr = Address::new(Rc::new(ram), 0x401000);

    // angr-style on by default: sub_<addr> (kuna_function_name).
    assert!(arch.name_style_angr);
    let n_angr = arch.name_function(&addr);
    assert!(n_angr.starts_with("sub_"), "angr name was {n_angr}");

    // upstream style: func_<raw-addr>, where raw-addr is C++ Address::printRaw
    // (AddrSpace::printRaw): zero-padded to the address width (4 bytes -> 8 hex
    // digits), no space-name prefix, word-size division (wordsize 1 here).
    arch.name_style_angr = false;
    let n_up = arch.name_function(&addr);
    assert_eq!(n_up, "func_0x00401000", "upstream name was {n_up}");
}

#[test]
fn comment_batches_keep_first_occurrences_and_refresh_function_views() {
    let address = || Address::new(Rc::new(kuna_base::space::AddrSpace::new_for_decode(
        kuna_base::space::spacetype::IPTR_PROCESSOR,
    )), 0x1000);
    let a = address();
    let b = address();
    let comment = |func: &Address, at: &Address, text: &str| ArchWarning {
        tp: 2, func_addr: func.clone(), addr: at.clone(), text: text.into(),
    };
    let mut db = CommentDatabase::new();
    db.add_comment(1, &a, &a, "one");
    assert_eq!(db.comments_of(&a).len(), 1);
    let batch = vec![
        comment(&a, &a, "one"), comment(&b, &a, "one"), comment(&a, &b, "one"),
        comment(&a, &a, "two"), comment(&a, &a, "two"),
    ];
    let mut reference = db.clone();
    for c in &batch {
        reference.add_comment_no_duplicate(c.tp, &c.func_addr, &c.addr, &c.text);
    }
    db.extend_unique(batch);
    assert_eq!(db.comments(), reference.comments());
    assert_eq!(db.comments_of(&a).len(), 3);
    db.add_comment(2, &b, &a, "one");
    assert_eq!(db.comments_of(&b).len(), 2);
    db.retain_comments(|c| c.tp == 2);
    assert_eq!(db.comments_of(&a), [comment(&a, &b, "one"), comment(&a, &a, "two")]);
    db.replace_comments_of(&a, vec![comment(&a, &a, "three")]);
    assert_eq!(db.comments_of(&a), [comment(&a, &a, "three")]);
    db.clear();
    assert!(db.comments_of(&b).is_empty());
}

#[test]
fn comment_database_dedups_matching_text() {
    let mut db = CommentDatabase::new();
    let ram = Rc::new(kuna_base::space::AddrSpace::new(
        kuna_base::space::spacetype::IPTR_PROCESSOR,
        "ram",
        false,
        4,
        1,
        7,
        kuna_base::space::addrspace_flags::hasphysical,
        1,
        1,
    ));
    let fad = Address::new(Rc::clone(&ram), 0x1000);
    let ad = Address::new(Rc::clone(&ram), 0x1004);
    assert!(db.add_comment_no_duplicate(comment_type::warning, &fad, &ad, "WARNING: x"));
    // Identical (fad,ad,text) is dropped (returns false).
    assert!(!db.add_comment_no_duplicate(comment_type::warning, &fad, &ad, "WARNING: x"));
    // Different text at the same address is stored.
    assert!(db.add_comment_no_duplicate(comment_type::warning, &fad, &ad, "WARNING: y"));
    assert_eq!(db.comments().len(), 2);
}

#[test]
fn version_constants_via_capability() {
    // The architecture's capability version constants are the decompiler
    // version (architecture.cc:36-37).
    assert_eq!(crate::capability::get_major_version(), 6);
    assert_eq!(crate::capability::get_minor_version(), 1);
}

#[test]
fn inject_tempbase_comes_from_unique_start() {
    // The injection library's tempbase is translate->getUniqueStart(INJECT)
    // (PcodeInjectLibrarySleigh ctor).  With a fresh engine the unique base is
    // 0, so getUniqueStart(INJECT) == 0x300 (the INJECT offset over base 0).
    let sleigh = bare_sleigh();
    let expected = sleigh.get_unique_start(UniqueLayout::INJECT);
    let arch = Architecture::new("t", sleigh);
    assert_eq!(arch.pcodeinjectlib.base.tempbase, expected);
}

// --- Strand 2: real-`.sla` bootstrap + Funcdata lift -----------------------

fn build_arch_from_sla(sla_rel: &str) -> Option<Architecture> {
    let root = repo_root();
    let sla_path = root.join("specs").join(sla_rel);
    if !sla_path.is_file() {
        eprintln!("SKIP: {} not built (run `make specs`)", sla_path.display());
        return None;
    }
    let sla = std::fs::read(&sla_path).expect("read .sla");
    let mut sleigh = Sleigh::new(Box::new(DummyImg), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&sla).expect("initialize from sla");
    Some(Architecture::new("ARM:LE:32:v7", sleigh))
}

#[test]
fn sve_word_broadcast_uses_processor_evidence_with_a_numeric_session_id() {
    let mut arch = build_arch_from_sla("Ghidra/Processors/AARCH64/data/languages/AARCH64.sla")
        .expect("compiled AArch64 spec");
    arch.archid = String::from("0");
    arch.init_post_engine().expect("initialize native user ops");
    assert!(arch.build_arch_handle().sve_dup_s_userop.is_none());

    let pspec = repo_root().join("specs/Ghidra/Processors/AARCH64/data/languages/AARCH64.pspec");
    arch.set_pspec_xml(std::fs::read(pspec).expect("read AArch64 processor spec"));
    arch.parse_processor_config().expect("decode AArch64 processor spec");
    let handle = arch.build_arch_handle();
    assert!(handle.sve_dup_s_userop.is_some());
    assert!(handle.sve_cntb_userop.is_some());

    arch.set_pspec_xml(b"<processor_spec/>".to_vec());
    arch.parse_processor_config().expect("replace processor spec");
    assert!(arch.build_arch_handle().sve_dup_s_userop.is_none());
}

#[test]
fn real_sla_bootstraps_subsystems_and_global_scope() {
    let Some(arch) = build_arch_from_sla("Ghidra/Processors/ARM/data/languages/ARM7_le.sla") else {
        return;
    };
    // The manager has real spaces from the .sla (ram, register, unique, ...).
    assert!(arch.manage().num_spaces() > 2, "decoded .sla yields multiple spaces");
    assert!(arch.manage().get_constant_space().is_some());
    assert!(arch.manage().get_unique_space().is_some());
    // The symbol table has a global scope attached (buildDatabase).
    assert!(arch.symboltab.get_global_scope().is_some());
}

#[test]
fn real_sla_creates_funcdata_at_entry() {
    let Some(mut arch) = build_arch_from_sla("Ghidra/Processors/ARM/data/languages/ARM7_le.sla")
    else {
        return;
    };
    // C++ `restoreFromSpec` inserts the fspec/iop/join spaces into the single
    // engine manager (LOSS-132); `init_post_engine` is that step in the Rust
    // port.  The funcdata's `glb` then shares that one manager, so it carries
    // const/unique/iop/fspec exactly as the lift+analyze path sees them.
    arch.init_post_engine().expect("init_post_engine");
    // Pick the default code space for the function entry.
    let code = Rc::clone(arch.manage().get_default_code_space().expect("default code space"));
    let entry = Address::new(code, 0x8000);
    let fd = arch.new_funcdata("main", entry.clone(), 0x40).expect("create funcdata");
    assert_eq!(fd.get_name(), "main");
    assert_eq!(fd.get_address(), &entry);
    assert_eq!(fd.get_size(), 0x40);
    // The funcdata's IR-boundary glb carries const/unique/iop/fspec spaces.
    assert!(fd.get_arch().manage().get_constant_space().is_some());
    assert!(fd.get_arch().manage().get_iop_space().is_some());
    assert!(fd.get_arch().manage().get_fspec_space().is_some());
    // uniq_start was the analysis unique-start (an absolute high offset).
    let analysis_start = arch.translate().get_unique_start(UniqueLayout::ANALYSIS);
    assert!(analysis_start >= 0x1000_0000);
}

// ===========================================================================
// w9x-arch-engine-glue: owned-subsystem accessors + ArchOptionContext.
// ===========================================================================

use crate::options::{ArchOptionContext, BraceCategory, BraceStyle, NamespaceStrategy};

#[test]
fn owned_subsystems_are_constructed_and_accessible() {
    let mut arch = Architecture::new("t", bare_sleigh());
    // The type factory + printer exist immediately (empty, as the C++ ctor
    // leaves them null until init; the Rust port default-constructs them).
    assert_eq!(arch.print().get_name(), "c-language");
    // The proto registry starts empty (no cspec parsed).
    assert!(arch.default_fp().is_none());
    assert!(!arch.has_model("unknown"));
    // build_default_proto seeds an `unknown` default model.
    arch.build_default_proto();
    assert!(arch.has_model("unknown"));
    assert!(arch.default_fp().is_some());
    assert_eq!(arch.get_model("unknown").unwrap().get_name(), "unknown");
    // The full type-factory finish (`finish_typegrp` -> `get_default_size`)
    // needs a decoded `.sla`'s default code space; the e2e gate exercises that
    // real path.  Here (a bare Sleigh, no spaces) the factory is the empty
    // container `build_typegrp` produces.
    arch.build_typegrp();
}

#[test]
fn build_instructions_populates_the_inst_table() {
    use kuna_num::opcodes::OpCode;
    use crate::op::pcodeop_flags;
    let mut arch = Architecture::new("t", bare_sleigh());
    arch.build_instructions();
    // A BRANCH resolves to a TypeOp carrying the branch + coderef flags.
    let to = arch.resolve_typeop(OpCode::CPUI_BRANCH);
    assert_eq!(to.get_opcode(), OpCode::CPUI_BRANCH);
    assert!(to.get_flags() & pcodeop_flags::branch != 0);
    assert!(to.get_flags() & pcodeop_flags::coderef != 0);
}

#[test]
fn arch_option_context_mutates_config_fields() {
    let mut arch = Architecture::new("t", bare_sleigh());
    // Plain config fields round-trip through the trait.
    arch.set_readonly_propagate(true);
    assert!(arch.readonlypropagate);
    arch.set_infer_pointers(false);
    assert!(!arch.infer_pointers);
    arch.set_max_jumptable_size(64);
    assert_eq!(arch.max_jumptable_size, 64);
    arch.set_alias_block_level(1);
    assert_eq!(ArchOptionContext::alias_block_level(&arch), 1);
    arch.set_nan_ignore_all(true);
    assert!(arch.nan_ignore_all());
}

#[test]
fn arch_option_context_drives_the_printer() {
    let mut arch = Architecture::new("t", bare_sleigh());
    assert!(arch.print_is_c_language());
    // (kuna) DIV-34: NULL printing is default-on; the option still drives it.
    assert!(arch.print().options.null);
    arch.set_null_printing(false);
    assert!(!arch.print().options.null);
    arch.set_null_printing(true);
    assert!(arch.print().options.null);
    arch.set_convention_printing(false);
    assert!(!arch.print().options.convention);
    arch.set_brace_format(BraceCategory::Function, BraceStyle::SameLine);
    assert_eq!(arch.print().options.brace_func, BraceStyle::SameLine);
    arch.set_namespace_strategy(NamespaceStrategy::None);
    arch.set_integer_format("hex");
    // Switching the print language flips print_is_c_language.
    arch.set_print_language("not-c");
    assert!(!arch.print_is_c_language());
}

#[test]
fn arch_option_context_proto_model_registry() {
    let mut arch = Architecture::new("t", bare_sleigh());
    arch.build_default_proto();
    // set_default_extra_pop mutates the shared default model.
    arch.set_default_extra_pop(8);
    assert_eq!(arch.default_fp().unwrap().get_extra_pop(), 8);
    // set_default_model resolves a registered model and errors on unknown.
    assert!(arch.set_default_model("unknown").is_ok());
    let err = arch.set_default_model("no-such-model").unwrap_err();
    assert!(format!("{err}").contains("Unknown prototype model"));
    // Unknown function (no symbol table function) errors faithfully.
    let err = arch.set_function_extra_pop("nofunc", 4).unwrap_err();
    assert!(format!("{err}").contains("Unknown function name"));
}

/// (kuna) `jumptablemax`: ships at upstream's 1024, takes a positive decimal
/// count, and refuses anything else rather than reading a prefix of it.
#[test]
fn jumptablemax_defaults_to_1024_and_parses_strictly() {
    let mut arch = Architecture::new("t", bare_sleigh());
    arch.reset_defaults_internal();
    assert_eq!(arch.max_jumptable_size, 1024);
    arch.set_kuna_option("jumptablemax", "100000").unwrap();
    assert_eq!(arch.max_jumptable_size, 100000);
    for bad in ["", "0", "wide", "12abc", "1.5", "-5", "+5", "0x10", "4294967296"] {
        assert!(arch.set_kuna_option("jumptablemax", bad).is_err(), "{bad:?} was accepted");
    }
    assert_eq!(arch.max_jumptable_size, 100000);
}

/// A render that panics hands the printer back with the run's settings and
/// none of the partial document: the indent increment and integer format
/// survive, and so do the modifiers in force before the render, even when the
/// panic hit between a modifier's save and restore with nothing pushed.
#[test]
fn with_print_hands_back_the_configured_printer_after_a_render_panic() {
    use crate::printlanguage::modifiers;
    use crate::prettyprint::Emit;
    let mut arch = Architecture::new("t", bare_sleigh());
    arch.print_mut().context.set_integer_format("hex").unwrap();
    arch.print_mut().emit.set_indent_increment(4);
    for pushed in [false, true] {
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            arch.with_print(|printer, _| {
                let save = printer.context.mods();
                printer.context.set_mods(save | modifiers::PRINT_LOAD_VALUE);
                if pushed {
                    printer.context.push_mod();
                    printer.context.set_mod(modifiers::NO_BRANCH);
                }
                printer.emit.start_indent();
                panic!("render fault");
            })
        }));
        assert!(caught.is_err(), "the panic resumes");
        let print = arch.print();
        assert_eq!(print.context.mods(), modifiers::FORCE_HEX, "pushed {pushed}");
        assert_eq!(print.emit.get_indent_increment(), 4);
        assert_eq!(print.emit.state().indentlevel, 0);
    }
}

/// A cspec's `use_MS_convention` or a Windows compiler id selects MSVC's
/// bitfields; 32- and 64-bit ARM use AAPCS's except Apple's arm64 and APCS.
#[test]
fn bitfield_convention_follows_the_cspec_and_the_compiler_id() {
    use crate::dtype::BitfieldConvention::{Aapcs, Apcs, Msvc, Sysv};
    let mut arch = Architecture::new("x86:LE:64:default:gcc", bare_sleigh());
    arch.set_cspec_xml(
        b"<compiler_spec><data_organization><bitfield_packing><use_MS_convention value=\"true\"/>\
          </bitfield_packing></data_organization></compiler_spec>"
            .to_vec(),
    );
    arch.decode_data_organization().unwrap();
    assert_eq!(arch.types.bitfield_convention(), Msvc);
    // (archid, convention, convention for an Apple image)
    for (archid, want, apple) in [
        ("x86:LE:64:default:gcc", Sysv, Sysv),
        ("x86:LE:32:default:windows", Msvc, Msvc),
        ("x86:LE:64:default:clangwindows", Msvc, Msvc),
        ("ARM:LE:32:v8:default", Aapcs, Apcs),
        ("ARM:LE:32:v8:apcs", Apcs, Apcs),
        ("ARM:LE:32:v8:windows", Msvc, Msvc),
        ("AARCH64:LE:64:v8A:default", Aapcs, Sysv),
        ("AARCH64:LE:64:AppleSilicon:default", Sysv, Sysv),
        ("MIPS:LE:32:default:default", Sysv, Sysv),
    ] {
        assert_eq!(bitfield_convention(archid, Sysv, false), want, "{archid}");
        assert_eq!(bitfield_convention(archid, Sysv, true), apple, "{archid} (Apple)");
        // `load file` decides again from the first answer.
        assert_eq!(bitfield_convention(archid, want, true), apple, "{archid} (again)");
    }
    assert_eq!(bitfield_convention("x86:LE:64:default:gcc", Msvc, false), Msvc);
    // An Apple image read after the factory was finished changes the answer.
    let mut arch = Architecture::new("AARCH64:LE:64:v8A:default", bare_sleigh());
    arch.refresh_bitfield_convention();
    assert_eq!(arch.types.bitfield_convention(), Aapcs);
    arch.image_apple = true;
    arch.refresh_bitfield_convention();
    assert_eq!(arch.types.bitfield_convention(), Sysv);
}

/// `Architecture::clear_function_prototype_pieces_at` clears parked pieces,
/// stated sources, and `stated_entries` in nested scopes and across aliases
/// without disturbing distinct functions at the same byte offset in another
/// address space (Harvard / `wordsize > 1` big-endian) or bumping
/// `kuna_generation` on misses.
#[test]
fn clear_function_prototype_pieces_at_handles_nested_scopes_and_multispace_isolation() {
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
    use crate::database::PrototypeSource;
    use crate::dtype::{type_metatype, Datatype};
    use crate::fspec::PrototypePieces;

    let mut arch = Architecture::new("test:LE:32", bare_sleigh());
    let mut m = AddrSpaceManager::new();
    m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let code = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "code", false, 4, 1, 2, addrspace_flags::hasphysical, 1, 1,
    ));
    let rom = Rc::new(AddrSpace::new(
        spacetype::IPTR_PROCESSOR, "rom", true, 4, 2, 3, addrspace_flags::hasphysical, 1, 1,
    ));
    m.insert_space(Rc::clone(&code)).unwrap();
    m.insert_space(Rc::clone(&rom)).unwrap();
    m.set_default_code_space(2).unwrap();

    let dt1 = Rc::new(Datatype::new(1, type_metatype::TYPE_UNKNOWN));
    arch.symboltab = crate::database::Database::new(true);
    let g = arch.symboltab.find_create_scope(0, "", None, m.num_spaces()).unwrap();
    let ns = arch.symboltab.find_create_scope(0x77, "ns", Some(g), m.num_spaces()).unwrap();

    // Two distinct functions at identical byte offset 0x2000 in two spaces:
    // one in a nested scope (`code`, wordsize 1 LE) with an alias, and one in
    // global scope (`rom`, wordsize 2 BE).
    let code_addr = Address::new(Rc::clone(&code), 0x2000);
    let code_alias = Address::new(Rc::clone(&code), 0x2400);
    let rom_addr = Address::new(Rc::clone(&rom), 0x2000);
    arch.symboltab.add_function(ns, &code_addr, "member", 1, Rc::clone(&dt1)).unwrap();
    arch.symboltab.add_function_alias(&code_addr, &code_alias).unwrap();
    arch.symboltab.add_function(g, &rom_addr, "rom_fn", 1, dt1).unwrap();

    let pieces = PrototypePieces { name: "member".into(), ..Default::default() };
    arch.set_stated_entry_prototype_at(&code_addr, pieces);
    arch.symboltab.state_prototype_source(&code_addr, PrototypeSource::Declared);
    arch.set_stated_entry_prototype_at(&rom_addr, PrototypePieces { name: "rom_fn".into(), ..Default::default() });
    arch.symboltab.state_prototype_source(&rom_addr, PrototypeSource::DebugInfo);

    // Misses do not bump kuna_generation or disturb either function.
    let miss_addr = Address::new(Rc::clone(&code), 0x2004);
    let gen_before_miss = arch.symboltab.kuna_generation();
    arch.clear_function_prototype_pieces_at(&miss_addr);
    arch.clear_function_prototype_pieces_at(&Address::new_invalid());
    assert_eq!(arch.symboltab.kuna_generation(), gen_before_miss);

    // Clearing the nested-scope function via its alias clears both the alias
    // and primary entry's stated_entries mark, while leaving `rom@0x2000` untouched.
    arch.clear_function_prototype_pieces_at(&code_alias);
    assert!(arch.symboltab.kuna_generation() > gen_before_miss);
    assert!(arch.symboltab.function_proto_pieces_across_scopes(&code_addr).is_none());
    assert!(arch.symboltab.function_proto_pieces_across_scopes(&code_alias).is_none());
    assert!(arch.symboltab.stated_prototype(&code_addr).is_none());
    assert!(!arch.is_stated_entry(&code_addr));
    assert!(!arch.is_stated_entry(&code_alias));

    // Distinct function at the exact same offset in `rom` (wordsize=2 BE) survives.
    assert!(arch.symboltab.function_proto_pieces_across_scopes(&rom_addr).is_some());
    assert_eq!(
        arch.symboltab.stated_prototype(&rom_addr).map(|(_, s)| s),
        Some(PrototypeSource::DebugInfo),
    );
    assert!(arch.is_stated_entry(&rom_addr));

    // Clearing `rom@0x2000` clears it too.
    arch.clear_function_prototype_pieces_at(&rom_addr);
    assert!(arch.symboltab.function_proto_pieces_across_scopes(&rom_addr).is_none());
    assert!(arch.symboltab.stated_prototype(&rom_addr).is_none());
    assert!(!arch.is_stated_entry(&rom_addr));
}
