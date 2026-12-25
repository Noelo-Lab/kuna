//! The GCC-family LSDA (`.gcc_except_table`): the call-site table every
//! Itanium-ABI personality routine of the GCC and LLVM toolchains reads (C++,
//! C cleanups, Objective-C, Rust, Ada, D, gccgo), on `.eh_frame`, ARM EHABI,
//! Mach-O compact unwind and MinGW SEH alike.
//!
//! The header is `[lpStartEnc][lpStart?][ttypeEnc][ttypeOff?][callSiteEnc]
//! [callSiteTableLen]`, then call-site records `[start][len][landingPad][action]`.
//! `start` and `len` are offsets from the region (function) start, `landingPad`
//! an offset from `lpStart`, which is the region start unless the header names
//! it; a landing pad of 0 means a throw there resumes nothing. A throw from an
//! address no record covers calls `std::terminate`, so it resumes nothing either.

use super::Site;

const DW_EH_PE_OMIT: u8 = 0xff;
const DW_EH_PE_ABSPTR: u8 = 0x00;
const DW_EH_PE_ULEB128: u8 = 0x01;
const DW_EH_PE_UDATA2: u8 = 0x02;
const DW_EH_PE_UDATA4: u8 = 0x03;
const DW_EH_PE_UDATA8: u8 = 0x04;
const DW_EH_PE_SLEB128: u8 = 0x09;
const DW_EH_PE_SDATA2: u8 = 0x0a;
const DW_EH_PE_SDATA4: u8 = 0x0b;
const DW_EH_PE_SDATA8: u8 = 0x0c;
const DW_EH_PE_PCREL: u8 = 0x10;

/// Why an LSDA is refused.
pub(super) const UNDECODED: &str = "its exception table (LSDA) does not decode";
const OUTSIDE: &str = "its exception table (LSDA) names a call site outside its function";

/// A byte cursor over the LSDA, which starts at address `base`.
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
    base: u64,
    ptr: usize,
    little: bool,
}

impl Cursor<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn uleb(&mut self) -> Option<u64> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let b = self.byte()?;
            if shift < 64 {
                value |= u64::from(b & 0x7f) << shift;
            } else if b & 0x7f != 0 {
                return None;
            }
            shift += 7;
            if b & 0x80 == 0 {
                return Some(value);
            }
            if shift > 70 {
                return None;
            }
        }
    }

    fn sleb(&mut self) -> Option<i64> {
        let mut value = 0i64;
        let mut shift = 0u32;
        loop {
            let b = self.byte()?;
            if shift < 64 {
                value |= i64::from(b & 0x7f) << shift;
            }
            shift += 7;
            if b & 0x80 == 0 {
                if shift < 64 && b & 0x40 != 0 {
                    value |= -1i64 << shift;
                }
                return Some(value);
            }
            if shift > 70 {
                return None;
            }
        }
    }

    fn fixed(&mut self, size: usize) -> Option<u64> {
        let bytes = self.data.get(self.pos..self.pos.checked_add(size)?)?;
        self.pos += size;
        Some(super::mem::word(bytes, self.little))
    }

    /// A value of DW_EH_PE format `enc & 0x0f`, sign-extended for the signed forms.
    fn value(&mut self, format: u8) -> Option<u64> {
        Some(match format {
            DW_EH_PE_ABSPTR => self.fixed(self.ptr)?,
            DW_EH_PE_ULEB128 => self.uleb()?,
            DW_EH_PE_UDATA2 => self.fixed(2)?,
            DW_EH_PE_UDATA4 => self.fixed(4)?,
            DW_EH_PE_UDATA8 => self.fixed(8)?,
            DW_EH_PE_SLEB128 => self.sleb()? as u64,
            DW_EH_PE_SDATA2 => self.fixed(2)? as u16 as i16 as i64 as u64,
            DW_EH_PE_SDATA4 => self.fixed(4)? as u32 as i32 as i64 as u64,
            DW_EH_PE_SDATA8 => self.fixed(8)?,
            _ => return None,
        })
    }

    /// An address encoded with `enc`: absolute or relative to its own field.
    fn pointer(&mut self, enc: u8) -> Option<u64> {
        let field = self.base.wrapping_add(self.pos as u64);
        let value = self.value(enc & 0x0f)?;
        match enc & 0xf0 {
            0 => Some(value),
            DW_EH_PE_PCREL => Some(field.wrapping_add(value)),
            _ => None,
        }
    }

    /// An offset: a call-site field, whose encoding applies no base.
    fn offset(&mut self, enc: u8) -> Option<u64> {
        if enc & 0xf0 != 0 {
            return None;
        }
        self.value(enc & 0x0f)
    }
}

