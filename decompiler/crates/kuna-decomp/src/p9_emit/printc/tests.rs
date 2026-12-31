//! Tests for the `PrintC` c-language token data and the self-contained
//! constant/type formatters (`printc.rs`).
//!
//! These exercise the part of `PrintC` that is faithfully ported now and is
//! print-fidelity-critical: the operator-token precedence/associativity table
//! (which drives `parentheses`), the negate cross-links, the keyword constants,
//! the byte-for-byte integer / float / char token strings, the generic
//! name builders, and the opcode→token dispatch — plus the `resetDefaultsPrintC`
//! defaults including the kuna `arraynotation` default-on.  The RPN/`Emit`
//! driver bodies are the W9 stub (see the module docs) and are not testable
//! until `prettyprint` lands.

use super::*;
use crate::printlanguage::{parentheses, ReversePolish};

/// The Linux host the C round trips build and run on (kuna-cli's copy).
#[allow(dead_code)]
#[path = "../../../../kuna-cli/tests/common/linux_host.rs"]
mod linux_host;

#[test]
fn max_line_size_bounds_the_comment_indent_and_survives_markup() {
    let mut print = PrintC::new();
    assert!(print.set_line_comment_indent(500).is_ok());
    assert!(print.set_max_line_size(19).is_err());
    print.set_max_line_size(40).unwrap();
    assert!(print.set_line_comment_indent(40).is_err());
    print.set_line_comment_indent(30).unwrap();
    print.set_markup(true);
    assert_eq!(print.emit_mut().get_max_line_size(), -1);
    print.set_markup(false);
    assert_eq!(print.emit_mut().get_max_line_size(), 40);
    print.reset_wire_option_defaults();
    assert_eq!(print.emit_mut().get_max_line_size(), -1);
}

#[test]
fn go_output_never_breaks_lines() {
    let mut print = PrintC::new();
    print.set_max_line_size(40).unwrap();
    print.set_name("go-language");
    assert_eq!(print.emit_mut().get_max_line_size(), -1);
    print.set_name("c-language");
    assert_eq!(print.emit_mut().get_max_line_size(), 40);
    print.set_name("go-language");
    print.set_max_line_size(60).unwrap();
    assert_eq!(print.emit_mut().get_max_line_size(), -1);
}

#[test]
fn case_labels_without_ops_keep_their_numeric_value() {
    let mut print = PrintC::new();
    print.set_output_stream();

    print.emit_numeric_case_label(0xff, 1, false, None);
    print.emit_numeric_case_label(0xff, 1, true, None);

    let output = print.emit_mut().output_str();
    assert_eq!(output, "\ncase 0xff:\ncase -1:");
    assert!(!output.contains("case :"));
}

#[test]
fn ordinary_and_default_case_labels_are_unchanged() {
    let mut print = PrintC::new();
    print.set_output_stream();

    print.emit_numeric_case_label(0xff, 1, false, Some(OpId::default()));
    print.emit_default_case_label(0, &MarkupRef::none());

    assert_eq!(print.emit_mut().output_str(), "\ncase 0xff:\ndefault:");
}

/// A case or default label is a label like any other: one that reaches a
/// closing brace with nothing after it gets a statement (`kuna_labelstmt`).
#[test]
fn case_and_default_labels_before_a_closing_brace_get_a_statement() {
    let mut print = PrintC::new();
    print.set_output_stream();
    let id = print.emit_mut().open_brace_indent("{", EmitBraceStyle::SameLine);
    print.emit_numeric_case_label(1, 4, false, None);
    print.emit_default_case_label(0, &MarkupRef::none());
    print.emit_mut().close_brace_indent("}", id);

    assert_eq!(print.emit_mut().output_str(), " {\n  case 1:\n  default:\n  ;\n}");
}

/// `option indentincrement` lives on the emitter leaf, and a markup render
/// swaps the leaf twice: the setting must survive both swaps.
#[test]
fn switching_markup_keeps_the_indent_increment() {
    let mut print = PrintC::new();
    print.set_indent_increment(4);
    print.set_markup(true);
    assert_eq!(print.emit_mut().get_indent_increment(), 4);
    print.set_markup(false);
    assert_eq!(print.emit_mut().get_indent_increment(), 4);
}

#[test]
fn case_label_without_an_op_survives_markup_without_fabricated_provenance() {
    let mut print = PrintC::new();
    print.set_markup(true);

    print.emit_numeric_case_label(0xff, 1, false, None);

    let bytes = print.emit_mut().take_markup_bytes();
    for token in [b"case".as_slice(), b"0xff".as_slice(), b":".as_slice()] {
        assert!(bytes.windows(token.len()).any(|window| window == token));
    }
    assert!(print.emit_mut().take_markup_provenance().associations.is_empty());
}

mod stack_pointer_high_leaf {
    use super::*;
    use crate::context::ArchContext;
    use crate::dtype::{type_metatype, Datatype};
    use crate::funcdata::Funcdata;
    use kuna_base::address::Address;
    use kuna_base::error::{KunaError, KunaResult};
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use kuna_sleigh::globalcontext::ContextInternal;
    use kuna_sleigh::loadimage::LoadImage;
    use kuna_sleigh::sleigh::Sleigh;
    use std::rc::Rc;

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

    fn bare_arch() -> crate::architecture::Architecture {
        crate::architecture::Architecture::new(
            "t",
            Sleigh::new(Box::new(DummyImg), Box::new(ContextInternal::new())),
        )
    }

    fn build_fd() -> (Funcdata, Rc<AddrSpace>) {
        let mut manage = AddrSpaceManager::new();
        manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        ));
        manage.insert_space(Rc::clone(&ram)).unwrap();
        let register = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "register",
            false,
            8,
            1,
            3,
            addrspace_flags::hasphysical,
            1,
            1,
        ));
        manage.insert_space(Rc::clone(&register)).unwrap();
        let glb = Rc::new(ArchContext::new(manage));
        let fd =
            Funcdata::new("f", "f", glb, Address::new(ram, 0x1000), 0x1000, 0x20).unwrap();
        (fd, register)
    }

    fn unknown8() -> Rc<Datatype> {
        Rc::new(Datatype::new(8, type_metatype::TYPE_UNKNOWN))
    }

    pub(super) fn merge_highs(fd: &mut Funcdata, first: VarnodeId, rest: &[VarnodeId]) {
        fd.set_high_level();
        let first_high = fd.vbank().get(first).unwrap().get_high().unwrap();
        for &vn in rest {
            let other = fd.vbank().get(vn).unwrap().get_high().unwrap();
            let mut writes = Vec::new();
            fd.with_high_split(|bank, ctx| {
                bank.merge_internal(first_high, other, false, ctx, &mut |vn, high, group| {
                    writes.push((vn, high, group));
                })
            })
            .unwrap();
            for (vn, high, group) in writes {
                fd.vbank_mut().get_mut(vn).unwrap().set_high(high, group);
            }
        }
    }

    #[test]
    fn merged_storage_lookup_is_scoped_to_one_print_and_prefers_direct_access() {
        let (mut fd, register) = build_fd();
        let data = Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap());
        let space = Some(data.get_index());
        let regs: Vec<_> = (0..12)
            .map(|i| fd.new_varnode(8, &Address::new(Rc::clone(&register), i * 8), Some(unknown8())))
            .collect();
        let first = Address::new(Rc::clone(&data), 0x4000);
        let second = Address::new(data, 0x4008);
        let a = fd.new_varnode(8, &first, Some(unknown8()));
        let b = fd.new_varnode(8, &second, Some(unknown8()));
        merge_highs(&mut fd, regs[0], &regs[1..]);

        let mut refs = crate::kuna_namedglobals::References::for_function();
        for &reg in &regs {
            assert_eq!(refs.storage_of(&fd, space, reg), None);
        }
        refs.finish_function();
        merge_highs(&mut fd, regs[0], &[b, a]);
        assert_eq!(refs.storage_of(&fd, space, regs[0]), Some(first.clone()));
        let mut refs = crate::kuna_namedglobals::References::for_function();
        for reg in regs {
            assert_eq!(refs.storage_of(&fd, space, reg), Some(first.clone()));
        }
        assert_eq!(refs.storage_of(&fd, space, b), Some(second));
    }

    fn render_leaf(fd: &Funcdata, vn: VarnodeId, op: OpId) -> String {
        let mut print = PrintC::new();
        print.set_output_stream();
        print.push_vn_explicit_ir(fd, &bare_arch(), vn, op);
        print.emit_mut().output_str().to_string()
    }

    #[test]
    fn a_nameless_register_is_not_data_where_each_data_name_is_declared() {
        let (mut fd, register) = build_fd();
        let vn = fd.new_varnode(8, &Address::new(Rc::clone(&register), 0x8c), Some(unknown8()));
        let op = fd.new_op(0, Address::new(register, 0x1000));
        assert_eq!(render_leaf(&fd, vn, op), "dat_8c");
        let mut arch = bare_arch();
        arch.archid = "Carmel:LE:24:default".into();
        let mut print = PrintC::new();
        print.set_output_stream();
        print.push_vn_explicit_ir(&fd, &arch, vn, op);
        assert_eq!(print.emit_mut().output_str(), "Register000000000000008c");
    }

    #[test]
    fn direct_callee_name_is_reserved_before_local_suffix_allocation() {
        let (mut fd, register) = build_fd();
        let op = fd.new_op(1, Address::new(Rc::clone(&register), 0x1000));
        let entry = Address::new(register, 0x2000);
        let mut call = crate::fspec::FuncCallSpecs::new(op, entry.clone());
        call.set_funcdata(entry, "callee_1").unwrap();
        fd.push_call_specs(call);

        let occupied = declaration_occupied_names(&fd, vec!["param_1".to_string()]);
        assert!(occupied.iter().any(|name| name == "callee_1"));

        let mut allocator = crate::kuna_dedupvardecls::DeclNameUniquifier::new(
            ["callee", "callee"],
            occupied.iter().map(String::as_str),
        );
        assert_eq!(allocator.unique("callee"), "callee");
        assert_eq!(allocator.unique("callee"), "callee_2");
    }

    #[test]
    fn merged_unaffected_input_stack_pointer_canonicalizes_every_member() {
        let (mut fd, register) = build_fd();
        let sp = fd.new_varnode(8, &Address::new(Rc::clone(&register), 0), Some(unknown8()));
        let sp = fd.set_input_varnode(sp).unwrap();
        {
            let sp = fd.vbank_mut().get_mut(sp).unwrap();
            sp.set_spacebase();
            sp.set_unaffected();
        }
        let scratch_register = fd.new_varnode(
            8,
            &Address::new(Rc::clone(&register), 0x20),
            Some(unknown8()),
        );
        let scratch_unique = fd.new_unique(8, Some(unknown8()));
        merge_highs(&mut fd, sp, &[scratch_register, scratch_unique]);
        let high = fd.vbank().get(sp).unwrap().get_high();
        assert_eq!(fd.vbank().get(scratch_register).unwrap().get_high(), high);
        assert_eq!(fd.vbank().get(scratch_unique).unwrap().get_high(), high);
        let op = fd.new_op(0, Address::new(register, 0x1000));

        for vn in [sp, scratch_register, scratch_unique] {
            assert_eq!(render_leaf(&fd, vn, op), "Register0000000000000000");
        }
    }

    #[test]
    fn input_spacebase_without_unaffected_flag_does_not_canonicalize_high() {
        let (mut fd, register) = build_fd();
        let sp = fd.new_varnode(8, &Address::new(Rc::clone(&register), 0), Some(unknown8()));
        let sp = fd.set_input_varnode(sp).unwrap();
        fd.vbank_mut().get_mut(sp).unwrap().set_spacebase();
        let scratch_unique = fd.new_unique(8, Some(unknown8()));
        let unique_name = {
            let v = fd.vbank().get(scratch_unique).unwrap();
            kuna_storage_location_name(v.get_addr()).unwrap()
        };
        merge_highs(&mut fd, sp, &[scratch_unique]);
        assert_eq!(
            fd.vbank().get(sp).unwrap().get_high(),
            fd.vbank().get(scratch_unique).unwrap().get_high()
        );
        let op = fd.new_op(0, Address::new(register, 0x1000));

        assert_eq!(render_leaf(&fd, scratch_unique, op), unique_name);
        assert!(unique_name.starts_with("Unique"));
    }

    #[test]
    fn address_only_locals_use_the_object_type_and_storage_locals_keep_their_width() {
        for (reference, object_size, want) in [(true, 4, "int4"), (true, 8, "int8"), (false, 4, "int8")] {
            let (mut fd, register) = build_fd();
            let named_int = |size| {
                let mut t = Datatype::new(size, type_metatype::TYPE_INT);
                t.name = format!("int{size}");
                t.display_name = t.name.clone();
                Rc::new(t)
            };
            let vn = if reference {
                let vn = fd.new_constant(8, 0xffff_ffff_ffff_fff0);
                fd.vbank_mut().get_mut(vn).unwrap().update_type(named_int(8));
                vn
            } else {
                fd.new_varnode(8, &Address::new(register, 0x20), Some(named_int(8)))
            };
            fd.set_high_level();
            let high = fd.vbank().get(vn).unwrap().get_high().unwrap();
            let h = fd.high_bank_mut().get_mut(high).unwrap();
            h.set_kuna_name("local");
            h.set_symbol_type(named_int(object_size));
            h.set_symbol_offset(0);
            let p = PrintC::new();
            let (front, back, array, _, _) = p.rendered_local_decl(&fd, &bare_arch(), high);
            assert_eq!(front, want, "reference={reference}, object_size={object_size}");
            assert!(back.is_empty() && array.is_none());
        }
    }

    #[test]
    fn an_address_only_local_keeps_the_address_width_when_a_split_neighbour_lies_inside_it() {
        use kuna_base::space::{SpacebaseSpace, VarnodeStorage};
        let named_int = |size: int4| {
            let mut t = Datatype::new(size, type_metatype::TYPE_INT);
            t.name = format!("int{size}");
            t.display_name = t.name.clone();
            Rc::new(t)
        };
        for (neighbour, want) in [(None, "int4"), (Some((-0x10, 4)), "int8"), (Some((-0x10, 8)), "int4")] {
            let mut manage = AddrSpaceManager::new();
            manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
            manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
            let register = Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR,
                "register",
                false,
                8,
                1,
                2,
                addrspace_flags::hasphysical,
                1,
                1,
            ));
            manage.insert_space(Rc::clone(&register)).unwrap();
            manage.insert_space(Rc::new(SpacebaseSpace::new("stack", 3, 8, &register, 1, true, false))).unwrap();
            let stack = Rc::clone(manage.get_stack_space().unwrap());
            let sp = VarnodeStorage { space: Some(Rc::clone(&register)), offset: 0x20, size: 8 };
            manage.add_spacebase_pointer(&stack, &sp, 8, true).unwrap();
            let glb = Rc::new(ArchContext::new(manage));
            let mut fd = Funcdata::new("f", "f", glb, Address::new(register, 0x1000), 0x1000, 0x20).unwrap();
            let at = |off: i64| Address::new(Rc::clone(&stack), stack.wrap_offset(off as u64));
            let inv = Address::new_invalid();
            let lm = fd.get_scope_local_mut().unwrap();
            let local = lm.add_symbol("local", named_int(4), &at(-0x14), &inv).unwrap();
            if let Some((off, size)) = neighbour {
                lm.add_symbol("next", named_int(size), &at(off), &inv).unwrap();
                fd.new_varnode(size, &at(off), Some(named_int(size)));
            }
            let vn = fd.new_constant(8, stack.wrap_offset(-0x14i64 as u64));
            fd.vbank_mut().get_mut(vn).unwrap().update_type(named_int(8));
            fd.set_high_level();
            let high = fd.vbank().get(vn).unwrap().get_high().unwrap();
            let h = fd.high_bank_mut().get_mut(high).unwrap();
            h.set_kuna_name("local");
            h.set_symbol_type(named_int(4));
            h.set_symbol_offset(0);
            h.set_kuna_ref_symbol(local);
            let p = PrintC::new();
            let (front, _, _, _, _) = p.rendered_local_decl(&fd, &bare_arch(), high);
            assert_eq!(front, want, "neighbour={neighbour:?}");
        }
    }

    #[test]
    fn constant_symbol_reference_is_not_a_scalar_whole_storage_sibling() {
        let (mut fd, register) = build_fd();
        let partial = fd.new_varnode(
            4,
            &Address::new(Rc::clone(&register), 0x20),
            Some(Rc::new(Datatype::new(4, type_metatype::TYPE_UNKNOWN))),
        );
        let reference = fd.new_constant(8, 0xffff_ffff_ffff_fff0);
        let whole = fd.new_varnode(
            8,
            &Address::new(register, 0x28),
            Some(unknown8()),
        );
        fd.set_high_level();

        let partial_high = fd.vbank().get(partial).unwrap().get_high().unwrap();
        let reference_high = fd.vbank().get(reference).unwrap().get_high().unwrap();
        let whole_high = fd.vbank().get(whole).unwrap().get_high().unwrap();
        for high in [partial_high, reference_high] {
            let h = fd.high_bank_mut().get_mut(high).unwrap();
            h.set_kuna_name("local");
            h.set_symbol_type(unknown8());
            h.set_symbol_offset(0);
        }

        assert!(!high_name_has_scalar_whole_sibling(
            &fd,
            SameNamed::new(&fd).get("local"),
            partial_high,
            "local"
        ));

        let h = fd.high_bank_mut().get_mut(whole_high).unwrap();
        h.set_kuna_name("local");
        h.set_symbol_type(unknown8());
        h.set_symbol_offset(0);
        assert!(high_name_has_scalar_whole_sibling(
            &fd,
            SameNamed::new(&fd).get("local"),
            partial_high,
            "local"
        ));
    }

    #[test]
    fn rust_array_initialization_requires_complete_independent_contiguous_writes() {
        use crate::dtype::DatatypeKind;
        use std::process::Command;
        for (count, mutation) in [2, 5, 8].into_iter().flat_map(|count| (0..10).map(move |m| (count, m))) {
            let (mut fd, register) = build_fd();
            fd.get_func_proto_mut().attach_internal_store(Rc::new(
                Datatype::new(0, type_metatype::TYPE_VOID),
            ));
            let root = fd.bblocks_root_pub();
            let block = fd.bblocks_mut().new_block_basic(root);
            let word = Rc::new(Datatype::new_with_align(8, 8, type_metatype::TYPE_UINT));
            let mut array = Datatype::new_with_align(count * 8, 8, type_metatype::TYPE_ARRAY);
            array.kind = DatatypeKind::Array { arrayof: Rc::clone(&word), arraysize: count };
            let array = Rc::new(array);
            let mut outputs = Vec::new();
            let mut operations = Vec::new();
            for i in 0..count as u64 {
                let out = fd.new_varnode(
                    8,
                    &Address::new(Rc::clone(&register), 0x20 + i * 8),
                    Some(Rc::clone(&word)),
                );
                let value = fd.new_constant(8, i + 3);
                let op = fd.new_op(1, Address::new(Rc::clone(&register), 0x1000 + i));
                fd.op_set_opcode_code(op, OpCode::CPUI_COPY);
                fd.op_set_input(op, value, 0).unwrap();
                fd.op_set_output(op, out).unwrap();
                fd.op_insert_end(op, block);
                outputs.push(out);
                operations.push(op);
            }
            let input_type = if mutation == 9 {
                Rc::new(Datatype::new_with_align(8, 8, type_metatype::TYPE_INT))
            } else {
                Rc::clone(&word)
            };
            let input = fd.new_varnode(
                8, &Address::new(Rc::clone(&register), if mutation == 8 { 0x20 } else { 0x200 }), Some(input_type),
            );
            let input = fd.set_input_varnode(input).unwrap();
            fd.set_high_level();
            let high = fd.vbank().get(input).unwrap().get_high().unwrap();
            fd.high_bank_mut().get_mut(high).unwrap().set_kuna_name("value");
            for (i, &out) in outputs.iter().enumerate() {
                let high = fd.vbank().get(out).unwrap().get_high().unwrap();
                let h = fd.high_bank_mut().get_mut(high).unwrap();
                h.set_kuna_name(if mutation == 3 && i == 1 { "other" } else { "array" });
                h.set_symbol_type(Rc::clone(&array));
                h.set_symbol_offset(if mutation == 1 { 0 } else { i as i32 * 8 });
            }
            match mutation {
                2 => {
                    fd.op_set_input(operations[1], outputs[0], 0).unwrap();
                }
                4 => {
                    fd.op_uninsert(operations[1]);
                }
                5 => {
                    fd.vbank_mut().get_mut(outputs[0]).unwrap().set_flags_pub(
                        crate::varnode::varnode_flags::volatil,
                    );
                }
                6 => {
                    let call = fd.new_op(1, Address::new(register, 0x1002));
                    fd.op_set_opcode_code(call, OpCode::CPUI_CALL);
                    let destination = fd.new_constant(8, 0x2000);
                    fd.op_set_input(call, destination, 0).unwrap();
                    fd.op_insert_before(call, operations[1]);
                }
                7..=9 => {
                    fd.op_set_input(operations[1], input, 0).unwrap();
                }
                _ => {}
            }
            let mut printer = PrintC::new();
            printer.out_lang = crate::kuna_lang::OutLang::Rust;
            printer.rt_ctx.lang = printer.out_lang;
            printer.rt_ctx.enabled = true;
            printer.rt_ctx.ctypes = true;
            printer.set_output_stream();
            printer.emit_basic_block_ops(&fd, &bare_arch(), block, true);
            let text = printer.emit_mut().output_str();
            if matches!(mutation, 0 | 7 | 9) {
                let mut expected: Vec<u64> = (3..count as u64 + 3).collect();
                let value = if mutation == 9 {
                    expected[1] = (-4i64) as u64;
                    "-4i64"
                } else {
                    "4u64"
                };
                let nonce = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
                let path = std::env::temp_dir().join(format!(
                    "kuna-rust-array-init-{}-{nonce}.rs", std::process::id(),
                ));
                let executable = path.with_extension("exe");
                std::fs::write(&path, format!(
                    "fn main() {{ let value={value}; let mut array:[u64;{count}]; {text} println!(\"{{:?}}\",array); }}"
                )).unwrap();
                let build = Command::new("rustc")
                    .args(["--edition=2021", "--crate-name", "recovered_array_init"])
                    .arg(&path).arg("-o").arg(&executable).output().unwrap();
                assert!(build.status.success(), "{text}\n{}", String::from_utf8_lossy(&build.stderr));
                let run = Command::new(&executable).output().unwrap();
                assert!(run.status.success());
                assert_eq!(String::from_utf8(run.stdout).unwrap(), format!("{expected:?}\n"));
                std::fs::remove_file(path).unwrap();
                std::fs::remove_file(executable).unwrap();
                assert!(text.contains("array = ["), "{text}");
                assert!(!text.contains("array["), "{text}");
                let mut marked = PrintC::new();
                marked.out_lang = crate::kuna_lang::OutLang::Rust;
                marked.rt_ctx = printer.rt_ctx.clone();
                marked.set_markup(true);
                marked.emit_fd = Some(&fd as *const Funcdata);
                marked.emit_basic_block_ops(&fd, &bare_arch(), block, true);
                marked.emit_mut().take_markup_bytes();
                let provenance = marked.emit_mut().take_markup_provenance();
                marked.emit_fd = None;
                let output_ref = fd.vbank().get(outputs[0]).unwrap().get_create_index() as u64;
                let operation_ref = fd.obank().get(operations[0]).unwrap().get_time() as u64;
                assert!(provenance.associations.iter().any(|association| {
                    association.varref == Some(output_ref) && association.opref == Some(operation_ref)
                }));
            } else {
                assert!(!text.contains("array = ["), "mutation {mutation}: {text}");
                assert!(text.contains("array[0] = 3;"), "mutation {mutation}: {text}");
            }
        }
    }
}

