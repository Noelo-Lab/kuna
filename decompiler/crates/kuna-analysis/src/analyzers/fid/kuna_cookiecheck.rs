//! (kuna `crtnames`) Recognise MSVC's `__security_check_cookie` by its code.
//!
//! The checker is a handful of hand-written instructions, too short for a
//! fingerprint to carry a name on its own: compare the argument with the
//! `/GS` cookie, return when they agree, otherwise jump to `__report_gsfailure`.
//! x64 also tests that the cookie's top 16 bits are clear:
//!
//! ```text
//!   x86  cmp ecx,[cookie]                    x64  cmp rcx,[cookie]
//!        jne fail                                 jne fail
//!        ret                                      rol rcx,16
//!   fail: jmp __report_gsfailure                  test cx,0xffff
//!                                                 jne rotate
//!                                                 ret
//!                                         rotate: ror rcx,16
//!                                         fail:   jmp __report_gsfailure
//! ```
//!
//! The compared address must be the `SecurityCookie` the image's load
//! configuration names. Without one, the x64 body is still like no other code;
//! the x86 body could be anybody's compare, so there the handler it jumps to
//! decides ([`kuna_decomp::kuna_calleepurge::cookie_check_report`]).

use object::pe::{ImageNtHeaders32, ImageNtHeaders64, IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG};
use object::read::pe::{ImageNtHeaders, PeFile};

/// The address of the image's `/GS` cookie, when its load configuration states one.
pub fn security_cookie(bytes: &[u8]) -> Option<u64> {
    let cookie = if let Ok(pe) = PeFile::<ImageNtHeaders64>::parse(bytes) {
        u64::from_le_bytes(load_config_field(&pe, 0x58)?)
    } else {
        u32::from_le_bytes(load_config_field(&PeFile::<ImageNtHeaders32>::parse(bytes).ok()?, 0x3c)?).into()
    };
    (cookie != 0).then_some(cookie)
}

fn load_config_field<Pe: ImageNtHeaders, const N: usize>(pe: &PeFile<'_, Pe>, at: usize) -> Option<[u8; N]> {
    let directory = pe.data_directories().get(IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG)?;
    let rva = directory.virtual_address.get(object::LittleEndian);
    let data = pe.section_table().pe_data_at(pe.data(), rva)?;
    let size = u32::from_le_bytes(*data.first_chunk()?) as usize;
    data.get(at..).filter(|_| size >= at + N)?.first_chunk().copied()
}

/// How many bytes [`failure_target`] reads at most.
pub const CHECKER_BYTES: usize = 40;

/// Where the function at `vma` jumps on a mismatch, when `code` is the checker
/// of `cookie`.
pub fn failure_target(code: &[u8], vma: u64, cookie: Option<u64>, wide: bool) -> Option<u64> {
    let mut at = Code { code, at: 0, vma, wide };
    if wide {
        at.bytes(&[0x48])?;
    }
    at.bytes(&[0x3b, 0x0d])?;
    let compared = at.operand()?;
    if cookie.map_or(!wide, |cookie| cookie != compared) {
        return None;
    }
    let fail = at.jne()?;
    if !wide {
        at.ret()?;
        return if fail == at.here() { at.jmp() } else { Some(fail) };
    }
    at.bytes(&[0x48, 0xc1, 0xc1, 0x10, 0x66, 0xf7, 0xc1, 0xff, 0xff])?;
    let rotate = at.jne()?;
    at.ret()?;
    (rotate == at.here()).then_some(())?;
    at.bytes(&[0x48, 0xc1, 0xc9, 0x10])?;
    (fail == at.here()).then_some(())?;
    at.jmp()
}

struct Code<'a> {
    code: &'a [u8],
    at: usize,
    vma: u64,
    wide: bool,
}

