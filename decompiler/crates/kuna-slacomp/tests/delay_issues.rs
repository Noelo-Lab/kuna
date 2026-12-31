//! `delayslot_issues(n)`: a delay group of n whole instructions, whatever their
//! encoded lengths, next to the byte-counted `delayslot`.

use std::{fs, process::Command, rc::Rc};

use kuna_base::{address::Address, error::KunaResult, space::AddrSpace};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion},
    loadimage::{ImageBytes, RawLoadImage},
    sleigh::Sleigh,
    translate::{AssemblyEmit, PcodeEmit, Translate},
};

const HEADER: &str = r#"
define endian=little;
define space ram type=ram_space size=4 default;
define space register type=register_space size=4;
define register offset=0 size=4 [ r0 r1 r2 r3 r4 r5 link contextreg ];
define context contextreg empty=(0,0) noflow mode=(1,1) noflow;
define token octet(8) op=(0,7);
define token small(8) simm=(0,7) signed imm8=(0,7);
define token medium(16) imm16=(0,15);
define token large(24) pad=(0,23);
"#;

const INSTRUCTIONS: &str = r#"
macro two_slots(flag) { flag = 1; delayslot_issues(2); }

dest: reloc is simm [ reloc = inst_start + simm; ] { export *[ram]:4 reloc; }
after: reloc is simm [ reloc = inst_next + simm; ] { export *[const]:4 reloc; }
cc: "z" is epsilon { tmp:1 = r0 == 0; export tmp; }
slot: "slot" is imm8 { delayslot_issues(1); }
legacy: "legacy" is imm8 { delayslot(1); }

with : empty=0 {
:inc is op=0x01 { r0 = r0 + 1; }
:set2 imm8 is op=0x02; imm8 { r1 = imm8; }
:set3 imm16 is op=0x03; imm16 { r2 = imm16; }
:set6 imm16 is op=0x06; imm16; pad { r3 = imm16; }
:lea after is op=0x04; after { r4 = after; }
:incz cc is op=0x05 & cc { if (!cc) goto <done>; r5 = r5 + 1; <done> }

:b1 dest is op=0x11; dest; imm8 { delayslot_issues(1); goto dest; }
:b2 dest is op=0x12; dest; imm8 { two_slots(r5); goto dest; }
:bl after is op=0x13; after; imm8 { link = inst_next; delayslot_issues(2); call [after]; }
:bz cc, dest is op=0x14 & cc; dest; imm8 { delayslot_issues(2); if (cc) goto dest; }
:bytes dest is op=0x15; dest; imm8 { link = inst_next; delayslot(4); goto dest; }
:b15 dest is op=0x1f; dest; imm8 { delayslot_issues(15); goto dest; }
:split is op=0x16 { delayslot_issues(2); r5 = 9; delayslot_issues(1); }
:paths legacy is op=0x17; legacy {
    if (r0 == 0) goto <other>;
    build legacy;
    goto <done>;
  <other>
    delayslot(1);
  <done>
}

:segmented is op=0x18 [ mode=1; globalset(inst_next, mode); ] {
    delayslot_issues(3);
    r5 = 9;
    delayslot_issues(1);
}
:escape is op=0x19 { goto inst_next; }
:escapeif is op=0x1a { if (r0 == 0) goto inst_next; }
:escapeind is op=0x1b { goto [r0]; }
:invoke is op=0x1c { call inst_next; }
:invokeind is op=0x1d { call [r0]; }
:leave is op=0x1e { return [link]; }
:enter is op=0x20 [ mode=1; globalset(inst_next, mode); ] { delayslot_issues(2); r5 = 9; }
:vanish is op=0x21 [ empty=1; globalset(inst_next, empty); ] { delayslot_issues(1); r5 = 9; }
:pick is op=0x22 & mode=0 { r5 = 1; }
:pick is op=0x22 & mode=1 { r5 = 2; }
:twice slot is op=0x23; slot { delayslot_issues(1); }
:mixed slot is op=0x24; slot { delayslot(1); }
}
:nothing is empty=1 { r5 = 7; }
"#;

