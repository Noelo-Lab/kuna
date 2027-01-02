//! One- and three-byte values in the C of a compiler that has only words.
use super::super::stack_pointer_high_leaf::merge_highs;
use super::*;
use crate::fspec::{ParameterPieces, ProtoModel};
use type_metatype::{TYPE_INT, TYPE_UINT, TYPE_VOID};

fn printer(ccarm: bool) -> PrintC {
    let mut printer = PrintC::new();
    printer.rt_ctx.ccarm = ccarm;
    printer.signature_param_names.insert(0, "n".into());
    printer.set_output_stream();
    printer
}

fn text(printer: &mut PrintC) -> String {
    printer.emit_mut().output_str().trim().to_string()
}

fn name(fd: &mut Funcdata, vn: VarnodeId, name: &str) {
    let high = fd.vbank().get(vn).unwrap().get_high().unwrap();
    fd.high_bank_mut().get_mut(high).unwrap().set_kuna_name(name);
}

/// `n = n >> 1`, with `n` the parameter and one variable, and the value a loop
/// would read for it.
fn halved(size: i32, meta: type_metatype) -> (Funcdata, OpId, VarnodeId, OpId) {
    let mut fd = build_fd();
    let space = ram(&fd);
    let ty = named("narrow", size, meta);
    let at = Address::new(space.clone(), 0x400);
    let n = fd.new_varnode(size, &at, Some(Rc::clone(&ty)));
    let n = fd.set_input_varnode(n).unwrap();
    let phi = mk_op(&mut fd, 2, 0x10, OpCode::CPUI_MULTIEQUAL);
    let looped = fd.new_varnode(size, &Address::new(space.clone(), 0x410), Some(Rc::clone(&ty)));
    let shift = mk_op(&mut fd, 2, 0x20, if meta == TYPE_INT { OpCode::CPUI_INT_SRIGHT } else { OpCode::CPUI_INT_RIGHT });
    let next = fd.new_varnode(size, &Address::new(space, 0x420), Some(Rc::clone(&ty)));
    let one = fd.new_constant(size, 1);
    fd.op_set_input(phi, n, 0).unwrap();
    fd.op_set_input(phi, next, 1).unwrap();
    fd.op_set_output(phi, looped).unwrap();
    fd.op_set_input(shift, n, 0).unwrap();
    fd.op_set_input(shift, one, 1).unwrap();
    fd.op_set_output(shift, next).unwrap();
    merge_highs(&mut fd, n, &[looped, next]);
    name(&mut fd, n, "n");
    let model = ProtoModel::new(fd.get_arch().manage());
    let proto = fd.get_func_proto_mut();
    proto.set_internal(Rc::new(model), Rc::new(Datatype::new(0, TYPE_VOID)));
    proto.set_param(0, "n", &ParameterPieces { addr: at, type_: Some(ty), flags: 0 });
    (fd, shift, looped, phi)
}

#[test]
fn a_narrow_parameter_is_clean_for_in_place_and_loop_reads() {
    for (size, meta, entry) in [
        (1, TYPE_UINT, "n &= 0xff;"),
        (3, TYPE_UINT, "n &= 0xffffff;"),
        (1, TYPE_INT, "n = SEXT12(n);"),
        (3, TYPE_INT, "n = SEXT34(n);"),
    ] {
        let (fd, shift, looped, phi) = halved(size, meta);
        let mut p = printer(true);
        // Without the statement, the in-place operator would keep the bits.
        assert!(!p.emit_inplace_op(&fd, &bare_arch(), shift), "{entry}");
        p.emit_word_parameters(&fd);
        assert_eq!(text(&mut p), entry);
        assert_eq!(p.unit_calls().declarations().len(), usize::from(meta == TYPE_INT), "{entry}");

        let mut p = printer(true);
        p.emit_word_parameters(&fd);
        assert!(p.emit_inplace_op(&fd, &bare_arch(), shift));
        assert_eq!(text(&mut p), format!("{entry}n >>= 1"));

        let mut p = printer(true);
        p.emit_word_parameters(&fd);
        p.push_vn_ir(&fd, &bare_arch(), looped, phi);
        assert_eq!(text(&mut p), format!("{entry}n"));

        let mut p = printer(false);
        p.emit_word_parameters(&fd);
        assert!(p.emit_inplace_op(&fd, &bare_arch(), shift));
        assert_eq!(text(&mut p), "n >>= 1", "another compiler");
    }
}

