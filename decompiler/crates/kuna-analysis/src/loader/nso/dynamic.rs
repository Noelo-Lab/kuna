//! Project NSO dynamic metadata without changing any bytes in the load segments.
use super::{extra, put, Segment, BASE};
use object::elf;

const ENTRY: usize = 24;
/// Relocations exposed for one module. A small compressed file can claim far
/// more, and each one costs the ELF analyzers about 150 bytes.
const FIXUPS: usize = 1 << 22;

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn wide(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

fn mapped(segments: &[Segment; 3], rva: u64, size: usize) -> Option<usize> {
    segments.iter().find_map(|s| {
        let delta = usize::try_from(rva.checked_sub(s.rva)?).ok()?;
        (delta.checked_add(size)? <= s.size).then(|| s.offset + delta)
    })
}

#[derive(Default)]
struct Dynamic {
    strings: Option<u64>,
    strsz: Option<u64>,
    symbols: Option<u64>,
    syment: Option<u64>,
    hash: Option<u64>,
    rela: Option<u64>,
    relasz: Option<u64>,
    relaent: Option<u64>,
    relr: Option<u64>,
    relrsz: Option<u64>,
    relrent: Option<u64>,
    jmprel: Option<u64>,
    pltrelsz: Option<u64>,
    pltrel: Option<u64>,
}

fn module_header(out: &[u8], segments: &[Segment; 3]) -> Option<u64> {
    let text = segments[0];
    let start = out.get(text.offset..text.offset + text.size)?.get(..8)?;
    let module = text.rva + u64::from(word(&start[4..]));
    let offset = mapped(segments, module, 8)?;
    if &out[offset..offset + 4] != b"MOD0" {
        return None;
    }
    Some(module)
}

fn dynamic(out: &[u8], segments: &[Segment; 3], module: u64) -> Option<Dynamic> {
    let offset = mapped(segments, module, 8)?;
    let rva = module.checked_add_signed(word(&out[offset + 4..]) as i32 as i64)?;
    let at = mapped(segments, rva, 16)?;
    let s = segments
        .iter()
        .find(|s| (s.offset..s.offset + s.size).contains(&at))?;
    let mut tags = Dynamic::default();
    for entry in out[at..s.offset + s.size].chunks_exact(16) {
        let field = match i64::try_from(wide(entry)) {
            Ok(elf::DT_NULL) => return Some(tags),
            Ok(elf::DT_STRTAB) => &mut tags.strings,
            Ok(elf::DT_STRSZ) => &mut tags.strsz,
            Ok(elf::DT_SYMTAB) => &mut tags.symbols,
            Ok(elf::DT_SYMENT) => &mut tags.syment,
            Ok(elf::DT_HASH) => &mut tags.hash,
            Ok(elf::DT_RELA) => &mut tags.rela,
            Ok(elf::DT_RELASZ) => &mut tags.relasz,
            Ok(elf::DT_RELAENT) => &mut tags.relaent,
            Ok(elf::DT_RELR) => &mut tags.relr,
            Ok(elf::DT_RELRSZ) => &mut tags.relrsz,
            Ok(elf::DT_RELRENT) => &mut tags.relrent,
            Ok(elf::DT_JMPREL) => &mut tags.jmprel,
            Ok(elf::DT_PLTRELSZ) => &mut tags.pltrelsz,
            Ok(elf::DT_PLTREL) => &mut tags.pltrel,
            _ => continue,
        };
        if field.replace(wide(&entry[8..])).is_some() {
            return None;
        }
    }
    None
}

fn table(
    header: &[u8],
    at: usize,
    ro: Segment,
    addr: Option<u64>,
    size: Option<u64>,
) -> Option<(u64, usize)> {
    let desc = header.get(at..at + 8)?;
    let len = u64::from(word(&desc[4..]));
    if len == 0 {
        return Some((addr?, usize::try_from(size?).ok()?));
    }
    let delta = u64::from(word(desc));
    let rva = ro.rva + delta;
    if delta + len > ro.size as u64
        || addr.is_some_and(|a| a != rva)
        || size.is_some_and(|n| n != len)
    {
        return None;
    }
    Some((rva, len as usize))
}

fn symbols(
    out: &mut Vec<u8>,
    segments: &[Segment; 3],
    header: &[u8],
    tags: &Dynamic,
) -> Option<usize> {
    if tags.syment.is_some_and(|n| n != ENTRY as u64) {
        return None;
    }
    let (strva, strsz) = table(header, 0x90, segments[1], tags.strings, tags.strsz)?;
    let strings = mapped(segments, strva, strsz)?;
    if strsz == 0 || out[strings] != 0 || out[strings + strsz - 1] != 0 {
        return None;
    }
    let symsz = tags.hash.and_then(|addr| {
        let at = mapped(segments, addr, 8)?;
        let buckets = u64::from(word(&out[at..]));
        let chains = u64::from(word(&out[at + 4..]));
        mapped(
            segments,
            addr,
            usize::try_from(8 + 4 * (buckets + chains)).ok()?,
        )?;
        Some(chains * ENTRY as u64)
    });
    let (rva, size) = table(header, 0x98, segments[1], tags.symbols, symsz)?;
    let src = mapped(segments, rva, size)?;
    if size < ENTRY || size % ENTRY != 0 || out[src..src + ENTRY] != [0; ENTRY] {
        return None;
    }
    let dst = out.len().next_multiple_of(8);
    out.resize(dst, 0);
    out.extend_from_within(src..src + size);
    for sym in out[dst..].chunks_exact_mut(ENTRY) {
        let index = u16::from_le_bytes([sym[6], sym[7]]);
        if word(sym) as usize >= strsz {
            sym.fill(0);
            continue;
        }
        if index == elf::SHN_UNDEF || index == elf::SHN_ABS {
            continue;
        }
        let value = wide(&sym[8..]);
        let section = segments.iter().enumerate().find_map(|(i, s)| {
            let delta = value.checked_sub(s.rva)?;
            (delta < s.mem).then_some(if delta >= s.size as u64 {
                4
            } else {
                i as u16 + 1
            })
        });
        let Some(section) =
            section.filter(|_| index < elf::SHN_LORESERVE && sym[4] & 15 != elf::STT_TLS)
        else {
            sym.fill(0);
            continue;
        };
        put(sym, 6, section.to_le_bytes());
        put(sym, 8, (BASE + value).to_le_bytes());
    }
    extra(out, 6, strings, strsz, BASE + strva);
    extra(out, 7, dst, size, BASE + rva);
    Some(size / ENTRY)
}

/// RELR addends live in the original segment words. Expand into explicit RELAs
/// so the ELF loader applies the NSO bias without changing the on-disk view.
fn packed_slots(out: &[u8], segments: &[Segment; 3], tags: &Dynamic) -> Option<(u64, Vec<u64>)> {
    let rva = tags.relr?;
    let size = usize::try_from(tags.relrsz?).ok()?;
    if size == 0 || size % 8 != 0 || tags.relrent.is_some_and(|n| n != 8) {
        return None;
    }
    let src = mapped(segments, rva, size)?;
    if wide(&out[src..]) & 1 != 0 {
        return None;
    }
    let entries: Vec<_> = out[src..src + size].chunks_exact(8).map(wide).collect();
    let limit = segments.iter().map(|s| s.size / 8).sum::<usize>().min(FIXUPS);
    let (mut slots, overflow) = crate::loader::kuna_dynrelocs::relr_decode(&entries, 8, limit);
    if overflow || slots.iter().any(|&slot| slot % 8 != 0 || mapped(segments, slot, 8).is_none()) {
        return None;
    }
    if !slots.is_sorted() {
        slots.sort_unstable();
    }
    if slots.windows(2).any(|pair| pair[0] == pair[1]) {
        return None;
    }
    Some((rva, slots))
}

pub(super) fn project(out: &mut Vec<u8>, segments: &[Segment; 3], header: &[u8]) {
    let module = module_header(out, segments);
    if let Some((offset, size, addr)) = module.and_then(|m| frames(out, segments, m)) {
        extra(out, 10, offset, size, BASE + addr);
    }
    let tags = module
        .and_then(|m| dynamic(out, segments, m))
        .unwrap_or_default();
    let count = symbols(out, segments, header, &tags).unwrap_or(0);
    let rela = |addr: Option<u64>, len: Option<u64>| {
        let rva = addr?;
        let size = usize::try_from(len?).ok()?;
        if size == 0 || size % ENTRY != 0 || tags.relaent.is_some_and(|n| n != ENTRY as u64) {
            return None;
        }
        let src = mapped(segments, rva, size)?;
        Some((rva, src..src + size))
    };
    let plt = tags.jmprel.filter(|_| tags.pltrel == Some(elf::DT_RELA as u64));
    let packed = packed_slots(out, segments, &tags);
    let mut has_symbols = count != 0;
    let mut budget = FIXUPS;
    for (section, table, packed) in [
        (8, rela(tags.rela, tags.relasz), packed),
        (9, rela(plt, tags.pltrelsz), None),
    ] {
        let wanted = table.as_ref().map_or(0, |(_, range)| range.len() / ENTRY)
            + packed.as_ref().map_or(0, |(_, slots)| slots.len());
        let Some(rest) = budget.checked_sub(wanted) else {
            continue;
        };
        budget = rest;
        let mut dst = None;
        let mut emit = |out: &mut Vec<u8>, rva, slot: u64, info: u64, addend: u64| {
            if !has_symbols {
                // ELF dynamic relocations link to a symbol table even in a relative-only module.
                let null = out.len().next_multiple_of(8);
                out.resize(null + ENTRY, 0);
                extra(out, 6, null, 1, 0);
                extra(out, 7, null, ENTRY, 0);
                has_symbols = true;
            }
            dst.get_or_insert((out.len(), rva));
            out.extend_from_slice(&(BASE + slot).to_le_bytes());
            out.extend_from_slice(&info.to_le_bytes());
            out.extend_from_slice(&addend.to_le_bytes());
        };
        if let Some((rva, range)) = table {
            for at in range.step_by(ENTRY) {
                let slot = wide(&out[at..]);
                let info = wide(&out[at + 8..]);
                let symbol = (info >> 32) as usize;
                if !segments.iter().any(|s| {
                    slot >= s.rva && slot.checked_add(8).is_some_and(|end| end <= s.rva + s.mem)
                }) {
                    continue;
                }
                let mut addend = wide(&out[at + 16..]);
                match info as u32 {
                    elf::R_AARCH64_RELATIVE if symbol == 0 => addend = addend.wrapping_add(BASE),
                    elf::R_AARCH64_ABS64 | elf::R_AARCH64_GLOB_DAT | elf::R_AARCH64_JUMP_SLOT
                        if symbol != 0 && symbol < count => {}
                    _ => continue,
                }
                emit(out, rva, slot, info, addend);
            }
        }
        if let Some((rva, slots)) = packed {
            for slot in slots {
                let at = mapped(segments, slot, 8).unwrap();
                let addend = wide(&out[at..]).wrapping_add(BASE);
                emit(out, rva, slot, u64::from(elf::R_AARCH64_RELATIVE), addend);
            }
        }
        if let Some((dst, rva)) = dst {
            let len = out.len() - dst;
            extra(out, section, dst, len, BASE + rva);
        }
    }
}

/// Version 1, pcrel sdata4 frame pointer, udata4 count, datarel sdata4 index.
/// The index bounds the number of FDEs, not the location of the records.
fn frames(out: &[u8], segments: &[Segment; 3], module: u64) -> Option<(usize, usize, u64)> {
    let relative = |base: u64, field: &[u8]| base.checked_add_signed(word(field) as i32 as i64);
    let at = mapped(segments, module, 24)?;
    let hdr = relative(module, &out[at + 16..])?;
    let end = relative(module, &out[at + 20..])?;
    let size = usize::try_from(end.checked_sub(hdr)?).ok()?;
    let h = mapped(segments, hdr, size)?;
    if size < 12 || out[h..h + 4] != [1, 0x1b, 3, 0x3b] {
        return None;
    }
    let count = word(&out[h + 8..]) as usize;
    if count == 0 || count > (size - 12) / 8 {
        return None;
    }
    let frame = relative(hdr + 4, &out[h + 4..])?;
    let start = mapped(segments, frame, 8)?;
    let ro = segments[1];
    if !(ro.offset..ro.offset + ro.size).contains(&start) {
        return None;
    }
    let bytes = &out[start..ro.offset + ro.size];
    let mut pos = 0;
    let mut remaining = count;
    let mut cies = std::collections::HashSet::new();
    let index = out[h + 12..h + 12 + 8 * count].as_chunks::<8>().0;
    while remaining > 0 {
        let len = word(bytes.get(pos..pos + 4)?) as usize;
        let next = pos.checked_add(4)?.checked_add(len)?;
        if len < 12 || next > bytes.len() {
            return None;
        }
        let back = word(&bytes[pos + 4..]) as usize;
        if back == 0 {
            if crate::analyzers::entry::parse_cie_fde_encoding(&bytes[pos..next], 8)? != 0x1b {
                return None;
            }
            cies.insert(pos);
        } else {
            if !cies.contains(&(pos + 4).checked_sub(back)?) {
                return None;
            }
            let pc = relative(frame + pos as u64 + 8, &bytes[pos + 8..])?;
            if pc < segments[0].rva
                || pc >= segments[0].rva + segments[0].size as u64
                || pc % 4 != 0
            {
                return None;
            }
            let key = i32::try_from(pc as i64 - hdr as i64).ok()?;
            let row = index
                .binary_search_by_key(&key, |row| word(row) as i32)
                .ok()?;
            if relative(hdr, &index[row][4..])? != frame + pos as u64 {
                return None;
            }
            remaining -= 1;
        }
        pos = next;
    }
    Some((start, pos, frame))
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::{Object, ObjectSymbol, RelocationTarget, SymbolIndex};

    fn module() -> Vec<u8> {
        let mut bytes = vec![0; 0x400];
        bytes[..4].copy_from_slice(b"NSO0");
        for i in 0..3 {
            let at = 0x10 + 16 * i;
            put(&mut bytes, at, (0x100 * (i as u32 + 1)).to_le_bytes());
            put(&mut bytes, at + 4, (0x1000 * i as u32).to_le_bytes());
            put(&mut bytes, at + 8, 0x100u32.to_le_bytes());
        }
        put(&mut bytes, 0x104, 0x20u32.to_le_bytes());
        put(&mut bytes, 0x120, *b"MOD0");
        put(&mut bytes, 0x124, 0x1fe0u32.to_le_bytes());
        put(&mut bytes, 0x94, 9u32.to_le_bytes());
        put(&mut bytes, 0x98, 16u32.to_le_bytes());
        put(&mut bytes, 0x9c, 72u32.to_le_bytes());
        put(&mut bytes, 0x200, *b"\0foo\0bar\0");
        put(&mut bytes, 0x228, [1, 0, 0, 0, 0x12, 0, 11, 0]);
        put(&mut bytes, 0x230, 0x40u64.to_le_bytes());
        put(&mut bytes, 0x240, [5, 0, 0, 0, 0x12, 0, 0, 0]);
        put(&mut bytes, 0x260, 0x20c0u64.to_le_bytes());
        put(&mut bytes, 0x268, elf::R_AARCH64_RELATIVE.to_le_bytes());
        put(&mut bytes, 0x270, 0x40u64.to_le_bytes());
        put(&mut bytes, 0x278, 0x20c8u64.to_le_bytes());
        put(&mut bytes, 0x280, elf::R_AARCH64_JUMP_SLOT.to_le_bytes());
        put(&mut bytes, 0x284, 2u32.to_le_bytes());
        for (i, (tag, val)) in [
            (elf::DT_RELA, 0x1060u64),
            (elf::DT_RELASZ, 24),
            (elf::DT_RELAENT, 24),
            (elf::DT_JMPREL, 0x1078),
            (elf::DT_PLTRELSZ, 24),
            (elf::DT_PLTREL, elf::DT_RELA as u64),
        ]
        .into_iter()
        .enumerate()
        {
            put(&mut bytes, 0x300 + 16 * i, tag.to_le_bytes());
            put(&mut bytes, 0x308 + 16 * i, val.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn stripped_pc_relative_frame_is_independent_of_dynamic_tables() {
        let mut input = module();
        input[0x90..0xa0].fill(0);
        put(&mut input, 0x124, i32::MAX.to_le_bytes());
        put(&mut input, 0x130, 0xfe0i32.to_le_bytes());
        put(&mut input, 0x134, 0xff4i32.to_le_bytes());
        put(&mut input, 0x200, [1, 0x1b, 3, 0x3b]);
        put(&mut input, 0x204, 0x3ci32.to_le_bytes());
        put(&mut input, 0x208, 1u32.to_le_bytes());
        put(&mut input, 0x20c, (-0xf80i32).to_le_bytes());
        put(&mut input, 0x210, 0x54i32.to_le_bytes());
        input[0x240..0x270].fill(0);
        put(&mut input, 0x240, 16u32.to_le_bytes());
        put(&mut input, 0x248, [1, b'z', b'R', 0, 1, 0x78, 30, 1, 0x1b]);
        put(&mut input, 0x254, 16u32.to_le_bytes());
        put(&mut input, 0x258, 24u32.to_le_bytes());
        put(&mut input, 0x25c, (-0xfdci32).to_le_bytes());
        put(&mut input, 0x260, 8u32.to_le_bytes());
        let scan = |b: &[u8]| {
            let bytes = super::super::decode(b).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            crate::analyzers::entry::scan_eh_frame_starts(&file)
        };
        assert_eq!(scan(&input), [BASE + 0x80]);
        for at in [0x120, 0x134, 0x201, 0x205, 0x210, 0x250, 0x255, 0x258] {
            let mut damaged = input.clone();
            damaged[at] ^= 0xff;
            assert!(scan(&damaged).is_empty(), "{at:x}");
        }
    }

    #[test]
    fn exports_imports_and_relas_share_the_elf_address_space() {
        let bytes = super::super::decode(&module()).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let foo = file
            .dynamic_symbols()
            .find(|s| s.name().ok() == Some("foo"))
            .unwrap();
        assert_eq!(foo.address(), BASE + 0x40);
        assert_eq!(foo.section_index(), Some(object::SectionIndex(1)));
        let bar = file
            .dynamic_symbols()
            .find(|s| s.name().ok() == Some("bar"))
            .unwrap();
        assert!(bar.is_undefined());
        let mut relas = file.dynamic_relocations().unwrap();
        let (slot, relative) = relas.next().unwrap();
        assert_eq!(
            (slot, relative.addend() as u64),
            (BASE + 0x20c0, BASE + 0x40)
        );
        let (slot, bind) = relas.next().unwrap();
        assert_eq!(slot, BASE + 0x20c8);
        assert_eq!(bind.target(), RelocationTarget::Symbol(SymbolIndex(2)));
        assert_eq!(bind.addend(), 0);
    }

    #[test]
    fn packed_relatives_use_stored_addends_with_or_without_rela() {
        let mut input = module();
        for (i, (tag, val)) in [
            (elf::DT_RELR, 0x1090u64),
            (elf::DT_RELRSZ, 16),
            (elf::DT_RELRENT, 8),
        ]
        .into_iter()
        .enumerate()
        {
            put(&mut input, 0x360 + 16 * i, tag.to_le_bytes());
            put(&mut input, 0x368 + 16 * i, val.to_le_bytes());
        }
        put(&mut input, 0x290, 0x20d0u64.to_le_bytes());
        put(&mut input, 0x298, 0b1011u64.to_le_bytes());
        put(&mut input, 0x3d0, 0x48u64.to_le_bytes());
        put(&mut input, 0x3d8, 0x1050u64.to_le_bytes());
        put(&mut input, 0x3e8, 0x20f0u64.to_le_bytes());
        let writes = |input: &[u8]| {
            let bytes = super::super::decode(input).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            crate::loader::kuna_dynrelocs::resolve(&file, &bytes)
                .writes
                .into_iter()
                .map(|w| (w.vma - BASE, w.value - BASE))
                .collect::<Vec<_>>()
        };
        let expected = [(0x20c0, 0x40), (0x20d0, 0x48), (0x20d8, 0x1050), (0x20e8, 0x20f0)];
        assert_eq!(writes(&input), expected);
        for (at, value) in [
            (0x368, 0x10f8u64), // truncated table
            (0x378, 15),
            (0x388, 4),
            (0x290, 3), // bitmap without a base
            (0x290, 0x20d2),
            (0x298, 0x20d0), // duplicate slot
            (0x298, 1 | 1 << 6), // just beyond the segment
        ] {
            let mut damaged = input.clone();
            put(&mut damaged, at, value.to_le_bytes());
            assert_eq!(writes(&damaged), expected[..1], "{at:x}: {value:x}");
        }
        input[0x90..0xa0].fill(0);
        input.copy_within(0x360..0x390, 0x300);
        input[0x330..0x390].fill(0);
        assert_eq!(writes(&input), expected[1..]);
    }

    #[test]
    fn sdk_veneer_requires_matching_slot_and_branch() {
        use crate::loadimage_object::ObjectLoadImage;
        let mut input = module();
        put(&mut input, 0x94, 18u32.to_le_bytes());
        put(&mut input, 0x90, 0xa0u32.to_le_bytes());
        put(&mut input, 0x2a0, *b"\0foo\0_ZN2nn3FooEv\0");
        for (i, insn) in [0xd0000010u32, 0xf9406611, 0x91032210, 0xd61f0220]
            .into_iter()
            .enumerate()
        {
            put(&mut input, 0x180 + i * 4, insn.to_le_bytes());
        }
        let load = |b: &[u8]| {
            ObjectLoadImage::from_bytes("main", b)
                .unwrap()
                .func_symbols()
        };
        assert!(load(&input)
            .iter()
            .any(|(addr, name)| *addr == BASE + 0x80 && name.contains("nn::Foo")));
        input[0x18c] = 0;
        assert!(!load(&input).iter().any(|(addr, _)| *addr == BASE + 0x80));
    }

    #[test]
    fn local_absolute_and_relative_writes_leave_external_slots_unresolved() {
        for kind in [
            elf::R_AARCH64_ABS64,
            elf::R_AARCH64_GLOB_DAT,
            elf::R_AARCH64_RELATIVE,
        ] {
            let mut input = module();
            if kind != elf::R_AARCH64_RELATIVE {
                put(&mut input, 0x268, kind.to_le_bytes());
                put(&mut input, 0x26c, 1u32.to_le_bytes());
                put(&mut input, 0x270, 0u64.to_le_bytes());
            }
            let bytes = super::super::decode(&input).unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let fixups = crate::loader::kuna_dynrelocs::resolve(&file, &bytes);
            assert_eq!(fixups.writes.len(), 1);
            assert_eq!(fixups.writes[0].vma, BASE + 0x20c0);
            assert_eq!(fixups.writes[0].value, BASE + 0x40);
        }
    }

    #[test]
    fn invalid_symbol_range_does_not_hide_independent_relative_relocations() {
        let mut input = module();
        put(&mut input, 0x98, u32::MAX.to_le_bytes());
        let bytes = super::super::decode(&input).unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let mut relas = file.dynamic_relocations().unwrap();
        assert_eq!(relas.next().unwrap().0, BASE + 0x20c0);
        assert!(relas.next().is_none());
    }
}