const R1: u64 = 4;
const R2: u64 = 8;
const R3: u64 = 12;
const R4: u64 = 16;
const R5: u64 = 20;
const LINK: u64 = 24;

const INC: &[u8] = &[1];
const SET2: &[u8] = &[2, 0x22];
const SET3: &[u8] = &[3, 0x33, 0x44];
const SET6: &[u8] = &[6, 0x66, 0x77, 0, 0, 0];

type Place = (String, u64);

#[derive(Clone, Debug, PartialEq)]
struct Op {
    code: OpCode,
    out: Option<Place>,
    ins: Vec<Place>,
}

#[derive(Default)]
struct Capture(Vec<Op>);
impl PcodeEmit for Capture {
    fn dump(&mut self, _: &Address, code: OpCode, out: Option<&VarnodeData>, ins: &[VarnodeData]) {
        let place = |vn: &VarnodeData| (vn.space.as_ref().unwrap().get_name().to_string(), vn.offset);
        self.0.push(Op { code, out: out.map(place), ins: ins.iter().map(place).collect() });
    }
}

#[derive(Default)]
struct Text(Vec<(String, String)>);
impl AssemblyEmit for Text {
    fn dump(&mut self, _: &Address, mnemonic: &str, body: &str) {
        self.0.push((mnemonic.to_string(), body.to_string()));
    }
}

/// The compiled language, or the compiler's messages.
fn compile(source: &str) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("issues.slaspec");
    let output = dir.path().join("issues.sla");
    fs::write(&input, source).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_slacomp")).arg(&input).arg(&output).output().unwrap();
    if built.status.success() {
        Ok(fs::read(output).unwrap())
    } else {
        Err(String::from_utf8_lossy(&[built.stdout, built.stderr].concat()).into_owned())
    }
}

struct Machine {
    engine: Sleigh,
    ram: Rc<AddrSpace>,
}

impl Machine {
    fn new() -> Machine {
        Machine::of(&format!("{HEADER}{INSTRUCTIONS}"))
    }

    fn of(source: &str) -> Machine {
        let sla = compile(source).unwrap_or_else(|messages| panic!("{messages}"));
        let mut engine = Sleigh::new(Box::new(RawLoadImage::new("test")), Box::new(ContextInternal::new()));
        engine.initialize_from_sla(&sla).unwrap();
        let ram = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
        Machine { engine, ram }
    }

    fn at(&self, offset: u64) -> Address {
        Address::new(Rc::clone(&self.ram), offset)
    }

    /// Map exactly these regions and return the map.
    fn map(&mut self, regions: &[(u64, &[u8])]) -> MappedBytes {
        let bytes = || {
            MappedBytes::new(regions.iter().map(|&(at, bytes)| MappedRegion::bytes(at, bytes)).collect()).unwrap()
        };
        let mut loader = MappedLoadImage::new("test", bytes());
        loader.attach_to_space(Rc::clone(&self.ram));
        self.engine.set_loader(Box::new(loader));
        bytes()
    }

    fn lift(&self, offset: u64) -> KunaResult<(i32, Vec<Op>)> {
        let mut ops = Capture::default();
        self.engine.one_instruction(&mut ops, &self.at(offset)).map(|len| (len, ops.0))
    }

    fn lift_checked(&self, offset: u64, image: &dyn ImageBytes) -> KunaResult<(i32, Vec<Op>)> {
        let mut ops = Capture::default();
        self.engine.one_instruction_checked(&mut ops, &self.at(offset), image).map(|len| (len, ops.0))
    }

    /// Lift at 0x100 through both entry points, which must agree.
    fn group(&mut self, code: &[u8]) -> (i32, Vec<Op>) {
        let image = self.map(&[(0x100, code)]);
        let plain = self.lift(0x100).unwrap();
        assert_eq!(self.lift_checked(0x100, &image).unwrap(), plain);
        plain
    }

