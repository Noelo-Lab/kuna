//! Hexagon histogram words share their class with the set-and-jump compounds,
//! which require bit 27 to be clear. Words from LLVM's assembler.
use kuna_base::{
    address::Address,
    error::{KunaError, KunaResult},
};
use kuna_num::{opcodes::OpCode, pcoderaw::VarnodeData};
use kuna_sleigh::{
    globalcontext::ContextInternal,
    loadimage::RawLoadImage,
    sleigh::Sleigh,
    translate::{AssemblyEmit, PcodeEmit},
};
use std::{path::PathBuf, rc::Rc};

#[derive(Default)]
struct Out {
    text: String,
    branches: Vec<u64>,
}
impl AssemblyEmit for Out {
    fn dump(&mut self, _: &Address, mnemonic: &str, body: &str) {
        self.text = format!("{mnemonic} {body}").trim().to_string();
    }
}
impl PcodeEmit for Out {
    fn dump(&mut self, _: &Address, op: OpCode, _: Option<&VarnodeData>, vars: &[VarnodeData]) {
        if op == OpCode::CPUI_BRANCH {
            self.branches.push(vars[0].offset);
        }
    }
}

/// The text of one word, and what lifting it gives.
fn decode(word: u32) -> (KunaResult<String>, KunaResult<Vec<u64>>) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/Hexagon/data/languages/hexagon.sla")).unwrap();
    let engine = |word: u32| {
        let mut sleigh = Sleigh::new(
            Box::new(RawLoadImage::from_bytes("word", word.to_le_bytes().to_vec())),
            Box::new(ContextInternal::new()),
        );
        sleigh.initialize_from_sla(&sla).unwrap();
        let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
        (sleigh, Address::new(ram, 0))
    };
    let mut out = Out::default();
    let (sleigh, at) = engine(word);
    let text = sleigh.print_assembly(&mut out, &at).map(|_| out.text.clone());
    let (sleigh, at) = engine(word);
    let ops = sleigh.one_instruction(&mut out, &at).map(|_| out.branches);
    (text, ops)
}

#[test]
fn histograms_are_named_and_not_lifted_as_jumps() {
    for (word, text) in [
        (0x1e006080, "vhist"),
        (0x1e026080, "vhist Q0"),
        (0x1e426080, "vhist Q1"),
        (0x1e826080, "vhist Q2"),
        (0x1ec26080, "vhist Q3"),
        (0x1e006280, "vwhist256"),
        (0x1e826380, "vwhist256:sat Q2"),
        (0x1e006480, "vwhist128"),
    ] {
        let (actual, ops) = decode(word);
        assert_eq!(actual.unwrap(), text, "{word:#x}");
        assert!(matches!(ops, Err(KunaError::Unimpl { .. })), "{word:#x}: {ops:?}");
    }
}

#[test]
fn set_and_jump_needs_a_clear_bit_27() {
    // { r2 = #32; jump +8 } and { r3 = r5; jump +8 }, each a whole packet.
    for (word, text) in [(0x1602e004, "assign R2,#0x20 ; jump 0x8"), (0x1705c304, "assign R3,R5 ; jump 0x8")] {
        let (actual, ops) = decode(word);
        assert_eq!(actual.unwrap(), text, "{word:#x}");
        assert_eq!(ops.unwrap(), [8], "{word:#x}");
    }
    // The same words with bit 27 set belong to the vector half of the class.
    for word in [0x1e046080, 0x1e046480] {
        let (text, ops) = decode(word);
        assert!(!text.as_ref().is_ok_and(|text| text.contains("jump")), "{word:#x}: {text:?}");
        assert!(ops.as_ref().map_or(true, |targets| targets.is_empty()), "{word:#x}: {ops:?}");
    }
}
