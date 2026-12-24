//! `Sleigh::print_assembly_structured` overlay parity tests.

use std::path::PathBuf;
use std::rc::Rc;

use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::kuna_operandpieces::PieceKind;
use kuna_sleigh::kuna_pcodeoverlay::{OverlayInsn, PcodeOverlay};
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;
use kuna_sleigh::translate::Translate;

struct MemImg {
    vma: u64,
    bytes: Vec<u8>,
}

impl LoadImage for MemImg {
    fn get_file_name(&self) -> &str {
        "mem"
    }

    fn load_fill(&mut self, buf: &mut [u8], addr: &Address) -> KunaResult<()> {
        let off = addr.get_offset();
        if off < self.vma {
            return Err(KunaError::data_unavail("below image"));
        }
        let start = (off - self.vma) as usize;
        if start >= self.bytes.len() {
            return Err(KunaError::data_unavail("past image"));
        }
        let avail = (self.bytes.len() - start).min(buf.len());
        buf[..avail].copy_from_slice(&self.bytes[start..start + avail]);
        buf[avail..].fill(0);
        Ok(())
    }

    fn get_arch_type(&self) -> Vec<u8> {
        b"mem".to_vec()
    }

    fn adjust_vma(&mut self, _adjust: i64) {}
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn build_x86_64(vma: u64, code: &[u8]) -> Sleigh {
    let path = repo_root().join("specs/Ghidra/Processors/x86/data/languages/x86-64.sla");
    let sla = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let ctx = Box::new(ContextInternal::new());
    let img = MemImg {
        vma,
        bytes: code.to_vec(),
    };
    let mut sleigh = Sleigh::new(Box::new(img), ctx);
    sleigh
        .initialize_from_sla(&sla)
        .expect("initialize x86-64 sla");
    sleigh.set_context_default("addrsize", 2);
    sleigh.set_context_default("opsize", 1);
    sleigh.set_context_default("longMode", 1);
    sleigh.set_context_default("bit64", 1);
    sleigh
}

#[test]
fn pcode_overlay_matches_print_assembly_into_as_text_only() {
    let base = 0x401000u64;
    // 0x401000 (4): sub rsp, 0x8  (overlaid with non-empty body)
    // 0x401004 (1): nop           (overlaid with empty body)
    // 0x401005 (4): sub rsp, 0x10 (not overlaid -> typed pieces)
    let code: &[u8] = &[
        0x48, 0x83, 0xec, 0x08,
        0x90,
        0x48, 0x83, 0xec, 0x10,
    ];
    let sleigh = build_x86_64(base, code);
    let space = Rc::clone(
        sleigh
            .base()
            .manager()
            .get_default_code_space()
            .expect("default code space"),
    );

    let mut ov = PcodeOverlay::new(space.get_index());
    ov.insns.insert(
        base,
        OverlayInsn {
            ops: Vec::new(),
            length: 4,
            mnemonic: "SYNTH_MOV".into(),
            body: "RAX,0x42".into(),
        },
    );
    ov.insns.insert(
        base + 4,
        OverlayInsn {
            ops: Vec::new(),
            length: 1,
            mnemonic: "SYNTH_NOP".into(),
            body: String::new(),
        },
    );
    sleigh.set_pcode_overlay(Some(Rc::new(ov)));

    // Overlaid non-empty body matches `print_assembly_into` as one Text piece.
    let addr0 = Address::new(Rc::clone(&space), base);
    let (mut mnem, mut body) = (String::new(), String::new());
    let len0 = sleigh.print_assembly_into(&addr0, &mut mnem, &mut body).unwrap();
    let s0 = sleigh.print_assembly_structured(&addr0).unwrap();
    assert_eq!((s0.length, &s0.mnemonic, &s0.body), (len0, &mnem, &body));
    assert_eq!(s0.mnemonic, "SYNTH_MOV");
    assert_eq!(s0.pieces.len(), 1);
    assert_eq!(s0.text(&s0.pieces[0]), "RAX,0x42");
    assert_eq!(s0.pieces[0].operand, None);
    assert_eq!(s0.pieces[0].kind, PieceKind::Text);

    // Overlaid empty body produces no pieces.
    let addr1 = Address::new(Rc::clone(&space), base + 4);
    let len1 = sleigh.print_assembly_into(&addr1, &mut mnem, &mut body).unwrap();
    let s1 = sleigh.print_assembly_structured(&addr1).unwrap();
    assert_eq!((s1.length, &s1.mnemonic, &s1.body), (len1, &mnem, &body));
    assert_eq!(s1.mnemonic, "SYNTH_NOP");
    assert!(s1.pieces.is_empty());

    // Adjacent non-overlaid instruction still decodes typed operand pieces.
    let addr2 = Address::new(Rc::clone(&space), base + 5);
    let len2 = sleigh.print_assembly_into(&addr2, &mut mnem, &mut body).unwrap();
    let s2 = sleigh.print_assembly_structured(&addr2).unwrap();
    assert_eq!((s2.length, &s2.mnemonic, &s2.body), (len2, &mnem, &body));
    assert!(s2
        .pieces
        .iter()
        .any(|p| matches!(&p.kind, PieceKind::Register { name, .. } if name == "RSP")));
    assert!(s2
        .pieces
        .iter()
        .any(|p| matches!(p.kind, PieceKind::Constant { value: 0x10, .. })));
}
