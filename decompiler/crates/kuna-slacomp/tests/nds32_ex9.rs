//! EX9.IT executes one word of the table at ITB. Targets, links and table words
//! below come from code linked by the vendor's `ld --relax --mex9`.
use std::{collections::HashMap, fmt::Write, path::Path, rc::Rc};

use kuna_base::address::Address;
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_slacomp::slgh_compile::SleighCompile;
use kuna_sleigh::{
    globalcontext::ContextInternal,
    kuna_mappedimage::{MappedBytes, MappedLoadImage, MappedRegion},
    loadimage::RawLoadImage,
    sleigh::Sleigh,
    translate::{PcodeEmit, Translate},
};

const LP: u64 = 30 * 4;

/// One line per operation. Temporaries are numbered by first use, because their
/// offsets depend on what else a specification compiles.
#[derive(Default)]
struct Ops {
    lines: Vec<String>,
    temporaries: HashMap<u64, usize>,
}

impl PcodeEmit for Ops {
    fn dump(&mut self, _: &Address, op: OpCode, out: Option<&VarnodeData>, inputs: &[VarnodeData]) {
        let mut line = format!("{op:?}");
        for vn in out.into_iter().chain(inputs) {
            let space = vn.space.as_ref().unwrap().get_name();
            let next = self.temporaries.len();
            let offset = if space == "unique" { *self.temporaries.entry(vn.offset).or_insert(next) as u64 } else { vn.offset };
            write!(line, " {space}:{offset:x}:{}", vn.size).unwrap();
        }
        self.lines.push(line);
    }
}

struct Machine(Sleigh);

impl Machine {
    fn new(spec: &str) -> Self {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../specs/Ghidra/Processors/NDS32/data/languages").join(spec);
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("nds32.sla");
        assert_eq!(SleighCompile::new().run_compilation(source.to_str().unwrap(), output.to_str().unwrap()).unwrap(), 0);
        let mut engine = Sleigh::new(Box::new(RawLoadImage::new("ex9")), Box::new(ContextInternal::new()));
        engine.initialize_from_sla(&std::fs::read(output).unwrap()).unwrap();
        Machine(engine)
    }

    fn table(&mut self, base: Option<u32>) {
        self.0.set_context_default("ex9_known", u32::from(base.is_some()));
        self.0.set_context_default("ex9_base", base.unwrap_or(0));
    }

    fn load(&mut self, regions: Vec<MappedRegion>) {
        let mut image = MappedLoadImage::new("ex9", MappedBytes::new(regions).unwrap());
        image.attach_to_space(Rc::clone(self.0.base().manager().get_space_by_name("ram").unwrap()));
        self.0.set_loader(Box::new(image));
    }

    /// Length, listing and p-code, or `None` for a word that does not decode.
    fn decode(&mut self, at: u32) -> Option<(i32, String, Vec<String>)> {
        let pc = Address::new(Rc::clone(self.0.base().manager().get_space_by_name("ram").unwrap()), at.into());
        let mut ops = Ops::default();
        let length = self.0.one_instruction(&mut ops, &pc).ok()?;
        let row = self.0.print_assembly_structured(&pc).unwrap();
        assert_eq!(row.length, length);
        Some((length, format!("{} {}", row.mnemonic, row.body), ops.lines))
    }
}

fn words(table: &[u32]) -> Vec<u8> {
    table.iter().flat_map(|word| word.to_be_bytes()).collect()
}

fn code(at: u32, bytes: &[u8]) -> MappedRegion {
    MappedRegion::bytes(at.into(), bytes.to_vec())
}

fn short(index: u16) -> [u8; 2] {
    (0xdd40 | index).to_be_bytes()
}

fn wide(index: u16) -> [u8; 2] {
    (0xea00 | index).to_be_bytes()
}

/// In the second layout, address bit 24 is set in the caller and clear in a target.
#[test]
fn jumps_take_bits_24_to_1_from_the_entry_and_link_past_the_short_instruction() {
    for spec in ["nds32be_ex9.slaspec", "nds32le_ex9.slaspec"] {
        let mut machine = Machine::new(spec);
        for (table, sites) in [
            ((0x0054_0000, [0x0421_8101, 0x4929_0000, 0x4928_0023, 0x5810_9234, 0x4828_0024]),
             [(0x0050_0008, 1, 0x0052_0000), (0x0050_000e, 2, 0x0050_0046), (0x0050_0038, 4, 0x0050_0048)]),
            ((0x4115_0000, [0x4988_8023, 0x0421_8101, 0x4941_0000, 0x5810_9234, 0x4888_8024]),
             [(0x4111_0008, 2, 0x4082_0000), (0x4111_000e, 0, 0x4111_0046), (0x4111_0038, 4, 0x4111_0048)]),
        ] {
            let (base, entries) = table;
            for low_bits in 0..4 {
                machine.table(Some(base | low_bits));
                for (site, index, target) in sites {
                    machine.load(vec![code(site, &short(index)), code(base, &words(&entries))]);
                    let (length, text, ops) = machine.decode(site).unwrap();
                    assert_eq!(length, 2);
                    let link = entries[usize::from(index)] >> 24 == 0x49;
                    assert_eq!(text, format!("{} 0x{target:x}", if link { "jal" } else { "j" }));
                    let expected = if link {
                        vec![format!("CPUI_COPY register:{LP:x}:4 const:{:x}:4", site + 2), format!("CPUI_CALL ram:{target:x}:4")]
                    } else {
                        vec![format!("CPUI_BRANCH ram:{target:x}:4")]
                    };
                    assert_eq!(ops, expected, "{spec} {site:#x}");
                }
            }
        }
    }
}