fn rpn(tok: &'static OpToken, visited: int4) -> ReversePolish {
    ReversePolish { tok, visited, paren: false, op: None, id: 0, id2: 0 }
}

// ===========================================================================
// VERIFIER (w10-input-prototype) adversarial tests for `declarator_parts`
// (the C-declarator builder transcribing buildTypeStack / pushTypeStart /
// pushTypeEnd). These probe the fragile pure logic: base/anonymous naming,
// pointer-front vs array-tail placement, and the ptr-inside-array
// parenthesisation the RPN ptr_expr/array_expr tokens encode.
// ===========================================================================
mod w10_input_prototype_declarator {
    use crate::dtype::{type_metatype, Datatype, DatatypeKind};
    use crate::printc::declarator_parts;
    use std::rc::Rc;

    fn named(size: i32, m: type_metatype, nm: &str) -> Rc<Datatype> {
        // C++ TypeBase sets displayName = name; mirror that (declarator_parts
        // reads get_display_name() for the base but get_name() for the
        // base-detection loop — both must be the identifier).
        let mut t = Datatype::new_with_align(size, -1, m);
        t.name = nm.to_string();
        t.display_name = nm.to_string();
        Rc::new(t)
    }

    fn ptr_to(ptrto: Rc<Datatype>) -> Rc<Datatype> {
        let mut p = Datatype::new_with_align(8, -1, type_metatype::TYPE_PTR);
        p.kind = DatatypeKind::Pointer { ptrto, spaceid: None, truncate: None, wordsize: 1 };
        Rc::new(p)
    }

    fn array_of(arrayof: Rc<Datatype>, n: i32) -> Rc<Datatype> {
        let elt = arrayof.get_size().max(1);
        let mut a = Datatype::new_with_align(elt * n, -1, type_metatype::TYPE_ARRAY);
        a.kind = DatatypeKind::Array { arrayof, arraysize: n };
        Rc::new(a)
    }

    /// A bare named base type renders `("<name>", "")` with no trailing space
    /// (the caller adds the space before the identifier).  This is the
    /// `noident && typestack.size()==1` -> type_expr_nospace path.
    #[test]
    fn base_type_no_modifier() {
        let t = named(8, type_metatype::TYPE_INT, "int8");
        assert_eq!(
            declarator_parts(&t, crate::printc::RealTypeCtx::OFF),
            ("int8".to_string(), String::new())
        );
    }

    /// A pointer puts a `*` on the front glued to the base name with a single
    /// space: `("twostruct *", "")` -> `twostruct *ptr`.  The `want_space`
    /// caller suppresses a second space after `*`.
    #[test]
    fn pointer_front_star() {
        let base = named(8, type_metatype::TYPE_STRUCT, "twostruct");
        let p = ptr_to(base);
        assert_eq!(
            declarator_parts(&p, crate::printc::RealTypeCtx::OFF),
            ("twostruct *".to_string(), String::new())
        );
    }

    /// An array goes on the tail: `int4[4]` -> `("int4", "[4]")` -> `int4 a[4]`.
    /// No parenthesisation since there is no pending pointer.
    #[test]
    fn array_tail_no_paren() {
        let base = named(4, type_metatype::TYPE_INT, "int4");
        let a = array_of(base, 4);
        assert_eq!(
            declarator_parts(&a, crate::printc::RealTypeCtx::OFF),
            ("int4".to_string(), "[4]".to_string())
        );
    }

    /// Pointer-to-array and array-of-pointer are mirror types in C: the former
    /// groups the pointer before applying the array suffix, while the latter
    /// lets `[]` bind directly to the identifier.  This reached ordinary cast
    /// output as invalid `*(char *[16])` for a pointer to a SIMD-sized array.
    #[test]
    fn pointer_to_array_parentheses_follow_c_precedence() {
        let base = named(4, type_metatype::TYPE_INT, "int4");
        // pointer-to-array int4 (*)[1]
        let pta = ptr_to(array_of(base.clone(), 1));
        assert_eq!(
            declarator_parts(&pta, crate::printc::RealTypeCtx::OFF),
            ("int4 (*".to_string(), ")[1]".to_string())
        );
        // array-of-pointer int4 *[1]
        let aop = array_of(ptr_to(base), 1);
        assert_eq!(
            declarator_parts(&aop, crate::printc::RealTypeCtx::OFF),
            ("int4 *".to_string(), "[1]".to_string())
        );
    }

    /// Alternating modifiers require grouping the entire declarator already
    /// accumulated, not just moving one close-parenthesis ahead of the first
    /// array suffix.  These are the two three-modifier mirror cases that a
    /// one-level pointer/array fix can accidentally corrupt.
    #[test]
    fn nested_pointer_array_parentheses_group_the_complete_declarator() {
        let base = named(4, type_metatype::TYPE_INT, "int4");

        // pointer to array[2] of pointer to int4: int4 *(*x)[2]
        let pointer_to_array_of_pointer = ptr_to(array_of(ptr_to(base.clone()), 2));
        assert_eq!(
            declarator_parts(
                &pointer_to_array_of_pointer,
                crate::printc::RealTypeCtx::OFF
            ),
            ("int4 *(*".to_string(), ")[2]".to_string())
        );

        // array[2] of pointer to array[3] of int4: int4 (*x[2])[3]
        let array_of_pointer_to_array = array_of(ptr_to(array_of(base, 3)), 2);
        assert_eq!(
            declarator_parts(&array_of_pointer_to_array, crate::printc::RealTypeCtx::OFF),
            ("int4 (*".to_string(), "[2])[3]".to_string())
        );
    }

    /// A declaration's type position (locals, array elements, return types) keeps
    /// the suffix a pointer to an array needs after the name. With only the front
    /// half, a local printed `int4 (*v1;` and a return type `int4 (* f(void)`.
    #[test]
    fn declaration_type_position_keeps_the_pointer_to_array_suffix() {
        use crate::printc::{array_decl_parts, type_name_for_decl, RealTypeCtx};

        let base = named(4, type_metatype::TYPE_INT, "int4");
        let rt = RealTypeCtx::OFF;
        let parts = |front: &str, back: &str| (front.to_string(), back.to_string());

        assert_eq!(
            type_name_for_decl(&ptr_to(array_of(base.clone(), 16)), rt.clone()),
            parts("int4 (*", ")[16]")
        );
        assert_eq!(
            type_name_for_decl(&ptr_to(array_of(ptr_to(base.clone()), 3)), rt.clone()),
            parts("int4 *(*", ")[3]")
        );
        // array[2] of pointer to array[16]: `int4 (*v [2])[16]`
        assert_eq!(
            array_decl_parts(&array_of(ptr_to(array_of(base.clone(), 16)), 2), rt.clone()),
            Some((parts("int4 (*", ")[16]"), 2))
        );

        // Near-misses carry no suffix: a named base, a plain pointer, and an array
        // of pointers.
        assert_eq!(type_name_for_decl(&base, rt.clone()), parts("int4", ""));
        assert_eq!(type_name_for_decl(&ptr_to(ptr_to(base.clone())), rt.clone()), parts("int4 **", ""));
        assert_eq!(
            array_decl_parts(&array_of(ptr_to(base), 5), rt.clone()),
            Some((parts("int4 *", ""), 5))
        );
    }

    /// Exact exported-type regressions found by the 253-binary differential.
    /// These are abstract declarators (`front + back`, with no identifier), so
    /// they exercise the same spelling consumed by JSON variable metadata.
    #[test]
    fn corpus_exported_type_strings_preserve_modifier_order() {
        fn abstract_spelling(dt: &Rc<Datatype>) -> String {
            let (front, back) = declarator_parts(dt, crate::printc::RealTypeCtx::OFF);
            format!("{front}{back}")
        }

        let char_ty = named(1, type_metatype::TYPE_INT, "char");
        let uchar_ty = named(1, type_metatype::TYPE_UINT, "unsigned char");

        // arraycoverwidth_x86_64::vm v3: outer [2], inner [16].
        assert_eq!(
            abstract_spelling(&array_of(array_of(char_ty.clone(), 16), 2)),
            "char[2][16]"
        );
        // katavm_level1_x86_64::sub_12d0 v32 and ptx.o's v16 are
        // arrays of pointers, not pointers to arrays.
        assert_eq!(
            abstract_spelling(&array_of(ptr_to(uchar_ty), 2)),
            "unsigned char *[2]"
        );
        assert_eq!(
            abstract_spelling(&array_of(ptr_to(char_ty.clone()), 5)),
            "char *[5]"
        );
        // structreturn_x86_64::passthru param_1 is the mirror type.
        assert_eq!(
            abstract_spelling(&ptr_to(array_of(char_ty, 16))),
            "char (*)[16]"
        );
    }

    /// An anonymous base type with no name falls back to genericTypeName:
    /// TYPE_VOID -> "void", else "undefined<size>".  A pointer to an anonymous
    /// 4-byte type renders `undefined4 *`.
    #[test]
    fn anonymous_base_generic_name() {
        let anon = Rc::new(Datatype::new_with_align(4, -1, type_metatype::TYPE_UNKNOWN));
        let p = ptr_to(anon);
        assert_eq!(
            declarator_parts(&p, crate::printc::RealTypeCtx::OFF),
            ("undefined4 *".to_string(), String::new())
        );
        let v = Rc::new(Datatype::new_with_align(0, 1, type_metatype::TYPE_VOID));
        assert_eq!(
            declarator_parts(&v, crate::printc::RealTypeCtx::OFF),
            ("void".to_string(), String::new())
        );
    }

    /// Pointer-to-pointer keeps both stars on the front, no parens:
    /// `char **` -> `("char **", "")`.
    #[test]
    fn pointer_to_pointer() {
        let base = named(1, type_metatype::TYPE_INT, "char");
        let pp = ptr_to(ptr_to(base));
        assert_eq!(
            declarator_parts(&pp, crate::printc::RealTypeCtx::OFF),
            ("char **".to_string(), String::new())
        );
    }

    /// (kuna DIV-6) With the `realtypes` context ON, a residual TYPE_UNKNOWN base
    /// is relabelled to a real C type by size, under a pointer as well as as a
    /// scalar, so the declared pointee keeps the width the index/cast expressions
    /// were built from.  Sizes with no natural single C type keep `undefined<N>`
    /// (and degrade to `void` only under a pointer).
    #[test]
    fn realtypes_relabels_unknown_bases() {
        let on = crate::printc::RealTypeCtx { enabled: true, ..crate::printc::RealTypeCtx::OFF };
        let unk = |sz: i32| Rc::new(Datatype::new_with_align(sz, -1, type_metatype::TYPE_UNKNOWN));
        // Scalars: 1->char, 2->unsigned short, 4->unsigned int, 8->unsigned long.
        assert_eq!(declarator_parts(&unk(1), on.clone()).0, "char");
        assert_eq!(declarator_parts(&unk(2), on.clone()).0, "unsigned short");
        assert_eq!(declarator_parts(&unk(4), on.clone()).0, "unsigned int");
        assert_eq!(declarator_parts(&unk(8), on.clone()).0, "unsigned long");
        // This spelling stays stable when int and long are both 8 bytes.
        let mut wide = on.clone();
        wide.model.int_size = 8;
        assert_eq!(declarator_parts(&ptr_to(unk(4)), wide.clone()).0, "unsigned int *");
        assert_eq!(declarator_parts(&unk(8), wide).0, "unsigned long");
        let mut small = on.clone();
        small.model = crate::kuna_ctypes::CDataModel::ILP32;
        assert_eq!(declarator_parts(&unk(8), small.clone()).0, "unsigned long long");
        small.model.int_size = 2;
        assert_eq!(declarator_parts(&unk(4), small.clone()).0, "unsigned long");
        assert_eq!(declarator_parts(&ptr_to(unk(4)), small.clone()).0, "unsigned long *");
        small.model.char_size = 2;
        assert_eq!(declarator_parts(&unk(2), small.clone()).0, "unsigned short");
        assert_eq!(declarator_parts(&unk(1), small.clone()).0, "undefined1");
        assert_eq!(declarator_parts(&ptr_to(unk(1)), small).0, "void *");
        // Odd size keeps the placeholder.
        assert_eq!(declarator_parts(&unk(3), on.clone()).0, "undefined3");
        // Pointer-to-unknown relabels the pointee through the same size table, so
        // the declared stride matches the one `opLoad`/`opPtradd` index with.
        assert_eq!(
            declarator_parts(&ptr_to(unk(8)), on.clone()),
            ("unsigned long *".to_string(), String::new())
        );
        assert_eq!(
            declarator_parts(&ptr_to(unk(4)), on.clone()),
            ("unsigned int *".to_string(), String::new())
        );
        assert_eq!(
            declarator_parts(&ptr_to(ptr_to(unk(1))), on.clone()),
            ("char **".to_string(), String::new())
        );
        // Only a residual size with no natural C type degrades to `void` under a
        // pointer (as a scalar it still keeps the placeholder).
        assert_eq!(declarator_parts(&ptr_to(unk(3)), on.clone()), ("void *".to_string(), String::new()));
        // Array of unknown -> `char [8]` (element relabelled, count preserved).
        assert_eq!(declarator_parts(&array_of(unk(1), 8), on.clone()), ("char".to_string(), "[8]".to_string()));
        // Gate OFF leaves the placeholder untouched.
        assert_eq!(declarator_parts(&unk(4), crate::printc::RealTypeCtx::OFF).0, "undefined4");
    }

    /// (kuna DIV-6) A genuine `TYPE_VOID` pointee is not a residual unknown, so the
    /// relabel never sees it: `free(void *)` / `memcpy(void *, ...)` keep their
    /// opaque `void *` with the gate ON exactly as with it OFF.
    #[test]
    fn realtypes_keeps_genuine_void_pointers() {
        let on = crate::printc::RealTypeCtx { enabled: true, ..crate::printc::RealTypeCtx::OFF };
        let void = || Rc::new(Datatype::new_with_align(0, 1, type_metatype::TYPE_VOID));
        for rt in [on, crate::printc::RealTypeCtx::OFF] {
            assert_eq!(declarator_parts(&void(), rt.clone()), ("void".to_string(), String::new()));
            assert_eq!(declarator_parts(&ptr_to(void()), rt.clone()), ("void *".to_string(), String::new()));
            assert_eq!(
                declarator_parts(&ptr_to(ptr_to(void())), rt.clone()),
                ("void **".to_string(), String::new())
            );
        }
    }
}

// ===========================================================================
// (kuna decompile-project) `doc_type_definitions` pure renderers —
// `compose_type_body` / `compose_enum_body` / `render_type_definitions` /
// `sanitize_type_name` over hand-built Datatypes + `RealTypeCtx::OFF` (the
// same pattern as `w10_input_prototype_declarator` above).
// ===========================================================================
mod decompile_project_type_render {
    use crate::dtype::{flags, type_metatype, Datatype, DatatypeKind, TypeField};
    use crate::printc::{
        compose_enum_body, compose_type_body, render_type_definitions, sanitize_type_name,
        RealTypeCtx,
    };
    use std::rc::Rc;

    fn named(size: i32, m: type_metatype, nm: &str) -> Rc<Datatype> {
        let mut t = Datatype::new_with_align(size, -1, m);
        t.name = nm.to_string();
        t.display_name = nm.to_string();
        t.id = Datatype::hash_name(nm);
        Rc::new(t)
    }

    fn ptr_to(ptrto: Rc<Datatype>) -> Rc<Datatype> {
        let mut p = Datatype::new_with_align(8, -1, type_metatype::TYPE_PTR);
        p.kind = DatatypeKind::Pointer { ptrto, spaceid: None, truncate: None, wordsize: 1 };
        Rc::new(p)
    }

    fn array_of(arrayof: Rc<Datatype>, n: i32) -> Rc<Datatype> {
        let elt = arrayof.get_size().max(1);
        let mut a = Datatype::new_with_align(elt * n, -1, type_metatype::TYPE_ARRAY);
        a.kind = DatatypeKind::Array { arrayof, arraysize: n };
        Rc::new(a)
    }

    /// A complete named struct with the given (offset, name, type) fields and
    /// total size.
    fn struct_of(nm: &str, size: i32, fields: &[(i32, &str, Rc<Datatype>)]) -> Rc<Datatype> {
        let mut s = Datatype::new_with_align(size, -1, type_metatype::TYPE_STRUCT);
        s.name = nm.to_string();
        s.display_name = nm.to_string();
        s.id = Datatype::hash_name(nm);
        s.kind = DatatypeKind::Struct {
            field: fields
                .iter()
                .enumerate()
                .map(|(i, (off, fnm, ft))| TypeField::new(i as i32, *off, *fnm, Rc::clone(ft)))
                .collect(),
            bitfield: vec![],
        };
        Rc::new(s)
    }

    fn make_enum(nm: &str, size: i32, m: type_metatype, entries: &[(u64, &str)]) -> Rc<Datatype> {
        let mut dt = Datatype::new_with_align(size, size, m);
        dt.name = nm.to_string();
        dt.display_name = nm.to_string();
        dt.id = Datatype::hash_name(nm);
        dt.flags |= flags::enumtype;
        let mut namemap = std::collections::BTreeMap::new();
        for (v, n) in entries {
            namemap.insert(*v, (*n).to_string());
        }
        dt.kind = DatatypeKind::Enum { namemap };
        Rc::new(dt)
    }

    #[test]
    fn occupied_bits_not_container_offsets_order_mixed_members() {
        let byte = named(1, type_metatype::TYPE_UINT, "uint1");
        for big in [false, true] {
            let mut s = struct_of("mixed", 4, &[(1, "middle", byte.clone()), (3, "tail", byte.clone())]);
            let DatatypeKind::Struct { bitfield, .. } = &mut Rc::get_mut(&mut s).unwrap().kind else {
                unreachable!()
            };
            for (i, name) in ["first", "next"].into_iter().enumerate() {
                let mut bf = crate::dtype::TypeBitField::new(i as i32, 3, big, name, byte.clone());
                bf.byte_size = 4;
                let start = i as i32 * 16;
                bf.least_sig_bit = if big { 32 - start - 3 } else { start };
                bitfield.push(bf);
            }
            let body = compose_type_body(&s, "mixed", RealTypeCtx::OFF);
            let members: Vec<_> = body.lines().filter_map(|line| line.trim().strip_prefix("uint1 ")).collect();
            assert_eq!(members, ["first : 3;", "middle;", "next : 3;", "tail;"], "{body}");
        }
    }

