//! (kuna) Deciding a function as the first decompile after the load would.
//!
//! A loaded program keeps what its decompiles learn, for the decompiles after
//! them. A callee's recovery states its prototype for the callers decompiled
//! after it (`protoorder`, `passthrough`, `callrettype`, `narrowret`); a
//! whole-binary run fills its ledgers (`calleevote`, `callbacktype`,
//! `structmerge flow`, `narrowargs callers`, `voidret`, `gottailcall`); the
//! per-image caches keep what a callee's body was found to do; the float scan
//! keeps its answer; the drives publish their warnings; the lowered-switch
//! table keeps each cascade a restart found, for the function's next decompile
//! to apply from its first pass; `structsynth` mints its `struct_N` names
//! program-wide; and an ARM decompile paints into the decode context the
//! instruction-set mode it decoded an address in, which every later decode
//! there reads (`preserve_arm_decode_mode`), and a MIPS image's first flow
//! paints its unaligned pairs into the context once (`kuna_mipsunaligned`).
//! So one function decided twice in one
//! process can be answered two ways, depending on what was decided between the
//! two: a function that passes its argument to a callee untouched takes the
//! callee's parameter type once a decompile has stated the callee's prototype,
//! and an integer before.
//!
//! A host that keeps the program loaded and answers one request at a time wants
//! each answer to depend only on the binary and the request.
//! [`Architecture::kuna_forget_decompiles`] puts back what
//! [`Architecture::kuna_before_decompiles`] took, so the next decompile decides
//! its function as the first one after the load would. The synthesized
//! structures live in the type factory: [`forget_minted`] destroys the ones
//! minted since the load, and [`hide_minted`] keeps them defined but out of the
//! ledger's sight, for a host that decides several functions one after another
//! and keeps what each one minted.
//!
//! What a program was told stays. A directive the load applies (`--assert`: a
//! prototype, a type, a function, bytes, a global) lives in the symbol table,
//! the type factory or the image, which neither call touches, and a
//! function-scoped one (a comment, a variable's name or type) is seeded again
//! at each decompile of its function. Only a comment stated straight into the
//! comment database, or a context value painted straight into the decode
//! context, after the snapshot is forgotten with it, so a host that states one
//! takes the snapshot again.
//!
//! [`forget_minted`]: crate::kuna_structsynth::shard::forget_minted
//! [`hide_minted`]: crate::kuna_structsynth::ledger::hide_minted

use std::rc::Rc;

use crate::architecture::{Architecture, CommentDatabase};

/// What [`Architecture::kuna_forget_decompiles`] puts back that a load may
/// state: the comments, the float scan's answer, and the decode context (the
/// context values and boundaries the load painted, and the translator's cache
/// of them; `None` for a translator that is not SLEIGH's, which keeps none in
/// this process). Every other table it forgets is empty until a decompile
/// fills it.
#[derive(Clone)]
pub struct KunaBeforeDecompiles {
    commentdb: CommentDatabase,
    float_globals: Option<Rc<crate::kuna_floatglobals::FloatGlobals>>,
    context: Option<kuna_sleigh::kuna_contextscope::ContextSnapshot>,
}

impl Architecture {
    /// The program as it stands, for [`Self::kuna_forget_decompiles`]. Taken
    /// right after the load, it is the state the first decompile starts from.
    pub fn kuna_before_decompiles(&self) -> KunaBeforeDecompiles {
        KunaBeforeDecompiles {
            commentdb: self.commentdb.clone(),
            float_globals: self.kuna_float_globals.clone(),
            context: self
                .translate()
                .as_sleigh()
                .map(kuna_sleigh::sleigh::Sleigh::kuna_context_snapshot),
        }
    }

