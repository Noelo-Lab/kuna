use std::{fs, process::Command, rc::Rc, sync::Arc};

use kuna_base::{address::Address, space::AddrSpace};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion},
    kuna_sharedbytes::SharedBytesImage,
    loadimage::{ImageBytes, LoadImage, RawLoadImage},
    sleigh::Sleigh,
    translate::{PcodeEmit, Translate},
};

// A one-byte instruction whose meaning depends on the next byte, even
// though that byte is the start of an independently decodable instruction.
const SOURCE: &str = r#"
define endian=little;
define space ram type=ram_space size=4 default;
define space register type=register_space size=4;
define register offset=0 size=4 [ r0 contextreg ];
define context contextreg selector=(0,0) noflow;
define token octet(8) op=(0,7);
define token pair(16) following=(15,15);
choice: "clear" is selector=0 & op=0x51 { r0 = 0; }
choice: "set"   is selector=1 & op=0x51 { r0 = 1; }
choice: "wide"  is selector=0 & op=0x52; op=0 { r0 = 2; }
:^choice SELECTOR { build choice; }
:stop is op=0 { r0 = 3; }
"#;

#[derive(Default)]
struct Writes(Vec<u64>);
impl PcodeEmit for Writes {
    fn dump(&mut self, _: &Address, op: OpCode, _: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        assert_eq!(op, OpCode::CPUI_COPY);
        self.0.push(inputs[0].offset);
    }
}

/// The operands and actions of the root, and the length of its 0x51 form.
/// An operand that is just a token field consumes that token. One defined by
/// arithmetic has no length, so the selector stays outside the instruction.
const ROOTS: &[(&str, i32)] = &[
    ("is choice [ selector = following; ]", 1),
    ("sel is choice [ sel = following; selector = sel; ]", 2),
    ("sel is choice [ sel = following + 0; selector = sel; ]", 1),
    ("base sel is choice [ base = following; sel = base + 0; selector = sel; ]", 2),
    ("base sel is choice [ base = following + 0; sel = base + 0; selector = sel; ]", 1),
];

#[test]
fn a_context_token_needs_mapped_bytes_even_through_operands() {
    for &(root, length) in ROOTS {
        check_selector(root, length);
    }
}

fn machine(source: &str) -> (Sleigh, Rc<AddrSpace>) {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("look.slaspec");
    let output = dir.path().join("look.sla");
    fs::write(&input, source).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_slacomp"))
        .arg(input).arg(&output).output().unwrap();
    assert!(built.status.success(), "{source}: {}", String::from_utf8_lossy(&built.stderr));
    let mut engine = Sleigh::new(Box::new(RawLoadImage::new("test")), Box::new(ContextInternal::new()));
    engine.initialize_from_sla(&fs::read(output).unwrap()).unwrap();
    let ram = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
    (engine, ram)
}

fn check_selector(root: &str, length: i32) {
    let (mut engine, ram) = machine(&SOURCE.replace("SELECTOR", root));
    let pc = Address::new(Rc::clone(&ram), 0);
    let mut writes = Writes::default();
    for (next, name, value) in [(0x80, "set", 1), (0, "clear", 0)] {
        let full = MappedBytes::new(vec![MappedRegion::bytes(0, [0x51, next])]).unwrap();
        let mut raw = RawLoadImage::from_bytes("test", vec![0x51, next]);
        raw.attach_to_space(Rc::clone(&ram));
        engine.set_loader(Box::new(raw));
        let row = engine.print_assembly_structured(&pc).unwrap();
        assert_eq!((row.length, row.mnemonic.as_str()), (length, name), "{root}");
        let mut key = None;
        assert_eq!(engine.one_instruction_keyed(&mut writes, &pc, &mut key).unwrap(), length);
        assert_eq!(writes.0.pop(), Some(value));
        assert_eq!(engine.one_instruction_checked(&mut writes, &pc, &full).unwrap(), length);
        assert_eq!(writes.0.pop(), Some(value));
        // A replay compares the instruction's own bytes. One of a single
        // byte would give "set" and "clear" the same key.
        assert_eq!(key.is_some(), length == 2, "{root}");
    }
    assert_eq!(engine.instruction_length(&(&pc + 1_i64)).unwrap(), 1);
    let hole = MappedBytes::new(vec![MappedRegion::bytes(0, [0x51]), MappedRegion::bytes(2, [0])]).unwrap();
    assert!(engine.one_instruction_checked(&mut writes, &pc, &hole).is_err(), "{root}");
    let mut map = MappedLoadImage::new("hole", hole);
    map.attach_to_space(Rc::clone(&ram));
    engine.set_loader(Box::new(map));
    assert!(engine.instruction_length(&pc).is_err(), "{root}");
    let mut raw = RawLoadImage::from_bytes("test", vec![0x52, 0]);
    raw.attach_to_space(Rc::clone(&ram));
    engine.set_loader(Box::new(raw));
    assert_eq!(engine.one_instruction(&mut writes, &pc).unwrap(), 2);
    assert_eq!(writes.0.pop(), Some(2));
    // A zero in the missing byte would select either a one-byte "clear"
    // or a two-byte "wide". Neither is an instruction in this image.
    for first in [0x51, 0x52] {
        let mut raw = RawLoadImage::from_bytes("test", vec![first]);
        raw.attach_to_space(Rc::clone(&ram));
        engine.set_loader(Box::new(raw));
        let complete = MappedBytes::new(vec![MappedRegion::bytes(0, [first, 0])]).unwrap();
        assert!(engine.one_instruction_checked(&mut writes, &pc, &complete).is_err(), "{root}: {first:#x}");
        assert!(engine.print_assembly_structured(&pc).is_err(), "{root}: {first:#x}");
        assert!(engine.one_instruction(&mut writes, &pc).is_err(), "{root}: {first:#x}");
        assert!(writes.0.is_empty());
    }
}