    /// Struct body with a scalar, a pointer, an array, an interior padding gap
    /// AND trailing padding: every member/padding shape at once.
    #[test]
    fn struct_body_scalar_pointer_array_gap_trailing_pad() {
        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        let ch = named(1, type_metatype::TYPE_INT, "char");
        // struct mystruct { int4 a@0; <gap 4>; char *p@8; int4 arr[4]@16;
        //                   <trailing pad 8> } size 40.
        let s = struct_of(
            "mystruct",
            40,
            &[
                (0, "a", Rc::clone(&i4)),
                (8, "p", ptr_to(ch)),
                (16, "arr", array_of(i4, 4)),
            ],
        );
        let body = compose_type_body(&s, "mystruct", RealTypeCtx::OFF);
        assert_eq!(
            body,
            "struct mystruct {\n\
             \x20   int4 a;\n\
             \x20   undefined1 _pad4[4];\n\
             \x20   char *p;\n\
             \x20   int4 arr[4];\n\
             \x20   undefined1 _pad20[8];\n\
             };\n",
            "struct body: scalar + gap pad + glued pointer + array tail + trailing pad"
        );
    }

    /// Union body: every field at offset 0, NO padding members.
    #[test]
    fn union_body_no_padding() {
        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        let f8 = named(8, type_metatype::TYPE_FLOAT, "float8");
        let mut u = Datatype::new_with_align(8, -1, type_metatype::TYPE_UNION);
        u.name = "myunion".to_string();
        u.display_name = "myunion".to_string();
        u.id = Datatype::hash_name("myunion");
        u.kind = DatatypeKind::Union {
            field: vec![
                TypeField::new(0, 0, "as_int", i4),
                TypeField::new(1, 0, "as_float", f8),
            ],
        };
        let u = Rc::new(u);
        let body = compose_type_body(&u, "myunion", RealTypeCtx::OFF);
        assert_eq!(
            body,
            "union myunion {\n\
             \x20   int4 as_int;\n\
             \x20   float8 as_float;\n\
             };\n"
        );
        assert!(!body.contains("_pad"), "unions carry no padding members");
    }

    /// Enum values: the TYPE_INT (decode-time TYPE_ENUM_INT) form prints
    /// SIGNED decimal sign-extended by the enum size; the TYPE_UINT form hex.
    #[test]
    fn enum_signed_and_unsigned_value_forms() {
        // Signed 4-byte enum: 0xffffffff sign-extends to -1.
        let se = make_enum(
            "serrs",
            4,
            type_metatype::TYPE_INT,
            &[(0, "OK"), (0xffff_ffff, "FAIL")],
        );
        let body = compose_enum_body(&se, "serrs");
        assert_eq!(
            body,
            "typedef enum serrs {\n\
             \x20   OK = 0,\n\
             \x20   FAIL = -1\n\
             } serrs;\n"
        );
        // Unsigned 4-byte enum: hex values.
        let ue = make_enum(
            "uflags",
            4,
            type_metatype::TYPE_UINT,
            &[(0x1, "LO"), (0x80, "HI")],
        );
        let body = compose_enum_body(&ue, "uflags");
        assert_eq!(
            body,
            "typedef enum uflags {\n\
             \x20   LO = 0x1,\n\
             \x20   HI = 0x80\n\
             } uflags;\n"
        );
    }

    /// A typedef renders through the declarator builder; a plain scalar
    /// typedef and a pointer typedef both lay out correctly.
    #[test]
    fn typedef_renders_via_declarator() {
        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        let td = {
            let mut t = (*i4).clone();
            t.name = "myint".to_string();
            t.display_name = "myint".to_string();
            t.id = Datatype::hash_name("myint");
            t.typedef_imm = Some(Rc::clone(&i4));
            Rc::new(t)
        };
        let out = render_type_definitions(&[Rc::clone(&i4), Rc::clone(&td)], RealTypeCtx::OFF);
        assert!(
            out.contains("typedef int4 myint;\n"),
            "scalar typedef line missing:\n{out}"
        );
        // Pointer typedef: `typedef char *mystr;` (the `*` glues to the name).
        let ch = named(1, type_metatype::TYPE_INT, "char");
        let pstr = ptr_to(ch);
        let tdp = {
            let mut t = (*pstr).clone();
            t.name = "mystr".to_string();
            t.display_name = "mystr".to_string();
            t.id = Datatype::hash_name("mystr");
            t.typedef_imm = Some(Rc::clone(&pstr));
            Rc::new(t)
        };
        let out = render_type_definitions(&[tdp], RealTypeCtx::OFF);
        assert!(
            out.contains("typedef char *mystr;\n"),
            "pointer typedef line missing:\n{out}"
        );
    }

    #[test]
    fn c_type_definition_aliases_keep_qualifiers_and_nested_declarators() {
        use crate::kuna_typequal::{qualified_type, CONST, VOLATILE};

        let value = named(4, type_metatype::TYPE_UINT, "uint4");
        let mut element = (*struct_of("elm.tag", 4, &[(0, "value", value)])).clone();
        element.display_name = "debug.pretty".into();
        let element = Rc::new(element);
        let pointer = ptr_to(qualified_type(Rc::clone(&element), CONST));
        let volatile_pointer = qualified_type(Rc::clone(&pointer), VOLATILE);
        let mut alias = (*pointer).clone();
        alias.name = "elm.ref".into();
        alias.display_name = "debug.pointer".into();
        alias.id = Datatype::hash_name("elm.ref");
        alias.typedef_imm = Some(Rc::clone(&volatile_pointer));
        let alias = Rc::new(alias);
        let consumer = struct_of(
            "Holder", 32,
            &[
                (0, "p", Rc::clone(&volatile_pointer)),
                (8, "list", array_of(Rc::clone(&alias), 2)),
                (24, "table", ptr_to(array_of(Rc::clone(&element), 3))),
            ],
        );

        let header = render_type_definitions(&[element, alias, consumer], RealTypeCtx::OFF);
        assert!(header.contains("typedef struct elm_tag elm_tag;"), "{header}");
        assert!(header.contains("typedef const elm_tag * volatile elm_ref;"), "{header}");
        assert!(
            header.contains("    const elm_tag * volatile p;\n    elm_ref list[2];\n    elm_tag (*table)[3];"),
            "{header}"
        );
        assert_eq!(
            crate::printc::declaration_text(&volatile_pointer, "local", RealTypeCtx::OFF),
            "const debug.pretty * volatile local"
        );
    }

    /// An INCOMPLETE struct emits ONLY the forward declaration, annotated
    /// `/* opaque */` — never a body.  A complete struct gets forward decl
    /// (un-annotated) FIRST, then its body.
    #[test]
    fn incomplete_struct_forward_decl_only() {
        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        let complete = struct_of("solid", 4, &[(0, "a", i4)]);
        let opaque = {
            let mut s = Datatype::new_with_align(1, -1, type_metatype::TYPE_STRUCT);
            s.name = "mystery".to_string();
            s.display_name = "mystery".to_string();
            s.id = Datatype::hash_name("mystery");
            s.flags |= flags::type_incomplete;
            s.kind = DatatypeKind::Struct { field: vec![], bitfield: vec![] };
            Rc::new(s)
        };
        let out =
            render_type_definitions(&[Rc::clone(&opaque), Rc::clone(&complete)], RealTypeCtx::OFF);
        assert!(
            out.contains("typedef struct mystery mystery; /* opaque */\n"),
            "opaque forward decl missing:\n{out}"
        );
        assert!(!out.contains("struct mystery {"), "opaque struct must have NO body:\n{out}");
        assert!(
            out.contains("typedef struct solid solid;\n"),
            "complete struct forward decl missing (and must not be /* opaque */):\n{out}"
        );
        assert!(out.contains("struct solid {"), "complete struct body missing:\n{out}");
        // Forward-decl block precedes ALL bodies (the self-reference guarantee).
        let fwd_pos = out.find("typedef struct solid").unwrap();
        let body_pos = out.find("struct solid {").unwrap();
        assert!(fwd_pos < body_pos, "forward declarations must precede bodies:\n{out}");
    }

