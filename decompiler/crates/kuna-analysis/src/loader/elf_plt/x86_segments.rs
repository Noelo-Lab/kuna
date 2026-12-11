//! Linker entry layouts for x86-64 when there are no usable PLT section bounds.
use super::{record, visit_x86_jumps, PltSym};
use crate::loader::elf_dynseg::{Bindings, DynImports};
use object::{Object, ObjectSymbol, SymbolKind};
use std::collections::HashSet;

pub(super) struct MappedSection<'a> {
    base: u64,
    segment: &'a [u8],
    range: std::ops::Range<usize>,
}

pub(super) fn mapped_section<'a>(
    segments: &[(u64, &'a [u8])],
    addr: u64,
    data: &[u8],
) -> Option<MappedSection<'a>> {
    addr.checked_add(data.len() as u64)?;
    segments.iter().find_map(|&(base, segment)| {
        let offset = usize::try_from(addr.checked_sub(base)?).ok()?;
        let end = offset.checked_add(data.len())?;
        let mapped = segment.get(offset..end)?;
        (mapped.as_ptr() == data.as_ptr()).then_some(MappedSection {
            base,
            segment,
            range: offset..end,
        })
    })
}

pub(super) fn stubs(
    file: &object::File,
    segments: Vec<(u64, &[u8])>,
    sections: Vec<MappedSection<'_>>,
    imports: &DynImports,
    bindings: Option<&Bindings<'_>>,
) -> Vec<PltSym> {
    let mut bodies: Vec<_> = file
        .symbols()
        .chain(file.dynamic_symbols())
        .filter(|s| !s.is_undefined() && s.kind() == SymbolKind::Text)
        .map(|s| (s.address(), s.size()))
        .collect();
    if let Some(bindings) = bindings {
        bodies.extend(bindings.functions.iter().map(|s| (s.addr, s.size)));
    }
    bodies.sort_unstable();
    // Prefix maxima also cover overlapping definitions and zero-sized aliases.
    let mut max_end = 0;
    for (start, extent) in &mut bodies {
        max_end = max_end.max(start.saturating_add(extent.saturating_sub(1)));
        *extent = max_end;
    }
    let defined = |entry: u64| {
        let count = bodies.partition_point(|&(start, _)| start <= entry);
        count > 0 && bodies[count - 1].1 >= entry
    };
    let mut out = Vec::new();
    let mut named = HashSet::new();
    let mut section_entries = HashSet::new();
    for section in sections {
        // A surviving range can start at the jump and omit its CET prefix.
        visit_x86_jumps(
            section.base,
            section.segment,
            section.range,
            |entry, jump, slot| {
                let agrees = imports
                    .plt_slots
                    .get(&slot)
                    .is_none_or(|&mark| mark == 0 || mark == jump);
                if agrees
                    && !defined(entry)
                    && (imports.plt_slots.contains_key(&slot)
                        || imports.got_to_name.contains_key(&slot))
                {
                    // A section may cover an anonymous IRELATIVE entry followed
                    // immediately by a named compact stub outside its bounds.
                    section_entries.insert(entry);
                    record(entry, slot, &imports.got_to_name, &mut out, &mut named);
                }
            },
        );
    }
    for (base, data) in segments {
        let mut header = None;
        let mut next_entry = None;
        let mut offset = 0;
        while offset < data.len() {
            let start = offset;
            offset += 1;
            let Some(entry) = base.checked_add(start as u64) else {
                break;
            };
            let data = &data[start..];
            if next_entry == Some(entry) {
                let padding = alignment_padding(data);
                if padding != 0 && !defined(entry) {
                    offset = start + padding;
                    next_entry = entry.checked_add(padding as u64);
                    continue;
                }
            }
            if !matches!(data[0], 0x68 | 0xf2 | 0xf3 | 0xff) {
                continue;
            }
            if let Some(target) = resolver_target(entry, data, imports.pltgot) {
                let primary = imports
                    .pltgot
                    .is_some_and(|got| target == got.wrapping_add(16));
                if (primary || imports.tlsdesc == Some((entry, target))) && !defined(entry) {
                    if primary {
                        header = Some(entry);
                    }
                    offset = start + 16;
                    next_entry = entry.checked_add(16);
                    continue;
                }
            }
            let follows_plt = next_entry == Some(entry) || section_entries.contains(&entry);
            if follows_plt
                && lazy_target(entry, data).is_some_and(|addr| Some(addr) == header)
                && !defined(entry)
            {
                offset = start + 16;
                next_entry = entry.checked_add(16);
                continue;
            }
            let Some((slot, size, jump)) = stub_slot(entry, data, follows_plt, header) else {
                continue;
            };
            let linked = match imports.plt_slots.get(&slot) {
                Some(&mark) => mark == 0 || mark == jump,
                None => follows_plt && imports.got_to_name.contains_key(&slot),
            };
            if linked && !defined(entry) {
                // An unnamed IRELATIVE slot still establishes the next boundary.
                record(entry, slot, &imports.got_to_name, &mut out, &mut named);
                offset = start + size as usize;
                next_entry = entry.checked_add(size);
            }
        }
    }
    out
}