#[test]
fn only_a_narrow_parameter_the_body_reads_by_its_name_is_extended() {
    let (fd, ..) = halved(2, TYPE_UINT);
    let mut p = printer(true);
    p.emit_word_parameters(&fd);
    assert_eq!(text(&mut p), "", "a whole word");

    // The body calls the storage something else: extend it where it is read.
    let (mut fd, shift, ..) = halved(1, TYPE_UINT);
    let n = fd.obank().get(shift).unwrap().get_in(0).unwrap();
    name(&mut fd, n, "v1");
    let mut p = printer(true);
    p.emit_word_parameters(&fd);
    assert_eq!(text(&mut p), "");
    p.push_vn_ir(&fd, &bare_arch(), n, shift);
    assert_eq!(text(&mut p), "v1 & 0xff");

    let mut fd = build_fd();
    let at = Address::new(ram(&fd), 0x400);
    let ty = named("narrow", 1, TYPE_UINT);
    let n = fd.new_varnode(1, &at, Some(Rc::clone(&ty)));
    let n = fd.set_input_varnode(n).unwrap();
    fd.set_high_level();
    name(&mut fd, n, "n");
    let model = ProtoModel::new(fd.get_arch().manage());
    let proto = fd.get_func_proto_mut();
    proto.set_internal(Rc::new(model), Rc::new(Datatype::new(0, TYPE_VOID)));
    proto.set_param(0, "n", &ParameterPieces { addr: at, type_: Some(ty), flags: 0 });
    let mut p = printer(true);
    p.emit_word_parameters(&fd);
    assert_eq!(text(&mut p), "", "an unused parameter");
}

/// A word of DATA holds more than the byte that is read from it, also when
/// the same statement writes it back.
#[test]
fn a_narrow_read_of_memory_drops_the_rest_of_its_word() {
    for (size, meta, read) in [
        (1, TYPE_UINT, "flags & 0xff"),
        (3, TYPE_UINT, "flags & 0xffffff"),
        (1, TYPE_INT, "SEXT12(flags)"),
        (2, TYPE_UINT, "flags"),
    ] {
        let (mut fd, shift, ..) = halved(size, meta);
        fd.get_func_proto_mut().remove_param(0);
        let vn = fd.obank().get(shift).unwrap().get_in(0).unwrap();
        fd.vbank_mut().get_mut(vn).unwrap().set_flags_pub(crate::varnode::varnode_flags::persist);
        name(&mut fd, vn, "flags");
        let mut p = printer(true);
        p.push_vn_ir(&fd, &bare_arch(), vn, shift);
        assert_eq!(text(&mut p), read);
        assert_eq!(printer(true).emit_inplace_op(&fd, &bare_arch(), shift), size == 2, "{read}");
        let mut p = printer(false);
        p.push_vn_ir(&fd, &bare_arch(), vn, shift);
        assert_eq!(text(&mut p), "flags", "another compiler");
    }
}

/// `0x8000` is an unsigned word there, so a minus sign leaves it positive.
#[test]
fn a_negative_literal_keeps_its_value_when_it_is_widened_or_compared() {
    let literal = |ccarm, value: i64, size: i32| {
        printer(ccarm).integer_token(value as u64 & calc_mask(size), size, 0, true, false, false, "")
    };
    for (value, size, own, other) in [
        (-0x7fff, 2, "-0x7fff", "-0x7fff"),
        (-0x8000, 2, "(int)0x8000", "-0x8000"),
        (-0x7fff, 4, "-0x7fff", "-0x7fff"),
        (-0x8000, 4, "-0x8000L", "-0x8000"),
        (-0x8000, 3, "-0x8000L", "-0x8000"),
        (-0xffff, 4, "-0xffffL", "-0xffff"),
        (-0x10000, 4, "-0x10000", "-0x10000"),
        (-0x80000000, 4, "(long)0x80000000", "-0x80000000"),
        (0x8000, 4, "0x8000", "0x8000"),
    ] {
        assert_eq!(literal(true, value, size), own);
        assert_eq!(literal(false, value, size), other);
    }
    // A suffix the literal already has is not repeated.
    assert_eq!(printer(true).integer_token(0xffff_8000, 4, 0, true, false, true, "L"), "-0x8000L");
}

/// CODE addresses occupy three bytes in the lift but a full long in C.
#[test]
fn taking_a_code_word_from_a_long_discards_its_high_byte() {
    let mut fd = build_fd();
    let space = ram(&fd);
    let source = fd.new_varnode(4, &Address::new(space.clone(), 0x400), Some(named("uint4", 4, TYPE_UINT)));
    let source = fd.set_input_varnode(source).unwrap();
    let low = fd.new_varnode(3, &Address::new(space, 0x410), Some(Rc::new(Datatype::new(3, TYPE_UINT))));
    let op = mk_op(&mut fd, 2, 0x20, OpCode::CPUI_SUBPIECE);
    let zero = fd.new_constant(4, 0);
    fd.op_set_input(op, source, 0).unwrap();
    fd.op_set_input(op, zero, 1).unwrap();
    fd.op_set_output(op, low).unwrap();
    fd.set_high_level();
    let model = ProtoModel::new(fd.get_arch().manage());
    fd.get_func_proto_mut().set_internal(Rc::new(model), Rc::new(Datatype::new(0, TYPE_VOID)));
    name(&mut fd, source, "address");
    let mut p = printer(true);
    p.rt_ctx.enabled = true;
    p.rt_ctx.ctypes = true;
    p.op_push_ir(&fd, &bare_arch(), op, None);
    let c = text(&mut p);
    assert!(c.contains("address") && c.ends_with(" & 0xffffff"), "{c}");
}