    /// Name sanitisation: non-identifier characters become `_` (with the
    /// `/* renamed from … */` note); a digit-first name gains a `_` prefix.
    #[test]
    fn sanitize_type_names() {
        assert_eq!(sanitize_type_name("good_Name2"), "good_Name2");
        assert!(matches!(
            sanitize_type_name("good_Name2"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(sanitize_type_name("bad-name$1"), "bad_name_1");
        assert_eq!(sanitize_type_name("9lives"), "_9lives");
        assert_eq!(sanitize_type_name("std::vector<int>"), "std__vector_int_");

        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        let s = struct_of("bad-name$1", 4, &[(0, "a", i4)]);
        let out = render_type_definitions(&[s], RealTypeCtx::OFF);
        assert!(
            out.contains(
                "typedef struct bad_name_1 bad_name_1; /* renamed from \"bad-name$1\" */"
            ),
            "renamed forward decl missing:\n{out}"
        );
        assert!(out.contains("struct bad_name_1 {"), "renamed body missing:\n{out}");
    }

    /// (GH-340) The `/* renamed from "…" */` note quotes the RAW type name, which
    /// is unvalidated binary data: a `*/` in it closed the comment early and a
    /// newline split it in two, re-opening in a comment exactly the hole
    /// `sanitize_type_name` closes in the identifier. The note escapes what it
    /// quotes, and nothing that could not break a comment is touched.
    #[test]
    fn renamed_from_note_cannot_be_escaped_by_the_raw_name() {
        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        for raw in ["ev*/il", "ev\nil", "ev/*il"] {
            let out = render_type_definitions(
                &[struct_of(raw, 4, &[(0, "a", Rc::clone(&i4))])],
                RealTypeCtx::OFF,
            );
            for line in out.lines().filter(|l| l.contains("renamed from")) {
                let note = &line[line.find("/* renamed").unwrap() + 2..];
                assert_eq!(
                    note.matches("*/").count(),
                    1,
                    "the note must close exactly once, on its own terms:\n{out}"
                );
            }
            assert!(!out.contains("ev*/il") && !out.contains("ev/*il"), "{out}");
        }
        // A name with no comment delimiter and no control byte is quoted verbatim.
        let plain = render_type_definitions(
            &[struct_of("bad-name$1", 4, &[(0, "a", i4)])],
            RealTypeCtx::OFF,
        );
        assert!(plain.contains("/* renamed from \"bad-name$1\" */"), "{plain}");
    }

    /// Duplicate type names: the FIRST definition wins; a later same-named
    /// complete type emits only the `/* duplicate type name skipped */` note.
    #[test]
    fn duplicate_type_name_first_wins() {
        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        let i8t = named(8, type_metatype::TYPE_INT, "int8");
        let first = struct_of("dup", 4, &[(0, "a", i4)]);
        let second = struct_of("dup", 8, &[(0, "b", i8t)]);
        let out = render_type_definitions(&[first, second], RealTypeCtx::OFF);
        assert_eq!(
            out.matches("typedef struct dup dup;").count(),
            1,
            "exactly one forward decl for the shared tag:\n{out}"
        );
        assert_eq!(
            out.matches("struct dup {").count(),
            1,
            "exactly one body for the shared tag:\n{out}"
        );
        assert!(out.contains("int4 a;"), "the FIRST definition's body wins:\n{out}");
        assert!(!out.contains("int8 b;"), "the second definition must be skipped:\n{out}");
        assert!(
            out.contains("/* duplicate type name skipped: dup */"),
            "duplicate note missing:\n{out}"
        );
    }

    /// Core types and unnamed types never render; an enum name colliding with
    /// a struct tag is skipped as a duplicate (the tag's forward typedef
    /// already claims the identifier).
    #[test]
    fn core_unnamed_and_cross_kind_collisions_skipped() {
        // A core type (flagged) is skipped even though it is a composite.
        let i4 = named(4, type_metatype::TYPE_INT, "int4");
        let core_struct = {
            let s = struct_of("sys", 4, &[(0, "a", Rc::clone(&i4))]);
            let mut c = (*s).clone();
            c.flags |= flags::coretype;
            Rc::new(c)
        };
        // An unnamed struct is skipped.
        let anon = {
            let mut s = Datatype::new_with_align(4, -1, type_metatype::TYPE_STRUCT);
            s.kind = DatatypeKind::Struct {
                field: vec![TypeField::new(0, 0, "a", Rc::clone(&i4))],
                bitfield: vec![],
            };
            Rc::new(s)
        };
        let named_struct = struct_of("tagged", 4, &[(0, "a", Rc::clone(&i4))]);
        let colliding_enum = make_enum("tagged", 4, type_metatype::TYPE_UINT, &[(1, "ONE")]);
        let out = render_type_definitions(
            &[core_struct, anon, Rc::clone(&named_struct), colliding_enum],
            RealTypeCtx::OFF,
        );
        assert!(!out.contains("sys"), "core types must be skipped:\n{out}");
        assert!(out.contains("struct tagged {"), "named struct body missing:\n{out}");
        assert!(
            out.contains("/* duplicate type name skipped: tagged */"),
            "enum colliding with a struct tag must be skipped as a duplicate:\n{out}"
        );
        assert!(!out.contains("typedef enum tagged"), "colliding enum must not define:\n{out}");
    }
}

// ---------------------------------------------------------------------------
// Operator token table (printc.cc:24-78)
// ---------------------------------------------------------------------------

#[test]
fn token_table_precedence_and_type() {
    use tokens::*;
    // Spot-check the precedence ladder that defines C parenthesization
    // (printc.cc table).  Multiply/divide bind tighter than add/sub, which bind
    // tighter than shift, comparison, equality, bitwise, boolean, assignment,
    // comma.
    assert_eq!(MULTIPLY.precedence, 54);
    assert_eq!(BINARY_PLUS.precedence, 50);
    assert_eq!(SHIFT_LEFT.precedence, 46);
    assert_eq!(LESS_THAN.precedence, 42);
    assert_eq!(EQUAL.precedence, 38);
    assert_eq!(BITWISE_AND.precedence, 34);
    assert_eq!(BITWISE_XOR.precedence, 30);
    assert_eq!(BITWISE_OR.precedence, 26);
    assert_eq!(BOOLEAN_AND.precedence, 22);
    assert_eq!(BOOLEAN_OR.precedence, 18);
    assert_eq!(ASSIGNMENT.precedence, 14);
    assert_eq!(COMMA.precedence, 2);

    // Associativity flags (printc.cc).
    assert!(MULTIPLY.associative);
    assert!(!DIVIDE.associative);
    assert!(BINARY_PLUS.associative);
    assert!(!BINARY_MINUS.associative);
    assert!(BITWISE_AND.associative);
    assert!(!BOOLEAN_AND.associative);

    // Token types.
    assert_eq!(SUBSCRIPT.token_type, TokenType::Postsurround);
    assert_eq!(FUNCTION_CALL.token_type, TokenType::Postsurround);
    assert_eq!(TYPECAST.token_type, TokenType::Presurround);
    assert_eq!(DEREFERENCE.token_type, TokenType::UnaryPrefix);
    assert_eq!(HIDDEN.token_type, TokenType::HiddenFunction);
    assert_eq!(NEW_OP.token_type, TokenType::Space);

    // Printed characters.
    assert_eq!(SHIFT_LEFT.print1, "<<");
    assert_eq!(POINTER_MEMBER.print1, "->");
    assert_eq!(SUBSCRIPT.print1, "[");
    assert_eq!(SUBSCRIPT.print2, "]");
    assert_eq!(FUNCTION_CALL.bump, 10);
    assert_eq!(ASSIGNMENT.bump, 5);
}

#[test]
fn token_table_inplace_and_type_exprs() {
    use tokens::*;
    // In-place ops all bind at assignment precedence with bump 5 (printc.cc:62-71).
    for t in [
        &MULTEQUAL, &DIVEQUAL, &REMEQUAL, &PLUSEQUAL, &MINUSEQUAL, &LEFTEQUAL, &RIGHTEQUAL,
        &ANDEQUAL, &OREQUAL, &XOREQUAL,
    ] {
        assert_eq!(t.precedence, 14);
        assert_eq!(t.bump, 5);
        assert_eq!(t.token_type, TokenType::Binary);
    }
    assert_eq!(PLUSEQUAL.print1, "+=");
    assert_eq!(LEFTEQUAL.print1, "<<=");

    // Type-declaration tokens (printc.cc:74-78).
    assert_eq!(TYPE_EXPR_SPACE.spacing, 1);
    assert_eq!(TYPE_EXPR_NOSPACE.spacing, 0);
    assert_eq!(PTR_EXPR.print1, "*");
    assert_eq!(PTR_EXPR.token_type, TokenType::UnaryPrefix);
    assert_eq!(ARRAY_EXPR.token_type, TokenType::Postsurround);
    assert_eq!(ENUM_CAT.print1, "|");
}

#[test]
fn negate_cross_links() {
    use tokens::*;
    // printc.cc:130-135 — the six comparison flip pairs.
    assert!(std::ptr::eq(token_negate(&LESS_THAN).unwrap(), &GREATER_EQUAL));
    assert!(std::ptr::eq(token_negate(&LESS_EQUAL).unwrap(), &GREATER_THAN));
    assert!(std::ptr::eq(token_negate(&GREATER_THAN).unwrap(), &LESS_EQUAL));
    assert!(std::ptr::eq(token_negate(&GREATER_EQUAL).unwrap(), &LESS_THAN));
    assert!(std::ptr::eq(token_negate(&EQUAL).unwrap(), &NOT_EQUAL));
    assert!(std::ptr::eq(token_negate(&NOT_EQUAL).unwrap(), &EQUAL));
    // A token with no complement (C++ negate stays null).
    assert!(token_negate(&MULTIPLY).is_none());
    assert!(token_negate(&BINARY_PLUS).is_none());
    // The negate of a token's negate is itself (the pairs are symmetric).
    let n = token_negate(&LESS_THAN).unwrap();
    assert!(std::ptr::eq(token_negate(n).unwrap(), &LESS_THAN));
}

// ---------------------------------------------------------------------------
// parentheses driven by the real PrintC token table
// ---------------------------------------------------------------------------

#[test]
fn parentheses_uses_printc_token_precedence() {
    use tokens::*;
    // `a * (b + c)`: the `+` (op2, prec 50) feeds the `*` (top, prec 54).
    // top.precedence > op2.precedence -> parentheses required.
    let top = rpn(&MULTIPLY, 1);
    assert!(parentheses(&top, &BINARY_PLUS, None));

    // `a + b * c`: the `*` (op2, prec 54) feeds the `+` (top, prec 50).
    // top.precedence < op2.precedence -> no parentheses.
    let top = rpn(&BINARY_PLUS, 1);
    assert!(!parentheses(&top, &MULTIPLY, None));

    // Same associative token (`a * b * c` with `*` associative): no parens.
    let top = rpn(&MULTIPLY, 0);
    assert!(!parentheses(&top, &MULTIPLY, None));

    // Same precedence, NON-associative: `a - (b - c)` needs parens on the rhs.
    let top = rpn(&BINARY_MINUS, 1);
    assert!(parentheses(&top, &BINARY_MINUS, None));
}

/// The IEEE-754 pair is written out rather than derived from the integer one, so
/// EVERY field is compared here: a drifted precedence would change how float
/// arithmetic nests inside every other operator, and a drifted `bump` would wrap
/// the same `*` differently depending on the type of its operands.
#[test]
fn float_tokens_match_their_integer_twins_except_for_grouping() {
    use tokens::*;
    for (float_tok, int_tok) in [(&FLOAT_MULTIPLY, &MULTIPLY), (&FLOAT_PLUS, &BINARY_PLUS)] {
        assert_eq!(float_tok.print1, int_tok.print1);
        assert_eq!(float_tok.print2, int_tok.print2);
        assert_eq!(float_tok.precedence, int_tok.precedence);
        assert_eq!(float_tok.stage, int_tok.stage);
        assert_eq!(float_tok.spacing, int_tok.spacing);
        assert_eq!(float_tok.bump, int_tok.bump);
        assert_eq!(float_tok.token_type, int_tok.token_type);
        assert_eq!(float_tok.paren_before_angle, int_tok.paren_before_angle);
        assert!(float_tok.negate.is_none() && int_tok.negate.is_none());
        assert!(int_tok.associative && !int_tok.left_to_right_only);
        assert!(float_tok.left_to_right_only && !float_tok.associative);
    }
}

/// GH-641: `a * (b * c)` and `(a * b) * c` round differently, so the float
/// tokens parenthesize a same-token RIGHT operand and leave a left one bare.
#[test]
fn parentheses_keeps_float_grouping() {
    use tokens::*;
    for tok in [&FLOAT_MULTIPLY, &FLOAT_PLUS] {
        assert!(!parentheses(&rpn(tok, 0), tok, None), "a * b * c must stay flat");
        assert!(parentheses(&rpn(tok, 1), tok, None), "a * (b * c) must keep its parens");
    }
    // The integer twins are unchanged: associative on both sides.
    assert!(!parentheses(&rpn(&MULTIPLY, 1), &MULTIPLY, None));
    assert!(!parentheses(&rpn(&BINARY_PLUS, 1), &BINARY_PLUS, None));
}

/// End to end through the RPN engine, the shape the printer actually emits.
#[test]
fn rpn_float_chain_parenthesizes_only_the_right_operand() {
    let left = emit_expr(|p| {
        p.push_op(&tokens::FLOAT_MULTIPLY, None);
        p.push_op(&tokens::FLOAT_MULTIPLY, None);
        p.push_atom(&var_atom("a"));
        p.push_atom(&var_atom("b"));
        p.push_atom(&var_atom("c"));
    });
    assert_eq!(left, "a * b * c");

    let right = emit_expr(|p| {
        p.push_op(&tokens::FLOAT_MULTIPLY, None);
        p.push_atom(&var_atom("a"));
        p.push_op(&tokens::FLOAT_MULTIPLY, None);
        p.push_atom(&var_atom("b"));
        p.push_atom(&var_atom("c"));
    });
    assert_eq!(right, "a * (b * c)");
}

#[test]
fn parentheses_unary_adjacent_sign_kuna_fix() {
    use tokens::*;
    // (kuna) GH-2786: a unary minus feeding a unary minus would merge into `--`;
    // parentheses must intervene.  Both tokens are UNARY_MINUS (print1 "-").
    let top = rpn(&UNARY_MINUS, 0);
    assert!(parentheses(&top, &UNARY_MINUS, None));
    // A unary minus feeding a different unary prefix (bitwise not) does not.
    let top = rpn(&UNARY_MINUS, 0);
    assert!(!parentheses(&top, &BITWISE_NOT, None));
}

// ---------------------------------------------------------------------------
// Keyword / capability constants
// ---------------------------------------------------------------------------

#[test]
fn keyword_and_capability_constants() {
    use keywords::*;
    assert_eq!(KEYWORD_VOID, "void");
    assert_eq!(KEYWORD_IF, "if");
    assert_eq!(KEYWORD_ELSE, "else");
    assert_eq!(KEYWORD_RETURN, "return");
    assert_eq!(DOTDOTDOT, "...");
    assert_eq!(OPEN_CURLY, "{");
    assert_eq!(TYPE_POINTER_REL_TOKEN, "ADJ");
    assert_eq!(CAPABILITY_NAME, "c-language");
    // C++ `isdefault = true` (printc.cc:113).  Read through a runtime binding so
    // clippy doesn't treat it as an assert on a literal constant.
    let is_default = std::hint::black_box(CAPABILITY_IS_DEFAULT);
    assert!(is_default);
}

// ---------------------------------------------------------------------------
// PrintC option defaults (printc.cc:1649-1664)
// ---------------------------------------------------------------------------

#[test]
fn option_defaults_match_reset_defaults_printc() {
    let o = PrintCOptions::new();
    assert!(o.convention);
    assert!(o.hide_exts);
    // (kuna) DIV-36: `out OP= y` compound assignments render by default
    // (upstream ships the flag off and never consumed it; `option inplaceops
    // off` restores the `out = out OP y` form).
    assert!(o.inplace_ops);
    assert!(!o.nocasts);
    // (kuna) DIV-35: zero pointer constants render as NULL (upstream
    // option_NULL default off; `option nullprinting off` restores).
    assert!(o.null);
    assert!(!o.unplaced);
    // (kuna) DIV-2 default-on: &base[index] for standalone PTRADD (GH-558).
    assert!(o.array_notation);
    // (kuna) DIV-37: boolean-context zero comparisons render in truthy form
    // (`option truthycond off` restores the explicit comparisons).
    assert!(o.truthy_cond);
    // (kuna `truthycond loadchain`) pointer, non-flag integer and loop-tested
    // byte read operands of && / || keep their comparison.
    assert_eq!(o.truthy_chain, crate::kuna_truthycond::TruthyCond::LoadChain);
    // (kuna) DIV-38: single-statement if bodies drop their braces
    // (`option braceelide off` restores the braced form).
    assert!(o.brace_elide);
    // (kuna) DIV-39: warnings render as terse end-of-line slugs
    // (`option warnstyle banner` restores the WARNING banner lines).
    assert!(o.warn_inline);
    // (kuna) DIV-34: no blank line between the prototype and `{` (upstream
    // skip_line; `option braceformat function skip` restores it).
    assert_eq!(o.brace_func, BraceStyle::NextLine);
    assert_eq!(o.brace_ifelse, BraceStyle::SameLine);
    assert_eq!(o.brace_loop, BraceStyle::SameLine);
    assert_eq!(o.brace_switch, BraceStyle::SameLine);
}

#[test]
fn option_setters() {
    let mut o = PrintCOptions::new();
    o.set_null_printing(false);
    o.set_inplace_ops(false);
    o.set_no_cast_printing(true);
    o.set_array_notation(false);
    assert!(!o.null);
    assert!(!o.inplace_ops);
    assert!(o.nocasts);
    assert!(!o.array_notation());
    o.set_brace_format_function(BraceStyle::SkipLine);
    assert_eq!(o.brace_func, BraceStyle::SkipLine);
    o.set_truthy_cond(false);
    assert!(!o.truthy_cond());
    o.set_brace_elide(false);
    assert!(!o.brace_elide());
    o.set_warn_inline(false);
    assert!(!o.warn_inline());
}

// ---------------------------------------------------------------------------
// Integer constant formatting (printc.cc:1359-1436)
// ---------------------------------------------------------------------------

#[test]
fn format_integer_hex_dec_oct_bin() {
    // Hex: lowercase, 0x prefix.
    assert_eq!(
        format_integer_token(false, 0xdead_beef, display_format::FORCE_HEX, 4, false, false, false, ""),
        "0xdeadbeef"
    );
    // Decimal.
    assert_eq!(
        format_integer_token(false, 42, display_format::FORCE_DEC, 4, false, false, false, ""),
        "42"
    );
    // Octal: leading 0.
    assert_eq!(
        format_integer_token(false, 8, display_format::FORCE_OCT, 4, false, false, false, ""),
        "010"
    );
    // Binary: 0b prefix, padded to power-of-two width.
    assert_eq!(
        format_integer_token(false, 5, display_format::FORCE_BIN, 1, false, false, false, ""),
        "0b00000101"
    );
}

#[test]
fn format_integer_negative_unsigned_sized() {
    // Negative sign prefix.
    assert_eq!(
        format_integer_token(true, 5, display_format::FORCE_DEC, 4, false, false, false, ""),
        "-5"
    );
    // Force-unsigned 'U' suffix.
    assert_eq!(
        format_integer_token(false, 7, display_format::FORCE_DEC, 4, true, false, false, ""),
        "7U"
    );
    // Sized suffix.
    assert_eq!(
        format_integer_token(false, 7, display_format::FORCE_DEC, 8, false, true, false, "LL"),
        "7LL"
    );
}

/// The signed-integer format-resolution layer the Convert B1 substrate feeds: a
/// signed (`TYPE_INT` read-facing) equated constant must negate two's-complement
/// under the equate's forced display format.  C++ `pushConstant` passes
/// `sign=true` for `TYPE_INT` (`printc.cc:1818-1836`), so the equated `int4` value
/// `0xfffffe00` with a forced `dec` format renders `-512`, and the forced
/// `oct`/`bin` formats negate likewise (printc.cc:1381-1391).  This pins the
/// generic `resolve_integer_format`/`format_integer_token` free functions (NOT the
/// reserved `printc.rs` render dispatch — see the B3 stub in PROGRESS.md); generic
/// over the value/format, no convert-specific constants baked in.
#[test]
fn resolve_integer_signed_equate_negates_under_forced_format() {
    // 0xfffffe00 as int4 == -512: dec → (negsign, 512, FORCE_DEC).
    let (neg, val, fmt) =
        resolve_integer_format(0xffff_fe00, 4, true, display_format::FORCE_DEC, false, false);
    assert!(neg);
    assert_eq!(val, 512);
    assert_eq!(fmt, display_format::FORCE_DEC);
    assert_eq!(format_integer_token(neg, val, fmt, 4, false, false, false, ""), "-512");

    // Same value forced to octal: -0333 (512 == 0o1000... actually 512 dec, octal of
    // the magnitude).  The format is honored, the sign negated.
    let (neg, val, fmt) =
        resolve_integer_format(0xffff_fe00, 4, true, display_format::FORCE_OCT, false, false);
    assert!(neg);
    assert_eq!(format_integer_token(neg, val, fmt, 4, false, false, false, ""), "-01000");

    // An UNSIGNED (`TYPE_UINT`) read-facing constant does NOT negate: the same bits
    // print as the full unsigned value (4294966784).
    let (neg, val, fmt) =
        resolve_integer_format(0xffff_fe00, 4, false, display_format::FORCE_DEC, false, false);
    assert!(!neg);
    assert_eq!(val, 0xffff_fe00);
    assert_eq!(fmt, display_format::FORCE_DEC);

    // sign is suppressed for a `force_char` equate (printc.cc:1381): no negation.
    let (neg, _val, _fmt) =
        resolve_integer_format(0xffff_fe00, 4, true, display_format::FORCE_CHAR, false, false);
    assert!(!neg);
}

#[test]
fn format_integer_char() {
    // Plain printable char.
    assert_eq!(
        format_integer_token(false, b'A' as u64, display_format::FORCE_CHAR, 1, false, false, false, ""),
        "'A'"
    );
    // Escape char (newline).
    assert_eq!(
        format_integer_token(false, b'\n' as u64, display_format::FORCE_CHAR, 1, false, false, false, ""),
        "'\\n'"
    );
    // High byte (>= 0x80) with sz==1 uses the hex escape.
    assert_eq!(
        format_integer_token(false, 0x80, display_format::FORCE_CHAR, 1, false, false, false, ""),
        "'\\x80'"
    );
    // Wide-char prefix when sz > 1.
    assert_eq!(
        format_integer_token(false, b'A' as u64, display_format::FORCE_CHAR, 2, false, false, true, ""),
        "L'A'"
    );
}

#[test]
fn resolve_integer_format_sign_and_base() {
    // Signed value whose top bit is set, sz 1 (0xff = -1).
    let (neg, val, fmt) = resolve_integer_format(0xff, 1, true, 0, false, false);
    assert!(neg);
    assert_eq!(val, 1); // magnitude
    assert_eq!(fmt, display_format::FORCE_DEC); // val<=10

    // Small positive prints decimal regardless of natural base.
    let (neg, val, fmt) = resolve_integer_format(7, 4, false, 0, false, false);
    assert!(!neg);
    assert_eq!(val, 7);
    assert_eq!(fmt, display_format::FORCE_DEC);

    // force_hex mod wins.
    let (_, _, fmt) = resolve_integer_format(1000, 4, false, 0, true, false);
    assert_eq!(fmt, display_format::FORCE_HEX);

    // An explicit display-format override is preserved.
    let (_, _, fmt) =
        resolve_integer_format(1000, 4, false, display_format::FORCE_OCT, false, false);
    assert_eq!(fmt, display_format::FORCE_OCT);

    // 0xff with no force: most natural base of 255 is hex.
    let (_, _, fmt) = resolve_integer_format(0xff, 4, false, 0, false, false);
    assert_eq!(fmt, display_format::FORCE_HEX);
}

#[test]
fn resolve_then_format_full_path() {
    // The full push_integer path for a signed -1 (sz 4, 0xffffffff).
    let (neg, val, fmt) = resolve_integer_format(0xffff_ffff, 4, true, 0, false, false);
    let s = format_integer_token(neg, val, fmt, 4, false, false, false, "");
    assert_eq!(s, "-1");
}

// ---------------------------------------------------------------------------
// Char hex escape / unicode (printc.cc:1494-1591)
// ---------------------------------------------------------------------------

#[test]
fn char_hex_escape_widths() {
    let mut s = String::new();
    print_char_hex_escape(&mut s, 0x7);
    assert_eq!(s, "\\x07");
    let mut s = String::new();
    print_char_hex_escape(&mut s, 0x1ff);
    assert_eq!(s, "\\x01ff");
    let mut s = String::new();
    print_char_hex_escape(&mut s, 0x1_0000);
    assert_eq!(s, "\\x00010000");
}

#[test]
fn print_unicode_escapes_and_raw() {
    let mut s = String::new();
    print_unicode(&mut s, 0);
    assert_eq!(s, "\\0");
    let mut s = String::new();
    print_unicode(&mut s, 9);
    assert_eq!(s, "\\t");
    let mut s = String::new();
    print_unicode(&mut s, 92);
    assert_eq!(s, "\\\\");
    let mut s = String::new();
    print_unicode(&mut s, 0x22);
    assert_eq!(s, "\\\"");
    // A printable ASCII char passes through raw.
    let mut s = String::new();
    print_unicode(&mut s, b'A' as int4);
    assert_eq!(s, "A");
    // A printable non-ASCII codepoint passes through as UTF-8.
    let mut s = String::new();
    print_unicode(&mut s, 0x00e9); // é (A1-FF printable range)
    assert_eq!(s, "é");
}

// ---------------------------------------------------------------------------
// Float constant formatting (printc.cc:1448-1492)
// ---------------------------------------------------------------------------

#[test]
fn format_float_special_classes() {
    assert_eq!(format_float_token(FloatClass::Unknown, false, "", false), "FLOAT_UNKNOWN");
    assert_eq!(format_float_token(FloatClass::Infinity, false, "", false), "INFINITY");
    assert_eq!(format_float_token(FloatClass::Infinity, true, "", false), "-INFINITY");
    assert_eq!(format_float_token(FloatClass::Nan, false, "", false), "NAN");
    assert_eq!(format_float_token(FloatClass::Nan, true, "", false), "-NAN");
}

#[test]
fn format_float_normal_dot_zero_suffix() {
    // A decimal that already looks like a float is untouched.
    assert_eq!(format_float_token(FloatClass::Normal, false, "3.14159", false), "3.14159");
    assert_eq!(format_float_token(FloatClass::Normal, false, "1e+10", false), "1e+10");
    // A bare integer-looking decimal gets ".0" forced on (printc.cc:1485-1487).
    assert_eq!(format_float_token(FloatClass::Normal, false, "5", false), "5.0");
    assert_eq!(format_float_token(FloatClass::Normal, false, "0", false), "0.0");
    // Scientific (force_scinote): used verbatim, no .0 fix-up.
    assert_eq!(
        format_float_token(FloatClass::Normal, false, "5.00000e+00", true),
        "5.00000e+00"
    );
}

#[test]
fn format_float_consumes_floatformat_print_decimal() {
    // The real round-trip path: kuna-num FloatFormat::print_decimal -> the
    // token-string fix-up.  An IEEE-754 double-precision format.
    let fmt = kuna_num::float::FloatFormat::new(8);
    // 0.5 round-trips to "0.5", already float-looking.
    let dec = fmt.print_decimal(0.5, false);
    assert_eq!(format_float_token(FloatClass::Normal, false, &dec, false), "0.5");
    // 2.0 round-trips to "2"; push_float forces ".0".
    let dec = fmt.print_decimal(2.0, false);
    assert_eq!(format_float_token(FloatClass::Normal, false, &dec, false), "2.0");
}

// ---------------------------------------------------------------------------
// Generic names (printc.cc:3516-3558)
// ---------------------------------------------------------------------------

#[test]
fn generic_type_name_cases() {
    use type_metatype::*;
    assert_eq!(generic_type_name(TYPE_INT, 4), "unkint4");
    assert_eq!(generic_type_name(TYPE_UINT, 2), "unkuint2");
    assert_eq!(generic_type_name(TYPE_UNKNOWN, 1), "unkbyte1");
    assert_eq!(generic_type_name(TYPE_FLOAT, 8), "unkfloat8");
    assert_eq!(generic_type_name(TYPE_SPACEBASE, 4), "BADSPACEBASE");
    assert_eq!(generic_type_name(TYPE_STRUCT, 4), "BADTYPE");
}

#[test]
fn generic_function_name_invalid_addr() {
    // The non-kuna `func_<addr>` branch.  A null address renders the raw form
    // as "invalid_addr".
    let addr = kuna_base::address::Address::new_invalid();
    assert_eq!(generic_function_name(&addr).unwrap(), "func_invalid_addr");
}

// ---------------------------------------------------------------------------
// Opcode -> token dispatch (printc.hh:289-351)
// ---------------------------------------------------------------------------

#[test]
fn op_emit_kind_dispatch() {
    use kuna_num::opcodes::OpCode::*;
    use tokens::*;

    let kind = op_emit_kind(CPUI_INT_ADD);
    match kind {
        OpEmitKind::Binary(t) => assert!(std::ptr::eq(t, &BINARY_PLUS)),
        _ => panic!("INT_ADD should be Binary(BINARY_PLUS)"),
    }
    // Signed and unsigned div both map to '/'.
    for op in [CPUI_INT_DIV, CPUI_INT_SDIV] {
        match op_emit_kind(op) {
            OpEmitKind::Binary(t) => assert!(std::ptr::eq(t, &DIVIDE)),
            _ => panic!("div should be Binary(DIVIDE)"),
        }
    }
    // Signed/unsigned less both map to '<'.
    for op in [CPUI_INT_LESS, CPUI_INT_SLESS] {
        match op_emit_kind(op) {
            OpEmitKind::Binary(t) => assert!(std::ptr::eq(t, &LESS_THAN)),
            _ => panic!("less should be Binary(LESS_THAN)"),
        }
    }
    // 2COMP and NEGATE are unary.
    match op_emit_kind(CPUI_INT_2COMP) {
        OpEmitKind::Unary(t) => assert!(std::ptr::eq(t, &UNARY_MINUS)),
        _ => panic!("2COMP should be Unary(UNARY_MINUS)"),
    }
    match op_emit_kind(CPUI_INT_NEGATE) {
        OpEmitKind::Unary(t) => assert!(std::ptr::eq(t, &BITWISE_NOT)),
        _ => panic!("NEGATE should be Unary(BITWISE_NOT)"),
    }
    // CARRY/SCARRY/SBORROW and most float-only ops are functional.
    assert!(matches!(op_emit_kind(CPUI_INT_CARRY), OpEmitKind::Func));
    assert!(matches!(op_emit_kind(CPUI_FLOAT_NAN), OpEmitKind::Func));
    assert!(matches!(op_emit_kind(CPUI_FLOAT_SQRT), OpEmitKind::Func));
    assert!(matches!(op_emit_kind(CPUI_POPCOUNT), OpEmitKind::Func));
    assert!(matches!(op_emit_kind(CPUI_LZCOUNT), OpEmitKind::Func));
    assert!(matches!(op_emit_kind(CPUI_PIECE), OpEmitKind::Func));
    // CAST / FLOAT2FLOAT / FLOAT_TRUNC use type-cast syntax.
    assert!(matches!(op_emit_kind(CPUI_CAST), OpEmitKind::TypeCast));
    assert!(matches!(op_emit_kind(CPUI_FLOAT_FLOAT2FLOAT), OpEmitKind::TypeCast));
    assert!(matches!(op_emit_kind(CPUI_FLOAT_TRUNC), OpEmitKind::TypeCast));
    // FLOAT_INT2FLOAT has a hand-written override (PrintC::opFloatInt2Float,
    // printc.cc:850 — the `(floatN)input` cast with INT_ZEXT absorption), so it
    // is Custom and dispatched by the `op_float_int2float_ir` arm of op_push_ir.
    assert!(matches!(op_emit_kind(CPUI_FLOAT_INT2FLOAT), OpEmitKind::Custom));
    // Hand-written / no-op overrides are Custom.
    assert!(matches!(op_emit_kind(CPUI_LOAD), OpEmitKind::Custom));
    assert!(matches!(op_emit_kind(CPUI_STORE), OpEmitKind::Custom));
    assert!(matches!(op_emit_kind(CPUI_CALL), OpEmitKind::Custom));
    assert!(matches!(op_emit_kind(CPUI_MULTIEQUAL), OpEmitKind::Custom));
    assert!(matches!(op_emit_kind(CPUI_INDIRECT), OpEmitKind::Custom));
    assert!(matches!(op_emit_kind(CPUI_SUBPIECE), OpEmitKind::Custom));
    assert!(matches!(op_emit_kind(CPUI_PTRADD), OpEmitKind::Custom));
    assert!(matches!(op_emit_kind(CPUI_PTRSUB), OpEmitKind::Custom));
}

// ---------------------------------------------------------------------------
// PrintC::doc_function shell (w9x-arch-engine-glue): a real signature + matched
// braces driven through the Emit primitives.  The body is the W9-emit stub.
// ---------------------------------------------------------------------------

#[test]
fn doc_function_emits_a_structurally_sane_shell() {
    let mut p = PrintC::new();
    let out = p.doc_function("main", None, "void", &[]);
    // Signature: the name + a () param list.
    assert!(out.contains("main"), "missing function name: {out}");
    assert!(out.contains('(') && out.contains(')'), "missing param parens: {out}");
    assert!(out.contains("void"), "missing void return/params: {out}");
    // Matched braces.
    assert_eq!(out.matches('{').count(), 1, "want one open brace: {out}");
    assert_eq!(out.matches('}').count(), 1, "want one close brace: {out}");
    // void return + void params (no recovered prototype).
    assert!(out.contains("void main(void)"), "want `void main(void)`: {out}");
}

#[test]
fn doc_function_renders_a_real_prototype() {
    let mut p = PrintC::new();
    let params =
        vec![("int".to_string(), "a".to_string()), ("char".to_string(), "b".to_string())];
    let out = p.doc_function("foo", Some("__stdcall"), "int", &params);
    assert!(out.contains("int"), "{out}");
    assert!(out.contains("foo"), "{out}");
    assert!(out.contains('a') && out.contains('b'), "params missing: {out}");
    // The convention/model name is printed (option_convention default-on).
    assert!(out.contains("__stdcall"), "model name missing: {out}");
    assert_eq!(out.matches('{').count(), out.matches('}').count());
}

// ---------------------------------------------------------------------------
// The PrintLanguage RPN driver (push_op / push_atom / op_binary / op_unary /
// emit_op / emit_atom / parentheses), realized in printc.rs.  These drive the
// real `EmitNoMarkup` back-end and assert byte-faithful token emission against
// the C++ `emitOp`/`emitAtom`/`parentheses` logic (printlanguage.cc:129-580),
// independent of the stubbed IR.
// ---------------------------------------------------------------------------

use crate::printlanguage::{Atom as PlAtom, SyntaxHighlight as PlHl, TagType as PlTag};

/// A variable-name leaf atom.
fn var_atom(name: &str) -> PlAtom {
    PlAtom::syntax(name, PlTag::VarToken, PlHl::var_color)
}
/// A constant-syntax leaf atom (a literal already rendered to its string).
fn const_atom(name: &str) -> PlAtom {
    PlAtom::syntax(name, PlTag::Syntax, PlHl::const_color)
}

/// Drive `f` on a fresh PrintC and return the emitted text.
fn emit_expr<F: FnOnce(&mut PrintC)>(f: F) -> String {
    let mut p = PrintC::new();
    p.set_output_stream();
    f(&mut p);
    p.emit_mut().output_str().to_string()
}

#[test]
fn rpn_single_binary() {
    // a + b  -> "a + b" (binary spacing == 1 around the operator).
    let out = emit_expr(|p| {
        p.op_binary(&tokens::BINARY_PLUS, None, &var_atom("a"), &var_atom("b"));
    });
    assert_eq!(out, "a + b", "binary plus: {out:?}");
    // The stack must be fully drained.
}

#[test]
fn rpn_assignment_form() {
    // x = a  -> "x = a".
    let out = emit_expr(|p| {
        p.op_binary(&tokens::ASSIGNMENT, None, &var_atom("x"), &var_atom("a"));
    });
    assert_eq!(out, "x = a", "assignment: {out:?}");
}

#[test]
fn rpn_unary_prefix_no_space() {
    // -a  -> "-a" (unary minus spacing == 0).
    let out = emit_expr(|p| {
        p.op_unary(&tokens::UNARY_MINUS, None, &var_atom("a"));
    });
    assert_eq!(out, "-a", "unary minus: {out:?}");
    // ~a -> "~a".
    let out = emit_expr(|p| {
        p.op_unary(&tokens::BITWISE_NOT, None, &var_atom("a"));
    });
    assert_eq!(out, "~a", "bitwise not: {out:?}");
}

#[test]
fn rpn_precedence_forces_parens() {
    // a * (b + c): push MULTIPLY(a, <subexpr b+c>).  The lower-precedence '+'
    // as the right operand of '*' must be parenthesized.
    let out = emit_expr(|p| {
        // Build manually: push '*', push 'a', then a nested '+' subexpression.
        p.push_op(&tokens::MULTIPLY, None);
        p.push_atom(&var_atom("a"));
        // Now the right operand is a '+' expression; push it as a nested op.
        p.push_op(&tokens::BINARY_PLUS, None);
        p.push_atom(&var_atom("b"));
        p.push_atom(&var_atom("c"));
    });
    assert_eq!(out, "a * (b + c)", "precedence parens: {out:?}");
}

#[test]
fn rpn_no_parens_when_higher_precedence_nested() {
    // a + b * c: the higher-precedence '*' on the right needs no parens.
    let out = emit_expr(|p| {
        p.push_op(&tokens::BINARY_PLUS, None);
        p.push_atom(&var_atom("a"));
        p.push_op(&tokens::MULTIPLY, None);
        p.push_atom(&var_atom("b"));
        p.push_atom(&var_atom("c"));
    });
    assert_eq!(out, "a + b * c", "no parens for higher prec: {out:?}");
}

#[test]
fn rpn_associative_no_parens() {
    // a + b + c: '+' is associative; nesting the same token on the right
    // (top==op2 && associative) prints without parens.
    let out = emit_expr(|p| {
        p.push_op(&tokens::BINARY_PLUS, None);
        p.push_atom(&var_atom("a"));
        p.push_op(&tokens::BINARY_PLUS, None);
        p.push_atom(&var_atom("b"));
        p.push_atom(&var_atom("c"));
    });
    assert_eq!(out, "a + b + c", "associative: {out:?}");
}

#[test]
fn rpn_negate_token_flips_comparison() {
    // negatetoken modifier flips '<' to '>='.
    let out = emit_expr(|p| {
        p.context.set_mod(crate::printlanguage::modifiers::NEGATETOKEN);
        p.op_binary(&tokens::LESS_THAN, None, &var_atom("a"), &var_atom("b"));
    });
    assert_eq!(out, "a >= b", "negate flip: {out:?}");
}

#[test]
fn rpn_comparison_constant_operand() {
    // dat <= 10  (the boolless target shape) using a const-syntax operand.
    let out = emit_expr(|p| {
        p.op_binary(&tokens::LESS_EQUAL, None, &var_atom("dat_52"), &const_atom("10"));
    });
    assert_eq!(out, "dat_52 <= 10", "comparison: {out:?}");
}

#[test]
fn rpn_stack_drains_to_empty() {
    let mut p = PrintC::new();
    p.set_output_stream();
    p.op_binary(&tokens::BINARY_PLUS, None, &var_atom("a"), &var_atom("b"));
    assert!(p.is_stack_empty(), "RPN stack not drained after a complete expression");
}

// ---------------------------------------------------------------------------
// w10-enum-render VERIFIER adversarial tests.
//
// Target `PrintC::push_enum_constant_ir` — the enum arm of `pushConstant`
// transcribing C++ `PrintC::pushEnumConstant` (printc.cc:1735-1756).  These
// drive the REAL RPN/`EmitNoMarkup` back-end (`emit_expr`) so the assertion is
// the actual rendered C string, then re-derive the expectation from
// `Datatype::get_matches` + the C++ push order:
//   - flag-OR decomposition (`(A|B|C)`, MSB-first name order),
//   - a single matched flag (no `|`, no parens-from-cat),
//   - a value with a numeric remainder no flag covers (fall back to the raw
//     integer literal — `match_name` empty),
//   - bitwise-complement (`~`),
//   - GENERIC over an arbitrary namemap (no hardcoded flag names/values): the
//     same value through two unrelated enums renders each enum's own names.
//
// C++ oracle: `decompiler/cpp/printc.cc:1735-1756`, `type.cc:1537-1586`.
// ---------------------------------------------------------------------------
mod w10_enum_render {
    use super::*;
    use crate::dtype::{flags, type_metatype, Datatype, DatatypeKind};
    use crate::context::{OpId, VarnodeId};
    use std::collections::BTreeMap;

    /// Build an enum (value -> name) the way `TypeEnum` looks after decode:
    /// metatype TYPE_UINT plus the `enumtype` flag (dtype.rs:5244-5247).
    fn make_enum(size: i32, entries: &[(u64, &str)]) -> Datatype {
        let mut dt = Datatype::new_with_align(size, size, type_metatype::TYPE_UINT);
        dt.flags |= flags::enumtype;
        let mut namemap: BTreeMap<u64, String> = BTreeMap::new();
        for (v, n) in entries {
            namemap.insert(*v, (*n).to_string());
        }
        dt.kind = DatatypeKind::Enum { namemap };
        dt
    }

    /// Render a single enum constant through the live RPN/emit driver.
    fn render_enum(ct: &Datatype, val: u64) -> String {
        emit_expr(|p| {
            p.push_enum_constant_ir(ct, val, OpId::default(), VarnodeId::default());
        })
    }

    /// Flag-OR: 0x2c = 0x20|0x8|0x4 over the enum.xml `flags`-style enum must
    /// render `(FLAG_20|FLAG_8|FLAG_4)` — the MSB-first OR the C++
    /// `pushEnumConstant` emits (one `enum_cat` `|` per gap, names in forward
    /// order, the whole thing parenthesised by the surrounding `&`/`==`).  We
    /// assert the bare expression here; the parens come from the parent op.
    #[test]
    fn flag_or_decomposition_msb_first() {
        let e = make_enum(
            8,
            &[(0x4, "FLAG_4"), (0x8, "FLAG_8"), (0x20, "FLAG_20"), (0x100, "FLAG_100")],
        );
        // Cross-check the data layer drives the render (no hardcoding).
        let rep = e.get_matches(0x2c).unwrap();
        assert_eq!(
            rep.match_name,
            vec!["FLAG_20".to_string(), "FLAG_8".to_string(), "FLAG_4".to_string()],
            "get_matches must yield MSB-first names"
        );
        assert!(!rep.complement && rep.shift_amount == 0);
        assert_eq!(render_enum(&e, 0x2c), "FLAG_20|FLAG_8|FLAG_4");
    }

    /// A single matched flag emits exactly one name — no `|`, no `enum_cat`.
    #[test]
    fn single_flag_no_cat() {
        let e = make_enum(4, &[(0x1, "A"), (0x2, "B"), (0x4, "C")]);
        let rep = e.get_matches(0x4).unwrap();
        assert_eq!(rep.match_name, vec!["C".to_string()]);
        assert_eq!(render_enum(&e, 0x4), "C");
    }

    /// A value with a bit no flag covers has NO representation (`match_name`
    /// empty) and falls back to the raw integer literal — NOT a partial
    /// "names + remainder" mix (C++ pushEnumConstant else-branch, printc.cc:1753).
    #[test]
    fn numeric_remainder_falls_back_to_raw_integer() {
        let e = make_enum(4, &[(0x1, "A"), (0x2, "B"), (0x4, "C")]);
        // 0x10 has no covering flag in {1,2,4} within the 4-byte mask.
        let rep = e.get_matches(0x10).unwrap();
        assert!(rep.match_name.is_empty(), "no representation -> empty match_name");
        // The render is the bare integer (default hex/dec format), no flag names.
        let out = render_enum(&e, 0x10);
        assert!(
            !out.contains('A') && !out.contains('B') && !out.contains('C') && !out.contains('|'),
            "remainder must render as a raw integer, got {out:?}"
        );
        assert_eq!(out, "0x10", "raw integer fallback: {out:?}");
    }

    /// The complement path: a value better represented as `~(flags)` emits a
    /// leading `~` (C++ printc.cc:1744-1745).  For enum3 {EIGHT=8} (size 8) the
    /// value `~8` (= 0xfffffffffffffff7) is `~EIGHT`.
    #[test]
    fn complement_emits_tilde() {
        let e = make_enum(8, &[(0, "ZERO"), (1, "ONE"), (2, "TWO"), (4, "FOUR"), (8, "EIGHT")]);
        let val = 0x8u64 ^ kuna_base::address::calc_mask(8); // ~8 in the 8-byte mask
        let rep = e.get_matches(val).unwrap();
        assert_eq!(rep.match_name, vec!["EIGHT".to_string()]);
        assert!(rep.complement, "the ~ path must be taken");
        assert_eq!(render_enum(&e, val), "~EIGHT");
    }

    /// NO SPECIAL-CASING: the arm is generic over the namemap.  The SAME value
    /// 0x5 through two unrelated enums renders each enum's own names — there is
    /// no hardcoded `FLAG_*`/value/function dependence anywhere in the arm.
    #[test]
    fn generic_over_namemap_no_hardcoding() {
        let red = make_enum(4, &[(0x1, "RED_LO"), (0x4, "RED_HI")]);
        let blue = make_enum(4, &[(0x1, "BLUE_BIT0"), (0x4, "BLUE_BIT2")]);
        // 0x5 = 0x4 | 0x1 in both, but the names differ entirely.
        assert_eq!(render_enum(&red, 0x5), "RED_HI|RED_LO");
        assert_eq!(render_enum(&blue, 0x5), "BLUE_BIT2|BLUE_BIT0");
    }
}

// ---------------------------------------------------------------------------
// w10-printc-body VERIFIER adversarial tests (round 1).
// Target the most fragile transcription points: the postsurround id2
// mirror-back across the two emit_op calls on one stack entry, deep
// non-associative right-nesting (parens at every level + stack drain order),
// and the op_binary negate-flip fallback divergence (C++ throws; Rust
// unwrap_or(tok)).  See docs/rust-port/reviews/w10-printc-body.md.
// ---------------------------------------------------------------------------

/// Postsurround (function-call `( )`) wrapping a lower-precedence binary
/// subexpression.  This is the only RPN path where one stack entry's `id2` is
/// SET by `emit_op` at `visited==1` (openParen) and then READ at `visited==2`
/// (closeParen).  The Rust port clones the entry for each `emit_op` and mirrors
/// `id2` back onto the live stack top; if that mirror is wrong the close paren
/// would be lost/mismatched.  C++ emitOp: postsurround visited==1 -> openParen,
/// visited==2 -> closeParen(print2,id2) (printlanguage.cc:347-357).
#[test]
fn w10_postsurround_call_id2_roundtrips() {
    // foo(a + b): push FUNCTION_CALL, the func-name leaf, then a nested '+'.
    let out = emit_expr(|p| {
        p.push_op(&tokens::FUNCTION_CALL, None);
        p.push_atom(&var_atom("foo"));
        p.push_op(&tokens::BINARY_PLUS, None);
        p.push_atom(&var_atom("a"));
        p.push_atom(&var_atom("b"));
    });
    assert_eq!(out, "foo(a + b)", "postsurround call: {out:?}");
}

/// Deep right-nested non-associative subtraction.  `BINARY_MINUS` is
/// non-associative (printc.cc:41), so each nested `-` on the right operand must
/// be parenthesized — exercising `parentheses` (equal-precedence,
/// non-associative -> true) at every level and the `push_atom` drain `do/while`
/// loop popping multiple completed entries when the final atom lands.
#[test]
fn w10_deep_nonassoc_right_nesting_parenthesizes_each_level() {
    // a - (b - (c - d))
    let out = emit_expr(|p| {
        p.push_op(&tokens::BINARY_MINUS, None);
        p.push_atom(&var_atom("a"));
        p.push_op(&tokens::BINARY_MINUS, None);
        p.push_atom(&var_atom("b"));
        p.push_op(&tokens::BINARY_MINUS, None);
        p.push_atom(&var_atom("c"));
        p.push_atom(&var_atom("d"));
    });
    assert_eq!(out, "a - (b - (c - d))", "deep nonassoc: {out:?}");
    // When the SAME non-assoc token is the nested operator while the outer
    // minus is still at its first stage (visited==0), C++ `parentheses`
    // (Binary arm: equal precedence + NON-associative -> return true,
    // printlanguage.cc:278-287) DOES parenthesize it.  So this push order
    // (outer minus, then inner minus as its left subexpression) prints
    // `(a - b) - c`, matching the C++ emitter.  (Associativity only suppresses
    // parens for an associative token feeding itself, e.g. `a + b + c`.)
    let out = emit_expr(|p| {
        p.push_op(&tokens::BINARY_MINUS, None);
        p.push_op(&tokens::BINARY_MINUS, None);
        p.push_atom(&var_atom("a"));
        p.push_atom(&var_atom("b"));
        p.push_atom(&var_atom("c"));
    });
    assert_eq!(out, "(a - b) - c", "nested non-assoc minus parenthesizes: {out:?}");
}

/// op_binary negate-flip on a token with NO complement.  C++ `opBinary`
/// (printlanguage.cc:556-561) throws `LowlevelError("Could not find fliptoken")`
/// when `tok->negate == 0` under `negatetoken`.  The Rust port uses
/// `token_negate(tok).unwrap_or(tok)` — it silently keeps the ORIGINAL token
/// (and clears the modifier) rather than aborting.  This test PINS the current
/// Rust behavior so a future restoration to the C++ throw is a visible change;
/// it is the divergence recorded as F1 in the verdict (latent: op_binary is not
/// yet IR-driven, so the path is unreachable in production today).
#[test]
fn w10_negate_flip_no_complement_keeps_token_does_not_panic() {
    use crate::printlanguage::modifiers::NEGATETOKEN;
    // BINARY_PLUS has no negate complement (token_negate -> None).
    assert!(crate::printc::token_negate(&tokens::BINARY_PLUS).is_none());
    let out = emit_expr(|p| {
        p.context.set_mod(NEGATETOKEN);
        // C++ would THROW here; Rust keeps '+' and clears the modifier.
        p.op_binary(&tokens::BINARY_PLUS, None, &var_atom("a"), &var_atom("b"));
    });
    assert_eq!(out, "a + b", "no-complement flip falls back to original token: {out:?}");
    // The modifier must be cleared regardless (matches C++ unsetMod ordering).
    let mut p = PrintC::new();
    p.set_output_stream();
    p.context.set_mod(NEGATETOKEN);
    p.op_binary(&tokens::BINARY_PLUS, None, &var_atom("a"), &var_atom("b"));
    assert!(!p.context.is_set(NEGATETOKEN), "negatetoken modifier not cleared");
}

// ===========================================================================
// VERIFIER tests for `rport/w10-float-family` (in-crate: these reach the
// PRIVATE ported logic `absorb_zext` / `op_float_int2float_ir` / the cast-type
// text, none of which is reachable from an integration test).
//
// Oracle: TypeOpFloatInt2Float::absorbZext (typeop.cc:1874) and
// PrintC::opFloatInt2Float (printc.cc:850).
//
//   const Varnode *vn0 = op->getIn(0);
//   if (vn0->isWritten() && vn0->isImplied()) {
//     const PcodeOp *zextOp = vn0->getDef();
//     if (zextOp->code() == CPUI_INT_ZEXT) return zextOp;
//   }
//   return 0;
//
// The hunt-list fragile spots for this item: (1) the AND of BOTH flags
// (isWritten && isImplied) — dropping either gates the wrong way; (2) the
// opcode equality (must be INT_ZEXT, not INT_SEXT or any other extension);
// (3) the def-null robustness (C++ derefs getDef() unguarded after isWritten,
// the Rust uses `?`); (4) the `(floatN)` cast text for a scalar float base.
// ===========================================================================
mod w10_float_family {
    use super::*;
    use crate::dtype::{type_metatype, Datatype};
    use crate::funcdata::Funcdata;
    use crate::printc::{absorb_zext, declarator_parts};
    use crate::context::{ArchContext, TypeOp};
    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use kuna_num::opcodes::OpCode;
    use std::rc::Rc;

    fn build_manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m
    }

    fn build_fd() -> Funcdata {
        let manage = build_manager();
        let glb = Rc::new(ArchContext::new(manage));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x1000_0000, 0x40).unwrap()
    }

    fn ram(fd: &Funcdata) -> Rc<AddrSpace> {
        Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
    }

    fn unk(size: int4) -> Rc<Datatype> {
        Rc::new(Datatype::new(size, type_metatype::TYPE_UNKNOWN))
    }

    fn mk_op(fd: &mut Funcdata, inputs: int4, off: u64, opc: OpCode) -> super::super::OpId {
        let ram = ram(fd);
        let op = fd.new_op(inputs, Address::new(ram, off));
        fd.obank_mut().change_opcode(op, TypeOp::new(opc, 0, format!("{opc:?}")));
        op
    }

    /// Build a FLOAT_INT2FLOAT op whose in0 is the (written) output of a
    /// definer op with opcode `def_opc`; the produced varnode's implied flag is
    /// `implied`.  Returns the (i2f op, definer op).
    fn build_i2f_over(
        fd: &mut Funcdata,
        def_opc: OpCode,
        implied: bool,
    ) -> (super::super::OpId, super::super::OpId) {
        let r = ram(fd);
        // The definer op (e.g. INT_ZEXT) producing a written varnode.
        let defop = mk_op(fd, 1, 0x10, def_opc);
        let src = fd.new_varnode(4, &Address::new(Rc::clone(&r), 0x200), Some(unk(4)));
        fd.op_set_input(defop, src, 0).unwrap();
        let widened = fd.new_varnode(8, &Address::new(Rc::clone(&r), 0x300), Some(unk(8)));
        fd.op_set_output(defop, widened).unwrap();
        // op_set_output marks `widened` written; re-fetch its id (set_def may
        // remap) from the definer's output.
        let widened = fd.obank().get(defop).unwrap().get_out().unwrap();
        if implied {
            fd.vbank_mut().get_mut(widened).unwrap().set_implied();
        }
        // The FLOAT_INT2FLOAT reading `widened` in slot 0.
        let i2f = mk_op(fd, 1, 0x20, OpCode::CPUI_FLOAT_INT2FLOAT);
        fd.op_set_input(i2f, widened, 0).unwrap();
        let out = fd.new_varnode(8, &Address::new(r, 0x400), Some(unk(8)));
        fd.op_set_output(i2f, out).unwrap();
        (i2f, defop)
    }

    /// in0 is an implied, written INT_ZEXT output -> absorb (return the ZEXT).
    #[test]
    fn absorb_zext_positive_implied_written_intzext() {
        let mut fd = build_fd();
        let (i2f, zext) = build_i2f_over(&mut fd, OpCode::CPUI_INT_ZEXT, true);
        assert_eq!(
            absorb_zext(&fd, i2f),
            Some(zext),
            "implied+written INT_ZEXT must be absorbed"
        );
    }

    /// NOT implied (but written INT_ZEXT) -> NO absorption.  C++ requires BOTH
    /// isWritten() AND isImplied(); dropping the implied check is a finding.
    #[test]
    fn absorb_zext_negative_not_implied() {
        let mut fd = build_fd();
        let (i2f, _zext) = build_i2f_over(&mut fd, OpCode::CPUI_INT_ZEXT, false);
        assert_eq!(
            absorb_zext(&fd, i2f),
            None,
            "a written-but-not-implied INT_ZEXT must NOT be absorbed"
        );
    }

    /// Implied + written but the definer is INT_SEXT (sign-extend), not
    /// INT_ZEXT -> NO absorption.  The opcode equality must be exact: a
    /// sign-extension is a different conversion the cast cannot silently absorb.
    #[test]
    fn absorb_zext_negative_wrong_opcode_intsext() {
        let mut fd = build_fd();
        let (i2f, _def) = build_i2f_over(&mut fd, OpCode::CPUI_INT_SEXT, true);
        assert_eq!(
            absorb_zext(&fd, i2f),
            None,
            "an INT_SEXT (not INT_ZEXT) must NOT be absorbed"
        );
    }

    /// in0 is a free (un-written) input varnode -> NO absorption (isWritten()
    /// is false, so getDef() is never reached).  This is also the def-null
    /// robustness boundary: C++ would not deref getDef() here either.
    #[test]
    fn absorb_zext_negative_free_input() {
        let mut fd = build_fd();
        let r = ram(&fd);
        let i2f = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_FLOAT_INT2FLOAT);
        let free_in = fd.new_varnode(8, &Address::new(Rc::clone(&r), 0x500), Some(unk(8)));
        // A free varnode marked implied (implied alone must not trigger absorb).
        fd.vbank_mut().get_mut(free_in).unwrap().set_implied();
        fd.op_set_input(i2f, free_in, 0).unwrap();
        let out = fd.new_varnode(8, &Address::new(r, 0x600), Some(unk(8)));
        fd.op_set_output(i2f, out).unwrap();
        assert_eq!(
            absorb_zext(&fd, i2f),
            None,
            "a free (un-written) input must NOT be absorbed even if implied"
        );
    }