// Consume linker fill only from an already established entry boundary.
fn alignment_padding(data: &[u8]) -> usize {
    if matches!(data[0], 0 | 0x90 | 0xcc) {
        return data
            .iter()
            .take_while(|&&b| matches!(b, 0 | 0x90 | 0xcc))
            .count();
    }
    let prefix = data
        .iter()
        .take(12)
        .take_while(|&&b| matches!(b, 0x66 | 0x2e))
        .count();
    let size = match &data[prefix..] {
        [0x90, ..] => 1,
        [0x0f, 0x1f, 0x00, ..] => 3,
        [0x0f, 0x1f, 0x40, 0, ..] => 4,
        [0x0f, 0x1f, 0x44, 0, 0, ..] => 5,
        [0x0f, 0x1f, 0x80, 0, 0, 0, 0, ..] => 7,
        [0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0, ..] => 8,
        _ => return 0,
    };
    if prefix + size <= 15 {
        prefix + size
    } else {
        0
    }
}

fn rip_target(next: u64, displacement: &[u8]) -> Option<u64> {
    let disp = i32::from_le_bytes(displacement.get(..4)?.try_into().ok()?);
    Some(next.wrapping_add_signed(i64::from(disp)))
}

// PLT0 and the TLS descriptor resolver both push GOT[1]. Their jump
// targets are GOT[2] and DT_TLSDESC_GOT respectively.
fn resolver_target(entry: u64, data: &[u8], got: Option<u64>) -> Option<u64> {
    let push = data.strip_prefix(&[0xf3, 0x0f, 0x1e, 0xfa]).unwrap_or(data);
    let operand = push.strip_prefix(&[0xff, 0x35])?;
    let next = entry.wrapping_add((data.len() - push.len() + 6) as u64);
    if rip_target(next, operand)? != got?.wrapping_add(8) {
        return None;
    }
    let tail = operand.get(4..)?;
    let jump = tail.strip_prefix(&[0xf2]).unwrap_or(tail);
    let disp = jump.strip_prefix(&[0xff, 0x25])?;
    rip_target(
        next.wrapping_add((tail.len() - jump.len() + 6) as u64),
        disp,
    )
}

// The lazy entries of split PLTs push a relocation index and jump back
// to PLT0. Branch-protected entries start with ENDBR64; MPX uses BND.
fn lazy_target(entry: u64, data: &[u8]) -> Option<u64> {
    let push = data.strip_prefix(&[0xf3, 0x0f, 0x1e, 0xfa]).unwrap_or(data);
    let tail = push.strip_prefix(&[0x68])?.get(4..)?;
    let jump = tail.strip_prefix(&[0xf2]).unwrap_or(tail);
    let end = (data.len() - jump.len() + 5) as u64;
    rip_target(entry.wrapping_add(end), jump.strip_prefix(&[0xe9])?)
}

fn stub_slot(
    entry: u64,
    data: &[u8],
    follows_plt: bool,
    header: Option<u64>,
) -> Option<(u64, u64, u64)> {
    let jump = data.strip_prefix(&[0xf3, 0x0f, 0x1e, 0xfa]).unwrap_or(data);
    let jump = jump.strip_prefix(&[0xf2]).unwrap_or(jump);
    let displacement = jump.strip_prefix(&[0xff, 0x25])?;
    let end = data.len() - jump.len() + 6;
    let tail = displacement.get(4..)?;
    let size = match end {
        // Bytes of a compact entry can fit entirely inside one MOV immediate.
        6 if follows_plt && tail.starts_with(&[0x66, 0x90]) => 8,
        7 if follows_plt && tail.starts_with(&[0x90]) => 8,
        6 if tail.len() >= 10
            && tail[0] == 0x68
            && tail[5] == 0xe9
            && (entry & 15 == 0
                || header.is_some_and(|h| {
                    rip_target(entry.wrapping_add(16), &tail[6..]) == Some(h)
                })) =>
        {
            16
        }
        10 if tail.starts_with(&[0x66, 0x0f, 0x1f, 0x44, 0, 0]) => 16,
        11 if tail.starts_with(&[0x0f, 0x1f, 0x44, 0, 0]) => 16,
        _ => return None,
    };
    Some((
        rip_target(entry.wrapping_add(end as u64), displacement)?,
        size,
        entry.wrapping_add(end as u64 - 6),
    ))
}
