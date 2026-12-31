//! A context selector read from an ELF must be file data on every decode path.

use std::{fs, rc::Rc, sync::Arc};

use crate::common;
use kuna_analysis::loadimage_object::ObjectLoadImage;
use kuna_base::address::Address;
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    kuna_sharedbytes::SharedBytesImage,
    loadimage::LoadImage,
    sleigh::Sleigh,
    translate::{PcodeEmit, Translate},
};

// 0x51 takes its meaning from the next byte without consuming it.
const SOURCE: &str = r#"
define endian=little;
define space ram type=ram_space size=4 default;
define space register type=register_space size=4;
define register offset=0 size=4 [ r0 contextreg ];
define context contextreg selector=(0,0) noflow valid=(1,1) noflow target=(2,17) noflow;
define token octet(8) op=(0,7) off=(0,3) refop=(4,7);
define token pair(16) following=(15,15);
choice: "clear" is selector=0 & op=0x51 { r0 = 0; }
choice: "set"   is selector=1 & op=0x51 { r0 = 1; }
choice: "wide"  is selector=0 & op=0x52; op=0 { r0 = 2; }
:^choice is choice [ selector = following; ] { build choice; }
:stop is op=0 { r0 = 3; }
indexed: "missing" is refop=0xd & valid=0 unimpl
indexed: "use" is refop=0xd & valid=1 & target { r0 = target; }
:^indexed is off & indexed [ fetch(0x1000 + off, valid, target); ] { build indexed; }
"#;

#[derive(Default)]
struct Writes(Vec<u64>);
impl PcodeEmit for Writes {
    fn dump(&mut self, _: &Address, op: OpCode, _: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        assert_eq!(op, OpCode::CPUI_COPY);
        self.0.push(inputs[0].offset);
    }
}

const RX: u32 = 5;
const RW: u32 = 6;

/// A sectionless ELF64 with one PT_LOAD per `(vma, data, memsz, flags)`.
fn elf(maps: &[(u64, &[u8], u64, u32)]) -> Vec<u8> {
    let mut out = vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    out.extend([2u16, 183].iter().flat_map(|v| v.to_le_bytes())); // ET_EXEC, EM_AARCH64
    out.extend(1u32.to_le_bytes());
    out.extend([maps[0].0, 64, 0].iter().flat_map(|v| v.to_le_bytes()));
    out.extend(0u32.to_le_bytes());
    out.extend([64, 56, maps.len() as u16, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()));
    let mut offset = 64 + 56 * maps.len() as u64;
    for &(vma, data, memsz, flags) in maps {
        out.extend([1u32, flags].iter().flat_map(|v| v.to_le_bytes())); // PT_LOAD
        let size = data.len() as u64;
        out.extend([offset, vma, vma, size, memsz, 1].iter().flat_map(|v| v.to_le_bytes()));
        offset += size;
    }
    for &(_, data, _, _) in maps {
        out.extend(data);
    }
    out
}

