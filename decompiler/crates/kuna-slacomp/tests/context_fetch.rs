use std::{fs, process::Command, rc::Rc};

use kuna_base::{address::Address, error::KunaResult};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion},
    loadimage::{LoadImage, RawLoadImage},
    sleigh::Sleigh,
    translate::{AssemblyEmit, PcodeEmit, Translate},
};

const SOURCE: &str = r#"
define endian=little;
define space ram type=ram_space size=2 wordsize=2 default;
define space register type=register_space size=4;
define register offset=0 size=4 r0;
define register offset=8 size=8 contextreg;
define context contextreg present=(0,0) noflow head=(1,16) noflow
    data=(17,40) noflow tail=(41,48) noflow tag=(17,24) noflow;
define token ins(16) op=(0,7) ix=(8,15);
entry: "absent" is op=0x51 & present=0 & head=0 & data=0 & tail=0 unimpl
entry: "wide" is op=0x51 & present=1 & head=0x1234 & data=0x56abc0 & tail=0x7e { r0=7; }
entry: "zero" is op=0x51 & present=1 & head=0 & data=0 & tail=0 { r0=0; }
:^entry is ix & entry [ head=1; data=2; tail=3; fetch(0x40 + 3 * ix, present, head, data, tail); ] { build entry; }
:stop is op=0 { return [r0]; }
"#;