/// The call sites with a landing pad of the LSDA at `lsda`, whose bytes (up to
/// the end of the span holding them) are `data`, for the function occupying
/// `[start, start + len)`. `ptr` is the target's pointer size.
#[cfg(test)]
pub(super) fn call_sites(
    data: &[u8],
    lsda: u64,
    (start, len): (u64, u64),
    ptr: usize,
    little: bool,
) -> Result<Vec<Site>, &'static str> {
    call_sites_counted(data, lsda, (start, len), ptr, little, &mut || true)
}

/// [`call_sites`], charging each call-site record before it decodes it:
/// `charge` answers false once the image's budget is spent, and the read then
/// stops with [`super::TOO_MANY`]. A record a refusal stops at is charged too.
pub(super) fn call_sites_counted(
    data: &[u8],
    lsda: u64,
    (start, len): (u64, u64),
    ptr: usize,
    little: bool,
    charge: &mut dyn FnMut() -> bool,
) -> Result<Vec<Site>, &'static str> {
    // Every site lies in `[start, start + len)`. A function placed past the top
    // of the address space (`__unwind_info` adds its offsets to a 64-bit base
    // the image declares, wrapping) has no address for its sites.
    if start.checked_add(len).is_none() {
        return Err(OUTSIDE);
    }
    let mut c = Cursor { data, pos: 0, base: lsda, ptr, little };
    let lp_enc = c.byte().ok_or(UNDECODED)?;
    let lp_start = if lp_enc == DW_EH_PE_OMIT { start } else { c.pointer(lp_enc).ok_or(UNDECODED)? };
    let tt_enc = c.byte().ok_or(UNDECODED)?;
    if tt_enc != DW_EH_PE_OMIT {
        c.uleb().ok_or(UNDECODED)?;
    }
    let cs_enc = c.byte().ok_or(UNDECODED)?;
    let table_len = c.uleb().ok_or(UNDECODED)?;
    let end = usize::try_from(table_len).ok().and_then(|n| c.pos.checked_add(n)).ok_or(UNDECODED)?;
    if end > data.len() {
        return Err(UNDECODED);
    }
    c.data = &data[..end];
    let mut sites = Vec::new();
    while c.pos < end {
        if !charge() {
            return Err(super::TOO_MANY);
        }
        let site_start = c.offset(cs_enc).ok_or(UNDECODED)?;
        let site_len = c.offset(cs_enc).ok_or(UNDECODED)?;
        let pad = c.offset(cs_enc).ok_or(UNDECODED)?;
        let cleanup = c.uleb().ok_or(UNDECODED)? == 0;
        let site_end = site_start.checked_add(site_len).ok_or(OUTSIDE)?;
        if site_end > len {
            return Err(OUTSIDE);
        }
        if pad != 0 && site_len != 0 {
            sites.push(Site { start: start + site_start, end: start + site_end, at: lp_start.wrapping_add(pad), cleanup });
        }
    }
    Ok(sites)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GCC's usual table: lpStart omitted, no types, uleb128 call sites.
    #[test]
    fn decodes_uleb_call_sites_relative_to_the_function() {
        // [omit][omit][uleb128][len=8] (0x4,0x5 -> pad 0x20, action 1) (0x10,0x3 -> 0, action 0)
        let lsda = [0xff, 0xff, 0x01, 0x08, 0x04, 0x05, 0x20, 0x01, 0x10, 0x03, 0x00, 0x00];
        let sites = call_sites(&lsda, 0x9000, (0x1000, 0x40), 8, true).unwrap();
        assert_eq!(sites, vec![Site { start: 0x1004, end: 0x1009, at: 0x1020, cleanup: false }]);
    }

    /// LLVM's form: udata4 call sites and a type table offset to skip.
    #[test]
    fn decodes_udata4_call_sites_after_a_type_table_offset() {
        let mut lsda = vec![0xff, 0x9b, 0x0d, 0x03, 13];
        lsda.extend_from_slice(&2u32.to_le_bytes());
        lsda.extend_from_slice(&6u32.to_le_bytes());
        lsda.extend_from_slice(&0x30u32.to_le_bytes());
        lsda.push(0x01);
        let sites = call_sites(&lsda, 0x9000, (0x2000, 0x100), 8, true).unwrap();
        assert_eq!(sites, vec![Site { start: 0x2002, end: 0x2008, at: 0x2030, cleanup: false }]);
    }

    /// An explicit pc-relative lpStart moves every landing pad.
    #[test]
    fn an_explicit_lp_start_bases_the_landing_pads() {
        // lpStart: pcrel sdata4 at 0x9001 holding 0x0fff -> 0xa000.
        let mut lsda = vec![0x1b];
        lsda.extend_from_slice(&0x0fffu32.to_le_bytes());
        lsda.extend_from_slice(&[0xff, 0x01, 0x04, 0x00, 0x02, 0x08, 0x00]);
        let sites = call_sites(&lsda, 0x9000, (0x1000, 0x10), 4, true).unwrap();
        assert_eq!(sites, vec![Site { start: 0x1000, end: 0x1002, at: 0xa008, cleanup: true }]);
    }

    #[test]
    fn a_call_site_past_its_function_is_refused() {
        let lsda = [0xff, 0xff, 0x01, 0x04, 0x30, 0x20, 0x10, 0x00];
        assert_eq!(call_sites(&lsda, 0x9000, (0x1000, 0x40), 8, true), Err(OUTSIDE));
    }

    /// A function that runs past the top of the address space is refused
    /// before any site address is formed: `start + site_start` would overflow.
    #[test]
    fn a_function_past_the_top_of_the_address_space_is_refused() {
        let lsda = [0xff, 0xff, 0x01, 0x04, 0x20, 0x08, 0x01, 0x00];
        assert_eq!(call_sites(&lsda, 0x9000, (u64::MAX - 0xf, 0x40), 8, true), Err(OUTSIDE));
    }

    #[test]
    fn a_table_longer_than_its_bytes_is_refused() {
        let lsda = [0xff, 0xff, 0x01, 0x10, 0x00, 0x01, 0x02];
        assert_eq!(call_sites(&lsda, 0x9000, (0x1000, 0x40), 8, true), Err(UNDECODED));
    }

    #[test]
    fn a_based_call_site_encoding_is_refused() {
        let lsda = [0xff, 0xff, 0x1b, 0x04, 0, 0, 0, 0];
        assert_eq!(call_sites(&lsda, 0x9000, (0x1000, 0x40), 8, true), Err(UNDECODED));
    }

    #[test]
    fn big_endian_fields_read_in_order() {
        let mut lsda = vec![0xff, 0xff, 0x03, 13];
        lsda.extend_from_slice(&4u32.to_be_bytes());
        lsda.extend_from_slice(&4u32.to_be_bytes());
        lsda.extend_from_slice(&0x18u32.to_be_bytes());
        lsda.push(0x00);
        let sites = call_sites(&lsda, 0x9000, (0x1000, 0x40), 4, false).unwrap();
        assert_eq!(sites, vec![Site { start: 0x1004, end: 0x1008, at: 0x1018, cleanup: true }]);
    }
}