    /// The cast-type text for a scalar `floatN` base is exactly its display
    /// name, no modifiers — `push_cast_type` builds `(front,back)` =
    /// `("float8","")` -> the `(float8)` half of the cast.  A trailing `*`/`[]`
    /// here would corrupt the rendered cast.
    #[test]
    fn cast_type_text_scalar_float_is_display_name() {
        let mut t = Datatype::new_with_align(8, -1, type_metatype::TYPE_FLOAT);
        t.name = "float8".to_string();
        t.display_name = "float8".to_string();
        let t = Rc::new(t);
        let (front, back) = declarator_parts(&t, crate::printc::RealTypeCtx::OFF);
        assert_eq!(front, "float8");
        assert_eq!(back, "");
        // float4 likewise (the conversion-source-width family).
        let mut t4 = Datatype::new_with_align(4, -1, type_metatype::TYPE_FLOAT);
        t4.name = "float4".to_string();
        t4.display_name = "float4".to_string();
        let (f4, b4) = declarator_parts(&Rc::new(t4), crate::printc::RealTypeCtx::OFF);
        assert_eq!((f4.as_str(), b4.as_str()), ("float4", ""));
    }
}

// ===========================================================================
// VERIFIER adversarial tests for `rport/w10-printc-cast-render` (round 1).
//
// Oracle: PrintC::opTypeCast (printc.cc:468):
//
//   Datatype *dt = op->getOut()->getHighTypeDefFacing();
//   if (dt->isPointerToArray()) { ... addressof ... }      // STUB (not these)
//   if (!option_nocasts) { pushOp(&typecast,op); pushType(dt); }
//   pushVn(op->getIn(0),op,mods);
//
// shared by opCast / opFloatFloat2Float / opFloatTrunc (printc.hh:332-341).
//
// These tests reach the PRIVATE `op_type_cast_ir` end-to-end (build a real op
// with a typed output varnode, drive the routine, capture the emitted text) so
// they pin the THREE things the diff must get right and nothing else:
//   (1) FAITHFULNESS — the target type spelling comes from the OUTPUT varnode's
//       def-facing type (`op->getOut()->getHighTypeDefFacing()`), NOT a
//       hardcoded / opcode-keyed string: the SAME op renders a different cast
//       text when only its output type changes;
//   (2) PARENTHESIZATION / OPERAND RECURSION — the cast is a `presurround`
//       op-token (prec 2): a lower-precedence operand subexpression (`a + b`)
//       MUST be parenthesized `(T)(a + b)`, an atom MUST NOT (`(T)k`);
//   (3) the `!option_nocasts` gate — with nocasts the `(T)` is suppressed and
//       only the operand flows through.
// The fragile spot here is the type-name plumbing (a hardcode would pass a
// single fixture but fail test (1)'s two-type contrast) and the operand
// precedence (the cast is presurround, not a prefix unary).
// ===========================================================================
mod w10_printc_cast_render {
    use super::*;
    use crate::dtype::{type_metatype, Datatype};
    use crate::funcdata::Funcdata;
    use crate::context::{ArchContext as ContextArch, TypeOp};
    use kuna_base::address::Address;
    use kuna_base::error::{KunaError, KunaResult};
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use kuna_num::opcodes::OpCode;
    use kuna_sleigh::globalcontext::ContextInternal;
    use kuna_sleigh::loadimage::LoadImage;
    use kuna_sleigh::sleigh::Sleigh;
    use std::rc::Rc;