/// A map's zero-filled memory can hold an instruction, as before, but only
/// byte-backed regions can hold a selector, even when both read as zero.
#[test]
fn zero_filled_regions_hold_instructions_but_not_selectors() {
    let (mut engine, ram) = machine(&SOURCE.replace("SELECTOR", ROOTS[0].0));
    let bytes = Arc::new(MappedBytes::new(vec![
        MappedRegion::bytes(0x1000, [0x51]),
        MappedRegion::bytes(0x1001, [0, 0x51]),
        MappedRegion::zero_filled(0x1003, 4).executable(true),
        MappedRegion::bytes(0x1007, [0x51, 0x80, 0x52]),
        MappedRegion::zero_filled(0x100a, 1),
        MappedRegion::bytes(0x100b, [0x52]),
        MappedRegion::bytes(0x100c, [0]),
    ]).unwrap());
    let open = |shared: bool| -> Box<dyn LoadImage> {
        if shared {
            let mut image = SharedBytesImage::new("map", Arc::clone(&bytes) as Arc<dyn ImageBytes>);
            image.attach_to_space(Rc::clone(&ram));
            Box::new(image)
        } else {
            let map = MappedBytes::new(bytes.regions().to_vec()).unwrap();
            let mut image = MappedLoadImage::new("map", map);
            image.attach_to_space(Rc::clone(&ram));
            Box::new(image)
        }
    };
    for (lo, hi, mapped, supplied) in [
        (0x1000, 0x1003, true, true),   // two byte-backed regions
        (0x1003, 0x1007, true, false),  // zero fill alone
        (0x1002, 0x1004, true, false),  // into it
        (0x1006, 0x1008, true, false),  // out of it
        (0x1002, 0x1008, true, false),  // across it, with both ends supplied
        (0x100b, 0x100d, true, true),
        (0x100c, 0x100e, false, false), // past the map
    ] {
        assert_eq!(bytes.mapped_covers(lo, hi), mapped, "{lo:#x}..{hi:#x}");
        assert_eq!(bytes.supplied_covers(lo, hi), supplied, "{lo:#x}..{hi:#x}");
        for shared in [false, true] {
            let start = Address::new(Rc::clone(&ram), lo);
            let got = open(shared).supplied_bytes(&start, (hi - lo) as u32);
            assert_eq!(got, Some(supplied), "{lo:#x}..{hi:#x} shared={shared}");
        }
    }
    for (at, expected) in [
        (0x1000, Some((1, 0))), // the next region states this zero
        (0x1002, None),         // the selector is zero fill
        (0x1003, Some((1, 3))), // an instruction in executable zero fill
        (0x1006, Some((1, 3))),
        (0x1007, Some((1, 1))),
        (0x1009, None),         // consuming zero fill does not supply it
        (0x100b, Some((2, 2))),
    ] {
        let pc = Address::new(Rc::clone(&ram), at);
        for (shared, checked) in [(false, false), (false, true), (true, false), (true, true)] {
            engine.set_loader(open(shared));
            let mut writes = Writes::default();
            let length = if checked {
                engine.one_instruction_checked(&mut writes, &pc, &*bytes)
            } else {
                engine.one_instruction(&mut writes, &pc)
            };
            let got = length.ok().map(|length| (length, writes.0[0]));
            assert_eq!(got, expected, "{at:#x} shared={shared} checked={checked}");
            assert_eq!(writes.0.len(), usize::from(expected.is_some()));
        }
    }
}
