//! A context assignment runs before the instruction's length is known, so it
//! cannot depend on the next instruction's address, directly or through operands.

use std::io::{Read, Write};
use std::process::Command;
use std::{fs, rc::Rc};

use kuna_base::{address::Address, error::KunaResult};
use kuna_sleigh::{globalcontext::ContextInternal, loadimage::RawLoadImage, sleigh::Sleigh};

const HEADER: &str = "define endian=little;\n\
    define space ram type=ram_space size=4 default;\n\
    define space register type=register_space size=4;\n\
    define register offset=0 size=4 [ r0 contextreg ];\n\
    define context contextreg mode=(0,7);\n\
    define token instr(8) op=(0,7);\n\
    define token disp(8) simm=(0,7) signed;\n\
    :plain is op=0 { r0 = 0; }\n\
    low: \"low\" is mode=0 { }\n\
    low: \"high\" is mode=0x11 { }\n";

/// A two-byte instruction printing `a`, `b` and the subtable `mode` selects.
fn compile(action: &str) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("main.slaspec");
    let output = dir.path().join("main.sla");
    let body = format!(":go a b low is op=1 & low; simm [ {action} ] {{ r0 = a + b; }}\n");
    fs::write(&source, format!("{HEADER}{body}")).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_slacomp")).arg(&source).arg(&output).output().unwrap();
    let messages = String::from_utf8(result.stderr).unwrap();
    fs::read(output).map_err(|_| messages)
}

fn engine(sla: &[u8]) -> Sleigh {
    let mut engine = Sleigh::new(Box::new(RawLoadImage::new("code")), Box::new(ContextInternal::new()));
    engine.initialize_from_sla(sla).unwrap();
    let ram = Rc::clone(engine.base().manager().get_default_code_space().unwrap());
    let mut code = vec![0; 0x20];
    code[0x10..0x12].copy_from_slice(&[1, 1]);
    let mut loader = RawLoadImage::from_bytes("code", code);
    loader.attach_to_space(ram);
    engine.set_loader(Box::new(loader));
    engine
}

fn print(engine: &Sleigh, offset: u64) -> KunaResult<String> {
    let ram = Rc::clone(engine.base().manager().get_default_code_space().unwrap());
    let (mut mnemonic, mut body) = (String::new(), String::new());
    engine.print_assembly_into(&Address::new(ram, offset), &mut mnemonic, &mut body)?;
    Ok(format!("{mnemonic} {body}"))
}

#[test]
fn a_context_assignment_cannot_reach_the_next_address_through_operands() {
    for (action, operand) in [
        ("a = inst_next + simm; b = 0; mode = a;", "a"),
        ("a = inst_next2; b = 0; mode = a;", "a"),
        ("a = inst_next; b = a + simm; mode = 1 + b;", "b"),
        ("a = inst_next2; b = -a; mode = b & 1;", "b"),
        // The assignment may precede the definitions, and those may be cyclic.
        ("mode = b; b = a + 1; a = inst_next;", "b"),
        ("a = b + 1; b = a + inst_next; mode = a;", "a"),
    ] {
        let messages = compile(action).expect_err(action);
        let expected = format!("{operand}: Cannot use 'inst_next' or 'inst_next2' to set context variable");
        assert!(messages.contains(&expected), "{action}: {messages}");
        assert!(messages.contains("starting at line 11"), "{action}: {messages}");
    }
}

#[test]
fn other_uses_of_instruction_addresses_still_compile() {
    for (action, text) in [
        // Known from the start, through one and two operands.
        ("a = inst_start + simm; b = 0; mode = a;", "go 0x11 0x0 high"),
        ("a = inst_start; b = a + simm; mode = b;", "go 0x10 0x11 high"),
        // The next address is printed, and marks where the context is set.
        ("a = inst_next; b = a + simm; mode = 0x11;", "go 0x12 0x13 high"),
        ("a = inst_next; b = 0x11; mode = b; globalset(a, mode);", "go 0x12 0x11 high"),
        ("a = simm + 0; b = a + 0x10; mode = b;", "go 0x1 0x11 high"),
    ] {
        let sla = compile(action).unwrap_or_else(|messages| panic!("{action}: {messages}"));
        assert_eq!(print(&engine(&sla), 0x10).unwrap(), text, "{action}");
    }
}

#[test]
fn a_cyclic_definition_ends_in_a_decode_error() {
    let sla = compile("a = b + 1; b = a + 1; mode = a;").unwrap();
    let engine = engine(&sla);
    assert!(print(&engine, 0x10).is_err());
    assert_eq!(print(&engine, 0).unwrap(), "plain ");
}

#[test]
fn a_malformed_language_reports_the_unknown_address() {
    // Packed `<start_exp/>` and `<end_exp/>` elements.
    const START: [u8; 4] = [0x60, 0x80 | 61, 0xa0, 0x80 | 61];
    const END: [u8; 4] = [0x60, 0x80 | 59, 0xa0, 0x80 | 59];
    for action in ["mode = inst_start; a = 0; b = 0;", "a = inst_start; b = a + 1; mode = b;"] {
        let sla = compile(action).unwrap();
        let mut stream = Vec::new();
        flate2::read::ZlibDecoder::new(&sla[4..]).read_to_end(&mut stream).unwrap();
        let mut patched = 0;
        for at in 0..stream.len() - 3 {
            if stream[at..at + 4] == START {
                stream[at..at + 4].copy_from_slice(&END);
                patched += 1;
            }
        }
        assert_eq!(patched, 1, "{action}");
        let mut packed = flate2::write::ZlibEncoder::new(sla[..4].to_vec(), flate2::Compression::fast());
        packed.write_all(&stream).unwrap();
        let engine = engine(&packed.finish().unwrap());
        let error = print(&engine, 0x10).unwrap_err().explain().to_string();
        assert_eq!(error, "Instruction address used before it is known", "{action}");
        assert_eq!(print(&engine, 0).unwrap(), "plain ");
    }
}