    /// A minimal LoadImage so a bare `architecture::Architecture` can be built
    /// (the render `arch` arg is never dereferenced for a constant operand).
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

    fn bare_arch() -> crate::architecture::Architecture {
        crate::architecture::Architecture::new(
            "t",
            Sleigh::new(Box::new(DummyImg), Box::new(ContextInternal::new())),
        )
    }

    fn build_manager() -> AddrSpaceManager {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        m.insert_space(Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        )))
        .unwrap();
        m
    }

    fn build_fd() -> Funcdata {
        let glb = Rc::new(ContextArch::new(build_manager()));
        let ram = Rc::clone(glb.manage().get_space_by_name("ram").unwrap());
        let addr = Address::new(ram, 0x1000);
        Funcdata::new("func", "func", glb, addr, 0x1000_0000, 0x40).unwrap()
    }

    fn ram(fd: &Funcdata) -> Rc<AddrSpace> {
        Rc::clone(fd.get_arch().manage().get_space_by_name("ram").unwrap())
    }

    /// A named base type whose `display_name` is `nm` (what `(nm)` must spell).
    fn named(nm: &str, size: int4, meta: type_metatype) -> Rc<Datatype> {
        let mut t = Datatype::new_with_align(size, -1, meta);
        t.name = nm.to_string();
        t.display_name = nm.to_string();
        Rc::new(t)
    }

    fn mk_op(fd: &mut Funcdata, inputs: int4, off: u64, opc: OpCode) -> super::super::OpId {
        let r = ram(fd);
        let op = fd.new_op(inputs, Address::new(r, off));
        fd.obank_mut().change_opcode(op, TypeOp::new(opc, 0, format!("{opc:?}")));
        op
    }

    #[path = "pointer_assignments.rs"]
    mod pointer_assignments;

    #[path = "rust_integer_assignments.rs"]
    mod rust_integer_assignments;

    #[path = "rust_wrapping_arithmetic.rs"]
    mod rust_wrapping_arithmetic;

    #[path = "carmel_words.rs"]
    mod carmel_words;

    #[path = "rust_niche_option.rs"]
    mod rust_niche_option;

    #[path = "rust_boolean_conversions.rs"]
    mod rust_boolean_conversions;

    #[path = "rust_store_width.rs"]
    mod rust_store_width;

    #[path = "scalar_call_results.rs"]
    mod scalar_call_results;

    #[path = "call_argument_extensions.rs"]
    mod call_argument_extensions;

    #[path = "opaque_operations.rs"]
    mod opaque_operations;

    #[path = "stack_alloc_counts.rs"]
    mod stack_alloc_counts;

    /// Build a 1-input cast op (`opc`) whose in0 is a constant `k` (renders as a
    /// literal, deterministic) and whose OUTPUT carries the data-type `out_ty`.
    fn build_cast_over_const(
        fd: &mut Funcdata,
        opc: OpCode,
        k: u64,
        out_ty: Rc<Datatype>,
    ) -> super::super::OpId {
        let r = ram(fd);
        let op = mk_op(fd, 1, 0x20, opc);
        let cst = fd.new_constant(8, k);
        fd.op_set_input(op, cst, 0).unwrap();
        let out = fd.new_varnode(out_ty.get_size(), &Address::new(r, 0x400), Some(out_ty));
        fd.op_set_output(op, out).unwrap();
        op
    }

    /// Drive the PRIVATE `op_type_cast_ir` on a fresh PrintC and return the text.
    /// The render `arch` is a throwaway bare `architecture::Architecture`: the
    /// constant-operand cast path never dereferences it (it only flows to
    /// `push_vn_explicit_ir`, whose constant arm ignores `arch`).
    fn render_cast(fd: &Funcdata, op: super::super::OpId, nocasts: bool) -> String {
        let arch = bare_arch();
        let mut p = PrintC::new();
        p.set_no_cast_printing(nocasts);
        p.set_output_stream();
        p.op_type_cast_ir(fd, &arch, op);
        p.emit_mut().output_str().to_string()
    }

    #[test]
    fn narrowed_float_bit_literals_fit_the_rust_word() {
        let mut fd = build_fd();
        let input = fd.new_constant(8, 0x1_0000_0001);
        let op = mk_op(&mut fd, 2, 0x20, OpCode::CPUI_SUBPIECE);
        let mut printer = PrintC::new();
        printer.set_name("rust");
        printer.set_output_stream();
        printer.op_bit_transfer_ir(&fd, &bare_arch(), op, crate::kuna_bitcast::Transfer {
            input, target: named("float", 4, type_metatype::TYPE_FLOAT), size: 4, to_float: true, source_pointer: false,
        });
        assert_eq!(printer.emit_mut().output_str(), "f32::from_bits(0x1u32)");
    }

    #[test]
    fn float_slices_preserve_bits_in_c_and_rust() {
        let mut cases = Vec::new();
        for source_meta in [
            type_metatype::TYPE_UINT,
            type_metatype::TYPE_INT,
            type_metatype::TYPE_UNKNOWN,
            type_metatype::TYPE_FLOAT,
        ] {
            let mut context = ContextArch::new(build_manager());
            let types = Rc::new(crate::dtype::TypeFactoryImpl::new());
            types.set_max_basetype_size(8);
            types.set_default_alignment_map();
            types.set_size_of_int(4);
            types.set_size_of_float(4);
            types.set_size_of_long_long(8);
            types.set_size_of_double(8);
            types.set_core_type("uint4", 4, type_metatype::TYPE_UINT, false).unwrap();
            types.set_core_type("uint8", 8, type_metatype::TYPE_UINT, false).unwrap();
            types.cache_core_types().unwrap();
            context.types = Some(types);
            let ram = context.manage().get_space_by_name("ram").unwrap().clone();
            let mut fd = Funcdata::new(
                "f",
                "f",
                Rc::new(context),
                Address::new(ram.clone(), 0x1000),
                0x1000,
                0x40,
            )
            .unwrap();
            let source = fd.new_varnode(
                8,
                &Address::new(ram.clone(), 0x400),
                Some(named("word", 8, source_meta)),
            );
            let op = mk_op(&mut fd, 2, 0x20, OpCode::CPUI_SUBPIECE);
            fd.op_set_input(op, source, 0).unwrap();
            let output = fd.new_varnode(
                4,
                &Address::new(ram, 0x500),
                Some(named("float", 4, type_metatype::TYPE_FLOAT)),
            );
            fd.op_set_output(op, output).unwrap();
            fd.set_high_level();
            let high = fd.vbank().get(source).unwrap().get_high().unwrap();
            fd.high_bank_mut()
                .get_mut(high)
                .unwrap()
                .set_kuna_name("workspace");
            for offset in 0..=4 {
                let shift = fd.new_constant(4, offset);
                fd.op_set_input(op, shift, 1).unwrap();
                assert!(crate::p9_emit::kuna_floatslice::recognize(&fd, op).is_some());
                for language in ["c", "rust"] {
                    for nocasts in [false, true] {
                        let mut printer = PrintC::new();
                        printer.set_name(language);
                        printer.rt_ctx.lang = printer.out_lang;
                        printer.rt_ctx.enabled = true;
                        printer.rt_ctx.ctypes = true;
                        printer.set_no_cast_printing(nocasts);
                        printer.set_output_stream();
                        printer.op_push_ir(&fd, &bare_arch(), op, None);
                        let text = printer.emit_mut().output_str();
                        assert_eq!(text.matches("workspace").count(), 1, "{text}");
                        assert!(!text.contains("SUB84"), "{text}");
                        if language == "c" {
                            assert!(
                                text.starts_with("((union { unsigned int from; float to; })"),
                                "{text}"
                            );
                        } else {
                            assert!(text.starts_with("f32::from_bits("), "{text}");
                        }
                        if offset != 0 {
                            assert!(text.contains(">>"), "{text}");
                        }
                        if source_meta == type_metatype::TYPE_FLOAT {
                            assert!(
                                text.contains(if language == "c" {
                                    "double from"
                                } else {
                                    "to_bits()"
                                }),
                                "{text}"
                            );
                        }
                        if !nocasts {
                            cases.push((source_meta, offset, language, text.to_owned()));
                        }
                    }
                }
            }
            for offset in [5, u64::MAX] {
                let shift = fd.new_constant(8, offset);
                fd.op_set_input(op, shift, 1).unwrap();
                assert!(crate::p9_emit::kuna_floatslice::recognize(&fd, op).is_none());
            }
            let zero = fd.new_constant(4, 0);
            fd.op_set_input(op, zero, 1).unwrap();
            fd.vbank_mut().get_mut(output).unwrap().update_type(named(
                "word",
                4,
                type_metatype::TYPE_UINT,
            ));
            assert!(crate::p9_emit::kuna_floatslice::recognize(&fd, op).is_none());
            fd.vbank_mut().get_mut(output).unwrap().update_type(named(
                "float",
                4,
                type_metatype::TYPE_FLOAT,
            ));
            fd.op_set_opcode_code(op, OpCode::CPUI_FLOAT_FLOAT2FLOAT);
            assert!(crate::p9_emit::kuna_floatslice::recognize(&fd, op).is_none());
        }
        execute_float_slice_expressions(&cases);
    }

    #[test]
    fn implied_untyped_float_slices_skip_only_untyped_call_results() {
        for producer in [OpCode::CPUI_LOAD, OpCode::CPUI_CALL] {
            let mut context = ContextArch::new(build_manager());
            let types = Rc::new(crate::dtype::TypeFactoryImpl::new());
            types.set_max_basetype_size(8);
            types.set_default_alignment_map();
            types.set_size_of_int(4);
            types.set_size_of_float(4);
            types.set_size_of_long_long(8);
            types.set_size_of_double(8);
            types.set_core_type("uint4", 4, type_metatype::TYPE_UINT, false).unwrap();
            types.set_core_type("uint8", 8, type_metatype::TYPE_UINT, false).unwrap();
            types.cache_core_types().unwrap();
            context.types = Some(types);
            let ram = context.manage().get_space_by_name("ram").unwrap().clone();
            let mut fd = Funcdata::new(
                "f",
                "f",
                Rc::new(context),
                Address::new(ram.clone(), 0x1000),
                0x1000,
                0x40,
            )
            .unwrap();
            let def = mk_op(&mut fd, 1, 0x10, producer);
            let pointer = fd.new_constant(8, 0x2000);
            fd.op_set_input(def, pointer, 0).unwrap();
            let source = fd.new_varnode(
                8,
                &Address::new(ram.clone(), 0x400),
                Some(named("undefined8", 8, type_metatype::TYPE_UNKNOWN)),
            );
            fd.op_set_output(def, source).unwrap();
            fd.vbank_mut().get_mut(source).unwrap().set_implied();
            let op = mk_op(&mut fd, 2, 0x20, OpCode::CPUI_SUBPIECE);
            fd.op_set_input(op, source, 0).unwrap();
            let zero = fd.new_constant(4, 0);
            fd.op_set_input(op, zero, 1).unwrap();
            let output = fd.new_varnode(
                4,
                &Address::new(ram, 0x500),
                Some(named("float", 4, type_metatype::TYPE_FLOAT)),
            );
            fd.op_set_output(op, output).unwrap();
            fd.set_high_level();
            assert_eq!(
                crate::p9_emit::kuna_floatslice::recognize(&fd, op).is_some(),
                producer == OpCode::CPUI_LOAD
            );
        }
    }

    fn execute_float_slice_expressions(cases: &[(type_metatype, u64, &str, String)]) {
        use super::linux_host::OnLinux;
        use std::process::Command;
        let stem = std::env::temp_dir().join(format!(
            "kuna-float-slices-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for language in ["c", "rust"] {
            let mut functions = String::new();
            let mut checks = String::new();
            for (index, (meta, offset, _, expression)) in
                cases.iter().filter(|c| c.2 == language).enumerate()
            {
                if language == "c" {
                    let ty = match meta {
                        type_metatype::TYPE_FLOAT => "double",
                        type_metatype::TYPE_INT => "long long",
                        _ => "unsigned long long",
                    };
                    functions.push_str(&format!("static uint32_t extract{index}(uint64_t raw) {{ {ty} workspace; memcpy(&workspace,&raw,8); float value={expression}; uint32_t bits; memcpy(&bits,&value,4); return bits; }}\n"));
                    checks.push_str(&format!(
                        "if(extract{index}(raw)!=(uint32_t)(raw>>{})) return 1;\n",
                        offset * 8
                    ));
                } else {
                    let input = match meta {
                        type_metatype::TYPE_FLOAT => "f64::from_bits(raw)",
                        type_metatype::TYPE_INT => "raw as i64",
                        _ => "raw",
                    };
                    functions.push_str(&format!("fn extract{index}(raw:u64)->u32 {{ let workspace={input}; ({expression}).to_bits() }}\n"));
                    checks.push_str(&format!(
                        "assert_eq!(extract{index}(raw),(raw>>{}) as u32);\n",
                        offset * 8
                    ));
                }
            }
            let source = if language == "c" {
                format!("#include <stdint.h>\n#include <string.h>\ntypedef unsigned int uint; typedef unsigned long ulong; typedef unsigned long long ulonglong;\n{functions}\nint main(void) {{ uint64_t samples[]={{0,~0ULL,0x8000000000000000ULL,0x3f80000040000000ULL,0x7ff8123456789abcULL,0x0123456789abcdefULL}}; for(unsigned i=0;i<6;++i) {{ uint64_t raw=samples[i]; {checks} }} return 0; }}")
            } else {
                format!("{functions}\nfn main() {{ for raw in [0u64,u64::MAX,0x8000000000000000,0x3f80000040000000,0x7ff8123456789abc,0x0123456789abcdef] {{ {checks} }} }}")
            };
            let file = stem.with_extension(if language == "c" { "c" } else { "rs" });
            std::fs::write(&file, source).unwrap();
            let compilers: &[&str] = if language == "c" {
                &["gcc", "clang"]
            } else {
                &["rustc"]
            };
            for compiler in compilers {
                if Command::new(compiler).arg("--version").on_linux().output().is_err() {
                    continue;
                }
                for optimized in [false, true] {
                    let executable = stem.with_extension("exe");
                    let mut command = Command::new(compiler);
                    if language == "c" {
                        command.args([
                            "-std=c11",
                            "-Wall",
                            "-Wextra",
                            "-Werror",
                            if optimized { "-O2" } else { "-O0" },
                        ]);
                    } else {
                        command.args([
                            "--crate-name",
                            "float_slices",
                            "-C",
                            if optimized {
                                "opt-level=2"
                            } else {
                                "opt-level=0"
                            },
                        ]);
                    }
                    let built = command
                        .arg(&file)
                        .arg("-o")
                        .arg(&executable)
                        .on_linux()
                        .output()
                        .unwrap();
                    assert!(
                        built.status.success(),
                        "{compiler}: {}",
                        String::from_utf8_lossy(&built.stderr)
                    );
                    assert!(
                        Command::new(&executable).on_linux().status().unwrap().success(),
                        "{compiler} optimized={optimized}"
                    );
                    std::fs::remove_file(executable).unwrap();
                }
            }
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn aggregate_storage_cast_rejects_value_conversions_and_mismatched_widths() {
        use crate::dtype::{DatatypeKind, TypeField};
        let mut record = Datatype::new(8, type_metatype::TYPE_STRUCT);
        record.name = "words".into();
        record.display_name = "words".into();
        let word = named("unsigned int", 4, type_metatype::TYPE_UINT);
        record.kind = DatatypeKind::Struct {
            field: vec![TypeField::new(0, 0, "low", word.clone()), TypeField::new(1, 4, "high", word)],
            bitfield: vec![],
        };
        let record = Rc::new(record);
        for (opcode, width, allowed) in [
            (OpCode::CPUI_CAST, 8, true),
            (OpCode::CPUI_CAST, 4, false),
            (OpCode::CPUI_FLOAT_INT2FLOAT, 8, false),
            (OpCode::CPUI_COPY, 8, false),
        ] {
            let mut fd = build_fd();
            let op = mk_op(&mut fd, 1, 0x20, opcode);
            let input = fd.new_varnode(width, &Address::new(ram(&fd), 0x400), Some(named("unsigned long", width, type_metatype::TYPE_UINT)));
            let output = fd.new_varnode(8, &Address::new(ram(&fd), 0x408), Some(record.clone()));
            fd.op_set_input(op, input, 0).unwrap();
            fd.op_set_output(op, output).unwrap();
            assert_eq!(crate::kuna_aggregatecast::storage_transfer(&fd, op).is_some(), allowed);
        }
        let mut fd = build_fd();
        let op = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_CAST);
        let input = fd.new_constant(8, 0);
        fd.vbank_mut().get_mut(input).unwrap().update_type(record);
        let output = fd.new_varnode(8, &Address::new(ram(&fd), 0x408), Some(named("unsigned long", 8, type_metatype::TYPE_UINT)));
        fd.op_set_input(op, input, 0).unwrap();
        fd.op_set_output(op, output).unwrap();
        assert!(crate::kuna_aggregatecast::storage_transfer(&fd, op).is_none());
    }

    #[test]
    fn integer_facing_truncations_read_the_declared_float_bits() {
        for size in [4, 8] {
            let manage = build_manager();
            let mut context = ContextArch::new(manage);
            let types = Rc::new(crate::dtype::TypeFactoryImpl::new());
            types.set_max_basetype_size(8);
            types.set_default_alignment_map();
            types.set_size_of_int(4);
            types.set_size_of_float(4);
            types.set_size_of_long_long(8);
            types.set_size_of_double(8);
            context.types = Some(types);
            let space = Rc::clone(context.manage().get_space_by_name("ram").unwrap());
            let mut fd = Funcdata::new(
                "func",
                "func",
                Rc::new(context),
                Address::new(Rc::clone(&space), 0x1000),
                0x1000,
                0x40,
            )
            .unwrap();
            let source = fd.new_varnode(
                size,
                &Address::new(Rc::clone(&space), 0x400),
                Some(named("word", size, type_metatype::TYPE_UINT)),
            );
            let float = fd.new_varnode(
                size,
                &Address::new(Rc::clone(&space), 0x408),
                Some(named(
                    if size == 4 { "float" } else { "double" },
                    size,
                    type_metatype::TYPE_FLOAT,
                )),
            );
            let op = mk_op(&mut fd, 2, 0x20, OpCode::CPUI_SUBPIECE);
            fd.op_set_input(op, source, 0).unwrap();
            let offset = fd.new_constant(4, 0);
            fd.op_set_input(op, offset, 1).unwrap();
            let output = fd.new_varnode(
                2,
                &Address::new(space, 0x410),
                Some(named("short", 2, type_metatype::TYPE_INT)),
            );
            fd.op_set_output(op, output).unwrap();
            fd.set_high_level();
            let first = fd.vbank().get(source).unwrap().get_high().unwrap();
            let second = fd.vbank().get(float).unwrap().get_high().unwrap();
            let mut writes = Vec::new();
            fd.with_high_split(|bank, ctx| {
                bank.merge_internal(first, second, false, ctx, &mut |vn, high, group| {
                    writes.push((vn, high, group))
                })
            })
            .unwrap();
            for (vn, high, group) in writes {
                fd.vbank_mut().get_mut(vn).unwrap().set_high(high, group);
            }
            fd.high_bank_mut()
                .get_mut(first)
                .unwrap()
                .set_kuna_name("workspace");
            assert_eq!(
                fd.vn_type_read_facing(source, op).get_metatype(),
                type_metatype::TYPE_UINT
            );
            assert_eq!(
                super::super::declared_variable_type(&fd, source)
                    .unwrap()
                    .get_metatype(),
                type_metatype::TYPE_FLOAT
            );
            let mut arch = bare_arch();
            assert!(crate::kuna_bitcast::truncated_float_storage(&fd, op).is_some());
            for lang in ["c", "rust"] {
                let mut printer = PrintC::new();
                printer.set_name(lang);
                printer.set_output_stream();
                printer.op_push_ir(&fd, &arch, op, None);
                let text = printer.emit_mut().output_str();
                if lang == "c" {
                    let expected = format!(
                        "(short)((union {{ {} from; {} to; }}){{ .from = workspace }}).to",
                        if size == 4 { "float" } else { "double" },
                        if size == 4 { "unsigned int" } else { "unsigned long long" }
                    );
                    assert_eq!(text, expected);
                    let float = if size == 4 { "float" } else { "double" };
                    let word = if size == 4 {
                        "unsigned int"
                    } else {
                        "unsigned long long"
                    };
                    let program = format!("#include <string.h>\nshort extract({float} workspace) {{ return {text}; }}\nint main(void) {{ {word} samples[]={{511,8183,16350,32768,65535}}; for(unsigned i=0;i<5;++i) {{ {float} workspace; memcpy(&workspace,&samples[i],sizeof workspace); int want=(int)(samples[i]&65535); if(want>=32768) want-=65536; if(extract(workspace)!=want) return 1; }} return 0; }}\n");
                    for compiler in ["gcc", "clang"] {
                        if std::process::Command::new(compiler)
                            .arg("--version")
                            .output()
                            .is_err()
                        {
                            continue;
                        }
                        for optimization in ["-O0", "-O2"] {
                            let nonce = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap()
                                .as_nanos();
                            let file = std::env::temp_dir()
                                .join(format!("kuna-float-trunc-{}-{nonce}.c", std::process::id()));
                            let executable = file.with_extension("exe");
                            std::fs::write(&file, &program).unwrap();
                            let built = std::process::Command::new(compiler)
                                .args(["-std=c11", "-Wall", "-Wextra", "-Werror", optimization])
                                .arg(&file)
                                .arg("-o")
                                .arg(&executable)
                                .output()
                                .unwrap();
                            assert!(
                                built.status.success(),
                                "{compiler} {optimization}: {}",
                                String::from_utf8_lossy(&built.stderr)
                            );
                            assert!(
                                std::process::Command::new(&executable)
                                    .status()
                                    .unwrap()
                                    .success(),
                                "{compiler} {optimization} size {size}: {text}"
                            );
                            std::fs::remove_file(file).unwrap();
                            std::fs::remove_file(executable).unwrap();
                        }
                    }
                } else {
                    assert!(text.contains(".to_bits()"), "{text}");
                    assert_eq!(text.matches("workspace").count(), 1, "{text}");
                }
            }
            let offset = fd.new_constant(4, 1);
            fd.op_set_input(op, offset, 1).unwrap();
            let mut printer = PrintC::new();
            printer.set_output_stream();
            printer.op_push_ir(&fd, &arch, op, None);
            let text = printer.emit_mut().output_str();
            assert!(text.starts_with("SUB"), "{text}");
            assert!(!text.contains("union"), "{text}");
            let lane = fd.new_constant(4, 2);
            fd.op_set_input(op, lane, 1).unwrap();
            let mut printer = PrintC::new();
            printer.set_output_stream();
            printer.op_push_ir(&fd, &arch, op, None);
            let text = printer.emit_mut().output_str();
            let expected = format!(
                "(short)(((union {{ {} from; {} to; }}){{ .from = workspace }}).to >> 0x10)",
                if size == 4 { "float" } else { "double" },
                if size == 4 { "unsigned int" } else { "unsigned long long" }
            );
            assert_eq!(text, expected);
            let zero = fd.new_constant(4, 0);
            fd.op_set_input(op, zero, 1).unwrap();
            fd.vbank_mut().get_mut(source).unwrap().update_type(named(
                "float",
                size,
                type_metatype::TYPE_FLOAT,
            ));
            let integer = fd.vbank_mut().get_mut(float).unwrap();
            integer.update_type(named("word", size, type_metatype::TYPE_UINT));
            integer.set_flags_pub(crate::varnode::varnode_flags::typelock);
            assert_eq!(
                super::super::declared_variable_type(&fd, source)
                    .unwrap()
                    .get_metatype(),
                type_metatype::TYPE_UINT
            );
            let mut printer = PrintC::new();
            printer.set_output_stream();
            printer.op_push_ir(&fd, &arch, op, None);
            let text = printer.emit_mut().output_str();
            assert!(text.starts_with("SUB"), "{text}");
            assert!(!text.contains("union"), "{text}");
        }
    }

    #[test]
    fn a_whole_struct_edge_does_not_append_its_single_field() {
        use crate::dtype::{DatatypeKind, TypeField};
        let types = crate::dtype::TypeFactoryImpl::new();
        let mut record = Datatype::new_with_align(8, 8, type_metatype::TYPE_STRUCT);
        record.name = "SingleDouble".into();
        record.id = Datatype::hash_name(&record.name);
        record.flags |= crate::dtype::flags::needs_resolution;
        record.kind = DatatypeKind::Struct {
            field: vec![TypeField::new(0, 0, "d", named("double", 8, type_metatype::TYPE_FLOAT))],
            bitfield: vec![],
        };
        let record = Rc::new(record);
        for whole in [true, false] {
            let mut fd = build_fd();
            let op = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_COPY);
            let input = fd.new_varnode(8, &Address::new(ram(&fd), 0x400), Some(record.clone()));
            fd.op_set_input(op, input, 0).unwrap();
            let resolution = if whole {
                crate::unionresolve::ResolvedUnion::new(record.clone())
            } else {
                crate::unionresolve::ResolvedUnion::new_field(record.clone(), 0, &types).unwrap()
            };
            fd.set_union_field(&record, op, 0, resolution);
            let mut printer = PrintC::new();
            printer.set_output_stream();
            let emitted = printer.push_partial_symbol_ir(
                &fd, &bare_arch(), "x", record.clone(), 0, 8, input, op, 0, true,
            );
            let field = !whole;
            assert_eq!(emitted, field, "whole={whole}");
            assert_eq!(printer.emit_mut().output_str(), if field { "x.d" } else { "" });
        }
    }

    #[test]
    fn a_nested_struct_walk_stops_at_the_resolved_edge_type() {
        use crate::dtype::{DatatypeKind, TypeField};
        let types = crate::dtype::TypeFactoryImpl::new();
        let mut inner = Datatype::new_with_align(8, 8, type_metatype::TYPE_STRUCT);
        inner.name = "InnerDouble".into();
        inner.id = Datatype::hash_name(&inner.name);
        inner.flags |= crate::dtype::flags::needs_resolution;
        inner.kind = DatatypeKind::Struct {
            field: vec![TypeField::new(0, 0, "d", named("double", 8, type_metatype::TYPE_FLOAT))],
            bitfield: vec![],
        };
        let mut outer = Datatype::new_with_align(8, 8, type_metatype::TYPE_STRUCT);
        outer.name = "OuterDouble".into();
        outer.id = Datatype::hash_name(&outer.name);
        outer.flags |= crate::dtype::flags::needs_resolution;
        outer.kind = DatatypeKind::Struct {
            field: vec![TypeField::new(0, 0, "a", Rc::new(inner))], bitfield: vec![],
        };
        let outer = Rc::new(outer);
        let mut fd = build_fd();
        let op = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_COPY);
        let input = fd.new_varnode(8, &Address::new(ram(&fd), 0x400), Some(outer.clone()));
        fd.op_set_input(op, input, 0).unwrap();
        let resolution = crate::unionresolve::ResolvedUnion::new_field(outer.clone(), 0, &types).unwrap();
        fd.set_union_field(&outer, op, 0, resolution);
        let mut printer = PrintC::new();
        printer.set_output_stream();
        assert!(printer.push_partial_symbol_ir(
            &fd, &bare_arch(), "x", outer.clone(), 0, 8, input, op, 0, true,
        ));
        assert_eq!(printer.emit_mut().output_str(), "x.a");
    }

    #[test]
    fn integer_storage_view_overrides_a_float_declaration() {
        let mut context = ContextArch::new(build_manager());
        context.stack_views = true;
        let types = Rc::new(crate::dtype::TypeFactoryImpl::new());
        types.set_size_of_int(4);
        types.set_size_of_float(4);
        context.types = Some(Rc::clone(&types));
        let space = Rc::clone(context.manage().get_space_by_name("ram").unwrap());
        let mut fd = Funcdata::new("func", "func", Rc::new(context), Address::new(Rc::clone(&space), 0x1000), 0x1000, 0x40).unwrap();
        let source = fd.new_varnode(4, &Address::new(Rc::clone(&space), 0x400), Some(named("float", 4, type_metatype::TYPE_FLOAT)));
        let op = mk_op(&mut fd, 2, 0x20, OpCode::CPUI_SUBPIECE);
        fd.op_set_input(op, source, 0).unwrap();
        let offset = fd.new_constant(4, 0);
        fd.op_set_input(op, offset, 1).unwrap();
        let output = fd.new_varnode(2, &Address::new(space, 0x410), Some(named("short", 2, type_metatype::TYPE_INT)));
        fd.op_set_output(op, output).unwrap();
        let mut backing = Datatype::new_with_align(4, 4, type_metatype::TYPE_UNION);
        backing.name = "stack_views_test".to_owned();
        backing.display_name = backing.name.clone();
        backing.id = Datatype::hash_name(&backing.name);
        backing.flags |= crate::dtype::flags::needs_resolution;
        backing.kind = crate::dtype::DatatypeKind::Union { field: vec![
            crate::dtype::TypeField::new(0, 0, "word", named("unsigned int", 4, type_metatype::TYPE_UINT)),
            crate::dtype::TypeField::new(1, 0, "floating", named("float", 4, type_metatype::TYPE_FLOAT)),
        ] };
        let backing = Rc::new(backing);
        fd.set_high_level();
        let high = fd.vbank().get(source).unwrap().get_high().unwrap();
        let named = fd.high_bank_mut().get_mut(high).unwrap();
        named.set_kuna_name("workspace");
        named.set_symbol_type(Rc::clone(&backing));
        named.set_symbol_offset(0);
        let resolution = crate::unionresolve::ResolvedUnion::new_field(Rc::clone(&backing), 0, types.as_ref()).unwrap();
        fd.set_union_field(&backing, op, 0, resolution);
        assert_eq!(super::super::declared_variable_type(&fd, source).unwrap().get_metatype(), type_metatype::TYPE_FLOAT);
        assert_eq!(crate::kuna_stackviews::access_type(&fd, source, op, 0).unwrap().get_metatype(), type_metatype::TYPE_UINT);
        let mut printer = PrintC::new();
        printer.set_output_stream();
        printer.op_push_ir(&fd, &bare_arch(), op, None);
        assert_eq!(printer.emit_mut().output_str(), "(short)workspace.word");
    }

    #[test]
    fn storage_operations_reinterpret_float_bits_even_with_cast_printing_disabled() {
        for opcode in [OpCode::CPUI_CAST, OpCode::CPUI_COPY, OpCode::CPUI_FLOAT_INT2FLOAT] {
            for size in [4, 8] {
                let mut fd = build_fd();
                let op = mk_op(&mut fd, 1, 0x20, opcode);
                // COPY and CAST move storage bits; FLOAT_INT2FLOAT converts a
                // signed numeric value. Keep that value positive in this control.
                let bits = if opcode == OpCode::CPUI_FLOAT_INT2FLOAT { 123 }
                    else if size == 4 { 0xbf800000 } else { 0xbff0000000000000 };
                let input = fd.new_constant(size, bits);
                fd.vbank_mut().get_mut(input).unwrap().update_type(named("bits", size, type_metatype::TYPE_UINT));
                fd.op_set_input(op, input, 0).unwrap();
                let out = fd.new_varnode(size, &Address::new(ram(&fd), 0x400),
                    Some(named(if size == 4 { "float" } else { "double" }, size, type_metatype::TYPE_FLOAT)));
                fd.op_set_output(op, out).unwrap();
                for nocasts in [false, true] {
                    let mut p = PrintC::new();
                    p.set_no_cast_printing(nocasts);
                    p.set_output_stream();
                    p.op_push_ir(&fd, &bare_arch(), op, None);
                    let text = p.emit_mut().output_str();
                    if opcode != OpCode::CPUI_FLOAT_INT2FLOAT {
                        assert!(text.contains("union {") && text.ends_with(".to"), "{opcode:?} {size}: {text}");
                    } else {
                        assert!(!text.contains("union"), "{opcode:?} {size}: {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn an_undefined_variable_copy_keeps_its_word_when_its_union_field_is_float() {
        use crate::dtype::TypeFactory;
        let mut context = ContextArch::new(build_manager());
        let types = Rc::new(crate::dtype::TypeFactoryImpl::new());
        types.set_size_of_int(4);
        types.set_size_of_float(4);
        types.set_default_alignment_map();
        types.set_max_basetype_size(8);
        types.set_core_type("undefined", 1, type_metatype::TYPE_UNKNOWN, false).unwrap();
        types.set_core_type("undefined4", 4, type_metatype::TYPE_UNKNOWN, false).unwrap();
        types.cache_core_types().unwrap();
        context.types = Some(Rc::clone(&types));
        let space = Rc::clone(context.manage().get_space_by_name("ram").unwrap());
        let mut fd = Funcdata::new("func", "func", Rc::new(context), Address::new(Rc::clone(&space), 0x1000), 0x1000, 0x40).unwrap();
        let mut backing = Datatype::new_with_align(4, 4, type_metatype::TYPE_UNION);
        backing.name = "measurement_data".to_owned();
        backing.display_name = backing.name.clone();
        backing.id = Datatype::hash_name(&backing.name);
        backing.flags |= crate::dtype::flags::needs_resolution;
        backing.kind = crate::dtype::DatatypeKind::Union { field: vec![
            crate::dtype::TypeField::new(0, 0, "word", named("unsigned int", 4, type_metatype::TYPE_UINT)),
            crate::dtype::TypeField::new(1, 0, "floating", named("float", 4, type_metatype::TYPE_FLOAT)),
        ] };
        let piece = types.get_type_partial_union(Rc::new(backing), 0, 4).unwrap();
        let op = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_COPY);
        let source = fd.new_varnode(4, &Address::new(Rc::clone(&space), 0x400), Some(Rc::clone(&piece)));
        fd.op_set_input(op, source, 0).unwrap();
        let out = fd.new_varnode(4, &Address::new(space, 0x410), Some(named("unsigned int", 4, type_metatype::TYPE_UINT)));
        fd.op_set_output(op, out).unwrap();
        fd.set_high_level();
        let resolution = crate::unionresolve::ResolvedUnion::new_field(Rc::clone(&piece), 1, types.as_ref()).unwrap();
        fd.set_union_field(&piece, op, 0, resolution);
        assert_eq!(fd.vn_type_read_facing(source, op).get_metatype(), type_metatype::TYPE_FLOAT);
        assert!(crate::kuna_bitcast::storage_transfer(&fd, op, |_, _| None).is_none());
    }

    #[test]
    fn float_constant_storage_transfers_keep_nan_payloads() {
        for (size, payload) in [(4, 0xffa12345), (8, 0xfff0123456789abc)] {
            let mut fd = build_fd();
            let op = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_CAST);
            let input = fd.new_constant(size, payload);
            fd.vbank_mut().get_mut(input).unwrap().update_type(named("float", size, type_metatype::TYPE_FLOAT));
            fd.op_set_input(op, input, 0).unwrap();
            let out = fd.new_varnode(size, &Address::new(ram(&fd), 0x400),
                Some(named("bits", size, type_metatype::TYPE_UINT)));
            fd.op_set_output(op, out).unwrap();
            for language in ["c", "rust"] {
                let mut p = PrintC::new();
                p.set_name(language);
                p.set_output_stream();
                p.op_push_ir(&fd, &bare_arch(), op, None);
                let text = p.emit_mut().output_str();
                let want = if language == "rust" { format!("0x{payload:x}u{}", size * 8) }
                    else { format!("0x{payload:x}") };
                assert_eq!(text, want);
            }
        }
    }

    #[test]
    fn a_bit_transfer_evaluates_an_implied_call_once() {
        let mut fd = build_fd();
        let call = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_CALL);
        let callee = fd.new_constant(8, 0x2000);
        fd.op_set_input(call, callee, 0).unwrap();
        let value = fd.new_varnode(8, &Address::new(ram(&fd), 0x400),
            Some(named("double", 8, type_metatype::TYPE_FLOAT)));
        fd.op_set_output(call, value).unwrap();
        fd.vbank_mut().get_mut(value).unwrap().set_implied();
        let cast = mk_op(&mut fd, 1, 0x24, OpCode::CPUI_CAST);
        fd.op_set_input(cast, value, 0).unwrap();
        let out = fd.new_varnode(8, &Address::new(ram(&fd), 0x408),
            Some(named("bits", 8, type_metatype::TYPE_UINT)));
        fd.op_set_output(cast, out).unwrap();
        for language in ["c", "rust"] {
            let mut p = PrintC::new();
            p.set_name(language);
            p.set_output_stream();
            p.op_push_ir(&fd, &bare_arch(), cast, None);
            let text = p.emit_mut().output_str();
            assert_eq!(text.matches("func_0x2000()").count(), 1, "{text}");
        }
    }

    #[test]
    fn a_signed_bit_transfer_names_the_signed_word_in_the_union() {
        for (size, float, word) in [(4, "float", "int"), (8, "double", "long long")] {
            let mut fd = build_fd();
            let call = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_CALL);
            let callee = fd.new_constant(8, 0x2000);
            fd.op_set_input(call, callee, 0).unwrap();
            let value = fd.new_varnode(size, &Address::new(ram(&fd), 0x400),
                Some(named(float, size, type_metatype::TYPE_FLOAT)));
            fd.op_set_output(call, value).unwrap();
            fd.vbank_mut().get_mut(value).unwrap().set_implied();
            let cast = mk_op(&mut fd, 1, 0x24, OpCode::CPUI_CAST);
            fd.op_set_input(cast, value, 0).unwrap();
            let out = fd.new_varnode(size, &Address::new(ram(&fd), 0x408),
                Some(named("sword", size, type_metatype::TYPE_INT)));
            fd.op_set_output(cast, out).unwrap();
            let mut p = PrintC::new();
            p.set_output_stream();
            p.op_push_ir(&fd, &bare_arch(), cast, None);
            let text = p.emit_mut().output_str();
            assert_eq!(text, format!("((union {{ {float} from; {word} to; }}){{ .from = func_0x2000() }}).to"));
        }
    }

    #[test]
    fn unknown_call_returns_do_not_establish_integer_storage_transfers() {
        for meta in [type_metatype::TYPE_UNKNOWN, type_metatype::TYPE_UINT] {
            let mut fd = build_fd();
            let call = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_CALL);
            let callee = fd.new_constant(8, 0x2000);
            fd.op_set_input(call, callee, 0).unwrap();
            let value = fd.new_varnode(4, &Address::new(ram(&fd), 0x400), Some(named("word", 4, meta)));
            fd.op_set_output(call, value).unwrap();
            fd.vbank_mut().get_mut(value).unwrap().set_implied();
            let cast = mk_op(&mut fd, 1, 0x24, OpCode::CPUI_CAST);
            fd.op_set_input(cast, value, 0).unwrap();
            let out = fd.new_varnode(4, &Address::new(ram(&fd), 0x408),
                Some(named("float", 4, type_metatype::TYPE_FLOAT)));
            fd.op_set_output(cast, out).unwrap();
            let mut p = PrintC::new();
            p.set_output_stream();
            p.op_push_ir(&fd, &bare_arch(), cast, None);
            let text = p.emit_mut().output_str();
            assert_eq!(text.contains("union {"), meta == type_metatype::TYPE_UINT, "{text}");
        }
    }

    /// FAITHFULNESS (1a): a `CPUI_CAST` whose output is `int8` renders
    /// `(int8)<operand>` — the `(` `)` typecast token (printc.cc:36) wrapping the
    /// type name from the OUTPUT varnode and the in0 operand.
    #[test]
    fn cast_renders_output_type_int8() {
        let mut fd = build_fd();
        let op = build_cast_over_const(
            &mut fd,
            OpCode::CPUI_CAST,
            0x2a,
            named("int8", 8, type_metatype::TYPE_INT),
        );
        assert_eq!(render_cast(&fd, op, false), "(int8)0x2a", "CAST -> (int8)operand");
    }

    /// FAITHFULNESS (1b) — the ANTI-HARDCODE contrast: the SAME opcode and the
    /// SAME constant operand, but the OUTPUT varnode is `float4` instead of
    /// `int8`, must render `(float4)...`.  If the cast text were keyed on the
    /// opcode (or hardcoded), this would still say `(int8)` — it must not.  This
    /// is the test the `op->getOut()->getHighTypeDefFacing()` plumbing exists to
    /// pass and a special-case would fail.
    #[test]
    fn cast_text_follows_output_type_not_opcode() {
        let mut fd = build_fd();
        let op = build_cast_over_const(
            &mut fd,
            OpCode::CPUI_CAST,
            0x2a,
            named("float4", 4, type_metatype::TYPE_FLOAT),
        );
        let out = render_cast(&fd, op, false);
        assert_eq!(out, "(float4)0x2a", "cast text must come from the OUTPUT type");
        assert!(!out.contains("int8"), "cast text must NOT be a hardcoded/opcode-keyed name");
        // A second, exotic type-name proves it is the varnode display-name verbatim.
        let mut fd2 = build_fd();
        let op2 = build_cast_over_const(
            &mut fd2,
            OpCode::CPUI_CAST,
            0x7,
            named("MyWeirdType", 8, type_metatype::TYPE_UNKNOWN),
        );
        assert_eq!(render_cast(&fd2, op2, false), "(MyWeirdType)7");
    }

    /// FAITHFULNESS (2): all THREE opcodes that route through opTypeCast
    /// (CPUI_CAST / CPUI_FLOAT_FLOAT2FLOAT / CPUI_FLOAT_TRUNC, printc.hh:332-341)
    /// render the SAME cast-notation form `(T)operand` — none of them emits the
    /// functional `OPC(args)`.  (op_emit_kind routes them all to TypeCast; this
    /// confirms the rendered text, not just the table cell.)
    #[test]
    fn all_three_typecast_opcodes_render_cast_notation() {
        for opc in [
            OpCode::CPUI_CAST,
            OpCode::CPUI_FLOAT_FLOAT2FLOAT,
            OpCode::CPUI_FLOAT_TRUNC,
        ] {
            let mut fd = build_fd();
            let op = build_cast_over_const(
                &mut fd,
                opc,
                0x9,
                named("float8", 8, type_metatype::TYPE_FLOAT),
            );
            let out = render_cast(&fd, op, false);
            assert_eq!(out, "(float8)9", "{opc:?} must render (float8)operand");
            // The opcode name must NOT appear as a functional call `OPC(...)`.
            assert!(
                !out.contains("CAST") && !out.contains("FLOAT"),
                "{opc:?} must NOT render the functional OPC(args) form: {out}"
            );
        }
    }

    /// PARENTHESIZATION (3): the cast over a LOWER-precedence operand
    /// subexpression must parenthesize the operand.  `typecast` is a presurround
    /// op-token at precedence 2 (printc.cc:36); an `INT_ADD` (`+`, prec ~19,
    /// lower) operand pushed under it forces `(T)(a + b)`.  Here the operand is a
    /// nested implied INT_ADD whose two inputs are constants, so the operand
    /// renders `0x1 + 0x2`; the cast must wrap it in parentheses.
    #[test]
    fn cast_parenthesizes_lower_precedence_operand() {
        let mut fd = build_fd();
        let r = ram(&fd);
        // out = CAST( add ), add = INT_ADD(1, 2), `add`'s output is implied so
        // pushVn recurses into the INT_ADD (the binary `0x1 + 0x2`).
        let add = mk_op(&mut fd, 2, 0x10, OpCode::CPUI_INT_ADD);
        let c1 = fd.new_constant(8, 1);
        let c2 = fd.new_constant(8, 2);
        fd.op_set_input(add, c1, 0).unwrap();
        fd.op_set_input(add, c2, 1).unwrap();
        let mid = fd.new_varnode(8, &Address::new(Rc::clone(&r), 0x300), Some(named("int8", 8, type_metatype::TYPE_INT)));
        fd.op_set_output(add, mid).unwrap();
        let mid = fd.obank().get(add).unwrap().get_out().unwrap();
        fd.vbank_mut().get_mut(mid).unwrap().set_implied();
        let cast = mk_op(&mut fd, 1, 0x20, OpCode::CPUI_CAST);
        fd.op_set_input(cast, mid, 0).unwrap();
        let out = fd.new_varnode(8, &Address::new(r, 0x400), Some(named("float8", 8, type_metatype::TYPE_FLOAT)));
        fd.op_set_output(cast, out).unwrap();
        let rendered = render_cast(&fd, cast, false);
        assert_eq!(
            rendered, "(float8)(1 + 2)",
            "a lower-precedence operand must be parenthesized under the cast"
        );
    }

    /// `option_nocasts` GATE: with nocasts set, the `(T)` half is suppressed and
    /// ONLY the operand prints — the underlying value flows through (printc.cc:479
    /// `if (!option_nocasts)`).  This pins the gate so a port that always emitted
    /// the cast (or always dropped it) is caught.
    #[test]
    fn nocasts_suppresses_the_cast_keeps_operand() {
        let mut fd = build_fd();
        let op = build_cast_over_const(
            &mut fd,
            OpCode::CPUI_CAST,
            0x2a,
            named("int8", 8, type_metatype::TYPE_INT),
        );
        assert_eq!(render_cast(&fd, op, true), "0x2a", "nocasts: only the operand prints");
        // And with casts ON the SAME op DOES wear the cast (control).
        assert_eq!(render_cast(&fd, op, false), "(int8)0x2a");
    }
}

