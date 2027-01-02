//! Nintendo Switch NSO0 modules, exposed through the shared ELF loader.
use sha2::{Digest, Sha256};
use std::io::{self, Error, ErrorKind};

const BASE: u64 = 0x7100000000;
const SH: usize = 64 + 3 * 56;
const STR: usize = SH + 11 * 64;
const NAMES: &[u8] = b"\0.text\0.rodata\0.data\0.bss\0.shstrtab\0.dynstr\0.dynsym\0.rela.dyn\0.rela.plt\0.eh_frame\0";

mod dynamic;

#[derive(Clone, Copy, Default)]
struct Segment {
    rva: u64,
    offset: usize,
    size: usize,
    mem: u64,
}

mod services;

fn switch2() -> bool {
    // NSO0 itself has no generation field; bit 6 means execute-only memory.
    std::env::var_os("KUNA_HORIZON_PROFILE").is_some_and(|p| p == "switch2")
}

pub(crate) fn wrappers(text: &[u8]) -> Vec<(usize, &'static str, &'static str)> {
    services::wrappers(text, switch2())
}

pub fn svc_lookup() -> kuna_decomp::kuna_syscallregs::HorizonLookup {
    if switch2() {
        |id| services::registers(id, true)
    } else {
        |id| services::registers(id, false)
    }
}

/// The initial B skips the MOD0 pointer. Its target can be CRT startup,
/// not necessarily nnMain, so supply an address without guessing a name.
pub(crate) fn startup_target(file: &object::File) -> Option<u64> {
    use object::{Object, ObjectSection, ObjectSegment};

    let text = file.section_by_name(".text")?;
    let entry = text.address();
    if entry != file.entry() || file.architecture() != object::Architecture::Aarch64 {
        return None;
    }
    let data = text.data().ok()?;
    let branch = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    // A negative imm26 would precede the start of text.
    if branch >> 25 != 0x0a {
        return None;
    }
    let offset = u64::from(branch & 0x01ff_ffff) * 4;
    if offset < 8 || offset + 4 > text.size() {
        return None;
    }
    let module = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?);
    let header = entry.checked_add(u64::from(module))?;
    let target = entry.checked_add(offset)?;
    let valid = file.segments().any(|s| {
        s.data_range(header, 28).ok().flatten().is_some_and(|h| h.starts_with(b"MOD0"))
    });
    (valid && !(header..header.checked_add(28)?).contains(&target)).then_some(target)
}

fn extra(out: &mut [u8], index: usize, offset: usize, size: usize, addr: u64) {
    let s = &mut out[SH + index * 64..];
    let (name, kind, link, entry) = match index {
        6 => (36, 3, 0, 0),
        7 => (44, 11, 6, 24),
        8 => (52, 4, 7, 24),
        9 => (62, 4, 7, 24),
        10 => (72, 1, 0, 0),
        _ => unreachable!(),
    };
    s[0] = name;
    s[4] = kind;
    put(s, 16, addr.to_le_bytes());
    put(s, 24, (offset as u64).to_le_bytes());
    put(s, 32, (size as u64).to_le_bytes());
    s[40] = link;
    s[48] = 1;
    s[56] = entry;
}

pub fn normalize(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    if bytes.starts_with(b"NSO0") {
        decode(&bytes)
    } else {
        Ok(bytes)
    }
}

pub fn is_view(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x7fELF\x02\x01\x01\0\0KUNANSO")
}

fn put<const N: usize>(out: &mut [u8], at: usize, value: [u8; N]) {
    out[at..at + N].copy_from_slice(&value);
}

fn section(out: &mut [u8], index: usize, address: u64, offset: usize, size: u64) {
    let s = &mut out[SH + index * 64..];
    s[0] = [0, 1, 7, 15, 21, 26][index];
    s[4] = [0, 1, 1, 1, 8, 3][index];
    s[8] = [0, 6, 2, 3, 3, 0][index];
    put(s, 16, address.to_le_bytes());
    put(s, 24, (offset as u64).to_le_bytes());
    put(s, 32, size.to_le_bytes());
    s[48] = 1;
}