#[test]
fn a_selector_must_be_file_data_on_every_decode_path() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("look.slaspec");
    let output = dir.path().join("look.sla");
    fs::write(&input, SOURCE).unwrap();
    let built = kuna_slacomp::slgh_compile::SleighCompile::new()
        .run_compilation(input.to_str().unwrap(), output.to_str().unwrap()).unwrap();
    assert_eq!(built, 0);
    let mut engine = Sleigh::new(
        Box::new(kuna_sleigh::loadimage::RawLoadImage::new("test")),
        Box::new(ContextInternal::new()),
    );
    engine.initialize_from_sla(&fs::read(output).unwrap()).unwrap();
    let ram = Rc::clone(engine.base().manager().get_space_by_name("ram").unwrap());

    // The first two segments touch. The second ends in a four-byte zero tail,
    // which touches the third. Holes surround the last one.
    // A data segment has a mapped, zero-filled tail beyond the file.
    let bytes = elf(&[
        (0x1000, &[0x51], 1, RW),
        (0x1001, &[0x80, 0x51, 0, 0x52, 0, 0x51], 10, RW),
        (0x100b, &[0x51, 0x80, 0x52], 7, RW),
        (0x1020, &[0x51], 1, RW),
        (0x1040, &[0xd0, 0xd2, 0xd6, 0xd7, 0xdb], 5, RW),
    ]);
    let cases = [
        (0x1000, Some((1, 1))),  // the selector starts the next segment
        (0x1002, Some((1, 0))),  // a zero the file holds
        (0x1004, Some((2, 2))),  // the selector is consumed
        (0x1006, None),          // file data, then the zero tail
        (0x1007, Some((1, 3))),  // no selector: the tail is still mapped memory
        (0x100b, Some((1, 1))),
        (0x100d, None),          // consuming the zero tail does not supply it
        (0x1020, None),          // a hole
        (0x1040, Some((1, 0x8051))), // fetched across two segments
        (0x1041, Some((1, 0x0051))), // includes a file-backed zero
        (0x1042, None),              // includes the first tail byte
        (0x1043, None),              // wholly in the zero-filled tail
        (0x1044, Some((1, 0x8051))), // beyond the tail
    ];
    let open = || {
        let mut image = ObjectLoadImage::from_bytes("test", &bytes).unwrap();
        image.attach_to_space(Rc::clone(&ram));
        image
    };
    let bytes_of = open().shared_bytes().unwrap();
    assert!(bytes_of.mapped_covers(0x1006, 0x1008));
    for shared in [false, true] {
        for checked in [false, true] {
            for (at, expected) in cases {
                if shared {
                    let mut reader = SharedBytesImage::new("test", Arc::clone(&bytes_of));
                    reader.attach_to_space(Rc::clone(&ram));
                    engine.set_loader(Box::new(reader));
                } else {
                    engine.set_loader(Box::new(open()));
                }
                let pc = Address::new(Rc::clone(&ram), at);
                let mut writes = Writes::default();
                let length = if checked {
                    engine.one_instruction_checked(&mut writes, &pc, bytes_of.as_ref())
                } else {
                    engine.one_instruction(&mut writes, &pc)
                };
                let got = length.ok().map(|length| (length, writes.0[0]));
                assert_eq!(got, expected, "{at:#x} shared={shared} checked={checked}");
                assert_eq!(writes.0.len(), usize::from(expected.is_some()));
            }
        }
    }
}

#[test]
fn missing_selector_stops_only_the_branch_to_unsupplied_bytes() {
    // cbz x0, 0x100c; mov x0, #42; ret. A zero word in the file is udf #0.
    // Neither an unmapped executable tail nor mapped, zero-filled RAM is that word.
    let words = [0xb4000060u32, 0xd2800540, 0xd65f03c0, 0];
    let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("branch.elf");
    let code = &bytes[..12];
    for (image, backed) in [
        (elf(&[(0x1000, code, 16, RX)]), false),
        (elf(&[(0x1000, code, 12, RX), (0x100c, &[], 4, RW)]), false),
        (elf(&[(0x1000, &bytes, 16, RX)]), true),
    ] {
        fs::write(&path, image).unwrap();
        let (out, err, status) = common::run_kuna(&[
            "decompile", path.to_str().unwrap(), "0x1000", "--addr", "--json",
        ]);
        assert_eq!(status, 0, "{out}\n{err}");
        let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
        let f = &doc["functions"][0];
        let body = f["code"].as_str().unwrap();
        assert!(body.contains("return 0x2a;"), "{f}");
        assert_eq!(body.contains("UndefinedInstructionException"), backed, "{f}");
        let stopped = f["warnings"].as_array().unwrap().iter().any(|w| {
            w["kind"] == "bad-instruction" && w["address"] == 0x100c
        });
        assert_eq!(stopped, !backed, "{f}");
    }
}