/// Pointer-argument records belong to one plain render of one function: a
/// markup pass over another function, or a render nobody asked to record,
/// never hands back a stale record.
mod pointer_argument_records {
    use super::*;
    use crate::context::ArchContext;
    use crate::funcdata::Funcdata;
    use kuna_base::address::Address;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };
    use std::rc::Rc;

    fn fd_at(offset: u64) -> Funcdata {
        let mut m = AddrSpaceManager::new();
        m.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        m.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            8,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        ));
        m.insert_space(Rc::clone(&ram)).unwrap();
        let glb = Rc::new(ArchContext::new(m));
        Funcdata::new("f", "f", glb, Address::new(ram, offset), 0x1000, 0x20).unwrap()
    }

    #[test]
    fn records_only_on_request_and_never_for_another_function() {
        let (a, b) = (fd_at(0x1000), fd_at(0x2000));
        let mut print = PrintC::new();
        print.begin_pointer_record(&a);
        assert!(print.take_pointer_arguments("").is_none(), "not requested");

        print.set_record_pointer_arguments(true);
        print.begin_pointer_record(&a);
        print.set_markup(true);
        print.begin_pointer_record(&a);
        let record = print.take_pointer_arguments("").expect("same function keeps its record");
        assert_eq!(record.entry, ("ram".to_string(), 0x1000));

        print.set_markup(false);
        print.set_record_pointer_arguments(true);
        print.begin_pointer_record(&a);
        print.set_markup(true);
        print.begin_pointer_record(&b);
        assert!(print.take_pointer_arguments("").is_none(), "markup pass over another function");

        print.set_markup(false);
        print.set_record_pointer_arguments(true);
        print.begin_pointer_record(&a);
        print.take_pointer_arguments("");
        print.begin_pointer_record(&b);
        assert!(print.take_pointer_arguments("").is_none(), "taking stops recording");

        print.set_record_pointer_arguments(true);
        print.begin_pointer_record(&a);
        print.set_record_pointer_arguments(true);
        assert!(print.take_pointer_arguments("").is_none(), "a new request drops the old record");
    }
}

