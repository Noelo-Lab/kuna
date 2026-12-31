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
    memory: Vec<OpCode>,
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
        if matches!(op, OpCode::CPUI_LOAD | OpCode::CPUI_STORE) {
            self.memory.push(op);
        }
    }
}

/// An engine with `words` at address 0.
fn engine(words: &[u32]) -> (Sleigh, Address) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sla = std::fs::read(root.join("specs/Ghidra/Processors/Hexagon/data/languages/hexagon.sla")).unwrap();
    let bytes = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut sleigh = Sleigh::new(Box::new(RawLoadImage::from_bytes("", Vec::new())), Box::new(ContextInternal::new()));
    sleigh.initialize_from_sla(&sla).unwrap();
    let ram = Rc::clone(sleigh.base().manager().get_space_by_name("ram").unwrap());
    let mut image = RawLoadImage::from_bytes("words", bytes);
    image.attach_to_space(Rc::clone(&ram));
    sleigh.set_loader(Box::new(image));
    (sleigh, Address::new(ram, 0))
}

/// The text of one word, and what lifting it gives.
fn decode(word: u32) -> (KunaResult<String>, KunaResult<Vec<u64>>) {
    let mut out = Out::default();
    let (sleigh, at) = engine(&[word]);
    let text = sleigh.print_assembly(&mut out, &at).map(|_| out.text.clone());
    let (sleigh, at) = engine(&[word]);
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

#[test]
fn vector_products_z_register_and_nontemporal_stores_are_lifted() {
    // Words and operands from LLVM's assembler.
    for (word, text) in [
        (0x1c03c2e0, "vmpy V1V0.w,V2.h,V3.h"),
        (0x1c03e2e0, "vmpy+= V1V0.w,V2.h,V3.h"),
        (0x1c23c240, "vmpy V1V0.w,V2.h,V3.uh"),
        (0x1c23e220, "vmpy+= V1V0.w,V2.h,V3.uh"),
        (0x1c23c221, "vmpy:<<1:rnd:sat V1.h,V2.h,V3.h"),
        (0x19b0e00e, "vrmpy+= V15V14.w,V0.b,R17R16.ub"),
        (0x19a8ece4, "vrmpy+= V5V4.uw,V12.ub,R9R8.ub"),
        // Three bits name the scalar register.
        (0x19d7e220, "vrmpyz+= V3V2:V1V0.w,V2.b,R7.ub"),
        (0x19dfe224, "vrmpyz+= V7V6:V5V4.w,V2.b,R7.ub++"),
        (0x2c17c100, "vmem Z,(R23+#0x1)"),
        (0x2c97c800, "vmem.if(P1) Z,(R23)"),
        (0x9212e140, "memcpy R18,R1,M1"),
        // Bit 21 negates the condition of a move, but not of vcombine.
        (0x1a64c228, "vcombine.if(P1) V9V8,V2,V4"),
        (0x1a44c228, "vcombine.if(!P1) V9V8,V2,V4"),
        (0x1a00c228, "assign.if(P1) V8,V2"),
        (0x1a20c228, "assign.if(!P1) V8,V2"),
        // Bit 22 is the hint.
        (0x2822c102, "vmem (R2+#0x1),V2"),
        (0x2862c102, "vmem:nt (R2+#0x1),V2"),
        (0x2882c008, "vmem.if(Q0) (R2),V8"),
        (0x28c2c008, "vmem.if(Q0):nt (R2),V8"),
        (0x2982c923, "vmem.if(!Q1) (R2++#0x1),V3"),
        (0x29c2c923, "vmem.if(!Q1):nt (R2++#0x1),V3"),
        (0x2b82e803, "vmem.if(Q1) (R2++M1),V3"),
        (0x2bc2e803, "vmem.if(Q1):nt (R2++M1),V3"),
    ] {
        let (actual, ops) = decode(word);
        assert_eq!(actual.unwrap(), text, "{word:#x}");
        assert_eq!(ops.unwrap(), [], "{word:#x}");
    }
}

#[test]
fn a_conditional_load_of_z_reads_memory_before_the_store_of_its_packet() {
    for (load, text) in [(0x2c004000, "z = vmem(r0)"), (0x2c804800, "if (p1) z = vmem(r0)")] {
        // The store is vmem(r2) = v3.
        let (sleigh, at) = engine(&[load, 0x2822c003]);
        let mut out = Out::default();
        for word in 0..2 {
            sleigh.one_instruction(&mut out, &(&at + 4 * word)).unwrap();
        }
        assert_eq!(out.memory, [OpCode::CPUI_LOAD, OpCode::CPUI_STORE], "{text}");
    }
}