pub(crate) fn decode(input: &[u8]) -> io::Result<Vec<u8>> {
    let invalid = |msg| Error::new(ErrorKind::InvalidData, msg);
    if input.len() < 0x100 {
        return Err(invalid("NSO0: truncated header"));
    }
    let word = |at: usize| u32::from_le_bytes(input[at..at + 4].try_into().unwrap()) as usize;
    let flags = word(12);
    let bss = word(0x3c) as u64;
    let mut out = vec![0; (STR + NAMES.len()).next_multiple_of(16)];
    out[..16].copy_from_slice(b"\x7fELF\x02\x01\x01\0\0KUNANSO");
    out[16] = 2;
    out[18] = 183;
    out[20] = 1;
    put(&mut out, 24, (BASE + word(0x14) as u64).to_le_bytes());
    out[32] = 64;
    put(&mut out, 40, (SH as u64).to_le_bytes());
    put(&mut out, 52, [64, 0, 56, 0, 3, 0, 64, 0, 11, 0, 5, 0]);
    let mut segments = [Segment::default(); 3];
    out[STR..STR + NAMES.len()].copy_from_slice(NAMES);
    section(&mut out, 5, 0, STR, NAMES.len() as u64);
    let mut previous_end = 0;
    let mut file_ranges = [(0, 0); 3];
    let mut budget = 512 * 1024 * 1024usize;
    for i in 0..3 {
        let at = 0x10 + 16 * i;
        let start = word(at);
        let rva = word(at + 4) as u64;
        let size = word(at + 8);
        let compressed = flags & (1 << i) != 0;
        let stored = if compressed { word(0x60 + 4 * i) } else { size };
        let mem = size as u64 + if i == 2 { bss } else { 0 };
        if (i == 0 && size == 0) || (mem != 0 && rva < previous_end) || rva + mem > 1 << 32 {
            return Err(invalid("NSO0: invalid segment layout"));
        }
        if mem != 0 {
            previous_end = rva + mem;
        }
        let end = start
            .checked_add(stored)
            .ok_or_else(|| invalid("NSO0: file range overflow"))?;
        if stored != 0
            && (start < 0x100
                || file_ranges[..i]
                    .iter()
                    .any(|&(lo, hi)| start < hi && lo < end))
        {
            return Err(invalid("NSO0: overlapping file ranges"));
        }
        file_ranges[i] = (start, end);
        let src = input
            .get(start..end)
            .ok_or_else(|| invalid("NSO0: truncated segment"))?;
        // One LZ4 length byte adds at most 255 bytes, so a larger claim cannot decode.
        if compressed && size > stored.saturating_mul(255) {
            return Err(invalid("NSO0: invalid LZ4 block or decoded length"));
        }
        budget = budget
            .checked_sub(size)
            .ok_or_else(|| invalid("NSO0: decoded image exceeds 512 MiB"))?;
        let offset = out.len();
        if compressed {
            out.resize(offset + size, 0);
            if lz4_flex::block::decompress_into(src, &mut out[offset..]).ok() != Some(size) {
                return Err(invalid("NSO0: invalid LZ4 block or decoded length"));
            }
        } else {
            out.extend_from_slice(src);
        }
        let hash = 0xa0 + 32 * i;
        if flags & (8 << i) != 0 && Sha256::digest(&out[offset..])[..] != input[hash..hash + 32] {
            return Err(invalid("NSO0: segment SHA-256 mismatch"));
        }
        segments[i] = Segment {
            rva,
            offset,
            size,
            mem,
        };
        let addr = BASE + rva;
        let p = &mut out[64 + 56 * i..];
        p[0] = 1;
        p[4] = [5, 4, 6][i];
        put(p, 8, (offset as u64).to_le_bytes());
        put(p, 16, addr.to_le_bytes());
        put(p, 24, addr.to_le_bytes());
        put(p, 32, (size as u64).to_le_bytes());
        put(p, 40, mem.to_le_bytes());
        p[48] = 1;
        section(&mut out, i + 1, addr, offset, size as u64);
        if i == 2 {
            section(&mut out, 4, addr + size as u64, offset + size, bss);
        }
    }
    dynamic::project(&mut out, &segments, &input[..0x100]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::{Object, ObjectSection, ObjectSegment};

    #[test]
    fn mixed_segments_and_bad_inputs() {
        let mut input = vec![0; 256];
        input[..4].copy_from_slice(b"NSO0");
        input[12] = 9;
        input[0x3c] = 16;
        for i in 0..3 {
            let at = 16 + i * 16;
            let offset = input.len() as u32;
            put(&mut input, at, offset.to_le_bytes());
            put(&mut input, at + 4, (i as u32 * 4096).to_le_bytes());
            input[at + 8] = 4;
            input.extend_from_slice(if i == 0 { b"\x40code" } else { b"data" });
        }
        input[0x60] = 5;
        input[0xa0..0xc0].copy_from_slice(&Sha256::digest(b"code"));
        let view = decode(&input).unwrap();
        let file = object::File::parse(&*view).unwrap();
        assert_eq!(file.entry(), BASE);
        assert_eq!(
            file.section_by_name(".text").unwrap().data().unwrap(),
            b"code"
        );
        assert_eq!(
            file.section_by_name(".rodata").unwrap().address(),
            BASE + 4096
        );
        assert_eq!(
            file.section_by_name(".data").unwrap().data().unwrap(),
            b"data"
        );
        assert_eq!(file.section_by_name(".bss").unwrap().address(), BASE + 8196);
        assert_eq!(file.segments().last().unwrap().size(), 20);
        assert!(decode(&input[..255]).is_err());
        assert!(decode(&input[..268]).is_err());
        for (at, value) in [(0x60, 3), (0x18, 5), (0x25, 0), (0x20, 1), (0x100, 0)] {
            let mut bad = input.clone();
            bad[at] = value;
            assert!(decode(&bad).is_err(), "{at:x}");
        }
        // Five stored bytes cannot hold this much, so it is refused before any allocation.
        let mut bad = input.clone();
        put(&mut bad, 0x18, 0x0fff_ffffu32.to_le_bytes());
        put(&mut bad, 0x24, 0x1000_0000u32.to_le_bytes());
        put(&mut bad, 0x34, 0x1000_1000u32.to_le_bytes());
        assert!(decode(&bad).is_err());
        input[0xa0] ^= 1;
        assert!(decode(&input).is_err());
    }
}