    /// Forget what the decompiles since `before` was taken left for the
    /// decompiles after them, so the next one decides its function as the
    /// first decompile after `before` would: the statements a callee's
    /// recovery made for its callers, the whole-binary run's ledgers, the
    /// per-image caches, the lowered-switch cascades, the float scan's answer,
    /// the decode modes the decompiles painted, the p-code of a recovered body
    /// and the warnings the drives published. A cache is read again on its next use. The comments are the
    /// snapshot's: a comment directive's comment is seeded again when its
    /// function is decompiled, and a warning is published again by the drive
    /// that finds it, so neither stays from an earlier decompile. The
    /// synthesized structures are the type factory's
    /// ([`crate::kuna_structsynth::shard::forget_minted`]). A table added to
    /// [`Architecture`] is cleared here or named in the unit tests' `KEPT`.
    pub fn kuna_forget_decompiles(&mut self, before: &KunaBeforeDecompiles) {
        // What each callee stated for the callers decompiled after it.
        self.kuna_protoorder_types.clear();
        self.kuna_protoorder_variadic.clear();
        self.kuna_returned_outputs.clear();
        self.kuna_callee_parameters.clear();
        self.kuna_callret_types.clear();
        self.kuna_narrowret.clear();
        self.kuna_callret_refused.clear();
        self.kuna_custom_reg_reads.clear();
        self.kuna_custom_reg_calls.clear();
        self.kuna_custom_reg_args = Default::default();
        // The whole-binary run's records, and what it decided from them.
        self.kuna_custom_reg_callers = Default::default();
        self.kuna_custom_reg_each.clear();
        self.kuna_custom_reg_models = Default::default();
        self.kuna_elemptr = Default::default();
        self.kuna_calleevote = Default::default();
        self.kuna_callbacktype = Default::default();
        self.kuna_structflow = Default::default();
        self.kuna_callerargs = Default::default();
        self.kuna_voidret = Default::default();
        self.kuna_cycleargs = Default::default();
        self.kuna_liveresults = Default::default();
        self.kuna_callguards = Default::default();
        self.kuna_terminalargs = Default::default();
        self.kuna_gottailcall = Default::default();
        // The per-image caches.
        self.kuna_callee_write_cache.clear();
        self.kuna_outline_calls = Default::default();
        self.kuna_callkeep = Default::default();
        self.kuna_wide = Default::default();
        self.kuna_callee_dead_cache.clear();
        self.kuna_carried_walks.clear();
        self.kuna_loopkeep_cache.clear();
        self.kuna_carmel_queues = None;
        self.refuted_entry_registers = None;
        self.kuna_loop_callee_owners.clear();
        self.kuna_callee_memory_cache.clear();
        self.kuna_swift_self_first_cache.clear();
        self.kuna_callee_forward_cache.clear();
        self.kuna_callee_reginputs.borrow_mut().clear();
        *self.kuna_callee_purge.borrow_mut() = Default::default();
        // The lowered-switch cascades a decompile found, which a later decompile
        // of the same function would apply from its first pass on.
        self.allacts.kuna_lowered_switch.borrow_mut().clear();
        // The p-code of the last body a deobfuscator recovered, which every
        // decode of its function's entry would read.
        crate::kuna_deobf::uninstall(self);
        // What the load may state.
        self.kuna_float_globals = before.float_globals.clone();
        self.commentdb = before.commentdb.clone();
        // The decode context, which an ARM decompile paints with the mode it
        // decoded an address in (`preserve_arm_decode_mode`).
        if let (Some(context), Some(sleigh)) = (&before.context, self.translate().as_sleigh()) {
            sleigh.kuna_restore_context(context);
        }
        // The unaligned pairs a MIPS image's first flow paints into the decode
        // context, once (`kuna_mipsunaligned::paint`), went with the context:
        // the next flow paints them again from the pairs it already found, as
        // the first decompile after the load does.
        self.kuna_mips_pairs_painted = false;
    }
}

