use std::{fs, process::Command, rc::Rc};

use kuna_base::address::Address;
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion},
    loadimage::RawLoadImage,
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
:^choice is choice [ selector = following; ] { build choice; }
:stop is op=0 { return [r0]; }
"#;

#[derive(Default)]
struct Writes(Vec<u64>);
impl PcodeEmit for Writes {
    fn dump(&mut self, _: &Address, op: OpCode, _: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        assert_eq!(op, OpCode::CPUI_COPY);
        self.0.push(inputs[0].offset);
    }
}

#[test]
fn a_context_token_needs_mapped_bytes_but_does_not_consume_them() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("look.slaspec");
    let output = dir.path().join("look.sla");
    fs::write(&input, SOURCE).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_slacomp"))
        .arg(input).arg(&output).output().unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let mut engine = Sleigh::new(Box::new(RawLoadImage::new("test")), Box::new(ContextInternal::new()));
    engine.initialize_from_sla(&fs::read(output).unwrap()).unwrap();
    let ram = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
    let pc = Address::new(Rc::clone(&ram), 0);
    let mut writes = Writes::default();
    for (next, name, value) in [(0x80, "set", 1), (0, "clear", 0)] {
        let mut raw = RawLoadImage::from_bytes("test", vec![0x51, next]);
        raw.attach_to_space(Rc::clone(&ram));
        engine.set_loader(Box::new(raw));
        let row = engine.print_assembly_structured(&pc).unwrap();
        assert_eq!((row.length, row.mnemonic.as_str()), (1, name));
        let mut key = None;
        assert_eq!(engine.one_instruction_keyed(&mut writes, &pc, &mut key).unwrap(), 1);
        assert_eq!(writes.0.pop(), Some(value));
        assert_eq!(key, None, "a primary-byte replay would miss the selector");
    }
    assert_eq!(engine.instruction_length(&(&pc + 1_i64)).unwrap(), 1);
    let hole = MappedBytes::new(vec![MappedRegion::bytes(0, [0x51]), MappedRegion::bytes(2, [0])]).unwrap();
    assert!(engine.one_instruction_checked(&mut writes, &pc, &hole).is_err());
    let mut map = MappedLoadImage::new("hole", hole);
    map.attach_to_space(Rc::clone(&ram));
    engine.set_loader(Box::new(map));
    assert!(engine.instruction_length(&pc).is_err());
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
        assert!(engine.print_assembly_structured(&pc).is_err());
        assert!(engine.one_instruction(&mut writes, &pc).is_err());
        assert!(writes.0.is_empty());
    }
}