    fn assert_refused(&mut self, regions: &[(u64, &[u8])], at: u64) {
        let image = self.map(regions);
        let mut ops = Capture::default();
        assert!(self.engine.one_instruction(&mut ops, &self.at(at)).is_err(), "{regions:x?}");
        assert!(self.engine.one_instruction_checked(&mut ops, &self.at(at), &image).is_err(), "{regions:x?}");
        assert!(ops.0.is_empty(), "a refused group emitted {:?}", ops.0);
    }
}

/// Constants copied into registers, in order.
fn sets(ops: &[Op]) -> Vec<(u64, u64)> {
    ops.iter()
        .filter(|op| op.code == OpCode::CPUI_COPY && op.ins[0].0 == "const")
        .filter_map(|op| op.out.as_ref().filter(|out| out.0 == "register").map(|out| (out.1, op.ins[0].1)))
        .collect()
}

#[test]
fn a_group_is_counted_in_instructions_of_any_length() {
    let mut m = Machine::new();
    let (len, ops) = m.group(&[&[0x12, 0x40, 0], SET3, SET6].concat());
    assert_eq!(len, 12);
    assert_eq!(sets(&ops), [(R5, 1), (R2, 0x4433), (R3, 0x7766)]);
    let last = ops.last().unwrap();
    assert_eq!((last.code, &last.ins[0]), (OpCode::CPUI_BRANCH, &("ram".to_string(), 0x140)));

    for first in [INC, SET2, SET3, SET6] {
        for second in [INC, SET2, SET3, SET6] {
            // A further instruction is mapped but stays outside the group.
            let (len, ops) = m.group(&[&[0x12, 0x40, 0], first, second, SET2].concat());
            assert_eq!(len as usize, 3 + first.len() + second.len());
            assert_eq!(ops.len(), 4, "flag, two slots, branch");
        }
    }

    let (len, ops) = m.group(&[&[0x16], SET3, SET6, SET3, INC].concat());
    assert_eq!(len, 13);
    assert_eq!(sets(&ops), [(R2, 0x4433), (R3, 0x7766), (R5, 9), (R2, 0x4433)]);
    let (len, ops) = m.group(&[&[0x1f, 0, 0][..], &SET6.repeat(15)].concat());
    assert_eq!(len, 3 + 15 * 6);
    assert_eq!(sets(&ops), [(R3, 0x7766); 15]);
}

#[test]
fn next_instruction_addresses_follow_their_own_scope() {
    let mut m = Machine::new();
    // The slot's operand counts from the end of the slot. The p-code link
    // counts from the end of the group, and the branch operand from the branch.
    let code = [&[0x13, 0x10, 0], &[4, 0xfe][..], SET6].concat();
    let (len, ops) = m.group(&code);
    assert_eq!(len, 11);
    assert_eq!(sets(&ops), [(LINK, 0x10b), (R4, 0x103), (R3, 0x7766)]);

    let mut alone = Text::default();
    m.engine.print_assembly(&mut alone, &m.at(0x100)).unwrap();
    let (mut joined, mut lifted) = (Text::default(), Capture::default());
    let pc = m.at(0x100);
    assert_eq!(m.engine.one_instruction_with_assembly(&mut lifted, &mut joined, &pc).unwrap(), 11);
    assert_eq!(joined.0, alone.0);
    assert_eq!(alone.0, [("bl".to_string(), "0x113".to_string())]);
    assert_eq!(lifted.0, ops);
    assert_eq!(m.engine.instruction_length(&pc).unwrap(), 3);
}

