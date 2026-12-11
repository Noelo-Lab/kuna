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
//! Only a stated stack-pointer offset answers; anything else (the frame
//! register, an expression, instructions that do not evaluate) says nothing.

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
    /// The image entry point, which the kernel enters without a call, so
    /// the frame address its FDE states is not a call's.
    entry: Option<u64>,
}

impl EhStack {
    /// Read the `.eh_frame` mapped at `[at, at + size)`, with the `.text` and
    /// `.got` addresses its pointer encodings may be relative to, for a target
    /// of `address_size`-byte pointers whose stack pointer is DWARF register
    /// `sp`, in an image the kernel enters at `entry`. `None` when the section
    /// does not read, or holds no FDE.
    #[allow(clippy::too_many_arguments)]
    pub fn read(
        image: &dyn ImageBytes,
        (at, size): (u64, u64),
        text: Option<u64>,
        got: Option<u64>,
        little: bool,
        address_size: u8,
        sp: u16,
        entry: Option<u64>,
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
        let mut stack =
            EhStack { data, bases, little, address_size, sp: gimli::Register(sp), fdes: Vec::new(), entry };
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

    /// The offset `off` where the FDE holding `addr` strictly inside it
    /// states the canonical frame address as the stack pointer plus `off`.
    /// `None` when no FDE does, when it covers the image entry, when it states
    /// anything else (the frame register plus an offset, an expression), and
    /// when its instructions do not parse or evaluate.
    pub fn sp_offset(&self, addr: u64) -> Option<i64> {
        let below = self.fdes.partition_point(|&(start, ..)| start < addr);
        let &(start, end, offset) = self.fdes.get(below.checked_sub(1)?)?;
        if addr <= start || addr >= end || self.entry.is_some_and(|entry| (start..end).contains(&entry)) {
            return None;
        }
        let eh = self.section();
        let fde = eh
            .fde_from_offset(&self.bases, gimli::EhFrameOffset(offset), |eh, bases, o| eh.cie_from_offset(bases, o))
            .ok()?;
        let mut ctx = gimli::UnwindContext::new();
        match *fde.unwind_info_for_address(&eh, &self.bases, &mut ctx, addr).ok()?.cfa() {
            gimli::CfaRule::RegisterAndOffset { register, offset } if register == self.sp => Some(offset),
            _ => None,
        }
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
    fn read(name: &str, address_size: u8, sp: u16, entry: Option<u64>) -> EhStack {
        read_patched(name, address_size, sp, entry, &[])
    }

    /// [`read`], with the section's bytes at the given file offsets replaced.
    fn read_patched(name: &str, address_size: u8, sp: u16, entry: Option<u64>, patch: &[(u64, u8)]) -> EhStack {
        let path = format!("{}/../../../tests/fixtures/eh-frame-stack/{name}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(path).expect("fixture");
        let file = object::File::parse(&*bytes).expect("ELF");
        let frame = file.section_by_name(".eh_frame").expect(".eh_frame");
        let mut data = frame.data().expect("data").to_vec();
        let (start, _) = frame.file_range().expect("file range");
        for &(at, byte) in patch {
            data[(at - start) as usize] = byte;
        }
        let image = Section(frame.address(), data);
        EhStack::read(&image, (frame.address(), frame.size()), None, None, true, address_size, sp, entry)
            .expect("FDEs")
    }

    #[test]
    fn x86_64_labels_read_the_stack_their_fde_states() {
        let stack = read("ehstack64-stripped", 8, 7, None);
        // outer's .Lpush, below three saved registers: the body's stack.
        assert_eq!(stack.sp_offset(0x4000e9), Some(32));
        // shrink's .Lsave, after an early exit that pushed nothing.
        assert_eq!(stack.sp_offset(0x400140), Some(8));
        // After outer's first push.
        assert_eq!(stack.sp_offset(0x4000d3), Some(16));
        // An FDE's own start, and an address past every FDE.
        assert_eq!(stack.sp_offset(0x4000d2), None);
        assert_eq!(stack.sp_offset(0x400193), None);
    }

    #[test]
    fn the_entry_points_fde_states_nothing() {
        // _start (0x4000b0..0x4000c4) is the image entry; the kernel enters it.
        assert_eq!(read("ehstack64-stripped", 8, 7, None).sp_offset(0x4000b4), Some(8));
        let stack = read("ehstack64-stripped", 8, 7, Some(0x4000b0));
        assert_eq!(stack.sp_offset(0x4000b4), None);
        assert_eq!(stack.sp_offset(0x400140), Some(8));
    }

    #[test]
    fn i386_frame_register_states_no_stack_offset() {
        let stack = read("ehstack32-stripped", 4, 4, None);
        // h's .Lframe, one push and an 8-byte pad below the entry.
        assert_eq!(stack.sp_offset(0x804809f), Some(16));
        // shrink's .Lsave, at the entry's stack.
        assert_eq!(stack.sp_offset(0x80480cb), Some(4));
        // After .Lframe's `mov ebp,esp` the frame is ebp's, which says nothing.
        assert_eq!(stack.sp_offset(0x80480a2), None);
    }

    #[test]
    fn instructions_that_do_not_evaluate_state_nothing() {
        // shrink's FDE with its `DW_CFA_def_cfa_offset` turned into an unknown opcode.
        let stack = read_patched("ehstack64-stripped", 8, 7, None, &[(0x241, 0x3f)]);
        assert_eq!(stack.sp_offset(0x400140), None);
        assert_eq!(stack.sp_offset(0x4000e9), Some(32));
    }

    #[test]
    fn an_unread_section_states_nothing() {
        let image = Section(0x1000, vec![0; 16]);
        assert!(EhStack::read(&image, (0x2000, 16), None, None, true, 8, 7, None).is_none());
        assert!(EhStack::read(&image, (0x1000, 16), None, None, true, 8, 7, None).is_none());
    }
}
