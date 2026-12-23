//! (kuna) `regoffset` — a MIPS `%lo` that completes the GOT's page 0 is a whole
//! address.
//!
//! Position-independent MIPS code reaches what its own image defines in two
//! instructions: it loads the 64 KiB page of the address from the GOT and adds
//! the signed low half.
//!
//! ```text
//! 0x16c8  lw    t9,-32732(gp)   ; the page of deregister_tm_clones, 0
//! 0x16cc  addiu t9,t9,0x1600    ; deregister_tm_clones
//! ```
//!
//! The page of an address below 0x8000 is 0, where a shared object or a PIE
//! keeps its first functions and, when it is small, its strings. The low half
//! is then the address itself, although it is added to a register, so
//! [`super::kuna_regoffset`] must not read it as a displacement.
//!
//! [`ZeroPages::complete`] looks back from the instruction, in address order and
//! no further than its function's entry, for the write of the base register: a
//! load at the displacement of a GOT entry that holds page 0, itself or added
//! to an index. The base of that load is not checked. n32 and n64 leaf functions
//! compute `$gp` in any register, and no other displacement comes near -0x7ff0.
//! A page from a secondary GOT (one GOT holds 64 KiB) is not found.
//!
//! The address-order scan loses a page that is spilled and reloaded, or loaded
//! on another path past a different write of the register. An immediate added
//! to a register (`addiu`, no load) that is the entry of a function is
//! therefore an address wherever the function has loaded page 0 at all.

use super::kuna_poolref::PoolImage;

/// How many instructions back the page may be loaded.
const MAX_BACK: usize = 1024;

/// The GOT entries of an image that hold page 0.
pub(super) struct ZeroPages<'a> {
    code: &'a PoolImage<'a>,
    little_endian: bool,
    /// Their displacements from `$gp`.
    slots: Vec<i16>,
}

impl<'a> ZeroPages<'a> {
    /// `None` where no entry holds page 0, and off MIPS.
    pub(super) fn new(view: &dyn crate::kuna_imageview::ImageView, code: Option<&'a PoolImage<'a>>) -> Option<Self> {
        let slots = crate::loader::kuna_mipsgot::zero_page_displacements(view.object()?);
        (!slots.is_empty()).then_some(ZeroPages { code: code?, little_endian: view.is_little_endian(), slots })
    }

    /// Does the instruction at `vma`, or the one in its delay slot, add a low
    /// half to page 0? `entry` is the start of its function, `is_entry` whether
    /// an address is the start of one.
    pub(super) fn complete(&self, vma: u64, len: u32, entry: impl FnOnce() -> u64, is_entry: impl Fn(u64) -> bool) -> bool {
        let site = (0..u64::from(len) / 4).map(|i| vma + 4 * i).find_map(|at| {
            let w = self.word(at)?;
            // Only an immediate above the constant scan's floor files a row.
            let low = w & 0xffff;
            (takes_base(w >> 26) && (0x1000..0x8000).contains(&low)).then_some((at, w))
        });
        site.is_some_and(|(at, w)| {
            // addiu, daddiu
            let function = matches!(w >> 26, 0x09 | 0x19) && field(w, 21) != 0 && is_entry(u64::from(w & 0xffff));
            self.loads_page(at, field(w, 21), entry(), function)
        })
    }

    /// Is `base` written, back from `at`, by a load of page 0? With `any`, is
    /// any register?
    fn loads_page(&self, at: u64, base: u32, entry: u64, any: bool) -> bool {
        let mut sought = (1u32 << base) & !1;
        let mut at = at;
        for _ in 0..MAX_BACK {
            if (sought == 0 && !any) || at < entry.saturating_add(4) {
                return false;
            }
            at -= 4;
            let Some(w) = self.word(at) else { return false };
            // lw, ld, lwu
            let page = matches!(w >> 26, 0x23 | 0x37 | 0x27) && self.slots.contains(&(w as u16 as i16));
            if any && page {
                return true;
            }
            let Some(out) = written(w).filter(|&r| sought & (1 << r) != 0) else { continue };
            sought &= !(1 << out);
            if page {
                return true;
            }
            // addu, or, daddu: an index added to the page, or a move.
            if matches!((w >> 26, w & 0x7ff), (0, 0x21 | 0x25 | 0x2d)) {
                sought |= ((1 << field(w, 21)) | (1 << field(w, 16))) & !1;
            }
        }
        false
    }

    fn word(&self, at: u64) -> Option<u32> {
        let b: [u8; 4] = self.code.bytes_at(at, 4)?.try_into().ok()?;
        Some(if self.little_endian { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }
}

fn field(w: u32, shift: u32) -> u32 {
    (w >> shift) & 0x1f
}

/// The major opcodes that add their immediate to a register: `addiu`, `daddiu`,
/// and the loads, stores and `pref`.
fn takes_base(op: u32) -> bool {
    matches!(op, 0x09 | 0x19 | 0x1a | 0x1b | 0x20..=0x3f)
}

/// The general register the instruction `w` writes. A call is not one: a page
/// loaded on another path still counts.
fn written(w: u32) -> Option<u32> {
    let (op, rs, rt, rd) = (w >> 26, field(w, 21), field(w, 16), field(w, 11));
    match op {
        // SPECIAL, less the jumps, traps, syscalls and what writes hi and lo.
        0 => (!matches!(w & 0x3f, 0x08 | 0x09 | 0x0c..=0x0f | 0x11 | 0x13 | 0x18..=0x1f | 0x30..=0x37)).then_some(rd),
        0x08..=0x0f | 0x18..=0x1b | 0x20..=0x27 | 0x30 | 0x34 | 0x37 => Some(rt),
        // Moves out of a coprocessor.
        0x10..=0x12 => (rs < 4).then_some(rt),
        0x1c => Some(rd),
        // SPECIAL3: ext and ins write rt, the rest rd.
        0x1f => Some(if w & 0x3f < 8 { rt } else { rd }),
        _ => None,
    }
}

#[cfg(test)]
#[path = "kuna_mipspage_tests.rs"]
mod tests;