#[test]
fn both_index_forms_reach_every_entry_and_break16_is_untouched() {
    let mut machine = Machine::new("nds32le_ex9.slaspec");
    let base = 0x0054_0000;
    machine.table(Some(base));
    // movi $r1, index
    let table = words(&(0..512).map(|index| 0x4410_0000 | index).collect::<Vec<u32>>());
    for index in 0..512u16 {
        let site = 0x0050_0000;
        machine.load(vec![code(site, &if index < 32 { short(index) } else { wide(index) }), code(base, &table)]);
        let expected = vec![format!("CPUI_COPY register:4:4 const:{index:x}:4")];
        let (length, _, ops) = machine.decode(site).unwrap();
        assert_eq!((length, ops), (2, expected), "index {index}");
    }
    machine.load(vec![code(0x0050_0000, &wide(5)), code(base, &table)]);
    assert!(machine.decode(0x0050_0000).unwrap().1.starts_with("break16 "));
}

/// Without a usable 32-bit entry, both languages keep the opaque operation.
#[test]
fn an_unresolved_entry_is_the_opaque_operation_of_the_default_language() {
    let site = 0x0050_0000;
    let base = 0x0054_0000;
    let entry = 0x5810_9234u32;
    let mut plain = Machine::new("nds32le.slaspec");
    let mut machine = Machine::new("nds32le_ex9.slaspec");
    for (offset, bytes) in [(5 * 4, short(5)), (300 * 4, wide(300))] {
        let at = base + offset;
        let held = |bytes: &[u8]| Some(code(at, bytes));
        for (what, table, region) in [
            ("no stated table", None, held(&entry.to_be_bytes())),
            ("no entry", Some(base), None),
            ("a cut entry", Some(base), held(&entry.to_be_bytes()[..3])),
            ("zero fill", Some(base), Some(MappedRegion::zero_filled(at.into(), 4))),
            ("a 16-bit entry", Some(base), held(&0x9200_9200u32.to_be_bytes())),
        ] {
            let regions: Vec<_> = [code(site, &bytes)].into_iter().chain(region).collect();
            plain.load(regions.clone());
            machine.load(regions);
            machine.table(table);
            let expected = plain.decode(site).unwrap();
            assert!(expected.1.starts_with("ex9.it ") && expected.2[0].starts_with("CPUI_CALLOTHER"));
            assert_eq!(machine.decode(site).unwrap(), expected, "{what}");
        }
        machine.table(Some(base));
        machine.load(vec![code(site, &bytes), code(at, &entry.to_be_bytes())]);
        assert!(machine.decode(site).unwrap().1.starts_with("ori "));
    }
}

/// The longest register range the default language decodes, read either way.
#[test]
fn a_full_register_save_fits_the_parse_depth() {
    let site = 0x0050_0000;
    let mut machine = Machine::new("nds32le_ex9.slaspec");
    machine.table(Some(0x0054_0000));
    // smw.adm $r0, [$sp], $r27, #0xf
    let word = 0x3a0f_effcu32.to_be_bytes();
    for (length, regions) in [
        (4, vec![code(site, &word)]),
        (2, vec![code(site, &short(0)), code(0x0054_0000, &word)]),
    ] {
        machine.load(regions);
        let (decoded, text, ops) = machine.decode(site).unwrap();
        assert_eq!((decoded, text.as_str()), (length, "smw.adm a0, [sp], p1, 0xf"));
        assert_eq!(ops.iter().filter(|op| op.starts_with("CPUI_STORE")).count(), 32);
    }
}

/// The variant reads 32-bit instructions through context. Its fields must match
/// the default language's token, and a table entry must mean what it means inline.
#[test]
fn stream_and_table_words_share_the_default_semantics() {
    let site = 0x0050_0000;
    let base = 0x0054_0000;
    let mut plain = Machine::new("nds32be.slaspec");
    let mut machine = Machine::new("nds32be_ex9.slaspec");
    let mut word = 0x2545_f491u32;
    let (mut decoded, mut indexed) = (0, 0);
    for step in 0..16_384u32 {
        word = word.wrapping_mul(0x0019_660d).wrapping_add(0x3c6e_f35f);
        // Every major opcode, with sparse low bits half the time so that
        // constructors with fixed zero fields are reached too.
        let low = if step & 64 == 0 { word } else { word & word.rotate_left(7) & word.rotate_left(13) };
        // The first 4096 words are every LMW and SMW register range and direction.
        let word = match step {
            0..4096 => 0x3a0f_803c ^ (step & 31) << 20 ^ (step >> 5 & 31) << 10 ^ (step >> 10 & 3) << 3,
            _ if step % 5 == 0 => word,
            _ => (step & 63) << 25 | low & 0x01ff_ffff,
        };
        plain.load(vec![code(site, &word.to_be_bytes())]);
        machine.load(vec![code(site, &word.to_be_bytes())]);
        machine.table(None);
        let expected = plain.decode(site);
        assert_eq!(machine.decode(site), expected, "{word:#010x}");
        // J and JAL hold an address, and other transfers and MFUSR can read the PC.
        let opcode = word >> 25;
        if word >> 31 != 0 || matches!(opcode, 0x24..=0x27 | 0x2d) || opcode == 0x21 && word & 0x3f == 0x20 { continue; }
        machine.load(vec![code(site, &short(1)), code(base + 4, &word.to_be_bytes())]);
        machine.table(Some(base));
        assert_eq!(machine.decode(site), expected.as_ref().map(|(_, text, ops)| (2, text.clone(), ops.clone())), "entry {word:#010x}");
        decoded += u32::from(expected.is_some());
        indexed += 1;
    }
    assert!(decoded > 4000 && indexed > 8000, "{decoded} of {indexed}");
}