/// A jump to the rounded end of a group is direct once its slots are read.
#[test]
fn a_target_computed_from_the_end_of_a_group_is_direct() {
    let group = r#"
:over is op=0x25 { delayslot_issues(2); local to:4 = inst_next; to = (to + 3) & 0xfffffffc; goto [to]; }
:loop is op=0x26 {
    local left:1 = 2;
  <again>
    delayslot_issues(1);
    left = left - 1;
    if (left != 0) goto <again>;
    local to:4 = inst_next;
    goto [to + 1];
}
:byreg is op=0x27 { delayslot_issues(1); local to:4 = inst_next + r0; goto [to]; }
:either is op=0x28 {
    delayslot_issues(1);
    local to:4 = inst_next;
    if (r0 == 0) goto <go>;
    to = to + 1;
  <go>
    goto [to];
}
:alone is op=0x29 { local to:4 = inst_next; to = (to + 3) & 0xfffffffc; goto [to]; }
:bytewise is op=0x2a { delayslot(1); local to:4 = inst_next; to = (to + 3) & 0xfffffffc; goto [to]; }
}
:nothing is empty=1"#;
    let source = format!("{HEADER}{INSTRUCTIONS}").replacen("}\n:nothing is empty=1", group, 1);
    let mut m = Machine::of(&source);
    let jump = |ops: &[Op]| (ops.last().unwrap().code, ops.last().unwrap().ins[0].clone());
    let to = |at: u64| (OpCode::CPUI_BRANCH, ("ram".to_string(), at));
    // The same encoding ends its group at 0x103, 0x104, 0x105 or 0x109.
    for (slots, end) in [
        ([INC, INC].concat(), 0x104), ([INC, SET2].concat(), 0x104), ([SET2, SET2].concat(), 0x108), ([SET2, SET6].concat(), 0x10c),
    ] {
        let (len, ops) = m.group(&[&[0x25][..], &slots].concat());
        assert_eq!((len as usize, jump(&ops)), (1 + slots.len(), to(end)), "{slots:x?}");
    }
    let (_, ops) = m.group(&[&[0x26][..], SET3].concat());
    assert_eq!(jump(&ops), to(0x105));
    let again: Vec<_> = ops.iter().filter(|op| op.code == OpCode::CPUI_CBRANCH).collect();
    assert!(again.len() == 1 && again[0].ins[0].0 == "const", "{ops:?}");
    // A register, two values, no slots, and slots counted in bytes.
    for code in [&[0x27, 1][..], &[0x28, 1], &[0x29], &[0x2a, 1]] {
        let (_, ops) = m.group(code);
        assert_eq!(jump(&ops).0, OpCode::CPUI_BRANCHIND, "{code:x?}");
    }
}

/// An indirect branch counts in words, the direct one in bytes.
#[test]
fn a_direct_target_counts_in_bytes() {
    let source = HEADER.replace("type=ram_space size=4 default", "type=ram_space size=4 wordsize=2 default")
        + ":inc is op=0x01 { r0 = r0 + 1; }\n\
           :over is op=0x25 { delayslot_issues(1); local to:4 = inst_next; to = (to >> 1) + 3; goto [to]; }\n";
    let mut m = Machine::of(&source);
    let (_, ops) = m.group(&[0x25, 1]);
    let last = ops.last().unwrap();
    assert_eq!((last.code, &last.ins[0]), (OpCode::CPUI_BRANCH, &("ram".to_string(), 0x108)));
}

#[test]
fn slots_have_their_own_temporaries_and_labels() {
    let mut m = Machine::new();
    let (_, ops) = m.group(&[0x14, 0x40, 0, 5, 5]);
    let branches: Vec<_> = ops.iter().filter(|op| op.code == OpCode::CPUI_CBRANCH).collect();
    let [first, second, main] = branches.as_slice() else { panic!("{ops:?}") };
    assert_eq!(first.ins[0].0, "const");
    assert_eq!(first.ins[0], second.ins[0], "each slot jumps to its own label");
    assert_eq!(main.ins[0], ("ram".to_string(), 0x140));
    // The slots test the same condition through the same constructor. The one
    // the branch sampled before them must survive.
    let writers = ops.iter().filter(|op| op.out.as_ref() == Some(&main.ins[1])).count();
    assert_eq!(writers, 1);
}

