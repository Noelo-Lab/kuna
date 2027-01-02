use std::process::Command;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager, ConstantSpace, UniqueSpace};
use kuna_num::opcodes::OpCode;
use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;

use super::{definition, literal, PrintC, HELPERS};
use crate::architecture::Architecture;
use crate::context::{ArchContext, OpId, VarnodeId};
use crate::dtype::type_metatype;
use crate::funcdata::Funcdata;

/// The compiler's structure, with its 32-bit `long`.
const HEAD: &str = "\
#define long int
typedef struct { unsigned long lo; unsigned int hi; } undefined5;
typedef struct { unsigned short w[3]; } undefined6;
typedef struct { unsigned short w[4]; } undefined8;
";

/// `W` compares a five-byte value with its upper byte and lower 32 bits, `V` an
/// integer. `check` returns the number of the first wrong one.
const CHECKS: &str = "\
#define P(hi, lo) CONCAT14(hi, lo)
#define W(value, h, l) n++; r = value; if (r.hi != h || r.lo != l) return n;
#define V(value, expected) n++; if ((value) != expected) return n;
int check(void)
{
    undefined5 r;
    union { double number; unsigned long bits[2]; } d;
    undefined6 words = CONCAT24(0x8123, 0xabcdf012UL);
    int n = 0;
    V(EQ8(SEXT58(P(0x80, 0)), CONCAT44(0xffffff80UL, 0)), 1)
    V(EQ8(SEXT58(P(0x7f, 0xffffffffUL)), CONCAT44(0x7f, 0xffffffffUL)), 1)
    W(LOW40(CONCAT44(0x12345678UL, 9)), 0x78, 9)
    V(EQ8(ADD8(CONCAT44(0xffff, 0xffffffffUL), CONCAT44(0, 1)), CONCAT44(0x10000UL, 0)), 1)
    V(EQ8(NEG8(CONCAT44(0, 0x10000UL)), CONCAT44(0xffffffffUL, 0xffff0000UL)), 1)
    V(EQ8(SHL8(CONCAT44(0, 0x80000001UL), 1), CONCAT44(1, 2)), 1)
    V(EQ8(SHR8(CONCAT44(0x80000001UL, 0), 17), CONCAT44(0x4000, 0x8000)), 1)
    V(EQ8(SHL8(CONCAT44(0, 1), 63), CONCAT44(0x80000000UL, 0)), 1)
    V(EQ8(SHR8(CONCAT44(1, 1), 64), CONCAT44(0, 0)), 1)
    V(EQ8(ZEXT68(CONCAT42(0x81234567UL, 0xabcd)), CONCAT44(0x8123, 0x4567abcdUL)), 1)
    V(EQ8(CONCAT26(0xfedc, words), CONCAT44(0xfedc8123UL, 0xabcdf012UL)), 1)
    V(EQ8(ZEXT58(P(0xff, 1)), CONCAT44(0xff, 1)), 1)
    V(EQ8(SUB8(CONCAT44(0, 0), CONCAT44(0, 1)), CONCAT44(0xffffffffUL, 0xffffffffUL)), 1)
    V(EQ8(SAR8(CONCAT44(0x80000000UL, 0), 17), CONCAT44(0xffffc000UL, 0)), 1)
    V(EQ8(SAR8(CONCAT44(0x80000000UL, 0), 64), CONCAT44(0xffffffffUL, 0xffffffffUL)), 1)
    V(EQ8(SAR8(CONCAT44(0x7fffffffUL, 0), 63), CONCAT44(0, 0)), 1)
    V(words.w[0], 0xf012)
    V(words.w[1], 0xabcd)
    V(words.w[2], 0x8123)
    V(SUB64(words, 0), 0xabcdf012UL)
    V(SUB64(words, 1), 0x23abcdf0UL)
    V(SUB64(words, 2), 0x8123abcdUL)
    V(SUB64(words, 3), 0x8123abUL)
    V(SUB64(words, 4), 0x8123)
    V(SUB64(words, 5), 0x81)
    W(ZEXT45(0x80000000UL), 0, 0x80000000UL)
    W(SEXT45(-1), 0xff, 0xffffffffUL)
    W(SEXT45(0x7fffffffL), 0, 0x7fffffffUL)
    W(SEXT15(0x80), 0xff, 0xffffff80UL)
    W(SEXT15(0xff7f), 0, 0x7fUL)
    W(SEXT35(0x800000UL), 0xff, 0xff800000UL)
    W(SEXT35(0xff7fffffUL), 0, 0x7fffffUL)
    W(P(0x1234, 5), 0x34, 5)
    W(ADD5(ZEXT45(0xffffffffUL), ZEXT45(1)), 1, 0)
    W(ADD5(P(0xff, 0xffffffffUL), ZEXT45(1)), 0, 0)
    W(MINUS5(ZEXT45(0), ZEXT45(1)), 0xff, 0xffffffffUL)
    W(MINUS5(P(0x80, 0), ZEXT45(1)), 0x7f, 0xffffffffUL)
    W(NEG5(ZEXT45(1)), 0xff, 0xffffffffUL)
    W(NEG5(ZEXT45(0)), 0, 0)
    W(NEG5(P(0x80, 0)), 0x80, 0)
    W(NEG5(P(1, 0)), 0xff, 0)
    W(NOT5(P(0x0f, 0xffffUL)), 0xf0, 0xffff0000UL)
    W(AND5(P(0x3c, 0xff00ff00UL), P(0x0f, 0x0ff00ff0UL)), 0x0c, 0x0f000f00UL)
    W(OR5(P(0x30, 0xf0UL), P(0x03, 0x0fUL)), 0x33, 0xffUL)
    W(XOR5(P(0xff, 0xffUL), P(0x0f, 0x0fUL)), 0xf0, 0xf0UL)
    W(MUL5(ZEXT45(0x10000UL), ZEXT45(0x10000UL)), 1, 0)
    W(MUL5(ZEXT45(0xffffffffUL), ZEXT45(0xffffffffUL)), 0xfe, 1)
    W(MUL5(SEXT45(-1), SEXT45(-1)), 0, 1)
    W(MUL5(P(3, 0), ZEXT45(5)), 0x0f, 0)
    W(MUL5(ZEXT45(5), P(3, 7)), 0x0f, 35)
    W(MUL5(ZEXT45(0x1ffffUL), ZEXT45(0x1ffffUL)), 3, 0xfffc0001UL)
    W(SHL5(P(0x81, 0x80000001UL), 0), 0x81, 0x80000001UL)
    W(SHL5(P(0x81, 0x80000001UL), 1), 3, 2)
    W(SHL5(ZEXT45(3), 31), 1, 0x80000000UL)
    W(SHL5(ZEXT45(3), 32), 3, 0)
    W(SHL5(ZEXT45(3), 39), 0x80, 0)
    W(SHL5(ZEXT45(3), 40), 0, 0)
    W(SHL5(ZEXT45(3), 0x10000UL), 0, 0)
    W(SHR5(P(0x80, 1), 0), 0x80, 1)
    W(SHR5(P(0x81, 2), 1), 0x40, 0x80000001UL)
    W(SHR5(P(0x81, 0), 8), 0, 0x81000000UL)
    W(SHR5(P(0x80, 0), 31), 0, 0x100UL)
    W(SHR5(P(0x81, 0), 32), 0, 0x81)
    W(SHR5(P(0x80, 0), 39), 0, 1)
    W(SHR5(P(0x80, 0), 40), 0, 0)
    W(SAR5(P(0x80, 1), 0), 0x80, 1)
    W(SAR5(P(0x80, 0), 1), 0xc0, 0)
    W(SAR5(P(0x40, 0), 1), 0x20, 0)
    W(SAR5(P(0x80, 0), 8), 0xff, 0x80000000UL)
    W(SAR5(P(0x81, 0), 32), 0xff, 0xffffff81UL)
    W(SAR5(P(0x80, 0), 39), 0xff, 0xffffffffUL)
    W(SAR5(P(0x80, 0), 40), 0xff, 0xffffffffUL)
    W(SAR5(P(0x7f, 0), 40), 0, 0)
    V(SUB54(P(0x12, 0x3456789aUL), 0), 0x3456789aUL)
    V(SUB54(P(0x12, 0x3456789aUL), 1), 0x12345678UL)
    V(SUB54(P(0x12, 0x3456789aUL), 2), 0x123456UL)
    V(SUB54(P(0x12, 0x3456789aUL), 4), 0x12)
    V(FLOAT_BITS(BITS_FLOAT(SUB54(P(0, 0x3f800000UL), 0))), 0x3f800000UL)
    V(FLOAT_BITS(BITS_FLOAT(SUB54(P(0xc0, 0x20000000UL), 1))), 0xc0200000UL)
    W(P(0, FLOAT_BITS(1.0f)), 0, 0x3f800000UL)
    W(SEXT45((long)FLOAT_BITS(-2.5f)), 0xff, 0xc0200000UL)
    d.number = BITS_DOUBLE(CONCAT44(0x80000000UL, 1));
    V(d.bits[1], 0x80000000UL)
    V(d.bits[0], 1)
    d.number = NEGATE_DOUBLE(d.number);
    V(d.bits[1], 0)
    V(d.bits[0], 1)
    d.number = ABS_DOUBLE(BITS_DOUBLE(CONCAT44(0xfff40000UL, 7)));
    V(d.bits[1], 0x7ff40000UL)
    V(d.bits[0], 7)
    V(SUB84(DOUBLE_BITS(BITS_DOUBLE(CONCAT44(0x7ff00000UL, 0x80000001UL))), 0), 0x80000001UL)
    V(SUB84(DOUBLE_BITS(-2.5), 4), 0xc0040000UL)
    V(SUB84(CONCAT44(0x12345678UL, 0x9abcdef0UL), 0), 0x9abcdef0UL)
    V(SUB84(CONCAT44(0x12345678UL, 0x9abcdef0UL), 1), 0x789abcdeUL)
    V(SUB84(CONCAT44(0x12345678UL, 0x9abcdef0UL), 3), 0x3456789aUL)
    V(SUB84(CONCAT44(0x12345678UL, 0x9abcdef0UL), 4), 0x12345678UL)
    V(SUB84(CONCAT44(0x12345678UL, 0x9abcdef0UL), 6), 0x1234)
    V(SUB84(AND8(CONCAT44(0x12345678UL, 0x9abcdef0UL), CONCAT44(0xffff0000UL, 0xffffUL)), 2), 0)
    V(SUB84(AND8(CONCAT44(0x12345678UL, 0x9abcdef0UL), CONCAT44(0xffff0000UL, 0xffffUL)), 4), 0x12340000UL)
    V(SUB84(OR8(CONCAT44(0x12340000UL, 0xdef0UL), CONCAT44(0x5678UL, 0x9abc0000UL)), 2), 0x56789abcUL)
    V(SUB84(XOR8(CONCAT44(0x92345678UL, 0x9abcdef0UL), CONCAT44(0x80000000UL, 0xffffffffUL)), 0), 0x6543210fUL)
    V(SUB84(XOR8(CONCAT44(0x92345678UL, 0x9abcdef0UL), CONCAT44(0x80000000UL, 0xffffffffUL)), 4), 0x12345678UL)
    V(EQ8(CONCAT44(1, 2), CONCAT44(1, 2)), 1)
    V(EQ8(CONCAT44(0, 0), CONCAT44(0x80000000UL, 0)), 0)
    V(EQ8(CONCAT44(1, 0), CONCAT44(0, 0)), 0)
    V(EQ8(CONCAT44(0, 0x10000UL), CONCAT44(0, 0)), 0)
    V(EQ8(CONCAT44(0, 1), CONCAT44(0, 0)), 0)
    V(EQ5(P(1, 2), P(1, 2)), 1)
    V(EQ5(P(1, 2), P(0, 2)), 0)
    V(EQ5(P(1, 2), P(1, 3)), 0)
    V(LT5(ZEXT45(1), SEXT45(-1)), 1)
    V(LT5(P(1, 0), ZEXT45(0xffffffffUL)), 0)
    V(LT5(P(1, 2), P(1, 2)), 0)
    V(LE5(P(1, 2), P(1, 2)), 1)
    V(LE5(P(1, 3), P(1, 2)), 0)
    V(SLT5(SEXT45(-1), ZEXT45(0)), 1)
    V(SLT5(ZEXT45(0), P(0x80, 0)), 0)
    V(SLT5(P(0x80, 0), P(0x80, 1)), 1)
    V(SLE5(P(0x80, 1), P(0x80, 1)), 1)
    V(SLE5(P(0x7f, 0), P(0x80, 0)), 0)
    V(CARRY5(P(0xff, 0xffffffffUL), ZEXT45(1)), 1)
    V(CARRY5(P(0x7f, 0xffffffffUL), ZEXT45(1)), 0)
    V(SCARRY5(P(0x7f, 0xffffffffUL), ZEXT45(1)), 1)
    V(SCARRY5(SEXT45(-1), ZEXT45(1)), 0)
    V(SCARRY5(P(0x80, 0), SEXT45(-1)), 1)
    V(SBORROW5(P(0x80, 0), ZEXT45(1)), 1)
    V(SBORROW5(ZEXT45(0), ZEXT45(1)), 0)
    V(SBORROW5(ZEXT45(0), P(0x80, 0)), 1)
    V(LZCOUNT5(ZEXT45(0)), 40)
    V(LZCOUNT5(ZEXT45(1)), 39)
    V(LZCOUNT5(ZEXT45(0x80000000UL)), 8)
    V(LZCOUNT5(P(0x80, 0)), 0)
    V(POPCOUNT5(P(0xff, 0x80000001UL)), 10)
    V(POPCOUNT5(ZEXT45(0)), 0)
    return 0;
}
";

