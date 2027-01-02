//! Named kuna option handlers and the allowlist used by every frontend.
//!
//! Each declaration defines both the dispatch arm and its registered name.
//! Catalog metadata remains in phases.d/ and is checked against this list.

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::types::uint4;

use crate::architecture::Architecture;
use crate::options::on_or_off;

macro_rules! kuna_options {
    ($this:ident, $value:ident; $($name:literal => $apply:expr),* $(,)?) => {
        pub const KUNA_OPTION_NAMES: &[&str] = &[$($name),*];

        impl Architecture {
            /// Validate and apply a named kuna option to its live configuration.
            pub fn set_kuna_option(&mut $this, name: &str, $value: &str) -> KunaResult<String> {
                macro_rules! on_off {
                    ($field:ident, $label:literal) => {{
                        let val = on_or_off($value)?;
                        $this.$field = val;
                        Ok(format!(concat!($label, " turned {}"), if val { "on" } else { "off" }))
                    }};
                }
                match name {
                    $($name => $apply,)*
                    other => Err(KunaError::parse(format!("Unknown kuna option: {other}"))),
                }
            }
        }
    };
}

kuna_options! { self, p1;
    "outlang" => {
        self.set_print_language_checked(p1)?;
        Ok(format!("Output language set to {}", self.print().get_name()))
    },
    "carmeldynamicecfg" => {
        let dynamic = on_or_off(p1)?;
        if self.carmel_dynamic_ecfg != dynamic {
            self.carmel_dynamic_ecfg = dynamic;
            if self.archid.starts_with("Carmel:") {
                self.kuna_carmel_queues = None;
                self.refuted_entry_registers = None;
                // A console re-decompile replaces the IR but keeps published comments.
                self.commentdb.retain_comments(|c| {
                    c.tp != crate::architecture::comment_type::warningheader
                        || !(c.text.starts_with("WARNING: assumes ecfg = ")
                            || c.text.starts_with("WARNING: every known caller sets ecfg = "))
                });
            }
        }
        Ok(format!("Carmel arithmetic mode at entry: {}", if dynamic { "runtime" } else { "caller contract" }))
    },
    "carmelc" => {
        self.tasking_c = match p1 {
            "portable" => false,
            "tasking" => true,
            _ => return Err(KunaError::parse("carmelc takes portable or tasking")),
        };
        Ok(format!("Carmel C dialect set to {p1}"))
    },
    "compareform" => {
        let (form, msg) = crate::kuna_compareform::parse_compare_form(p1)?;
        self.present_lessequal = form.present_lessequal();
        Ok(msg)
    },
    "wrapadd" => on_off!(wrap_add, "Wrapping four-byte addition before a wider sign extension"),
    "armconstshift" => {
        let (mode, msg) = crate::p9_emit::kuna_armconstantshift::OptionArmConstShift.apply(p1)?;
        self.arm_constant_shift = mode;
        Ok(msg)
    },
    "armshiftguard" => {
        let (mode, msg) = crate::p9_emit::kuna_armshiftguard::OptionArmShiftGuard.apply(p1)?;
        self.arm_shift_guard = mode;
        Ok(msg)
    },
    "rangetest" => {
        let (mode, msg) = crate::p9_emit::kuna_rangetest::OptionRangeTest.apply(p1)?;
        self.range_test = mode;
        Ok(msg)
    },
    "rustarrayzero" => on_off!(rust_array_zero, "Rust byte-array zero values"),
    "arraynotation" => {
        let (val, msg) = crate::kuna_arraynotation::OptionArrayNotation.apply(p1)?;
        self.print_mut().options.set_array_notation(val);
        Ok(msg)
    },
    "truthycond" => {
        let (mode, msg) = crate::kuna_truthycond::OptionTruthyCond.apply(p1)?;
        self.print_mut().options.set_truthy_mode(mode);
        Ok(msg)
    },
    "chainassoc" => {
        let (mode, msg) = crate::kuna_chainassoc::OptionChainAssoc.apply(p1)?;
        self.print_mut().options.chain_assoc = mode;
        Ok(msg)
    },
    "loopexitcond" => {
        let (mode, msg) = crate::kuna_loopexitcond::OptionLoopExitCond.apply(p1)?;
        self.print_mut().options.loop_exit_cond = mode;
        Ok(msg)
    },
    "braceelide" => {
        let (val, msg) = crate::kuna_braceelide::OptionBraceElide.apply(p1)?;
        self.print_mut().options.set_brace_elide(val);
        Ok(msg)
    },
    "infloopstyle" => {
        let (top, msg) = crate::kuna_infloopstyle::parse_inf_loop_style(p1)?;
        self.print_mut().options.inf_loop_top = top;
        Ok(msg)
    },
    "warnstyle" => {
        let (val, msg) = crate::kuna_warnstyle::OptionWarnStyle.apply(p1)?;
        self.print_mut().options.set_warn_inline(val);
        Ok(msg)
    },
    "compactc" => {
        let (mode, msg) = crate::kuna_compactc::OptionCompactC.apply(p1)?;
        self.print_mut().options.compact_c = mode;
        Ok(msg)
    },
    "varhomes" => {
        let (homes, msg) = crate::kuna_varhomes::OptionVarHomes.apply(p1)?;
        self.print_mut().options.var_homes = homes;
        Ok(msg)
    },
    "partialaccess" => {
        let value = on_or_off(p1)?;
        self.print_mut().options.partial_access = value;
        Ok(format!("Typed pointer partial accesses turned {}", if value { "on" } else { "off" }))
    },
    "bytearrayc" => {
        let value = on_or_off(p1)?;
        self.print_mut().options.bytearray_c = value;
        Ok(format!("Standard C byte-array transfers turned {}", if value { "on" } else { "off" }))
    },
    "structdefs" => {
        let (val, msg) = crate::kuna_structdefs::OptionStructDefs.apply(p1)?;
        self.print_mut().options.set_struct_defs(val);
        Ok(msg)
    },
    "globalref" => {
        let (val, msg) = crate::kuna_globalref::OptionGlobalRef.apply(p1)?;
        self.print_mut().options.set_global_ref(val);
        Ok(msg)
    },
    "returnpair" => {
        let (form, msg) = crate::kuna_returnpair::parse_return_pair_form(p1)?;
        self.return_single = form.return_single();
        Ok(msg)
    },
    "returnbranch" => on_off!(return_branch, "Computed jumps through the return register"),
    "globalarrayanchor" => on_off!(global_array_anchor, "Global array anchor preservation"),
    "opaquepredicate" => {
        let (mode, msg) = crate::kuna_opaquepredicate::OpaquePredicateMode::parse(p1)?;
        self.opaque_predicate = mode;
        Ok(msg.to_string())
    },
    "signedness" => {
        let (val, msg) = crate::kuna_typeround::OptionSignedness.apply(p1)?;
        self.signedness = val;
        Ok(msg)
    },
    "retsplitglobal" => {
        let (val, msg) =
            crate::p8_structure::kuna_retsplitglobal::OptionRetSplitGlobal.apply(p1)?;
        self.ret_split_global = val;
        Ok(msg)
    },
    "retsplitlimit" => {
        let (val, msg) =
            crate::p8_structure::kuna_retsplitlimit::OptionRetSplitLimit.apply(p1)?;
        self.ret_split_limit = val;
        Ok(msg)
    },
    "v850indirectbranch" => on_off!(v850_indirect_branch, "V850 indirect-branch reclassification"),
    "ptrauthtrap" => on_off!(ptrauth_trap, "arm64e pointer-auth failure-check removal"),
    "int3pad" => {
        let (mode, msg) = crate::kuna_int3pad::OptionInt3Pad.apply(p1)?;
        self.int3_pad = mode;
        Ok(msg)
    },
    "x64syscall" => {
        let (mode, msg) = crate::kuna_x64syscall::OptionX64Syscall.apply(p1)?;
        self.x64_syscall = mode;
        Ok(msg)
    },
    "fpuemu" => {
        let (mode, msg) = crate::kuna_fpuemu::parse_fpuemu_mode(p1).map_err(KunaError::parse)?;
        self.fpu_emu = mode.as_u8();
        crate::kuna_fpuemu::apply(self);
        Ok(msg)
    },
    "mzdgroup" => {
        let msg = on_off!(mz_dgroup_on, "MS-DOS data segment in DS");
        crate::kuna_mzdgroup::apply(self);
        msg
    },
    "syscallregs" => {
        let (mode, msg) = crate::kuna_syscallregs::OptionSyscallRegs.apply(p1)?;
        self.syscall_regs = mode;
        Ok(msg)
    },
    "pebnames" => {
        let (mode, msg) = crate::kuna_pebnames::OptionPebNames.apply(p1)?;
        self.peb_names = mode;
        Ok(msg)
    },
    "structsynth" => {
        let (mode, msg) = crate::kuna_structsynth::OptionStructSynth.apply(p1)?;
        self.struct_synth = mode;
        Ok(msg)
    },
    "structmerge" => {
        let (mode, msg) = crate::kuna_structmerge::OptionStructMerge.apply(p1)?;
        self.struct_merge = mode;
        Ok(msg)
    },
    "structheadless" => {
        let (mode, msg) = crate::kuna_structheadless::OptionStructHeadless.apply(p1)?;
        self.struct_headless = mode;
        Ok(msg)
    },
    "fieldtype" => {
        let (val, msg) = crate::kuna_fieldtype::OptionFieldType.apply(p1)?;
        self.field_type = val;
        Ok(msg)
    },
    "chkstkdarwin" => on_off!(chkstk_darwin, "Darwin stack-probe call removal"),
    "typevote" => on_off!(type_vote, "Type vote for leftover undefined variables"),
    "tailmerge" => {
        let (merge, split, msg) = crate::p8_structure::kuna_tailmerge::mode(p1)?;
        self.tail_merge = merge;
        self.tail_merge_split = split;
        Ok(msg.to_string())
    },
    "tailcalljump" => {
        let (jumps, tables, msg) = crate::kuna_tailcalljump::tail_call_mode(p1)?;
        self.tail_call_jumps = jumps;
        self.tail_call_tables = tables;
        Ok(msg.to_string())
    },
    "tailcallframe" => on_off!(tail_call_frame, "Frame-teardown tail-call recovery"),
    "funcboundflow" => on_off!(funcbound_flow, "Fall-through bound at function entries"),
    "overlapbranch" => on_off!(overlap_branch, "Overlapping-branch fall-through truncation"),
    "cleanupcode" => on_off!(remove_cleanup_code, "Rust drop/deallocate call removal"),
    "varargsave" => on_off!(vararg_save, "System V and AAPCS64 variadic register-save prologue folding"),
    "linuxsyscall" => {
        let (mode, msg) = crate::kuna_linuxsyscall::OptionLinuxSyscall.apply(p1)?;
        self.linux_syscall = mode;
        Ok(msg)
    },
    "msvcstrappend" => on_off!(msvc_str_append, "MSVC std::string inlined append collapsing"),
    "switchselector" => on_off!(switch_selector_guard, "Lowered-switch in-function-selector restriction"),
    "stackaddrargtrial" => on_off!(stack_addr_arg_trial, "Stack-address input trials"),
    "calleefilledarg" => on_off!(callee_filled_arg, "Callee-filled argument slots"),
    "copiedconst" => on_off!(copied_const, "Constants passed twice"),
    "importtestedarg" => on_off!(import_tested_arg, "Tested arguments of undeclared imports"),
    "callwide" => {
        let enabled = on_or_off(p1)?;
        self.kuna_callwide.clear();
        self.call_wide = enabled;
        Ok(format!("Caller-proved register-pair returns turned {}", if enabled { "on" } else { "off" }))
    },
    "bejoin" => {
        let (mode, msg) = crate::kuna_bejoin::BeJoinMode::parse(p1)?;
        self.kuna_callwide.clear();
        self.be_join = mode;
        Ok(msg)
    },
    "slotbarrier" => {
        let (mode, msg) = crate::p3_dataflow::kuna_slotbarrier::SlotBarrierMode::parse(p1)?;
        self.slot_barrier = mode;
        Ok(msg)
    },
    "octeoneffects" => {
        let (mode, msg) = crate::kuna_octeoneffects::OcteonEffectsMode::parse(p1)?;
        self.octeon_effects = mode;
        Ok(msg)
    },
    "bejoinpass" => {
        let (mode, msg) = crate::kuna_bejoinpass::BeJoinPassMode::parse(p1)?;
        if mode != self.be_join_pass {
            self.kuna_wide.forget_verdicts();
        }
        self.be_join_pass = mode;
        Ok(msg)
    },
    "rustabi" => {
        let (mode, msg) = crate::kuna_rustabi::parse_rust_abi_mode(p1)?;
        self.rust_abi = mode.as_u8();
        Ok(msg)
    },
    "fatstr" => {
        let (mode, msg) = crate::kuna_fatstr::parse_fatstr_mode(p1).map_err(KunaError::parse)?;
        self.fat_str = mode.as_u8();
        Ok(msg)
    },
    "gobool" => {
        let (mode, msg) = crate::kuna_gobool::parse_gobool_mode(p1).map_err(KunaError::parse)?;
        self.go_bool = mode.as_u8();
        Ok(msg)
    },
    "gonewtype" => on_off!(go_new_type, "Go newobject result typing"),
    "rustprobestack" => {
        let (mode, msg) = crate::kuna_rustprobestack::parse_mode(p1).map_err(KunaError::parse)?;
        self.rust_probestack = mode;
        Ok(msg)
    },
    "gomorestack" => {
        let (mode, msg) = crate::kuna_gomorestack::parse_gomorestack_mode(p1).map_err(KunaError::parse)?;
        self.go_morestack = mode.as_u8();
        Ok(msg)
    },
    "goabi" => {
        let on = crate::kuna_goabi::parse_goabi(p1).map_err(KunaError::parse)?;
        self.load_options_mut().goabi = on;
        crate::kuna_goabi::set_goabi_env(on);
        self.analysis_goabi = on;
        Ok(format!("Golang compiler-spec selection turned {}", if on { "auto" } else { "off" }))
    },
    "gowritebarrier" => {
        let (mode, msg) = crate::kuna_gowritebarrier::parse_gowritebarrier_mode(p1).map_err(KunaError::parse)?;
        self.go_write_barrier = mode.as_u8();
        Ok(msg)
    },
    "sourcelang" => {
        let forced = crate::kuna_sourcelang::parse_option_value(p1).map_err(KunaError::parse)?;
        self.load_options_mut().sourcelang = forced;
        crate::kuna_sourcelang::set_sourcelang_env(forced);
        self.source_lang_forced = forced;
        Ok(match forced {
            Some(lang) => format!("Source language forced to {}", lang.as_str()),
            None => "Source language follows detection (auto)".to_string(),
        })
    },
    "sparcstructret" => on_off!(sparc_struct_return, "SPARC struct-return tail recovery"),
    "arraystride" => on_off!(recover_array_stride, "Strided-induction array recovery"),
    "stackalias" => on_off!(stack_alias_deadstore, "Stack-pointer-alias dead-store hold"),
    "readonlycalls" => {
        let field = p1.trim();
        let (val, msg) = match field {
            "off" => (None, "Unguarded read-only memory at calls turned off".to_string()),
            "on" => (Some(1), "Read-only memory is unguarded at every call".to_string()),
            _ => {
                let n = field
                    .parse::<u64>()
                    .ok()
                    .filter(|_| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| KunaError::parse("Must specify off, on or a decimal guard count"))?;
                (Some(n), format!("Read-only memory is unguarded at calls from {n} guards"))
            }
        };
        self.readonly_calls = val;
        Ok(msg)
    },
    "persistcalls" => {
        let field = p1.trim();
        let (val, msg) = match field {
            "off" => (None, "Persistent globals are guarded at every call".to_string()),
            "on" => (Some(1), "Persistent globals are guarded only next to their accesses".to_string()),
            _ => {
                let n = field
                    .parse::<u64>()
                    .ok()
                    .filter(|_| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| KunaError::parse("Must specify off, on or a decimal guard count"))?;
                (Some(n), format!("Persistent globals are guarded only next to their accesses from {n} guards"))
            }
        };
        self.persist_calls = val;
        Ok(msg)
    },
    "stackalloc" => on_off!(stack_alloc, "Dynamic stack allocation"),
    "stackviews" => {
        let (value, message) = crate::kuna_stackviews::OptionStackViews.apply(p1)?;
        self.stack_views = value;
        Ok(message)
    },
    "memsetrecover" => {
        let (form, msg) = crate::kuna_memsetsequence::parse_memset_recover_form(p1)?;
        self.memset_recover = form.memset_recover();
        Ok(msg)
    },
    "rodatastring" => {
        let (form, msg) = crate::kuna_rodatastring::parse_rodata_string_form(p1)?;
        self.rodata_string = form.rodata_string();
        Ok(msg)
    },
    "heaprodatastring" => {
        let (form, msg) = crate::kuna_heaprodatastring::parse_heap_rodata_string_form(p1)?;
        self.heap_rodata_string = form.heap_rodata_string();
        Ok(msg)
    },
    "switchmodbound" => on_off!(switch_modulo_bound, "Switch modulo/and-mask index bound"),
    "switchextent" => on_off!(switch_extent, "Unchecked jump table ends at the function's next table"),
    "constselectjump" => {
        let (mode, msg) = crate::kuna_constselectjump::OptionConstSelectJump.apply(p1)?;
        self.const_select_jump = mode;
        Ok(msg)
    },
    "switchguardbound" => on_off!(switch_guard_bound, "Switch CBRANCH-guard index bound"),
    "highsliceguard" => on_off!(highslice_guard, "High-byte slice jump-table guard"),
    "switchsharedcase" => on_off!(switch_shared_case, "Switch loop-carried-guard table"),
    "switchmultipred" => on_off!(switch_multi_pred, "Switch multi-predecessor unrolled-guard table"),
    "unrolledguard" => on_off!(unrolled_guard, "Interleaved unrolled-guard jump-table partial-flow recovery"),
    "jtsharepartial" => on_off!(jumptable_share_partial, "Shared jump-table partial sub-decompilation"),
    "deadcascade" => {
        let field = p1.trim();
        let (val, msg) = match field {
            "off" => (None, "Dead-op removal takes one link of a dead chain per pass".to_string()),
            "on" => (Some(0), "Dead-op removal takes a dead chain of joins and guards out at once".to_string()),
            _ => {
                let n = field
                    .parse::<u32>()
                    .ok()
                    .filter(|_| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| KunaError::parse("Must specify off, on or a decimal pass count"))?;
                (Some(n), format!("Dead-op removal takes a dead chain of joins and guards out at once once a pool run has made {n} passes"))
            }
        };
        self.dead_cascade = val;
        Ok(msg)
    },
    "rulecache" => {
        self.rulecache = match p1.trim() {
            "off" => false,
            "far" => true,
            _ => return Err(KunaError::parse("Must specify off or far")),
        };
        Ok(if self.rulecache {
            "A long rule-pool run repeats a declined subvariable trace only when something it read changed"
        } else {
            "Every rule-pool pass repeats every subvariable trace"
        }
        .to_string())
    },
    "deobfuscate" => {
        self.deobfuscate = crate::kuna_deobf::Selection::parse(p1)?;
        self.deobf_bodies.clear();
        Ok(self.deobfuscate.describe())
    },
    "mba" => {
        self.mba = crate::kuna_mba::MbaMode::parse(p1)?;
        Ok(self.mba.describe().to_string())
    },
    "loweredswitch" => {
        let (mode, msg) = crate::kuna_loweredswitch::OptionLowerSwitch.apply(p1)?;
        self.recover_lowered_switch = mode.enabled();
        self.lowered_switch_linear = mode.linear();
        self.lowered_switch_tree = mode.tree();
        self.lowered_switch_compiled = mode == crate::kuna_loweredswitch::LoweredSwitchMode::Auto;
        Ok(msg)
    },
    "nulterminator" => {
        let (val, msg) =
            crate::p6_variables::kuna_nulterminator::OptionNulTerminator.apply(p1)?;
        self.nul_terminator = val;
        Ok(msg)
    },
    "endptrbound" => {
        let (val, msg) =
            crate::p6_variables::kuna_endptrbound::OptionEndPtrBound.apply(p1)?;
        self.end_ptr_bound = val;
        Ok(msg)
    },
    "castobject" => {
        let (val, msg) =
            crate::p6_variables::kuna_castobject::OptionCastObject.apply(p1)?;
        self.cast_object = val;
        Ok(msg)
    },
    "calleeargs" => {
        let (val, msg) = crate::p4_calls::kuna_calleestackargs::OptionCalleeArgs.apply(p1)?;
        self.kuna_calleeargs = val;
        Ok(msg)
    },
    "retpop" => on_off!(kuna_retpop, "Callee pops stated by their returns' constants"),
    "argclobber" => {
        let (val, msg) = crate::p4_calls::kuna_argclobber::OptionArgClobber.apply(p1)?;
        self.arg_clobber = val;
        Ok(msg)
    },
    "armfloatargs" => {
        self.arm_float_args = on_or_off(p1)?;
        Ok(format!("ARM floating argument recovery turned {p1}"))
    },
    "narrowargs" => {
        let (body, callers) = match p1 {
            "callers" => (true, true),
            _ => (on_or_off(p1)?, false),
        };
        self.narrow_args = body;
        self.narrow_args_callers = callers;
        Ok(format!("Narrow register parameter recovery set to {p1}"))
    },
    "regnarrow" => {
        self.narrow_locals = on_or_off(p1)?;
        Ok(format!("Narrow register local recovery turned {p1}"))
    },
    "narrowret" => {
        self.narrow_ret = on_or_off(p1)?;
        Ok(format!("Narrow call result recovery turned {p1}"))
    },
    "pairleftover" => {
        self.pair_leftover = on_or_off(p1)?;
        Ok(format!("Dropping the leftover upper word of a returned pair turned {p1}"))
    },
    "regsigned" => {
        self.narrow_signed = on_or_off(p1)?;
        Ok(format!("Signed narrow register local recovery turned {p1}"))
    },
    "flagwidth" => {
        self.flag_width = on_or_off(p1)?;
        Ok(format!("Full-width flag recovery turned {p1}"))
    },
    "narrowext" => {
        let (mode, msg) = crate::kuna_narrowext::OptionNarrowExt.apply(p1)?;
        if self.narrow_ext != mode {
            self.kuna_callwide.clear();
        }
        self.narrow_ext = mode;
        Ok(msg)
    },
    "armfloatreturn" => {
        self.arm_float_return = on_or_off(p1)?;
        Ok(format!("ARM floating return recovery turned {p1}"))
    },
    "passthrough" => {
        let (val, imports, msg) = crate::p4_calls::kuna_passthrough::OptionPassThrough.apply(p1)?;
        self.pass_through = val;
        self.pass_through_imports = imports;
        Ok(msg)
    },
    "mixedtailret" => {
        let (val, msg) = crate::p4_calls::kuna_mixedtailret::OptionMixedTailRet.apply(p1)?;
        self.mixed_tail_ret = val;
        Ok(msg)
    },
    "cachereturn" => {
        let (val, msg) = crate::p4_calls::kuna_cachereturn::OptionCacheReturn.apply(p1)?;
        self.cache_return = val;
        Ok(msg)
    },
    "varargsharedfloat" => on_off!(vararg_shared_float, "variadic doubles that also feed an earlier argument"),
    "calloverlap" => {
        let (val, msg) =
            crate::p3_dataflow::kuna_calloverlap::OptionCallOverlap.apply(p1)?;
        self.call_overlap = val;
        Ok(msg)
    },
    "spillargtrial" => {
        let (val, msg) =
            crate::p4_calls::kuna_spillargtrial::OptionSpillArgTrial.apply(p1)?;
        self.spill_arg_trial = val;
        Ok(msg)
    },
    "indexaliasguard" => {
        let (val, msg) =
            crate::p3_dataflow::kuna_indexaliasguard::OptionIndexAliasGuard.apply(p1)?;
        self.index_alias_guard = val;
        Ok(msg)
    },
    "callarrayextent" => on_off!(call_array_extent, "Call-escaped frame array extent"),
    "stackstruct" => on_off!(stack_struct, "Address-taken frame record layout"),
    "countedwalk" => on_off!(counted_walk, "Counted stack pointer-walk extent"),
    "arrayextent" => {
        let (val, msg) =
            crate::p6_variables::kuna_arrayextent::OptionArrayExtent.apply(p1)?;
        self.array_extent = val;
        Ok(msg)
    },
    "arraysize" => {
        let (val, msg) = crate::p6_variables::kuna_arraysize::OptionArraySize.apply(p1)?;
        self.array_size = val;
        Ok(msg)
    },
    "devectorize" => on_off!(devectorize_reduction, "Vectorized reduction re-roll"),
    "strlenscan" => on_off!(strlen_scan, "inline repnz scasb string length as strlen"),
    "divsteps" => {
        let (mode, msg) = crate::kuna_divsteps::parse_div_steps(p1)?;
        self.div_steps = mode;
        Ok(msg)
    },
    "stdiomacro" => on_off!(stdio_macro, "glibc inline putc_unlocked/getc_unlocked fast paths as the call"),
    "stringcalls" => {
        let (mode, msg) = crate::kuna_stringcalls::parse_string_calls(p1)?;
        self.string_calls = mode;
        Ok(msg)
    },
    "repstring" => {
        let (on, frame) = match p1.trim().to_ascii_lowercase().as_str() {
            "frame" => (true, true),
            "" | "on" => (true, false),
            "off" => (false, false),
            _ => return Err(KunaError::parse("Must specify off, on or frame")),
        };
        self.rep_string = on;
        self.rep_string_frame = frame;
        Ok(format!(
            "rep movs/stos/cmps loops as copy, fill and compare builtins set to {}",
            if frame { "frame" } else if on { "on" } else { "off" }
        ))
    },
    "regionstructure" => {
        let (val, msg) =
            crate::p8_structure::region_structurer::OptionRegionStructure.apply(p1)?;
        self.region_structure = val;
        Ok(msg)
    },
    "guardarm" => {
        let (val, msg) =
            crate::p8_structure::kuna_ifnoexit::OptionGuardArm.apply(p1)?;
        self.guard_arm = val;
        Ok(msg)
    },
    "loopcondhoist" => {
        let (val, msg) =
            crate::p8_structure::kuna_loopcond::OptionLoopCondHoist.apply(p1)?;
        self.loop_cond_hoist = val;
        Ok(msg)
    },
    "loopcontinue" => {
        let (val, record, heads, msg) = crate::p8_structure::kuna_loopcontinue::OptionLoopContinue.apply(p1)?;
        self.loop_continue = val;
        self.loop_continue_record = record;
        self.loop_continue_heads = heads;
        Ok(msg)
    },
    "nestedexit" => on_off!(
        nested_exit,
        "Nested loop exit away from the enclosing loop head"
    ),
    "postinc" => on_off!(post_increment, "Pointer steps folded into *p++"),
    "regionlooprefine" => on_off!(
        region_loop_refine,
        "Region structurer multi-exit/irreducible loop-successor refinement"
    ),
    "regionedgeorder" => on_off!(
        region_edge_order,
        "Region structurer H2 post-dominator + dominance-tiered edge-virtualization ordering"
    ),
    "regionfalseclause" => on_off!(
        region_false_clause,
        "Region structurer false-clause if-then arm (Ghidra ruleBlockIf i==0, negateCondition)"
    ),
    "outline" => {
        let (val, msg) =
            crate::p8_structure::kuna_outline::OptionOutline.apply(p1)?;
        // The calls a function was printed with are not in its next decompile.
        self.commentdb.retain_comments(|c| !c.text.starts_with(crate::p8_structure::kuna_outlinecall::HEADER));
        self.outline_spec = val;
        Ok(msg)
    },
    "condfold" => {
        let ((val, chain), msg) =
            crate::p8_structure::kuna_condfold::OptionCondFold.apply(p1)?;
        self.cond_fold = val;
        self.cond_fold_chain = chain;
        Ok(msg)
    },
    "condstmts" => {
        let ((val, nest), msg) =
            crate::p8_structure::kuna_condstmts::OptionCondStmts.apply(p1)?;
        self.cond_stmts = val;
        self.cond_stmts_nest = nest;
        Ok(msg)
    },
    "gotoreduce" => {
        let (mode, msg) =
            crate::p8_structure::kuna_gotoreduce::OptionGotoReduce.apply(p1)?;
        self.goto_reduce = mode;
        Ok(msg)
    },
    "ifelseflatten" => {
        let (val, msg) =
            crate::p8_structure::kuna_ifelseflatten::OptionIfElseFlatten.apply(p1)?;
        self.flatten_ifelse = val;
        Ok(msg)
    },
    "crossjumprevert" => {
        let (val, msg) =
            crate::p8_structure::kuna_crossjumpreverter::OptionCrossJumpReverter.apply(p1)?;
        self.revert_cross_jumps = val;
        Ok(msg)
    },
    "dedupitetail" => {
        let (val, latch, thread, inner, msg) =
            crate::p8_structure::kuna_dedupitetail::OptionDedupIteTail.apply(p1)?;
        self.dedup_ite_tail = val;
        self.latch_join = latch;
        self.latch_thread = thread;
        self.latch_thread_inner = inner;
        Ok(msg)
    },
    "iteregion" => {
        let (val, record, msg) = crate::p8_structure::kuna_iteregion::OptionIteRegion.apply(p1)?;
        self.iteregion = val;
        self.iteregion_record = record;
        Ok(msg)
    },
    "iteexpr" => on_off!(iteexpr, "Computed-expression arm ?: recovery (iteregion extension)"),
    "storesink" => on_off!(store_sink, "store printed in both arms of a select"),
    "iteboolean" => {
        let (val, msg) =
            crate::p8_structure::kuna_iteboolean::OptionIteBoolean.apply(p1)?;
        self.iteboolean = val;
        Ok(msg)
    },
    "paramcopyhoist" => {
        let (val, msg) =
            crate::p6_variables::kuna_paramcopyhoist::OptionParamCopyHoist.apply(p1)?;
        self.param_copy_hoist = val;
        Ok(msg)
    },
    "returndup" => {
        let (val, calls, record, shapes, msg) =
            crate::p8_structure::kuna_returndup::OptionReturnDup.apply(p1)?;
        self.duplicate_shared_returns = val;
        self.duplicate_call_returns = calls;
        self.returndup_record = record;
        self.ret_shape.on = shapes;
        Ok(msg)
    },
    "guardfold" => {
        let (val, msg) = crate::p8_structure::kuna_retshape::OptionGuardFold.apply(p1)?;
        self.ret_shape.guard_fold = val;
        Ok(msg)
    },
    "retarms" => {
        let (val, msg) = crate::p8_structure::kuna_retshape::OptionRetArms.apply(p1)?;
        self.ret_shape.arms_partial = val;
        Ok(msg)
    },
    "armtail" => {
        let (val, msg) = crate::p8_structure::kuna_armtail::OptionArmTail.apply(p1)?;
        self.ret_shape.arm_tail = val;
        Ok(msg)
    },
    "errtail" => {
        let (val, msg) = crate::p8_structure::kuna_errtail::OptionErrTail.apply(p1)?;
        self.ret_shape.err_tail = val;
        Ok(msg)
    },
    "exitjoin" => {
        let (val, msg) = crate::p8_structure::kuna_exitjoin::OptionExitJoin.apply(p1)?;
        self.exit_join = val;
        Ok(msg)
    },
    "exitthread" => on_off!(exit_thread, "Threaded loop exit rerouting"),
    "rettriangle" => {
        let (val, msg) = crate::p8_structure::kuna_rettriangle::OptionRetTriangle.apply(p1)?;
        self.returndup_triangle = val;
        Ok(msg)
    },
    "tailform" => {
        let (val, msg) = crate::p8_structure::kuna_tailform::OptionTailForm.apply(p1)?;
        self.tail_form = val;
        Ok(msg)
    },
    "earlyreturn" => {
        let (val, msg) =
            crate::p8_structure::kuna_earlyreturn::OptionEarlyReturn.apply(p1)?;
        self.early_return = val;
        Ok(msg)
    },
    "switchreturn" => {
        let (val, msg) =
            crate::p8_structure::kuna_switchreturn::OptionSwitchReturn.apply(p1)?;
        self.switch_return = val;
        Ok(msg)
    },
    "foldcallret" => {
        let (val, msg) = crate::kuna_callretfold::OptionFoldCallRet.apply(p1)?;
        self.fold_call_returns = val;
        Ok(msg)
    },
    "indirectonly" => {
        let (val, msg) = crate::kuna_indirectonly::OptionIndirectOnly.apply(p1)?;
        self.mark_indirect_only = val;
        Ok(msg)
    },
    "impliedrefs" => {
        let (val, msg) = crate::kuna_impliedrefs::OptionImpliedRefs.apply(p1)?;
        self.max_implied_ref = val;
        Ok(msg)
    },
    "termdup" => {
        let (val, msg) = crate::kuna_impliedrefs::OptionTermDup.apply(p1)?;
        self.max_term_duplication = val;
        Ok(msg)
    },
    "jumptablemax" => {
        let field = p1.trim();
        let val = field
            .parse::<uint4>()
            .ok()
            .filter(|&v| v > 0 && field.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| KunaError::parse("Must specify integer maximum"))?;
        self.max_jumptable_size = val;
        Ok(format!("Maximum jumptable size set to {val}"))
    },
    "stackguard" => {
        let mode = crate::p7_regions::kuna_stackguard::StackGuardMode::parse(p1)?;
        self.strip_stack_guard = mode.strips();
        self.stack_guard_fold = mode.folds();
        Ok(mode.message().to_owned())
    },
    "msvcstackguard" => {
        on_off!(strip_msvc_stack_guard, "MSVC /GS frame-cookie stripping")
    },
    "gobounds" => on_off!(go_bounds, "Go compiler-check folding"),
    "rustfmt" => {
        let (mode, msg) = crate::kuna_rustfmt::parse_rustfmt_mode(p1).map_err(KunaError::parse)?;
        self.rust_fmt = mode;
        Ok(msg)
    },
    "securitycheck" => {
        on_off!(strip_security_check, "Rust security-check branch stripping")
    },
    "branchflip" => on_off!(branch_flip, "Negated-guard branch flipping for linearity"),
    "loopbreak_recovery" => {
        let (val, msg) =
            crate::kuna_loopbreak_recovery::OptionLoopBreakRecovery.apply(p1)?;
        self.recover_loop_break = val;
        Ok(msg)
    },
    "namestyle" => {
        let (val, msg) = crate::kuna_naming::OptionNameStyle.apply(p1)?;
        self.name_style_angr = val;
        Ok(msg)
    },
    "realtypes" => on_off!(realtypes, "Real-C-type rendering for unknowns"),
    "ctypes" => on_off!(ctypes, "valid-C core type spelling"),
    "callmechanisms" => {
        let (mode, msg) = crate::kuna_callmechanisms::OptionCallMechanisms.apply(p1)?;
        self.call_mechanism_mode = mode;
        Ok(msg)
    },
    "retbranch" => on_off!(ret_branch, "An unoptimized branch whose two edges reach one exit keeps its if"),
    "tailjoin" => on_off!(tail_join, "Function tail copied into a returning if arm prints once after the if"),
    "tailelse" => on_off!(tail_else, "Function-tail if with a returning arm takes the statements before the final return as its else"),
    "flaghoist" => on_off!(flag_hoist, "Else-if chain setting one variable to one constant prints the assignment once"),
    "voidtailreturn" => {
        let (tail, brk, word) = match p1 {
            "off" => (false, false, "off"),
            "on" => (true, false, "on"),
            "break" | "" => (true, true, "break"),
            _ => return Err(KunaError::parse("voidtailreturn takes on, off or break")),
        };
        self.voidtailreturn = tail;
        self.voidtailbreak = brk;
        Ok(format!("void tail-return elision turned {word}"))
    },
    "switchmerge" => on_off!(switchmerge, "nested-switch merge and default-hole folding"),
    "looptest" => {
        let (mode, msg) = crate::p8_structure::kuna_looptest::parse_loop_test(p1)?;
        self.loop_test = mode;
        Ok(msg)
    },
    "forstep" => {
        let (mode, msg) = crate::p8_structure::kuna_forstep::parse_for_step(p1)?;
        self.for_step = mode;
        Ok(msg)
    },
    "gotonext" => on_off!(goto_next, "goto-to-next suppression"),
    "threadguard" => on_off!(thread_guard, "rotated loop guard skip edge through the post-loop test"),
    "volatileshape" => on_off!(volatile_shape, "volatile accesses read as loads and stores by the shaping passes"),
    "headsink" => on_off!(head_sink, "a loop latch statement shared with the loop entry at the loop top"),
    "framelesshome" => on_off!(frameless_home, "a value homed in a frameless function's frame as unoptimized evidence"),
    "testjoin" => {
        let (join, entry, msg) = crate::p8_structure::kuna_testjoin::parse_test_join(p1)?;
        self.test_join = join;
        self.test_join_entry = entry;
        Ok(msg)
    },
    "testsink" => {
        let (sink, step, word) = match p1 {
            "off" => (false, false, "off"),
            "on" => (true, false, "on"),
            "step" | "" => (true, true, "step"),
            _ => return Err(KunaError::parse("testsink takes off, on or step")),
        };
        self.test_sink = sink;
        self.test_step = step;
        Ok(format!("loop latch statements ahead of the exit test turned {word}"))
    },
    "importdata" => on_off!(import_data, "import-slot data-read rendering"),
    "castimplied" => on_off!(cast_implied, "C-implied cast elision"),
    "castsign" => on_off!(cast_sign, "signed declarations for signed-only locals"),
    "unsetreads" => on_off!(unset_reads, "header warning for locals read and never set"),
    "signedchar" => on_off!(signed_char, "signed char reads where plain char is unsigned"),
    "castternary" => on_off!(cast_ternary, "conditional-arm cast elision"),
    "nullelse" => on_off!(null_else, "null default printed as the else arm"),
    "callrettype" => on_off!(call_ret_type, "callee-stated call return types"),
    "castnarrow" => on_off!(cast_narrow, "implied narrowing-cast elision"),
    "libcnames" => on_off!(libc_names, "library-call local names"),
    "declorder" => {
        let (mode, msg) = crate::kuna_declorder::OptionDeclOrder.apply(p1)?;
        self.decl_order = mode;
        Ok(msg)
    },
    "castwiden" => {
        let (mode, msg) = crate::kuna_castwiden::OptionCastWiden.apply(p1)?;
        self.cast_widen = mode;
        Ok(msg)
    },
    "ptrdepthcap" => on_off!(ptrdepthcap, "inferred pointer-nesting cap"),
    "ptrptr" => on_off!(ptr_ptr, "pointer-to-pointer typing through loads and stores"),
    "framepointee" => on_off!(frame_pointee, "frame object element types kept off other storage"),
    "calltargettype" => on_off!(call_target_type, "indirect-call target types"),
    "floatglobals" => on_off!(float_globals, "float typing of globals moved only through float registers"),
    "boolbyte" => on_off!(bool_byte, "truth-valued byte typing"),
    "charbyte" => on_off!(char_byte, "char-pointer byte typing"),
    "castarith" => on_off!(cast_arith, "pointer arithmetic in pointer terms"),
    "castindex" => on_off!(cast_index, "variable indexes and pointer differences in pointer terms"),
    "ptrfromuse" => {
        let (val, msg) =
            crate::p5_types::kuna_ptrfromuse::OptionPtrFromUse.apply(p1)?;
        self.ptr_from_use = val;
        Ok(msg)
    },
    "charptr" => on_off!(char_ptr, "character-pointer evidence"),
    "cstringconst" => on_off!(cstring_const, "string-literal rendering of constants inside a string-literal section"),
    "elemptr" => {
        let (val, msg) = crate::p5_types::kuna_elemptr::OptionElemPtr.apply(p1)?;
        self.elem_ptr = val;
        Ok(msg)
    },
    "protoorder" => {
        let (mode, msg) = crate::kuna_protoorder::OptionProtoOrder.apply(p1)?;
        self.protoorder = mode;
        Ok(msg)
    },
    "calleevote" => {
        let (mode, msg) = crate::kuna_calleevote::OptionCalleeVote.apply(p1)?;
        self.calleevote = mode;
        Ok(msg)
    },
    "callerptr" => on_off!(caller_ptr, "Caller pointer-class parameter typing"),
    "calleereginputs" => {
        let value = p1.trim().to_ascii_lowercase();
        let (on, custom, usercall) = match value.as_str() {
            "usercall" => (true, true, true),
            "custom" => (true, true, false),
            "" | "on" | "auto" => (true, false, false),
            "off" => (false, false, false),
            _ => return Err(KunaError::parse("Must specify auto, off, on, custom or usercall")),
        };
        self.callee_reginputs = on;
        self.callee_reginputs_auto = value == "auto";
        self.callee_reginputs_custom = custom;
        self.callee_reginputs_usercall = usercall;
        Ok(format!(
            "Callee register-input call models set to {}",
            if value.is_empty() { "on" } else { value.as_str() }
        ))
    },
    "callbacktype" => {
        let (mode, msg) = crate::kuna_callbacktype::OptionCallbackType.apply(p1)?;
        self.callbacktype = mode;
        Ok(msg)
    },
    "cortexmpriv" => on_off!(cortexmpriv, "Cortex-M privileged-mode guard folding"),
    "bytestorewidth" => on_off!(byte_store_width, "Byte-array constant store width"),
    "boolbranch" => {
        let (keep, ret, tree, msg) = crate::kuna_boolbranch::parse_bool_branch(p1)?;
        self.bool_branch_keep = keep;
        self.bool_ret = ret;
        self.bool_ret_tree = tree;
        Ok(msg)
    },
    "selectarith" => {
        let (mode, msg) = crate::kuna_selectarith::SelectArith::parse(p1)?;
        self.select_arith = mode;
        Ok(msg)
    },
    "acleintrinsics" => on_off!(acle_intrinsics, "AArch64 ACLE intrinsics"),
    "typemerge" => {
        let (mode, msg) = crate::kuna_typemerge::TypeMerge::parse(p1)?;
        self.type_merge = mode;
        Ok(msg)
    },
    "dedupvardecls" => {
        let (val, msg) = crate::kuna_dedupvardecls::OptionDedupVarDecls.apply(p1)?;
        self.dedup_var_decls = val;
        Ok(msg)
    },
    "noreturn_known" => on_off!(analysis_noreturn_known, "No-return-known analysis pass"),
    "libgccsigs" => on_off!(analysis_libgccsigs, "libgcc __divdi3 and __stack_chk_fail_local contracts"),
    "gotypeglobals" => on_off!(analysis_go_type_globals, "Go type-descriptor globals"),
    "wintypes" => {
        let mode = crate::kuna_wintypes::parse(p1)?;
        let on = mode != crate::kuna_wintypes::Mode::Off;
        self.analysis_wintypes = on;
        self.wintypes_constants = mode == crate::kuna_wintypes::Mode::Constants;
        self.load_options_mut().wintypes = mode;
        crate::kuna_wintypes::set_wintypes_env(mode);
        Ok(format!("Windows API types set to {}", mode.as_str()))
    },
    "libctypes" => {
        use crate::kuna_libctypes::LibcTypesLayout;
        let layout = match p1.trim().to_ascii_lowercase().as_str() {
            "opaque" | "on" | "1" | "true" => LibcTypesLayout::Opaque,
            "glibc" => LibcTypesLayout::Glibc,
            "off" | "0" | "false" => LibcTypesLayout::Off,
            other => {
                return Err(KunaError::lowlevel(format!(
                    "libctypes: expected `off`, `opaque` or `glibc`, got `{other}`"
                )))
            }
        };
        self.analysis_libctypes = layout != LibcTypesLayout::Off;
        self.analysis_libctypes_glibc = layout == LibcTypesLayout::Glibc;
        self.load_options_mut().libctypes = layout;
        crate::kuna_libctypes::set_libctypes_env_layout(layout);
        Ok(format!(
            "Named libc aggregate types turned {}",
            match layout {
                LibcTypesLayout::Off => "off",
                LibcTypesLayout::Opaque => "on (opaque)",
                LibcTypesLayout::Glibc => "on (glibc layouts)",
            }
        ))
    },
    "strings" => on_off!(analysis_strings, "String-literal analysis pass"),
    "widestrings" => {
        on_off!(analysis_widestrings, "UTF-16LE width of the string-literal pass")
    },
    "widestrings32" => {
        on_off!(analysis_widestrings32, "UTF-32 width of the string-literal pass")
    },
    "kernlog" => {
        on_off!(analysis_kernlog, "Log-level prefix of a Linux kernel module's message literals")
    },
    "entry_disc" => on_off!(analysis_entry_disc, "Entry-discovery analysis pass"),
    "x86listingswitch" => {
        on_off!(analysis_x86listingswitch, "Bounded i386 switch successors in the discovery Listing")
    },
    "addrtakenentry" => {
        on_off!(analysis_addrtakenentry, "Address-taken code function entries")
    },
    "flowmode" => {
        let (on, after_call) = match p1.trim().to_ascii_lowercase().as_str() {
            "on" | "1" | "true" => (true, false),
            "aftercall" => (true, true),
            "off" | "0" | "false" => (false, false),
            other => {
                return Err(KunaError::lowlevel(format!(
                    "flowmode: expected `on`, `aftercall` or `off`, got `{other}`"
                )))
            }
        };
        self.analysis_flowmode = on;
        self.analysis_flowmode_aftercall = after_call;
        Ok(format!(
            "ARM flow-proven decode-mode paints turned {}",
            match (on, after_call) {
                (false, _) => "off",
                (true, false) => "on",
                (true, true) => "on, past calls proven to return",
            }
        ))
    },
    "elfmain" => {
        on_off!(analysis_elfmain, "ELF libc-start main naming + prototype")
    },
    "eh_frame_full" => {
        on_off!(analysis_eh_frame_full, ".eh_frame LSDA landing-pad discovery")
    },
    "unwindstarts" => {
        on_off!(analysis_unwindstarts, "Mach-O __unwind_info function-start discovery")
    },
    "funcstart_patterns" => {
        on_off!(analysis_funcstart_patterns, "Full byte-pattern function-start pass")
    },
    "armframes" => {
        let (inventory, full) = if p1 == "inventory" {
            (true, false)
        } else {
            let on = on_or_off(p1)?;
            (on, on)
        };
        self.analysis_armframes = inventory;
        self.analysis_armframes_full = full;
        Ok(format!("Validated ARM frame recovery set to {p1}"))
    },
    "cortexmvectors" => {
        on_off!(analysis_cortexmvectors, "Widened ARM Cortex-M vector-table signature")
    },
    "ptrentry" => {
        on_off!(analysis_ptrentry, "Pointer-referenced ARM function entries")
    },
    "poolentry" => {
        on_off!(
            analysis_poolentry,
            "ARM literal-pool inference (entry recall + AIF phantom suppression)"
        )
    },
    "armwalkmode" => on_off!(analysis_armwalkmode, "ARM decode mode carried along the Listing walk"),
    "ppc32picimports" => {
        let mode = crate::kuna_ppc32picimports::Mode::parse(p1)
            .ok_or_else(|| KunaError::parse("Expected ppc32picimports off|on|abi"))?;
        self.analysis_ppc32picimports = mode;
        self.load_options_mut().ppc32picimports = mode;
        mode.set_env();
        Ok(format!("PPC32 PIC import recovery {}", mode.as_str()))
    },
    "ppcapu" => {
        let mode = crate::kuna_ppcapu::Mode::parse(p1)
            .ok_or_else(|| KunaError::parse("Expected ppcapu isel|on|off"))?;
        self.analysis_ppcapu = mode;
        self.load_options_mut().ppcapu = mode;
        mode.set_env();
        Ok(format!("PowerPC APU-note language selection {}", mode.as_str()))
    },
    "ifuncfpret" => {
        let val = on_or_off(p1)?;
        self.analysis_ifuncfpret = val;
        self.load_options_mut().ifuncfpret = val;
        crate::kuna_ifuncfpret::set_ifuncfpret_env(val);
        Ok(format!(
            "IFUNC PLT-stub naming turned {}",
            if val { "on" } else { "off" }
        ))
    },
    "kernelcache" => {
        let (choice, msg) = crate::kuna_kernelcache::parse_kernelcache(p1)?;
        crate::kuna_kernelcache::set_kernelcache_env(&choice);
        self.load_options_mut().kernelcache = choice;
        Ok(msg)
    },
    "kernelcache-boot" => {
        let (choice, msg) = crate::kuna_kernelcacheboot::parse_kernelcache_boot(p1)?;
        crate::kuna_kernelcacheboot::set_kernelcache_boot_env(&choice);
        self.load_options_mut().kernelcache_boot = choice;
        Ok(msg)
    },
    "dyldimage" => {
        self.load_options_mut().dyldimage =
            crate::kuna_dyldcache::image_name(p1).map(str::to_string);
        Ok(crate::kuna_dyldcache::set_dyldimage(p1))
    },
    "dyldcrossrefs" => {
        let msg = crate::kuna_dyldcache::set_dyldcrossrefs(p1)?;
        self.load_options_mut().dyldcrossrefs = crate::options::on_or_off(p1)?;
        Ok(msg)
    },
    "symbolnamechars" => {
        let mode = crate::kuna_symbolnamechars::NameChars::parse(p1).ok_or_else(|| {
            KunaError::lowlevel(format!(
                "symbolnamechars must be off|safe|ident, got `{p1}`"
            ))
        })?;
        self.analysis_symbolnamechars = mode;
        self.load_options_mut().symbolnamechars = mode;
        crate::kuna_symbolnamechars::set_symbolnamechars_env(mode);
        Ok(format!("symbol-name character sanitizing set to {}", mode.as_str()))
    },
    "dwarf" => on_off!(analysis_dwarf, "DWARF recovery analysis pass"),
    "cvftrace" => {
        let (names, lines) = match p1.trim().to_ascii_lowercase().as_str() {
            "on" | "1" | "true" => (true, false),
            "lines" => (true, true),
            "off" | "0" | "false" => (false, false),
            other => {
                return Err(KunaError::lowlevel(format!(
                    "cvftrace: expected `on`, `lines` or `off`, got `{other}`"
                )))
            }
        };
        self.analysis_cvftrace = names;
        self.analysis_cvftrace_lines = lines;
        Ok(format!(
            "CVF .trace routine names turned {}",
            match (names, lines) {
                (false, _) => "off",
                (true, false) => "on",
                (true, true) => "on, with source-line comments",
            }
        ))
    },
    "dwarf_lines" => {
        on_off!(analysis_dwarf_lines, "DWARF .debug_line source-line comment pass")
    },
    "godwarfsig" => on_off!(analysis_godwarfsig, "Go DWARF scalar and pointer signatures"),
    "gostringargs" => on_off!(analysis_gostringargs, "Go DWARF string arguments"),
    "cppsig" => {
        let (mode, msg) = crate::kuna_cppsig::parse_cppsig_mode(p1)?;
        self.analysis_cppsig = mode;
        Ok(msg)
    },
    "addrtable" => on_off!(analysis_addrtable, "Address-table analysis pass"),
    "operand_refs" => on_off!(analysis_operand_refs, "Scalar/operand reference-markup pass"),
    "formatstring" => {
        let (mode, msg) = crate::kuna_formatstring::parse_formatstring_mode(p1)?;
        self.analysis_formatstring = mode;
        Ok(msg)
    },
    "listing" => on_off!(analysis_listing, "Listing/xref disassembly tier"),
    "fast_funcdisc" => {
        on_off!(analysis_fast_funcdisc, "Fast whole-project function discovery")
    },
    "lazyfuncs" => on_off!(
        analysis_lazyfuncs,
        "Materialize Function objects on demand instead of one per entry"
    ),
    "noreturn_disc" => {
        on_off!(analysis_noreturn_disc, "Discovered-no-return Listing consumer")
    },
    "noreturn_propagate" => {
        on_off!(analysis_noreturn_propagate, "No-return propagation Listing consumer")
    },
    "noreturn_reach" => {
        on_off!(analysis_noreturn_reach, "CFG-reachability no-return rule (Ghidra targetOnlyCallsNoReturn)")
    },
    "fid" => {
        let (enabled, strict) = match p1 {
            "off" => (false, false),
            "" | "on" => (true, false),
            "strict" => (true, true),
            _ => return Err(KunaError::parse("fid expects on, off, or strict")),
        };
        self.analysis_fid = enabled;
        self.analysis_fid_strict = strict;
        let state = if strict { "strict" } else if enabled { "on" } else { "off" };
        Ok(format!("FID fingerprint matcher set to {state}"))
    },
    "flirt" => on_off!(analysis_flirt, "FLIRT signature matcher Listing consumer"),
    "rtti" => on_off!(analysis_rtti, "MSVC RTTI / vftable class-name recovery pass"),
    "crtnames" => {
        let (enabled, by_behaviour) = match p1 {
            "off" => (false, false),
            "" | "on" => (true, true),
            "table" => (true, false),
            _ => return Err(KunaError::parse("crtnames expects on, table, or off")),
        };
        self.analysis_crtnames = enabled;
        self.analysis_crtbehave = by_behaviour;
        let state = if by_behaviour { "on" } else if enabled { "table" } else { "off" };
        Ok(format!("Statically linked C runtime naming set to {state}"))
    },
    "vftableshape" => on_off!(analysis_vftableshape, "MSVC vftable recovery by shape (no RTTI)"),
    "jnicalls" => on_off!(analysis_jnicalls, "Android native-to-Java call recovery"),
    "ndkbinder" => on_off!(analysis_ndkbinder, "Android NDK Binder service recovery"),
    "jniregister" => on_off!(analysis_jniregister, "Android JNI native registration recovery"),
    "itaniumrtti" => {
        let (pass, types) = match p1 {
            "off" => (false, false),
            "" | "on" => (true, true),
            "names" => (true, false),
            _ => return Err(KunaError::parse("itaniumrtti expects on, names, or off")),
        };
        self.analysis_itaniumrtti = pass;
        self.itaniumrtti_types = types;
        let state = if types { "on" } else if pass { "on, names only" } else { "off" };
        Ok(format!("Itanium (GCC/Clang) RTTI / vtable recovery pass turned {state}"))
    },
    "aif" => {
        let (mode, msg) = crate::kuna_aif::parse_aif_mode(p1)?;
        self.analysis_aif = mode;
        Ok(msg)
    },
    "aifpoolslide" => {
        on_off!(analysis_aifpoolslide, "AIF literal-pool candidate slide (GH-299)")
    },
    "tailcallentry" => {
        on_off!(analysis_tailcallentry, "Tail-call function-entry recovery Listing consumer")
    },
    "sizedend" => on_off!(analysis_sizedend, "The entry after a sized function symbol, a Listing consumer"),
    "calltable" => on_off!(analysis_calltable, "Call-table recovery and the call-table vs switch vote"),
    "regoffset" => {
        self.analysis_regoffset_all = match p1 {
            "pic" => false,
            "all" => true,
            other => return Err(KunaError::parse(format!("regoffset takes pic or all, not {other}"))),
        };
        Ok(format!("Register displacements read as offsets set to {p1}"))
    },
    "stubbinds" => on_off!(analysis_stubbinds, "Stripped Mach-O stubs named from their slot's chained bind"),
    "thunknames" => on_off!(analysis_thunknames, "Placeholder jump thunks named j_<target>"),
    "objc" => on_off!(analysis_objc, "Mach-O Objective-C metadata recovery pass"),
    "panicloc" => on_off!(analysis_panicloc, "Rust panic Location record pass"),
    "swiftmetadata" => on_off!(analysis_swiftmetadata, "Swift runtime-metadata recovery pass"),
    "cfstrings" => {
        let (pass, annotate) = match p1 {
            "annotate" => (true, true),
            other => (on_or_off(other)?, false),
        };
        self.analysis_cfstrings = pass;
        self.cfstrings_annotate = annotate;
        let state = if annotate { "on, annotated" } else if pass { "on" } else { "off" };
        Ok(format!("Mach-O __cfstring constant-string recovery pass turned {state}"))
    },
    "blobs" => on_off!(analysis_blobs, "Embedded image and archive data symbols"),
    "swifttypes" => on_off!(analysis_swifttypes, "Swift type layouts from static metadata"),
    "swifthelpers" => on_off!(analysis_swifthelpers, "Swift instantiation helpers and lazy witness table accessors"),
    "objcivars" => {
        let val = on_or_off(p1)?;
        self.analysis_objcivars = val;
        self.load_options_mut().objcivars = val;
        crate::kuna_objcivars::set_objcivars_env(val);
        Ok(format!("Objective-C instance layouts turned {}", if val { "on" } else { "off" }))
    },
    "swiftcall" => on_off!(analysis_swiftcall, "Swift calling convention on methods and witnesses"),
    "vcallthis" => on_off!(vcall_this, "Virtual-call receiver argument"),
    "swiftobjcthunk" => on_off!(analysis_swiftobjcthunk, "Swift vtable slot names from @objc thunks"),
    "valuewitness" => on_off!(analysis_valuewitness, "Swift value witness functions and tables"),
    "objcsdk" => {
        let path = crate::kuna_objcsdk::parse_option_value(p1).map_err(KunaError::parse)?;
        crate::kuna_objcsdk::set_objcsdk_env(path.as_deref().and_then(|p| p.to_str()));
        self.load_options_mut().objcsdk = path.clone();
        Ok(match path {
            Some(p) => format!("Objective-C signatures read from {}", p.display()),
            None => "Objective-C SDK headers off".to_string(),
        })
    },
    "pdb" => on_off!(analysis_pdb, "PE PDB metadata recovery pass"),
    "macho-arm64e" => {
        let val = on_or_off(p1)?;
        self.macho_arm64e = val;
        self.load_options_mut().macho_arm64e = val;
        crate::kuna_macho_arm64e::set_macho_arm64e_env(val);
        Ok(format!(
            "Mach-O arm64e Apple-Silicon spec selection turned {}",
            if val { "on" } else { "off" }
        ))
    },
}
