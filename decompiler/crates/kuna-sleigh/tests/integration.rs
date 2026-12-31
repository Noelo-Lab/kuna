// Shared integration-test executable. Process-sensitive tests stay separate.
#[path = "andes_instruction_table.rs"]
mod andes_instruction_table;

#[path = "arm_coprocessor_selectors.rs"]
mod arm_coprocessor_selectors;

#[path = "arm_neon_vldm_regression.rs"]
mod arm_neon_vldm_regression;

#[path = "arm_pop_return.rs"]
mod arm_pop_return;

#[path = "carmel_address.rs"]
mod carmel_address;

#[path = "carmel_conditions.rs"]
mod carmel_conditions;

#[path = "carmel_data_full.rs"]
mod carmel_data_full;

#[path = "carmel_machine.rs"]
mod carmel_machine;

#[path = "carmel_stack_words.rs"]
mod carmel_stack_words;

#[path = "combined_decode.rs"]
mod combined_decode;

#[path = "golden_lift.rs"]
mod golden_lift;

#[path = "indirect_control_flow.rs"]
mod indirect_control_flow;
#[path = "hexagon_shift.rs"]
mod hexagon_shift;

#[path = "hexagon_vhist.rs"]
mod hexagon_vhist;

#[path = "instruction_mask.rs"]
mod instruction_mask;

#[path = "loongarch_values.rs"]
mod loongarch_values;

#[path = "macro_symbol.rs"]
mod macro_symbol;

#[path = "ppc_indexed_load_store.rs"]
mod ppc_indexed_load_store;

#[path = "ppc_lwarx_reservation.rs"]
mod ppc_lwarx_reservation;

#[path = "ppc_vector_and_divide.rs"]
mod ppc_vector_and_divide;

#[path = "ppc_ldx_ldarx_encoding.rs"]
mod ppc_ldx_ldarx_encoding;

#[path = "ppc_nested_operands.rs"]
mod ppc_nested_operands;

#[path = "riscv_source_before_destination.rs"]
mod riscv_source_before_destination;

#[path = "sparc_delay_slot_condition.rs"]
mod sparc_delay_slot_condition;

#[path = "sparc_float_to_integer.rs"]
mod sparc_float_to_integer;

#[path = "sparc_register_pairs.rs"]
mod sparc_register_pairs;

#[path = "tricore_dvstep.rs"]
mod tricore_dvstep;
#[path = "tricore_circular.rs"]
mod tricore_circular;
#[path = "tricore_arithmetic.rs"]
mod tricore_arithmetic;

#[path = "tricore_shifts.rs"]
mod tricore_shifts;
#[path = "tricore_products.rs"]
mod tricore_products;

#[path = "verify_context_commits.rs"]
mod verify_context_commits;

#[path = "verify_ctxsnapshot.rs"]
mod verify_ctxsnapshot;

#[path = "verify_w2_sleigh_context.rs"]
mod verify_w2_sleigh_context;

#[path = "verify_w2_sleigh_core.rs"]
mod verify_w2_sleigh_core;

#[path = "verify_w2_sleigh_emulate.rs"]
mod verify_w2_sleigh_emulate;

#[path = "verify_w2_sleigh_loadimage.rs"]
mod verify_w2_sleigh_loadimage;

#[path = "verify_w2_sleigh_pattern.rs"]
mod verify_w2_sleigh_pattern;

#[path = "verify_w2_sleigh_pcodeparse.rs"]
mod verify_w2_sleigh_pcodeparse;

#[path = "verify_w2_sleigh_semantics.rs"]
mod verify_w2_sleigh_semantics;

#[path = "verify_w2_sleigh_symbol.rs"]
mod verify_w2_sleigh_symbol;

#[path = "verify_w2_sleigh_translate.rs"]
mod verify_w2_sleigh_translate;

#[path = "verify_w2core_walkback.rs"]
mod verify_w2core_walkback;

#[path = "ws4a_pattern_build_golden.rs"]
mod ws4a_pattern_build_golden;

#[path = "x86_maxlen_nop_regression.rs"]
mod x86_maxlen_nop_regression;

#[path = "x86_rdtsc_zero_extend.rs"]
mod x86_rdtsc_zero_extend;

#[path = "x87_integer_rounding.rs"]
mod x87_integer_rounding;

#[path = "x86_bound.rs"]
mod x86_bound;

#[path = "x86_uintr_gatherpf.rs"]
mod x86_uintr_gatherpf;
#[path = "x86_vmx_status.rs"]
mod x86_vmx_status;
#[path = "x86_vector_extract.rs"]
mod x86_vector_extract;
#[path = "x86_evex_tuple_disp8.rs"]
mod x86_evex_tuple_disp8;
#[path = "x86_element_w_ignored.rs"]
mod x86_element_w_ignored;
#[path = "x86_gpr_w_and_fp16_disp8.rs"]
mod x86_gpr_w_and_fp16_disp8;
#[path = "x86_evex_gpr_broadcast.rs"]
mod x86_evex_gpr_broadcast;
#[path = "x86_high_bits_outside_64.rs"]
mod x86_high_bits_outside_64;
#[path = "x86_evex_masked_store.rs"]
mod x86_evex_masked_store;
#[path = "x86_vsib_index.rs"]
mod x86_vsib_index;
#[path = "x86_evex_compress.rs"]
mod x86_evex_compress;

#[path = "octeon_core.rs"]
mod octeon_core;

#[path = "sla_reuse.rs"]
mod sla_reuse;

#[path = "operand_pieces.rs"]
mod operand_pieces;

#[path = "mips_fp_condition.rs"]
mod mips_fp_condition;