#[test]
fn helpers_keep_all_forty_bits() {
    if Command::new("gcc").arg("--version").output().is_err() {
        eprintln!("skipped: no gcc");
        return;
    }
    let mut c = HEAD.to_string();
    for (name, ..) in HELPERS {
        assert!(CHECKS.contains(&format!("{name}(")), "{name} has no check");
        c.push_str(&definition(name).unwrap());
    }
    c.push_str(CHECKS);
    c.push_str("#undef long\nint main(void) { return check(); }\n");
    let dir = std::env::temp_dir().join(format!("kuna-wideword-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (source, program) = (dir.join("wide.c"), dir.join("wide"));
    std::fs::write(&source, &c).unwrap();
    let built = Command::new("gcc").args(["-w", "-O1", "-o"]).args([&program, &source]).output().unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let first_wrong = Command::new(&program).status().unwrap().code();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(first_wrong, Some(0), "number of the first wrong check");
}

#[test]
fn a_literal_keeps_its_value_in_sixteen_bit_int() {
    for (value, text) in [(0, "0"), (-9, "-9"), (0x7fff, "0x7fff"), (0x8000, "0x8000L"), (-0x8000, "-0x8000L"), (0x8000_0000, "0x80000000L")] {
        assert_eq!(literal(value), text);
    }
}

struct Image;
impl LoadImage for Image {
    fn get_file_name(&self) -> &str {
        "unit"
    }
    fn load_fill(&mut self, _: &mut [u8], _: &Address) -> KunaResult<()> {
        Err(KunaError::data_unavail("unit"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _: i64) {}
}

fn architecture() -> Architecture {
    let sleigh = Sleigh::new(Box::new(Image), Box::new(ContextInternal::new()));
    let mut arch = Architecture::new("Carmel:LE:24:default", sleigh);
    arch.build_typegrp();
    arch.types_impl().setup_sizes(Some(2), 4, 4);
    arch.types_impl().set_default_alignment_map();
    arch.build_core_types().unwrap();
    arch
}

type Value = (i32, type_metatype, Option<u64>);

struct NoFloats;
impl kuna_num::opbehavior::FloatFormatProvider for NoFloats {
    fn get_float_format(&self, _: i32) -> Option<&kuna_num::float::FloatFormat> {
        None
    }
}

/// `code` with an output and inputs of these types; an input is a variable
/// `v0`, `v1` or, with a value, a constant.
fn statement(code: OpCode, out: (i32, type_metatype), inputs: &[Value], stack_views: bool) -> (Funcdata, OpId) {
    let arch = architecture();
    let ty = |size, meta| arch.types().get_base(size, meta).ok();
    let mut manager = AddrSpaceManager::new();
    manager.insert_space(Rc::new(ConstantSpace::new())).unwrap();
    manager.insert_space(Rc::new(UniqueSpace::new(1, 0, false))).unwrap();
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 8, 1, 2, 0, 1, 1));
    manager.insert_space(ram.clone()).unwrap();
    let mut context = ArchContext::new(manager);
    context.stack_views = stack_views;
    let floats: Rc<dyn kuna_num::opbehavior::FloatFormatProvider> = Rc::new(NoFloats);
    kuna_num::opbehavior::register_instructions(&mut context.opbehaviors, &floats);
    let mut fd = Funcdata::new("f", "f", Rc::new(context), Address::new(ram.clone(), 0x1000), 0x1000_0000, 0x100).unwrap();
    let op = fd.new_op(inputs.len() as i32, fd.get_address().clone());
    fd.op_set_opcode(op, crate::typeop::type_op_for(code));
    let mut named: Vec<(VarnodeId, String)> = Vec::new();
    for (slot, &(size, meta, value)) in inputs.iter().enumerate() {
        let vn = match value {
            Some(value) => {
                let vn = fd.new_constant(size, value);
                fd.vbank_mut().get_mut(vn).unwrap().update_type(ty(size, meta).unwrap());
                vn
            }
            None => {
                let vn = fd.new_varnode(size, &Address::new(ram.clone(), 0x400 + 16 * slot as u64), ty(size, meta));
                named.push((vn, format!("v{slot}")));
                vn
            }
        };
        fd.op_set_input(op, vn, slot as i32).unwrap();
    }
    let result = fd.new_varnode(out.0, &Address::new(ram, 0x500), ty(out.0, out.1));
    fd.op_set_output(op, result).unwrap();
    fd.set_high_level();
    for (vn, name) in named {
        let high = fd.vbank().get(vn).unwrap().get_high().unwrap();
        fd.high_bank_mut().get_mut(high).unwrap().set_kuna_name(&name);
    }
    (fd, op)
}

fn print(code: OpCode, out: (i32, type_metatype), inputs: &[Value]) -> String {
    let (fd, op) = statement(code, out, inputs, false);
    let mut printer = PrintC::new();
    printer.set_output_stream();
    assert!(printer.op_wide_ir(&fd, &architecture(), op));
    printer.emit_mut().output_str().to_string()
}

/// The whole expression of `op`, for this compiler or for another one, and the
/// helpers it declares.
fn expression(fd: &Funcdata, op: OpId, ccarm: bool) -> (String, Vec<String>) {
    let mut printer = PrintC::new();
    printer.rt_ctx.ccarm = ccarm;
    printer.rt_ctx.enabled = true;
    printer.rt_ctx.ctypes = true;
    printer.set_output_stream();
    printer.op_push_ir(fd, &architecture(), op, None);
    let calls = printer.unit_calls().declarations();
    (printer.emit_mut().output_str().to_string(), calls)
}

/// `value >> (v0 != 0)`, a select of two constants computed without a branch,
/// assigned to a variable of `size` bytes.
fn selected(size: i32, meta: type_metatype, value: u64, ccarm: bool) -> String {
    use type_metatype::{TYPE_BOOL, TYPE_UINT as UINT};
    let (mut fd, op) = statement(OpCode::CPUI_INT_SRIGHT, (size, meta), &[(size, meta, Some(value)), (2, UINT, None)], false);
    let arch = architecture();
    let tested = fd.obank().get(op).unwrap().get_in(1).unwrap();
    let mut implied = |code, size, meta, inputs: &[VarnodeId]| {
        let def = fd.new_op(inputs.len() as i32, fd.get_address().clone());
        fd.op_set_opcode(def, crate::typeop::type_op_for(code));
        let out = fd.new_unique(size, arch.types().get_base(size, meta).ok());
        fd.op_set_output(def, out).unwrap();
        fd.vbank_mut().get_mut(out).unwrap().set_implied();
        (def, out, inputs.to_vec())
    };
    let (test, bit, _) = implied(OpCode::CPUI_INT_NOTEQUAL, 1, TYPE_BOOL, &[tested, tested]);
    let (extend, count, _) = implied(OpCode::CPUI_INT_ZEXT, 2, UINT, &[bit]);
    let zero = fd.new_constant(2, 0);
    fd.op_set_input(op, count, 1).unwrap();
    fd.op_set_input(extend, bit, 0).unwrap();
    fd.op_set_input(test, tested, 0).unwrap();
    fd.op_set_input(test, zero, 1).unwrap();
    let mut printer = PrintC::new();
    printer.rt_ctx.ccarm = ccarm;
    printer.set_output_stream();
    printer.emit_expression_ir(&fd, &arch, op);
    printer.emit_mut().output_str().to_string()
}

#[test]
fn a_selected_word_beside_a_negative_int_is_a_long() {
    use type_metatype::{TYPE_INT as INT, TYPE_UINT as UINT};
    // The value and its half, rounded down: 0x10000 and 0x8000 stay as they are.
    assert!(selected(4, INT, 0x1_0000, true).ends_with(" ? 0x8000 : 0x10000"));
    let pair = |size, ty, ccarm| {
        let arch = architecture();
        let ty = arch.types().get_base(size, ty).unwrap();
        let mut printer = PrintC::new();
        printer.rt_ctx.ccarm = ccarm;
        let mask = if size == 2 { 0xffff } else { 0xffff_ffff };
        printer.printed_arms([mask, 0x8000], size, &ty)
    };
    for ty in [INT, UINT] {
        assert_eq!(pair(4, ty, true), ["-1", "0x8000L"]);
        assert_eq!(pair(4, ty, false), ["-1", "0x8000"]);
    }
    assert_eq!(pair(2, INT, true), ["-1", "(int)0x8000"]);
    assert_eq!(pair(2, UINT, true), ["-1", "0x8000"]);
}

#[test]
fn a_selected_five_byte_value_is_a_structure_in_both_arms() {
    use type_metatype::{TYPE_INT as INT, TYPE_UINT as UINT, TYPE_UNKNOWN as UNKNOWN};
    for (value, on, off) in [
        (0x100_0000, "ZEXT45(0x800000L)", "ZEXT45(0x1000000L)"),
        (0xffff_0000, "ZEXT45(0x7fff8000L)", "ZEXT45(0xffff0000L)"),
        (0xff_ffff_0000, "SEXT45(-0x8000L)", "SEXT45(-0x10000L)"),
        (0xff_0001_0000, "SEXT45(-0x7fff8000L)", "CONCAT14(0xff,0x10000L)"),
        (0x80_0000_0000, "CONCAT14(0xc0,0)", "CONCAT14(0x80,0)"),
        (0x7f_ffff_ffff, "CONCAT14(0x3f,0xffffffffL)", "CONCAT14(0x7f,0xffffffffL)"),
    ] {
        for meta in [INT, UINT, UNKNOWN] {
            let c = selected(5, meta, value, true);
            assert!(c.ends_with(&format!(" ? {on} : {off}")), "{c}");
        }
        // Another compiler has an integer for the value, and no such helper.
        let other = selected(5, UINT, value, false);
        assert!(other.contains(" ? ") && !other.contains("45(") && !other.contains("CONCAT"), "{other}");
    }
    // Scalars do not depend on it.
    for (size, value) in [(1, 0x40), (2, 0x4000), (4, 0x100_0000)] {
        for meta in [INT, UINT] {
            assert_eq!(selected(size, meta, value, true), selected(size, meta, value, false));
        }
    }
}

#[test]
fn a_float_at_the_edge_of_a_wide_value_keeps_its_bits() {
    use type_metatype::{TYPE_FLOAT as FLOAT, TYPE_INT as INT, TYPE_UINT as UINT};
    use OpCode::{CPUI_INT_SEXT as SEXT, CPUI_INT_ZEXT as ZEXT, CPUI_PIECE as PIECE, CPUI_SUBPIECE as SUBPIECE};
    let (wide, float) = ((5, UINT, None), (4, FLOAT, None));
    assert_eq!(print(SUBPIECE, (4, FLOAT), &[wide, (4, UINT, Some(0))]), "BITS_FLOAT(SUB54(v0,0))");
    assert_eq!(print(SUBPIECE, (4, FLOAT), &[wide, (4, UINT, Some(1))]), "BITS_FLOAT(SUB54(v0,1))");
    assert_eq!(print(SUBPIECE, (4, UINT), &[wide, (4, UINT, Some(0))]), "SUB54(v0,0)");
    let (fd, op) = statement(PIECE, (6, UINT), &[(2, UINT, None), float], false);
    assert_eq!(expression(&fd, op, true).0, "CONCAT24(v0,FLOAT_BITS(v1))");
    assert_eq!(print(PIECE, (5, UINT), &[(1, UINT, None), float]), "CONCAT14(v0,FLOAT_BITS(v1))");
    assert_eq!(print(PIECE, (5, UINT), &[(1, UINT, None), (4, UINT, None)]), "CONCAT14(v0,v1)");
    // A constant is its bits already.
    assert_eq!(print(PIECE, (5, UINT), &[(1, UINT, None), (4, FLOAT, Some(0x3f80_0000))]), "CONCAT14(v0,0x3f800000L)");
    // As the upper four bytes.
    let high = print(PIECE, (5, UINT), &[float, (1, UINT, None)]);
    assert!(high.starts_with("OR5(SHL5(ZEXT45(FLOAT_BITS(v0)),8),ZEXT45("), "{high}");
    assert_eq!(print(ZEXT, (5, UINT), &[float]), "ZEXT45(FLOAT_BITS(v0))");
    let signed = print(SEXT, (5, INT), &[float]);
    assert!(signed.starts_with("SEXT45((") && signed.ends_with(")FLOAT_BITS(v0))"), "{signed}");
}

#[test]
fn a_float_and_a_long_exchange_all_their_bits() {
    use type_metatype::{TYPE_FLOAT as FLOAT, TYPE_INT as INT, TYPE_UINT as UINT, TYPE_UNKNOWN as UNKNOWN};
    use OpCode::{CPUI_CAST as CAST, CPUI_COPY as COPY};
    let one = Some(0x3f80_0000);
    for (code, out, input, text) in [
        (CAST, FLOAT, (4, UINT, None), "BITS_FLOAT(v0)"),
        (COPY, FLOAT, (4, INT, None), "BITS_FLOAT(v0)"),
        (CAST, FLOAT, (4, UINT, one), "BITS_FLOAT(0x3f800000)"),
        (CAST, UINT, (4, FLOAT, None), "FLOAT_BITS(v0)"),
        (COPY, UNKNOWN, (4, FLOAT, None), "FLOAT_BITS(v0)"),
        (CAST, INT, (4, FLOAT, None), "(long)FLOAT_BITS(v0)"),
        (CAST, UINT, (4, FLOAT, one), "0x3f800000"),
        (CAST, INT, (4, FLOAT, one), "(long)0x3f800000"),
    ] {
        let (fd, op) = statement(code, (4, out), &[input], false);
        let (printed, calls) = expression(&fd, op, true);
        assert_eq!(printed, text, "{code:?} {out:?}");
        for (helper, declaration) in [
            ("BITS_FLOAT", "float BITS_FLOAT(KUNA_ANY_ARGS);"), ("FLOAT_BITS", "undefined4 FLOAT_BITS(KUNA_ANY_ARGS);"),
        ] {
            assert_eq!(calls.iter().any(|call| call == declaration), text.contains(helper), "{calls:?}");
        }
        // Another compiler keeps the union.
        let (other, calls) = expression(&fd, op, false);
        assert_eq!(other.contains("union {"), text.contains("_"), "{other}");
        assert!(calls.is_empty(), "{calls:?}");
    }
}

#[test]
fn a_float_result_is_stored_in_a_long_as_bits() {
    use type_metatype::{TYPE_FLOAT as FLOAT, TYPE_INT as INT, TYPE_UINT as UINT};
    for (out, text) in [(UINT, "FLOAT_BITS(v0 + v1)"), (INT, "(long)FLOAT_BITS(v0 + v1)")] {
        let (fd, op) = statement(OpCode::CPUI_FLOAT_ADD, (4, out), &[(4, FLOAT, None); 2], true);
        assert_eq!(expression(&fd, op, true).0, text);
        assert!(expression(&fd, op, false).0.contains("union { float from; "));
    }
}

#[test]
fn a_word_helper_takes_the_bits_of_a_float() {
    use type_metatype::{TYPE_FLOAT as FLOAT, TYPE_UINT as UINT};
    let half = |value| statement(OpCode::CPUI_SUBPIECE, (2, UINT), &[(4, FLOAT, value), (4, UINT, Some(2))], false);
    let (fd, op) = half(None);
    assert_eq!(expression(&fd, op, true).0, "SUB42(FLOAT_BITS(v0),2)");
    let (fd, op) = half(Some(0x3f80_0000));
    assert_eq!(expression(&fd, op, true).0, "SUB42(0x3f800000,2)");
    // An operand computed in place has no address to read its bits from.
    let (mut fd, op) = half(None);
    let source = fd.obank().get(op).unwrap().get_in(0).unwrap();
    let root = fd.new_op(1, fd.get_address().clone());
    fd.op_set_opcode(root, crate::typeop::type_op_for(OpCode::CPUI_FLOAT_SQRT));
    let result = fd.new_unique(4, architecture().types().get_base(4, FLOAT).ok());
    fd.op_set_output(root, result).unwrap();
    fd.vbank_mut().get_mut(result).unwrap().set_implied();
    fd.op_set_input(op, result, 0).unwrap();
    fd.op_set_input(root, source, 0).unwrap();
    assert_eq!(expression(&fd, op, true).0, "SUB42(FLOAT_BITS(SQRT(v0)),2)");
}

/// The compiler's unary minus is a library call that leaves zeros and
/// denormalized numbers alone.
#[test]
fn a_sign_change_is_a_bit_operation() {
    use type_metatype::{TYPE_FLOAT as FLOAT, TYPE_INT as INT, TYPE_UINT as UINT};
    use OpCode::{CPUI_FLOAT_ABS as ABS, CPUI_FLOAT_NEG as NEG};
    for (code, size, out, text, other) in [
        (NEG, 4, FLOAT, "BITS_FLOAT(FLOAT_BITS(v0) ^ 0x80000000)", "-v0"),
        (ABS, 4, FLOAT, "BITS_FLOAT(FLOAT_BITS(v0) & 0x7fffffff)", "ABS(v0)"),
        (NEG, 8, FLOAT, "NEGATE_DOUBLE(v0)", "-v0"),
        (ABS, 8, FLOAT, "ABS_DOUBLE(v0)", "ABS(v0)"),
    ] {
        let (fd, op) = statement(code, (size, out), &[(size, FLOAT, None)], false);
        let (printed, calls) = expression(&fd, op, true);
        assert_eq!(printed, text);
        let returns = if size == 4 { "float BITS_FLOAT(" } else { "double " };
        assert!(calls.iter().any(|call| call.starts_with(returns)), "{calls:?}");
        assert_eq!(expression(&fd, op, false).0, other);
    }
    // A `long` that takes the result takes the bits.
    for (out, text) in [(UINT, "FLOAT_BITS(v0) ^ 0x80000000"), (INT, "(long)(FLOAT_BITS(v0) ^ 0x80000000)")] {
        let (fd, op) = statement(NEG, (4, out), &[(4, FLOAT, None)], true);
        assert_eq!(expression(&fd, op, true).0, text);
    }
}

/// The compiler has no integer of eight bytes: the bits of a `double` are a
/// structure of its words.
#[test]
fn a_double_and_two_longs_exchange_all_their_bits() {
    use type_metatype::{TYPE_FLOAT as FLOAT, TYPE_INT as INT, TYPE_UINT as UINT, TYPE_UNKNOWN as UNKNOWN};
    use OpCode::{CPUI_CAST as CAST, CPUI_PIECE as PIECE, CPUI_SUBPIECE as SUB};
    for (code, out, inputs, text) in [
        (PIECE, (8, UINT), &[(4, UINT, None), (4, UINT, None)][..], "CONCAT44(v0,v1)"),
        (PIECE, (6, UINT), &[(4, UINT, None), (2, UINT, None)], "CONCAT42(v0,v1)"),
        (SUB, (5, UINT), &[(8, UINT, None), (4, UINT, Some(0))], "LOW40(v0)"),
        (OpCode::CPUI_INT_ZEXT, (8, UINT), &[(6, UINT, None)], "ZEXT68(v0)"),
        (OpCode::CPUI_INT_ZEXT, (8, UINT), &[(5, UINT, None)], "ZEXT58(v0)"),
        (OpCode::CPUI_INT_SEXT, (8, INT), &[(5, INT, None)], "SEXT58(v0)"),
        (OpCode::CPUI_INT_ADD, (8, UINT), &[(8, UINT, None), (8, UINT, None)], "ADD8(v0,v1)"),
        (OpCode::CPUI_INT_SUB, (8, UINT), &[(8, UINT, None), (8, UINT, None)], "SUB8(v0,v1)"),
        (OpCode::CPUI_INT_2COMP, (8, INT), &[(8, INT, None)], "NEG8(v0)"),
        (OpCode::CPUI_INT_SRIGHT, (8, INT), &[(8, INT, None), (4, UINT, Some(63))], "SAR8(v0,0x3f)"),
        (OpCode::CPUI_INT_LEFT, (8, UINT), &[(8, UINT, None), (4, UINT, Some(16))], "SHL8(v0,0x10)"),
        (OpCode::CPUI_INT_RIGHT, (8, UINT), &[(8, UINT, None), (4, UINT, Some(16))], "SHR8(v0,0x10)"),
        (PIECE, (8, UINT), &[(4, FLOAT, None), (4, UINT, Some(1))], "CONCAT44(FLOAT_BITS(v0),1)"),
        (SUB, (4, UINT), &[(8, FLOAT, None), (4, UINT, Some(4))], "SUB84(DOUBLE_BITS(v0),4)"),
        (SUB, (4, INT), &[(8, FLOAT, None), (4, UINT, Some(0))], "(long)SUB84(DOUBLE_BITS(v0),0)"),
        (SUB, (2, UINT), &[(8, UNKNOWN, None), (4, UINT, Some(6))], "(unsigned int)SUB84(v0,6)"),
        (SUB, (4, FLOAT), &[(8, UINT, None), (4, UINT, Some(4))], "BITS_FLOAT(SUB84(v0,4))"),
        (CAST, (8, UINT), &[(8, FLOAT, None)], "DOUBLE_BITS(v0)"),
        (CAST, (8, FLOAT), &[(8, UINT, None)], "BITS_DOUBLE(v0)"),
        (CAST, (8, FLOAT), &[(8, UINT, Some(0x8000_0000_0000_0001))], "BITS_DOUBLE(CONCAT44(0x80000000,1))"),
        (CAST, (8, UINT), &[(8, INT, None)], "v0"),
        (OpCode::CPUI_INT_ZEXT, (8, UINT), &[(4, UINT, None)], "CONCAT44(0,v0)"),
        (OpCode::CPUI_INT_ZEXT, (8, UINT), &[(2, INT, None)], "CONCAT44(0,(unsigned int)v0)"),
        (OpCode::CPUI_INT_LEFT, (8, UINT), &[(8, UINT, None), (4, UINT, Some(32))], "CONCAT44(SUB84(v0,0),0)"),
        (OpCode::CPUI_INT_RIGHT, (8, INT), &[(8, FLOAT, None), (4, UINT, Some(32))], "CONCAT44(0,SUB84(DOUBLE_BITS(v0),4))"),
        (OpCode::CPUI_INT_EQUAL, (1, UINT), &[(8, UINT, None), (8, UINT, Some(0))], "EQ8(v0,CONCAT44(0,0))"),
        (OpCode::CPUI_INT_NOTEQUAL, (1, UINT), &[(8, FLOAT, None), (8, UINT, None)], "!EQ8(DOUBLE_BITS(v0),v1)"),
        (OpCode::CPUI_INT_AND, (8, UINT), &[(8, UINT, None), (8, UINT, Some(0xffff_ffff_ffff_0000))], "AND8(v0,CONCAT44(0xffffffff,0xffff0000))"),
    ] {
        let (fd, op) = statement(code, out, inputs, false);
        assert_eq!(expression(&fd, op, true).0, text);
        assert!(!expression(&fd, op, false).0.contains("DOUBLE_BITS"));
    }
}

#[test]
fn a_long_shifted_into_the_upper_half_keeps_a_zero_lower_half() {
    use type_metatype::TYPE_UINT as UINT;
    let (mut fd, op) = statement(OpCode::CPUI_INT_LEFT, (8, UINT), &[(4, UINT, None), (4, UINT, Some(32))], false);
    let low = fd.obank().get(op).unwrap().get_in(0).unwrap();
    let extend = fd.new_op(1, fd.get_address().clone());
    fd.op_set_opcode(extend, crate::typeop::type_op_for(OpCode::CPUI_INT_ZEXT));
    let wide = fd.new_unique(8, architecture().types().get_base(8, UINT).ok());
    fd.op_set_output(extend, wide).unwrap();
    fd.vbank_mut().get_mut(wide).unwrap().set_implied();
    fd.op_set_input(op, wide, 0).unwrap();
    fd.op_set_input(extend, low, 0).unwrap();
    assert_eq!(expression(&fd, op, true).0, "CONCAT44(v0,0)");
}

#[test]
fn a_masked_pair_is_tested_as_bits_in_either_branch_direction() {
    use super::modifiers;
    use type_metatype::{TYPE_BOOL, TYPE_UINT as UINT};
    for code in [OpCode::CPUI_INT_EQUAL, OpCode::CPUI_INT_NOTEQUAL] {
        let (mut fd, op) = statement(code, (1, TYPE_BOOL), &[(8, UINT, None), (8, UINT, Some(0))], false);
        let value = fd.obank().get(op).unwrap().get_in(0).unwrap();
        let and = fd.new_op(2, fd.get_address().clone());
        fd.op_set_opcode(and, crate::typeop::type_op_for(OpCode::CPUI_INT_AND));
        let mask = fd.new_constant(8, 0xffff_0000_0000);
        let bits = fd.new_unique(8, architecture().types().get_base(8, UINT).ok());
        fd.op_set_output(and, bits).unwrap();
        fd.vbank_mut().get_mut(bits).unwrap().set_implied();
        fd.op_set_input(op, bits, 0).unwrap();
        fd.op_set_input(and, value, 0).unwrap();
        fd.op_set_input(and, mask, 1).unwrap();
        for flipped in [false, true] {
            let mut printer = PrintC::new();
            printer.rt_ctx.ccarm = true;
            printer.rt_ctx.enabled = true;
            printer.rt_ctx.ctypes = true;
            printer.set_output_stream();
            printer.context.set_mod(modifiers::CONDITION_CONTEXT);
            if flipped { printer.context.set_mod(modifiers::NEGATETOKEN); }
            printer.op_push_ir(&fd, &architecture(), op, None);
            let not = if flipped == (code == OpCode::CPUI_INT_EQUAL) { "!" } else { "" };
            assert_eq!(printer.emit_mut().output_str(), format!("{not}EQ8(AND8(v0,CONCAT44(0xffff,0)),CONCAT44(0,0))"));
        }
    }
}
