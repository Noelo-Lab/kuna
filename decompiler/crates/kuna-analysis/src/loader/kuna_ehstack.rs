//! (kuna) The stack pointer an image's `.eh_frame` states inside a function.
//!
//! An FDE gives, at each address of the code it covers, the canonical frame
//! address: the stack pointer before the call that entered the function. Where
//! that is the stack pointer plus an offset, the offset says how far the stack
//! lies below the one the call left. The x86 frame alignment
//! (`kuna-decomp` `kuna_framealign.rs (call_entered)`) asks it about a
//! function entry that lies strictly inside an FDE, such as a label given to
//! `--define-function`, whose bytes cannot say whether it pushes stack
//! arguments in a body or saves registers after a shrink-wrapped entry.

use gimli::UnwindSection;
use kuna_sleigh::loadimage::ImageBytes;

/// The most `.eh_frame` bytes [`EhStack::read`] copies.
const MAX_SECTION: u64 = 1 << 28;

/// The FDEs of one image's `.eh_frame`, read through its mapped bytes.
pub struct EhStack {
    data: Vec<u8>,
    bases: gimli::BaseAddresses,
    little: bool,
    address_size: u8,
    sp: gimli::Register,
    /// Each FDE's `[start, end)` and its offset in `data`, sorted by start.
    fdes: Vec<(u64, u64, usize)>,
}

impl EhStack {
    /// Read the `.eh_frame` mapped at `[at, at + size)`, with the `.text` and
    /// `.got` addresses its pointer encodings may be relative to, for a target
    /// of `address_size`-byte pointers whose stack pointer is DWARF register
    /// `sp`. `None` when the section does not read, or holds no FDE.
    pub fn read(
        image: &dyn ImageBytes,
        (at, size): (u64, u64),
        text: Option<u64>,
        got: Option<u64>,
        little: bool,
        address_size: u8,
        sp: u16,
    ) -> Option<EhStack> {
        if size == 0 || size > MAX_SECTION {
            return None;
        }
        let mut data = vec![0; size as usize];
        if image.fill_span(&mut data, at) != 0 {
            return None;
        }
        let mut bases = gimli::BaseAddresses::default().set_eh_frame(at);
        if let Some(text) = text {
            bases = bases.set_text(text);
        }
        if let Some(got) = got {
            bases = bases.set_got(got);
        }
        let mut stack = EhStack { data, bases, little, address_size, sp: gimli::Register(sp), fdes: Vec::new() };
        let mut fdes = Vec::new();
        {
            let eh = stack.section();
            let mut entries = eh.entries(&stack.bases);
            while let Ok(Some(entry)) = entries.next() {
                let gimli::CieOrFde::Fde(partial) = entry else { continue };
                let Ok(fde) = partial.parse(|eh, bases, o| eh.cie_from_offset(bases, o)) else { continue };
                let start = fde.initial_address();
                if let Some(end) = start.checked_add(fde.len()).filter(|&end| end > start) {
                    fdes.push((start, end, fde.offset()));
                }
            }
        }
        fdes.sort_unstable();
        stack.fdes = fdes;
        (!stack.fdes.is_empty()).then_some(stack)
    }

    fn section(&self) -> gimli::EhFrame<gimli::EndianSlice<'_, gimli::RunTimeEndian>> {
        let endian = if self.little { gimli::RunTimeEndian::Little } else { gimli::RunTimeEndian::Big };
        let mut eh = gimli::EhFrame::new(&self.data, endian);
        eh.set_address_size(self.address_size);
        eh
    }

    /// What the FDE holding `addr` strictly inside it states there: `None`
    /// when no FDE does, `Some(Some(off))` when the canonical frame address is
    /// the stack pointer plus `off`, and `Some(None)` when it is anything else
    /// (the frame register plus an offset, an expression) or the FDE's
    /// instructions do not evaluate.
    pub fn sp_offset(&self, addr: u64) -> Option<Option<i64>> {
        let below = self.fdes.partition_point(|&(start, ..)| start < addr);
        let &(start, end, offset) = self.fdes.get(below.checked_sub(1)?)?;
        if addr <= start || addr >= end {
            return None;
        }
        let eh = self.section();
        let stated = eh
            .fde_from_offset(&self.bases, gimli::EhFrameOffset(offset), |eh, bases, o| eh.cie_from_offset(bases, o))
            .ok()
            .and_then(|fde| {
                let mut ctx = gimli::UnwindContext::new();
                match *fde.unwind_info_for_address(&eh, &self.bases, &mut ctx, addr).ok()?.cfa() {
                    gimli::CfaRule::RegisterAndOffset { register, offset } if register == self.sp => Some(offset),
                    _ => None,
                }
            });
        Some(stated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::{Object, ObjectSection};

    /// An image that maps one section's bytes at its address.
    #[derive(Debug)]
    struct Section(u64, Vec<u8>);
    impl ImageBytes for Section {
        fn fill_span(&self, bytes: &mut [u8], start: u64) -> usize {
            let Some(at) = start.checked_sub(self.0).filter(|&at| at as usize + bytes.len() <= self.1.len()) else {
                return bytes.len();
            };
            bytes.copy_from_slice(&self.1[at as usize..at as usize + bytes.len()]);
            0
        }
        fn mapped_covers(&self, lo: u64, hi: u64) -> bool {
            lo >= self.0 && hi <= self.0 + self.1.len() as u64
        }
    }

    /// The `.eh_frame` of `tests/fixtures/eh-frame-stack/<name>`.
    fn read(name: &str, address_size: u8, sp: u16) -> EhStack {
        let path = format!("{}/../../../tests/fixtures/eh-frame-stack/{name}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(path).expect("fixture");
        let file = object::File::parse(&*bytes).expect("ELF");
        let frame = file.section_by_name(".eh_frame").expect(".eh_frame");
        let image = Section(frame.address(), frame.data().expect("data").to_vec());
        EhStack::read(&image, (frame.address(), frame.size()), None, None, true, address_size, sp).expect("FDEs")
    }

    #[test]
    fn x86_64_labels_read_the_stack_their_fde_states() {
        let stack = read("ehstack64-stripped", 8, 7);
        // outer's .Lpush, below three saved registers: the body's stack.
        assert_eq!(stack.sp_offset(0x4000e9), Some(Some(32)));
        // shrink's .Lsave, after an early exit that pushed nothing.
        assert_eq!(stack.sp_offset(0x400140), Some(Some(8)));
        // After outer's first push.
        assert_eq!(stack.sp_offset(0x4000d3), Some(Some(16)));
        // An FDE's own start, and an address past every FDE.
        assert_eq!(stack.sp_offset(0x4000d2), None);
        assert_eq!(stack.sp_offset(0x400193), None);
    }

    #[test]
    fn i386_frame_register_states_no_stack_offset() {
        let stack = read("ehstack32-stripped", 4, 4);
        // h's .Lframe, one push and an 8-byte pad below the entry.
        assert_eq!(stack.sp_offset(0x804809f), Some(Some(16)));
        // shrink's .Lsave, at the entry's stack.
        assert_eq!(stack.sp_offset(0x80480cb), Some(Some(4)));
        // After .Lframe's `mov ebp,esp` the frame is ebp's.
        assert_eq!(stack.sp_offset(0x80480a2), Some(None));
    }

    #[test]
    fn an_unread_section_states_nothing() {
        let image = Section(0x1000, vec![0; 16]);
        assert!(EhStack::read(&image, (0x2000, 16), None, None, true, 8, 7).is_none());
        assert!(EhStack::read(&image, (0x1000, 16), None, None, true, 8, 7).is_none());
    }
}