impl Code<'_> {
    fn here(&self) -> u64 {
        self.vma + self.at as u64
    }

    fn bytes(&mut self, want: &[u8]) -> Option<()> {
        self.code.get(self.at..)?.starts_with(want).then(|| self.at += want.len())
    }

    fn u32(&mut self) -> Option<u32> {
        let field = self.code.get(self.at..)?.first_chunk()?;
        self.at += 4;
        Some(u32::from_le_bytes(*field))
    }

    fn relative(&self, offset: i64) -> u64 {
        let to = self.here().wrapping_add_signed(offset);
        if self.wide { to } else { to & u64::from(u32::MAX) }
    }

    /// The absolute (x86) or RIP-relative (x64) address of a memory operand.
    fn operand(&mut self) -> Option<u64> {
        let field = self.u32()?;
        Some(if self.wide { self.relative(i64::from(field as i32)) } else { field.into() })
    }

    /// `jne`, in either encoding and with or without the `bnd` prefix.
    fn jne(&mut self) -> Option<u64> {
        let _ = self.bytes(&[0xf2]);
        if self.bytes(&[0x75]).is_some() {
            let offset = *self.code.get(self.at)? as i8;
            self.at += 1;
            return Some(self.relative(offset.into()));
        }
        self.bytes(&[0x0f, 0x85])?;
        let offset = self.u32()? as i32;
        Some(self.relative(offset.into()))
    }

    /// `ret`, `rep ret` or `bnd ret`.
    fn ret(&mut self) -> Option<()> {
        let _ = self.bytes(&[0xf3]).or_else(|| self.bytes(&[0xf2]));
        self.bytes(&[0xc3])
    }

    fn jmp(&mut self) -> Option<u64> {
        let _ = self.bytes(&[0xf2]);
        self.bytes(&[0xe9])?;
        let offset = self.u32()? as i32;
        Some(self.relative(offset.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X86: &[u8] = &[
        0x3b, 0x0d, 0x00, 0x50, 0x40, 0x00, 0x75, 0x02, 0xf3, 0xc3, 0xe9, 0xc0, 0x02, 0x00, 0x00, 0xcc,
    ];
    const X64: &[u8] = &[
        0x48, 0x3b, 0x0d, 0xf9, 0x0f, 0x00, 0x00, 0xf2, 0x75, 0x12, 0x48, 0xc1, 0xc1, 0x10, 0x66, 0xf7, 0xc1,
        0xff, 0xff, 0xf2, 0x75, 0x02, 0xf2, 0xc3, 0x48, 0xc1, 0xc9, 0x10, 0xe9, 0xdf, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn the_x86_checker_needs_the_images_own_cookie() {
        assert_eq!(failure_target(X86, 0x401000, Some(0x405000), false), Some(0x4012cf));
        assert_eq!(failure_target(X86, 0x401000, Some(0x405004), false), None);
        assert_eq!(failure_target(X86, 0x401000, None, false), None);
    }

    #[test]
    fn the_x86_checker_may_jump_to_the_handler_directly() {
        let code = [0x3b, 0x0d, 0x00, 0x50, 0x40, 0x00, 0xf2, 0x0f, 0x85, 0xf3, 0x00, 0x00, 0x00, 0xf2, 0xc3];
        assert_eq!(failure_target(&code, 0x401000, Some(0x405000), false), Some(0x401100));
    }

    #[test]
    fn the_x64_checker_is_recognised_without_a_load_configuration() {
        for cookie in [None, Some(0x140002000)] {
            assert_eq!(failure_target(X64, 0x140001000, cookie, true), Some(0x140001100));
        }
        assert_eq!(failure_target(X64, 0x140001000, Some(0x140002008), true), None);
    }

    #[test]
    fn a_branch_anywhere_else_is_another_function() {
        for (at, byte) in [(9, 0x10), (21, 0x03), (12, 0xc2), (23, 0xc2)] {
            let mut code = X64.to_vec();
            code[at] = byte;
            assert_eq!(failure_target(&code, 0x140001000, None, true), None, "byte {at}");
        }
        for len in 0..X64.len() {
            assert_eq!(failure_target(&X64[..len], 0x140001000, None, true), None);
        }
    }
}