#[test]
fn every_byte_of_the_group_must_be_mapped() {
    let mut m = Machine::new();
    let mut code = [&[0x12, 0x40, 0], SET3, SET6].concat();
    for op in [0x12, 0x15] {
        code[0] = op;
        for hole in 0..code.len() {
            let parts = [(0x100, &code[..hole]), (0x101 + hole as u64, &code[hole + 1..])];
            let regions: Vec<_> = parts.into_iter().filter(|(_, bytes)| !bytes.is_empty()).collect();
            m.assert_refused(&regions, 0x100);
        }
    }
    // The next instruction would start at address 0, which is mapped.
    m.assert_refused(&[(0xffff_fffd, &[0x11, 0, 0]), (0, INC)], 0xffff_fffd);
}

#[test]
fn slots_with_slots_or_no_bytes_are_refused() {
    let mut m = Machine::new();
    let inner = [&[0x11, 0, 0], INC].concat();
    let bytes = [&[0x15, 0, 0], SET2, SET2].concat();
    for outer in [0x11, 0x12, 0x15] {
        for nested in [&inner, &bytes] {
            let code = [&[outer, 0, 0], &nested[..], SET6, SET6].concat();
            let image = m.map(&[(0x100, &code)]);
            assert!(m.lift(0x100).is_err(), "{code:x?}");
            assert!(m.lift_checked(0x100, &image).is_err(), "{code:x?}");
        }
    }
    m.assert_refused(&[(0x100, &[0x21, 1, 1])], 0x100);
    // Two operands of one instruction cannot both claim slots.
    for op in [0x23, 0x24] {
        m.assert_refused(&[(0x100, &[op, 0, 1, 1])], 0x100);
    }
}

#[test]
fn a_refused_group_leaves_no_context_behind() {
    let mut m = Machine::new();
    let pick = |m: &Machine| sets(&m.lift(0x101).unwrap().1);
    // An escaping fourth instruction invalidates the entire group, not
    // just the second segment. A local conditional still works there.
    for transfer in 0x19..=0x1e {
        m.assert_refused(&[(0x100, &[0x18, 0x22, 1, 1, transfer])], 0x100);
        assert!(m.engine.last_context_commits().is_empty());
        assert_eq!(pick(&m), [(R5, 1)]);
    }
    m.map(&[(0x100, &[0x18, 0x22, 1, 1, 0x05])]);
    {
        let _scope = m.engine.decode_context_scope().unwrap();
        let (len, ops) = m.lift(0x100).unwrap();
        assert_eq!(len, 5);
        assert_eq!(sets(&ops), [(R5, 2), (R5, 9)]);
        assert_eq!(pick(&m), [(R5, 2)]);
    }
    // The first slot is resolved under the committed mode, the second is missing.
    m.assert_refused(&[(0x100, &[0x20, 0x22])], 0x100);
    assert!(m.engine.last_context_commits().is_empty());
    assert_eq!(pick(&m), [(R5, 1)]);
    m.assert_refused(&[(0x100, &[0x21, 0x22])], 0x100);
    assert_eq!(pick(&m), [(R5, 1)]);

    m.map(&[(0x100, &[0x20, 0x22, 0x22])]);
    {
        let _scope = m.engine.decode_context_scope().unwrap();
        assert_eq!(sets(&m.lift(0x100).unwrap().1), [(R5, 2), (R5, 1), (R5, 9)]);
        assert_eq!(pick(&m), [(R5, 2)]);
    }
    assert_eq!(pick(&m), [(R5, 1)], "an enclosing scope still undoes the group");
    let (len, ops) = m.lift(0x100).unwrap();
    assert_eq!((len, sets(&ops)), (3, vec![(R5, 2), (R5, 1), (R5, 9)]));
    assert_eq!(m.engine.last_context_commits().len(), 1);
    assert_eq!(pick(&m), [(R5, 2)]);
}