mod rust_literal_atoms;

/// (kuna) An absolute index is resolved against the space the base points into,
/// not the default data space: a Harvard target whose default space is code must
/// still find a named object in its word-addressed data space.
///
/// The two-space fixture here is the smallest layout that reaches the rule: a
/// byte-addressed default `code` space and a `wordsize=2` `data` space that is
/// not the default.  A byte-addressed data space cannot exercise it, because a
/// constant address that lands inside an object there folds into an
/// address-exact `PTRSUB` and never reaches `index_offset_names_object`.  The
/// base is the constant DATA spacebase address zero, so the named address is
/// the index itself, the narrowed form the byte-stride `PTRADD` rule keeps.
#[test]
fn an_absolute_index_finds_an_object_in_a_non_default_word_space() {
    use std::rc::Rc;

    use kuna_base::address::{Address, RangeList};
    use kuna_base::partmap::PartMap;
    use kuna_base::space::{
        addrspace_flags, spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace,
    };

    use crate::context::{ArchContext, GlobalEntry, GlobalQuery};
    use crate::dtype::TypeFactory as _;

    fn fixture(object_size: u64) -> (Funcdata, VarnodeId, VarnodeId, Rc<AddrSpace>, Rc<AddrSpace>) {
        let mut manage = AddrSpaceManager::new();
        manage.insert_space(Rc::new(ConstantSpace::new())).unwrap();
        manage.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
        let code = manage
            .insert_space(Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR,
                "code",
                false,
                4,
                1,
                3,
                addrspace_flags::hasphysical,
                1,
                1,
            )))
            .unwrap();
        let data = manage
            .insert_space(Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR,
                "data",
                false,
                2,
                2,
                4,
                addrspace_flags::hasphysical,
                1,
                1,
            )))
            .unwrap();
        manage
            .set_default_code_space(manage.get_space_by_name("code").unwrap().get_index())
            .unwrap();
        // No `set_default_data_space`: the default data space stays `code`.
        assert_eq!(
            manage.get_default_data_space().unwrap().get_name(),
            "code",
            "the fixture needs a Harvard default-space split"
        );

        let mut ctx = ArchContext::new(manage);
        ctx.types = Some(Rc::new(crate::dtype::TypeFactoryImpl::new()));
        let code_space = Rc::clone(ctx.manage().get_space_by_name("code").unwrap());
        let data_space = Rc::clone(ctx.manage().get_space_by_name("data").unwrap());
        let types = ctx.types_rc().expect("type factory");
        types.setup_sizes(Some(4), 8, 8);
        let bank = Rc::new(crate::dtype::Datatype::new(
            object_size as int4,
            crate::dtype::type_metatype::TYPE_UNKNOWN,
        ));
        ctx.global_query = Some(Rc::new(GlobalQuery::new(
            vec![GlobalEntry {
                space_index: data_space.get_index(),
                first: 0,
                last: object_size - 1,
                size: object_size as int4,
                all_flags: 0,
                addrtied: true,
                uselimit: RangeList::default(),
                symbol_name: "data_bank".to_owned(),
                symbol_offset: 0,
                symbol_type: Some(bank),
                scope_path: Vec::new(),
                is_function: false,
                func_inject_id: -1,
                func_no_return: false,
                func_extra_pop: None,
                symbol_id: 1,
            }],
            RangeList::default(),
            PartMap::default(),
        )));

        let glb = Rc::new(ctx);
        let entry = Address::new(Rc::clone(&code_space), 0x1000);
        let mut fd = Funcdata::new("f", "f", glb, entry, 0x1000_0000, 0x40).unwrap();

        // The base is the DATA spacebase constant: a pointer to the data
        // space's `TypeSpacebase`, flagged `spacebase`, exactly as
        // `construct_const_spacebase` builds it.
        let types = fd.get_arch().types_rc().expect("type factory");
        let sb = types
            .get_type_spacebase(Rc::clone(&data_space), &Address::new_invalid())
            .unwrap();
        let ptr = types.get_type_pointer(2, sb, 2).unwrap();
        let base = fd.new_constant(2, 0);
        fd.vbank_mut()
            .get_mut(base)
            .unwrap()
            .update_type_locked(ptr, true, true);
        fd.vbank_mut().get_mut(base).unwrap().set_spacebase();
        let index = fd.new_constant(2, 0x8000);
        (fd, base, index, code_space, data_space)
    }

    // `0x8000` is inside a 64 KiB object at data offset 0.  The lookup must run
    // in `data`; in `code` (the default data space) it would find nothing.
    let (fd, base, index, _code, _data) = fixture(0x1_0000);
    assert_eq!(
        PrintC::pointer_value_space(&fd, base).map(|s| s.get_name().to_owned()),
        Some("data".to_owned()),
        "the base names the data space"
    );
    assert!(
        fd.get_arch()
            .query_container_global(
                &kuna_base::address::Address::new(std::rc::Rc::clone(&_data), 0x8000),
                1,
                &kuna_base::address::Address::new_invalid()
            )
            .is_some(),
        "the object covers 0x8000 in the data space"
    );
    assert!(
        PrintC::index_offset_names_object(&fd, fd.get_arch().manage(), base, index, 2, 0),
        "0x8000 names data_bank in the data space"
    );

    // The same bits name no object when the object ends below them, whichever
    // space is consulted: the rule is a containment test, not a space test.
    let (fd, base, index, _code, _data) = fixture(0x4000);
    assert!(
        !PrintC::index_offset_names_object(&fd, fd.get_arch().manage(), base, index, 2, 0),
        "0x8000 is past the end of a 16 KiB object"
    );
}

mod import_address_candidates {
    use crate::dtype::{type_metatype, Datatype};
    use crate::printc::{PrintC, RealTypeCtx};
    use std::rc::Rc;

    fn named(size: i32, m: type_metatype, nm: &str) -> Rc<Datatype> {
        let mut t = Datatype::new_with_align(size, -1, m);
        t.name = nm.to_string();
        t.display_name = nm.to_string();
        Rc::new(t)
    }

    fn declarations(print: &PrintC) -> Vec<String> {
        print.import_data_declarations(RealTypeCtx::OFF, Default::default).unwrap()
    }

    /// One function that takes an import's address at two sized types records
    /// both, so the header sees two declarations; a repeated type, and a type
    /// with no size, add none.
    #[test]
    fn every_sized_pointee_of_one_import_is_kept_and_an_unsized_one_is_not() {
        let int = named(4, type_metatype::TYPE_INT, "int");
        let long = named(8, type_metatype::TYPE_INT, "long");
        let void = named(0, type_metatype::TYPE_VOID, "void");
        let mut print = PrintC::new();
        print.note_import_address("imported_pair", Rc::clone(&int));
        print.note_import_address("imported_pair", Rc::clone(&int));
        print.note_import_address("imported_pair", void);
        assert_eq!(declarations(&print), vec!["int imported_pair;"]);
        print.note_import_address("imported_pair", long);
        assert_eq!(declarations(&print), vec!["int imported_pair;", "long imported_pair;"]);
        let mut print = PrintC::new();
        print.note_import_address("imported_blob", named(0, type_metatype::TYPE_VOID, "void"));
        assert!(declarations(&print).is_empty());
    }

    /// A name the prelude defines as a macro is refused, whatever its types.
    #[test]
    fn a_data_import_named_like_a_prelude_macro_is_refused() {
        let mut print = PrintC::new();
        print.note_import_address("NULL", named(4, type_metatype::TYPE_INT, "int"));
        let refused = print.import_data_declarations(RealTypeCtx::OFF, || ["NULL".to_string()].into()).unwrap_err();
        assert!(refused.contains("`NULL`") && refused.contains("macro of the recompile prelude"), "{refused}");
    }
}