fn compile(source: &str) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("index.slaspec");
    let output = dir.path().join("index.sla");
    fs::write(&input, source).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_slacomp"))
        .arg(input).arg(&output).output().unwrap();
    if !built.status.success() {
        return Err(format!("{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr)));
    }
    Ok(fs::read(output).unwrap())
}

fn machine(source: &str) -> (Sleigh, Address) {
    let mut engine = Sleigh::new(Box::new(RawLoadImage::new("indexed")), Box::new(ContextInternal::new()));
    engine.initialize_from_sla(&compile(source).unwrap()).unwrap();
    let ram = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
    (engine, Address::new(ram, 0))
}

#[derive(Default)]
struct Writes(Vec<u64>);
impl PcodeEmit for Writes {
    fn dump(&mut self, _: &Address, op: OpCode, _: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        assert_eq!(op, OpCode::CPUI_COPY);
        self.0.push(inputs[0].offset);
    }
}

#[derive(Default)]
struct Listing(String);
impl AssemblyEmit for Listing {
    fn dump(&mut self, _: &Address, name: &str, _: &str) {
        self.0.push_str(name);
    }
}

fn install(engine: &mut Sleigh, pc: &Address, bytes: MappedBytes) {
    let mut map = MappedLoadImage::new("indexed", bytes);
    map.attach_to_space(Rc::clone(pc.get_space().unwrap()));
    engine.set_loader(Box::new(map));
}

#[test]
fn entry_is_read_in_address_units_and_never_replayed_by_primary_bytes() {
    for (order, ins, entry) in [
        ("little", [0x51, 2], [0x34, 0x12, 0xc0, 0xab, 0x56, 0x7e]),
        ("big", [2, 0x51], [0x12, 0x34, 0x56, 0xab, 0xc0, 0x7e]),
    ] {
        let (mut engine, pc) = machine(&SOURCE.replace("little", order));
        let mut writes = Writes::default();
        for (bytes, name, value) in [(entry, "wide", 7), ([0; 6], "zero", 0)] {
            let map = || MappedBytes::new(vec![
                MappedRegion::bytes(0, ins), MappedRegion::bytes(2, [0, 0]),
                MappedRegion::bytes(0x8c, bytes[..2].to_vec()),
                MappedRegion::bytes(0x8e, bytes[2..].to_vec()),
            ]).unwrap();
            install(&mut engine, &pc, map());
            let row = engine.print_assembly_structured(&pc).unwrap();
            assert_eq!((row.length, row.mnemonic.as_str()), (2, name));
            assert_eq!(engine.instruction_length(&(&pc + 2_i64)).unwrap(), 2);
            let mut key = None;
            assert_eq!(engine.one_instruction_keyed(&mut writes, &pc, &mut key).unwrap(), 2);
            assert_eq!(key, None);
            assert_eq!(engine.one_instruction_checked(&mut writes, &pc, &map()).unwrap(), 2);
            assert_eq!(writes.0, [value, value]);
            let mut listing = Listing::default();
            assert_eq!(engine.one_instruction_with_assembly(&mut writes, &mut listing, &pc).unwrap(), 2);
            assert_eq!(listing.0, name);
            assert_eq!(writes.0, [value, value, value]);
            writes.0.clear();
            let missing = MappedBytes::new(vec![MappedRegion::bytes(0, ins)]).unwrap();
            assert!(engine.one_instruction_checked(&mut writes, &pc, &missing).is_err());
            assert!(writes.0.is_empty());
        }
    }
}

#[test]
fn table_bytes_come_from_the_instruction_space() {
    let source = SOURCE.replace(
        "define space register",
        "define space aux type=ram_space size=2 wordsize=2;\ndefine space register",
    );
    let (mut engine, pc) = machine(&source);
    let aux = Rc::clone(engine.base().manager().get_space_by_name("aux").unwrap());
    let bank = |entry: [u8; 6]| {
        let mut code = [0; 32];
        code[..2].copy_from_slice(&[0x51, 2]);
        MappedBytes::new(vec![MappedRegion::bytes(0, code), MappedRegion::bytes(0x8c, entry)]).unwrap()
    };
    let mut image = MappedLoadImage::new("banks", bank([0; 6]));
    image.attach_to_space(Rc::clone(pc.get_space().unwrap()));
    let second = bank([0x34, 0x12, 0xc0, 0xab, 0x56, 0x7e]);
    image.add_space(Rc::clone(&aux), second.into()).unwrap();
    engine.set_loader(Box::new(image));
    let mut writes = Writes::default();
    for (at, expected) in [(pc, "zero"), (Address::new(aux, 0), "wide")] {
        assert_eq!(engine.print_assembly_structured(&at).unwrap().mnemonic, expected);
        engine.one_instruction(&mut writes, &at).unwrap();
    }
    assert_eq!(writes.0, [0, 7]);
}

#[test]
fn a_checked_map_can_veto_an_entry_but_cannot_supply_it() {
    let source = SOURCE.replace("tag=(17,24) noflow;", "tableBase=(49,63);")
        .replace("0x40 + 3 * ix", "tableBase + 3 * ix");
    let (mut engine, pc) = machine(&source);
    engine.set_context_default("tableBase", 0x40);
    let primary = || MappedRegion::bytes(0, [0x51, 2]);
    let map = MappedBytes::new(vec![primary(), MappedRegion::bytes(0x8c, [0; 6])]).unwrap();
    let mut writes = Writes::default();
    install(&mut engine, &pc, MappedBytes::new(vec![primary()]).unwrap());
    assert!(engine.one_instruction_checked(&mut writes, &pc, &map).is_err());
    assert!(writes.0.is_empty());
    let zero_fill = || MappedBytes::new(vec![primary(), MappedRegion::zero_filled(0x8c, 6)]).unwrap();
    install(&mut engine, &pc, zero_fill());
    assert_eq!(engine.print_assembly_structured(&pc).unwrap().mnemonic, "absent");
    assert!(engine.one_instruction_checked(&mut writes, &pc, &map).is_err());
    assert!(writes.0.is_empty());
    install(&mut engine, &pc, MappedBytes::new(vec![
        primary(), MappedRegion::bytes(0x8c, [0x34, 0x12, 0xc0, 0xab, 0x56, 0x7e]),
    ]).unwrap());
    assert_eq!(engine.one_instruction_checked(&mut writes, &pc, &map).unwrap(), 2);
    assert_eq!(writes.0, [7]);
    assert!(engine.one_instruction_checked(&mut writes, &pc, &zero_fill()).is_err());
    assert_eq!(writes.0, [7]);
}

#[test]
fn an_operand_in_the_table_address_cannot_read_padding() {
    let source = SOURCE.replace("define token ins", "define token more(32) nextbyte=(16,23);\ndefine token ins")
        .replace("^entry is ix & entry [", "^entry idx is entry [ idx=nextbyte + 0;")
        .replace("0x40 + 3 * ix", "0x40 + 3 * idx");
    let (mut engine, pc) = machine(&source);
    for supplied in [false, true] {
        let mut regions = vec![MappedRegion::bytes(0, [0x51, 0]), MappedRegion::bytes(0x80, [0; 6])];
        if supplied {
            regions.push(MappedRegion::bytes(2, [0, 0]));
        }
        install(&mut engine, &pc, MappedBytes::new(regions).unwrap());
        let mut writes = Writes::default();
        let result = engine.one_instruction(&mut writes, &pc);
        if supplied {
            assert_eq!(result.unwrap(), 2);
            assert_eq!(writes.0, [0]);
        } else {
            assert!(result.is_err());
            assert!(writes.0.is_empty());
        }
    }
}

#[test]
fn pc_relative_table_in_the_upper_half_of_a_64_bit_space() {
    let source = SOURCE.replace("size=2 wordsize=2", "size=8")
        .replace("0x40 + 3 * ix", "inst_start + 3 * ix");
    let (mut engine, zero) = machine(&source);
    let at = 0xffff_8000_0000_0100;
    let pc = Address::new(Rc::clone(zero.get_space().unwrap()), at);
    install(&mut engine, &pc, MappedBytes::new(vec![
        MappedRegion::bytes(at, [0x51, 2]), MappedRegion::bytes(at + 6, [0; 6]),
    ]).unwrap());
    let mut writes = Writes::default();
    assert_eq!(engine.one_instruction(&mut writes, &pc).unwrap(), 2);
    assert_eq!(writes.0, [0]);
}

#[test]
fn gaps_and_address_wrap_do_not_select_an_all_zero_entry() {
    let mut writes = Writes::default();
    for address in ["0x40 + 3 * ix", "0xffff", "-1", "0x4000000000000000 * 2"] {
        let (mut engine, pc) = machine(&SOURCE.replace("0x40 + 3 * ix", address));
        for gap in 0..6 {
            let mut regions = vec![MappedRegion::bytes(0, [0x51, 2]), MappedRegion::bytes(0x1fffe, [0; 6])];
            for byte in 0..6 {
                if byte != gap {
                    regions.push(MappedRegion::bytes(0x8c + byte, [0]));
                }
            }
            install(&mut engine, &pc, MappedBytes::new(regions).unwrap());
            let row = engine.print_assembly_structured(&pc).unwrap();
            assert_eq!((row.length, row.mnemonic.as_str()), (2, "absent"));
            assert!(engine.one_instruction(&mut writes, &pc).is_err());
            assert!(writes.0.is_empty());
        }
    }
}

/// This loader can fill the whole region but cannot certify any mapping.
struct NoMap(RawLoadImage);
impl LoadImage for NoMap {
    fn get_file_name(&self) -> &str { self.0.get_file_name() }
    fn load_fill(&mut self, ptr: &mut [u8], addr: &Address) -> KunaResult<()> { self.0.load_fill(ptr, addr) }
    fn get_arch_type(&self) -> Vec<u8> { self.0.get_arch_type() }
    fn adjust_vma(&mut self, v: i64) { self.0.adjust_vma(v); }
}

#[test]
fn padded_bytes_are_not_a_definition() {
    let (mut engine, pc) = machine(SOURCE);
    let mut bytes = vec![0; 0x100];
    bytes[0] = 0x51;
    let mut raw = RawLoadImage::from_bytes("padded", bytes);
    raw.attach_to_space(Rc::clone(pc.get_space().unwrap()));
    engine.set_loader(Box::new(NoMap(raw)));
    assert_eq!(engine.print_assembly_structured(&pc).unwrap().mnemonic, "absent");
}

#[test]
fn fetch_rejects_ambiguous_destinations_and_unavailable_addresses() {
    let call = "fetch(0x40 + 3 * ix, present, head, data, tail)";
    let indirect = SOURCE.replace(":^entry is ix", ":^entry tgt alias is ix")
        .replace("head=1;", "tgt = inst_next + ix; alias = tgt + 1; head=1;")
        .replace("0x40 + 3 * ix", "alias");
    for (source, diagnostic) in [
        (SOURCE.replace(call, "fetch(0, present)"), "validity bit"),
        (SOURCE.replace(call, "fetch(0, head, data)"), "one-bit"),
        (SOURCE.replace(call, "fetch(0, present, present)"), "whole bytes"),
        (SOURCE.replace(call, "fetch(0, present, data, tag)"), "Overlapping"),
        (SOURCE.replace("head=(1,16) noflow", "head=(1,16)"), "noflow"),
        (SOURCE.replace("0x40 + 3 * ix", "inst_next + ix"), "inst_next"),
        (SOURCE.replace("0x40 + 3 * ix", "inst_next2"), "inst_next2"),
        (indirect, "alias: Cannot use 'inst_next'"),
    ] {
        let error = compile(&source).unwrap_err();
        assert!(error.contains(diagnostic), "{diagnostic}: {error}");
    }
}

#[test]
fn malformed_fetches_fail_without_corrupting_the_next_decode() {
    use std::io::{Read, Write};
    use kuna_base::marshal::{Encoder, PackedEncode};
    use kuna_sleigh::slaformat as sla;

    let image = compile(SOURCE).unwrap();
    let mut valid = Vec::new();
    flate2::read::ZlibDecoder::new(&image[4..]).read_to_end(&mut valid).unwrap();
    // Replace the action in an otherwise valid file, bypassing compiler checks.
    let mut delimiters = Vec::new();
    let mut enc = PackedEncode::new(&mut delimiters);
    enc.open_element(&sla::ELEM_CONTEXT_FETCH);
    enc.close_element(&sla::ELEM_CONTEXT_FETCH);
    let (open, close) = delimiters.split_at(delimiters.len() / 2);
    let start = valid.windows(open.len()).position(|p| p == open).unwrap() + open.len();
    let end = start + valid[start..].windows(close.len()).position(|p| p == close).unwrap();
    for (address, bit, count, diagnostic) in [
        (&sla::ELEM_START_EXP, 3200, 1, "context word out of range"),
        (&sla::ELEM_START_EXP, 0, 17, "Too many fetch fields"),
        (&sla::ELEM_END_EXP, 0, 1, "Instruction address used before it is known"),
    ] {
        let mut stream = valid[..start].to_vec();
        let mut enc = PackedEncode::new(&mut stream);
        enc.open_element(address);
        enc.close_element(address);
        for i in 0..=count {
            let (first, last) = if i == 0 { (bit, bit) } else { (i * 8, i * 8 + 7) };
            enc.open_element(&sla::ELEM_FETCH_FIELD);
            enc.write_signed_integer(&sla::ATTRIB_STARTBIT, first);
            enc.write_signed_integer(&sla::ATTRIB_ENDBIT, last);
            enc.close_element(&sla::ELEM_FETCH_FIELD);
        }
        stream.extend_from_slice(&valid[end..]);
        let mut packed = flate2::write::ZlibEncoder::new(image[..4].to_vec(), flate2::Compression::fast());
        packed.write_all(&stream).unwrap();
        let mut engine = Sleigh::new(Box::new(RawLoadImage::new("indexed")), Box::new(ContextInternal::new()));
        let loaded = engine.initialize_from_sla(&packed.finish().unwrap());
        if count > 16 {
            assert_eq!(loaded.unwrap_err().explain(), diagnostic);
            continue;
        }
        loaded.unwrap();
        let ram = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());
        let pc = Address::new(ram, 0);
        install(&mut engine, &pc, MappedBytes::new(vec![MappedRegion::bytes(0, [0x51, 0, 0, 0])]).unwrap());
        assert_eq!(engine.instruction_length(&pc).unwrap_err().explain(), diagnostic);
        assert_eq!(engine.print_assembly_structured(&(&pc + 2_i64)).unwrap().mnemonic, "stop");
    }
}