#[test]
fn delayslot_still_counts_bytes() {
    let mut m = Machine::new();
    for (slots, len, writes) in [
        ([SET2, SET2, SET3].concat(), 7, vec![(LINK, 0x107), (R1, 0x22), (R1, 0x22)]),
        ([SET3, SET3, SET3].concat(), 9, vec![(LINK, 0x109), (R2, 0x4433), (R2, 0x4433)]),
        ([SET6, SET3].concat(), 9, vec![(LINK, 0x109), (R3, 0x7766)]),
    ] {
        let (got, ops) = m.group(&[&[0x15, 0x40, 0], &slots[..]].concat());
        assert_eq!((got, sets(&ops)), (len, writes));
    }
    let (len, ops) = m.group(&[&[0x17, 0], SET3].concat());
    assert_eq!(len, 5);
    assert_eq!(sets(&ops), [(R2, 0x4433), (R2, 0x4433)]);
    assert_eq!(m.engine.base().max_delay_slot_bytes(), 4);

    // Only the new directive reserves address bits in temporaries.
    let with = |body: &str| Machine::of(&format!("{HEADER}:x is op=1 {{ {body} r0 = 1; }}\n"));
    let layout = |m: &Machine| {
        let base = m.engine.base();
        (m.engine.may_have_delay_slots(), base.max_delay_slot_bytes(), base.get_unique_allocatemask())
    };
    assert_eq!(layout(&with("")), (false, 0, 0));
    assert_eq!(layout(&with("delayslot(1);")), (true, 1, 0));
    assert_eq!(layout(&with("delayslot_issues(1);")), (true, 0, 0xff));
}

#[test]
fn the_compiler_rejects_bad_directives() {
    for (body, message) in [
        ("delayslot_issues(0);", "count must be from 1 to 15"),
        ("delayslot_issues(16);", "count must be from 1 to 15"),
        ("delayslot_issues(0x100000001);", "count must be from 1 to 15"),
        ("delayslot_issues(15); delayslot_issues(1);", "total exceeds 15"),
        ("delayslot(1); delayslot_issues(1);", "Multiple delay slot directives"),
        ("slots(r0); delayslot(1);", "Multiple delay slot directives"),
        ("<<other>> delayslot_issues(1);", "only allowed in the main section"),
    ] {
        let source = format!(
            "{HEADER}macro slots(x) {{ x = 1; delayslot_issues(1); }}\n:x is op=1 {{ r0 = 1; {body} }}\n"
        );
        let messages = compile(&source).expect_err(body);
        assert!(messages.contains(message), "{body}: {messages}");
    }
}

/// A CROSSBUILD target resolved ahead of the slots is not one of them.
#[test]
fn a_crossbuild_before_the_slots_does_not_join_the_group() {
    let mut m = Machine::of(&format!(
        "{HEADER}{INSTRUCTIONS}
prev: reloc is epsilon [ reloc = inst_start - 1; ] {{ export *[ram]:4 reloc; }}
with : empty=0 {{
:mark is op=0x30 {{ r5 = 4; <<late>> r3 = 9; }}
:bytecross prev is op=0x31 & prev {{ crossbuild prev,late; delayslot(1); }}
:countcross prev is op=0x32 & prev {{ crossbuild prev,late; delayslot_issues(1); }}
}}
"
    ));
    for owner in [0x31, 0x32] {
        let image = m.map(&[(0x100, &[&[0x30, owner], SET2].concat())]);
        let (len, ops) = m.lift_checked(0x101, &image).unwrap();
        assert_eq!((len, sets(&ops)), (3, vec![(R3, 9), (R1, 0x22)]), "{owner:#x}");
        assert_eq!(m.lift(0x101).unwrap(), (len, ops));
    }
}