#[cfg(test)]
mod tests {
    use kuna_base::address::Address;
    use kuna_base::error::{KunaError, KunaResult};
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};
    use kuna_sleigh::globalcontext::ContextInternal;
    use kuna_sleigh::loadimage::LoadImage;
    use kuna_sleigh::sleigh::Sleigh;
    use kuna_sleigh::translate::Translate;

    use super::*;

    /// The tables of [`Architecture`] the forget leaves, by why a decompile's
    /// answer does not depend on what another decompile put there. A new table a
    /// decompile fills belongs in [`Architecture::kuna_forget_decompiles`].
    const KEPT: &[(&str, &[&str])] = &[
        (
            "the load, an option or a directive states it, and no decompile writes it",
            &[
                "arm_inventory_modes", "arm_pool_extents", "assumed_entry_registers", "blob_entries",
                "cfstring_entries", "coretypes_xml", "cspec_char_unsigned", "cspec_xml", "cstring_ranges", "data_import_slots", "declared_proto_models",
                "declared_proto_models_at", "dos_exit_sites", "dynreloc_const", "eh_sections", "error_noreturn_callsites",
                "explicit_proto_models_at", "format_call_overrides", "format_stack_args", "func_sizes", "function_import_slots",
                "globalref_flash", "globalref_ranges", "go_chanrecv_status_sites", "infer_ptr_spaces", "inst",
                "kept_at_calls", "kernel_bug_sites", "kernlog_literals", "kuna_call_returns", "kuna_callee_overrides", "kuna_calleeargs", "kuna_declared_jumps",
                "kuna_float_scan", "kuna_fn_budget", "kuna_function_bodies", "kuna_locked_call_audit",
                "kuna_ppc32_pc_bodies", "kuna_ppc32_pc_calls",
                "kuna_raw_thumb_call_returns", "kuna_retpop", "kuna_seeded_entries", "kuna_snapshot_cache", "kuna_stack_probes",
                "kuna_stated_stack", "lanerecords", "lazy_entry_starts", "litpool_const", "loader_call_imports", "loader_entry_tracks",
                "loader_glibc_imports", "loader_input_hints", "loader_mips_imports", "loader_param_locks", "loader_proto_models",
                "loader_swift_enum_cases", "loader_transfer_sites", "loader_vftables", "mmio_field_masks", "msvcsig_import_slots",
                "noreturn_import_slots", "noreturn_refusals", "nullable_literal_values", "nullable_relocations", "octeon_upstream_inject",
                "opbehaviors", "options", "pipeline_registers", "plt_local", "ppc32_pic_imports", "proto_models", "pspec_symbols", "pspec_xml",
                "returning_names", "rust_display_formatters", "rust_fmt_constructors", "rust_integer_formatters", "rust_io_writer_profiles",
                "rust_str_display_formatters", "rust_string_writer_methods", "segment_defs", "slot_barrier", "split_records",
                "stated_data_names", "stated_entries", "stated_entry_registers", "stated_jump_targets", "stated_kept_registers",
            ],
        ),
        (
            "read off the image, the symbols or the models alone, so it is the same whichever decompile reads it",
            &[
                "arm_float_library_prototypes", "arm_widened_models", "deobf_bodies", "devirt_vm_sections",
                "kuna_call_entries", "kuna_callwide", "kuna_mips_pairs", "kuna_outline_twins", "kuna_vfp_variadic",
                "string_manager", "symbol_snapshots", "symboltab",
            ],
        ),
        (
            "a drive or a batch sets it before it is read, and puts it back or takes it at its end",
            &[
                "format_override_callpoints", "kuna_drive_depth", "kuna_float_scan_batch", "kuna_fn_deadline",
                "kuna_mba_withdrawn", "kuna_pending_dyn_recs", "kuna_pending_name_recs", "kuna_pending_proto_model", "kuna_prior_names",
                "kuna_record_names", "kuna_settle_caller_reads", "kuna_stdarg_clash", "kuna_tail_callee_batch",
            ],
        ),
    ];

    /// Every table of [`Architecture`] that can hold what a decompile learned (a
    /// `kuna_` field, or one whose type is a collection, a cell, a cache or a
    /// ledger) is forgotten, or named in [`KEPT`] with why it need not be.
    #[test]
    fn every_table_of_the_program_is_forgotten_or_kept_for_a_reason() {
        let source = include_str!("architecture.rs");
        let body = source.split_once("\npub struct Architecture {\n").expect("the struct").1;
        let body = body.split_once("\n}\n").expect("its end").0;
        let code: Vec<&str> = body.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
        let mut fields: Vec<(String, String)> = Vec::new();
        for line in code {
            let named = line.strip_prefix("    ").filter(|rest| !rest.starts_with(' ')).and_then(|rest| {
                let rest = rest.trim_start_matches("pub(crate) ").trim_start_matches("pub ");
                rest.split_once(':').filter(|(name, _)| name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            });
            match (named, fields.last_mut()) {
                (Some((name, ty)), _) => fields.push((name.to_string(), ty.to_string())),
                (None, Some((_, ty))) => ty.push_str(line),
                (None, None) => {}
            }
        }
        assert!(fields.len() > 400, "read {} fields", fields.len());
        const HOLDS: &[&str] =
            &["Map<", "Set<", "Vec<", "Cell<", "Cache", "Ledger", "Slot", "Index", "Returns", "Outputs", "Database", "Snapshots"];
        let forget = include_str!("kuna_forgetdecompiles.rs").split_once("pub fn kuna_forget_decompiles").expect("the forget").1;
        let forget = forget.split_once("#[cfg(test)]").expect("its end").0;
        let forgotten = |name: &str| {
            forget.match_indices(&format!("self.{name}")).any(|(at, found)| {
                !forget[at + found.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })
        };
        let kept: Vec<&str> = KEPT.iter().flat_map(|(_, names)| names.iter().copied()).collect();
        let mut unlisted: Vec<&str> = Vec::new();
        for (name, ty) in &fields {
            if !name.starts_with("kuna_") && !HOLDS.iter().any(|h| ty.contains(h)) {
                continue;
            }
            let known = kept.contains(&name.as_str());
            assert!(!(forgotten(name) && known), "`{name}` is forgotten, so it is not in `KEPT`");
            if !forgotten(name) && !known {
                unlisted.push(name);
            }
        }
        assert!(
            unlisted.is_empty(),
            "{unlisted:?} of `Architecture` are neither forgotten by `kuna_forget_decompiles` nor in `KEPT`: \
             clear one there if a decompile fills it for a later one, or say in `KEPT` why it need not be"
        );
        for name in kept {
            assert!(fields.iter().any(|(field, _)| field == name), "`KEPT` names `{name}`, which is no field");
        }
    }

    struct NoImage;

    impl LoadImage for NoImage {
        fn get_file_name(&self) -> &str {
            "none"
        }
        fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
            Err(KunaError::data_unavail("none"))
        }
        fn get_arch_type(&self) -> Vec<u8> {
            Vec::new()
        }
        fn adjust_vma(&mut self, _adjust: i64) {}
    }

    /// What a decompile leaves is forgotten, and what the program held before
    /// it is kept: a comment stated before `before` was taken stays, and the
    /// ones added after it go -- a drive's warnings, and a comment directive's
    /// comment, which its function's next decompile seeds again -- and so do a
    /// refused statement, a probe's cached answer and the float scan's answer.
    #[test]
    fn forgetting_keeps_what_the_load_stated_and_drops_what_decompiles_left() {
        let mut arch = Architecture::new(
            "test:LE:32",
            Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())),
        );
        let at = Address::default();
        // A comment directive's comment has the printer's instruction comment
        // type, which is what the printer shows at an instruction by default.
        let printed = crate::printlanguage::comment_type::USER2 | crate::printlanguage::comment_type::WARNING;
        arch.commentdb.add_comment(crate::comment::comment_type::USER2, &at, &at, "stated by the load");
        let before = arch.kuna_before_decompiles();

        let warning = crate::architecture::comment_type::warning;
        arch.commentdb.add_comment(warning, &at, &at, "published by a drive");
        arch.commentdb.add_comment(printed, &at, &at, "seeded by a comment directive");
        arch.kuna_callret_refused.insert(((0, 0x10), (0, 0x20)));
        arch.kuna_swift_self_first_cache.insert((0, 0x10), true);
        arch.kuna_custom_reg_reads.insert(0x10, 1);
        arch.kuna_custom_reg_callers = Rc::new([(0x10, 1)].into_iter().collect());
        crate::kuna_elemptr::without_objects(&mut arch);
        arch.kuna_callee_reginputs.borrow_mut().insert(0x10, Some(1));
        arch.kuna_float_globals = Some(Rc::new(Default::default()));

        arch.kuna_forget_decompiles(&before);
        let comments: Vec<&str> = arch.commentdb.comments().iter().map(|c| c.text.as_str()).collect();
        assert_eq!(comments, ["stated by the load"]);
        assert!(arch.kuna_callret_refused.is_empty());
        assert!(arch.kuna_swift_self_first_cache.is_empty());
        assert!(arch.kuna_custom_reg_reads.is_empty());
        assert!(arch.kuna_custom_reg_callers.is_empty());
        assert!(arch.kuna_callee_reginputs.borrow().is_empty());
        assert!(arch.kuna_float_globals.is_none());
    }

    fn sleigh(arch: &Architecture) -> &Sleigh {
        arch.translate().as_sleigh().expect("the test's translator is SLEIGH's")
    }

    /// The `TMode` value the decode context holds at `at`.
    fn mode(arch: &Architecture, at: &Address) -> u32 {
        sleigh(arch)
            .with_context_db_mut(|db| db.get_variable_value(b"TMode", at).expect("TMode is registered"))
    }

    /// The context words the decode context holds at `at`.
    fn words(arch: &Architecture, at: &Address) -> Vec<u32> {
        sleigh(arch).with_context_db_mut(|db| db.get_context(at).to_vec())
    }

    /// The decode context is the load's again: the modes a decompile painted
    /// after the snapshot, over the load's own paint and past it, are gone, and
    /// a decode at either address reads the context it read before them.
    #[test]
    fn forgetting_puts_back_the_decode_modes_the_load_painted() {
        let mut arch = Architecture::new(
            "test:LE:32",
            Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())),
        );
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "ram", false, 4, 1, 1, addrspace_flags::hasphysical, 1, 1,
        ));
        let at = |offset| Address::new(Rc::clone(&ram), offset);
        // The load registers the mode and paints Thumb over 0x100..0x200.
        sleigh(&arch).with_context_db_mut(|db| {
            db.register_variable(b"TMode", 0, 0).expect("a new variable");
            db.set_variable_region(b"TMode", &at(0x100), &at(0x200), 1).expect("TMode is registered");
        });
        let loaded = (words(&arch, &at(0x120)), words(&arch, &at(0x420)));
        let before = arch.kuna_before_decompiles();

        // A decompile decodes 0x100..0x140 as ARM and 0x400..0x500 as Thumb,
        // and keeps both modes for the decodes after it.
        sleigh(&arch).with_context_db_mut(|db| {
            db.set_variable_region(b"TMode", &at(0x100), &at(0x140), 0).expect("TMode is registered");
            db.set_variable_region(b"TMode", &at(0x400), &at(0x500), 1).expect("TMode is registered");
        });
        assert_eq!((mode(&arch, &at(0x120)), mode(&arch, &at(0x420))), (0, 1));
        assert!(!sleigh(&arch).matches_decode_context(&at(0x120), &loaded.0));
        assert!(!sleigh(&arch).matches_decode_context(&at(0x420), &loaded.1));

        arch.kuna_forget_decompiles(&before);
        assert_eq!((mode(&arch, &at(0x120)), mode(&arch, &at(0x420))), (1, 0));
        assert!(sleigh(&arch).matches_decode_context(&at(0x120), &loaded.0));
        assert!(sleigh(&arch).matches_decode_context(&at(0x420), &loaded.1));

        // The snapshot stays: a second request's paint is forgotten the same way.
        sleigh(&arch).with_context_db_mut(|db| {
            db.set_variable_region(b"TMode", &at(0x400), &at(0x500), 1).expect("TMode is registered");
        });
        arch.kuna_forget_decompiles(&before);
        assert_eq!(mode(&arch, &at(0x420)), 0);
    }

    /// A MIPS image's unaligned pairs are painted into the decode context at
    /// the first flow after the load. The forget puts back the load's context,
    /// so the next request's flow paints them again and decodes each pair as
    /// the one access the first request decoded.
    #[test]
    fn forgetting_lets_the_next_flow_paint_the_mips_pairs_again() {
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR, "ram", true, 4, 1, 2, addrspace_flags::hasphysical, 1, 1,
        ));
        let mut translator = Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new()));
        translator.base_mut().insert_space(Rc::clone(&ram)).expect("a new space");
        translator.base_mut().set_default_code_space(2).expect("ram is the code space");
        let mut arch = Architecture::new("MIPS:BE:32:default", translator);
        sleigh(&arch).with_context_db_mut(|db| db.register_variable(b"PAIR_INSTRUCTION_FLAG", 0, 0)).expect("a new variable");
        arch.litpool_const = Rc::new(vec![(0, 0)]);
        arch.kuna_mips_pairs = Some(Rc::new(vec![0x100, 0x104]));
        let lwl = Address::new(Rc::clone(&ram), 0x100);
        let pair = |arch: &Architecture| {
            sleigh(arch).with_context_db_mut(|db| db.get_variable_value(b"PAIR_INSTRUCTION_FLAG", &lwl).expect("registered"))
        };
        let before = arch.kuna_before_decompiles();
        crate::kuna_mipsunaligned::paint(&mut arch);
        assert_eq!(pair(&arch), 1, "the first request's flow paints the pair");
        arch.kuna_forget_decompiles(&before);
        crate::kuna_mipsunaligned::paint(&mut arch);
        assert_eq!(pair(&arch), 1, "and so does the next request's");
    }
}