#[test]
fn maximum_entry_and_a_three_byte_instruction_are_independent() {
    let spec = r#"
define endian=little;
define space ram type=ram_space size=3 wordsize=3 default;
define space register type=register_space size=4;
define register offset=0 size=4 r0;
define register offset=8 size=32 contextreg;
define context contextreg found=(0,0) noflow w0=(1,32) noflow w1=(33,64) noflow
    w2=(65,96) noflow w3=(97,128) noflow other=(129,136) noflow;
define token ins(24) op=(0,7) ix=(8,15);
choice: "absent" is op=1 & found=0 unimpl
choice: "entry" is op=1 & found=1 & w0=1 & w1=2 & w2=3 & w3=4 { r0=42; }
:^choice is choice & ix [ fetch(0x30 + ix, found, w0, w1, w2, w3); ] { build choice; }
"#;
    let (mut engine, pc) = machine(spec);
    install(&mut engine, &pc, MappedBytes::new(vec![
        MappedRegion::bytes(0, [1, 2, 0]),
        MappedRegion::bytes(0x96, [1,0,0,0, 2,0,0,0, 3,0,0,0, 4,0,0,0]),
    ]).unwrap());
    let mut writes = Writes::default();
    assert_eq!(engine.one_instruction(&mut writes, &pc).unwrap(), 3);
    assert_eq!(writes.0, [42]);
    let only_primary = MappedBytes::new(vec![MappedRegion::bytes(0, [1, 2, 0])]).unwrap();
    install(&mut engine, &pc, only_primary);
    assert_eq!(engine.print_assembly_structured(&pc).unwrap().mnemonic, "absent");
    assert!(engine.one_instruction(&mut writes, &pc).is_err());
    assert_eq!(writes.0, [42]);
    let error = compile(&spec.replace("w2, w3)", "w2, w3, other)")).unwrap_err();
    assert!(error.contains("at most 16 bytes"), "{error}");
}
