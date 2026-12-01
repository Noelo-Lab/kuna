//! The hash-bounded dynamic symbol table and relocation bindings of an ELF without sections.
use super::{
    dynamic_tags, visit_relocations, Image, DT_STRTAB, DT_SYMENT, DT_SYMTAB, PF_X, PT_LOAD,
};
use crate::loader::elf_plt::undefined::{exported_function, pointer_relocation};
use object::{
    elf,
    read::elf::{FileHeader, GnuHashTable, HashTable, Sym},
    Endianness, Object, ReadRef,
};
use std::collections::HashSet;

impl<'a> Image<'a> {
    /// The file-backed part of the containing load segment, starting at vma.
    fn tail_at(&self, vma: u64) -> Option<&'a [u8]> {
        self.phdrs.iter().find_map(|&(kind, _, file, base, size)| {
            let delta = vma.checked_sub(base)?;
            if kind != PT_LOAD || delta >= size {
                return None;
            }
            self.bytes.get(
                usize::try_from(file.checked_add(delta)?).ok()?
                    ..usize::try_from(file.checked_add(size)?).ok()?,
            )
        })
    }
}

#[derive(Default)]
pub(crate) struct Bindings {
    pub exports: HashSet<u64>,
    pub definitions: HashSet<u64>,
    pub slots: HashSet<u64>,
}

pub(crate) fn bindings(file: &object::File, bytes: &[u8]) -> Bindings {
    let Some(img) = Image::parse(bytes) else {
        return Default::default();
    };
    let arch = file.architecture();
    if img.is64 {
        read::<elf::FileHeader64<Endianness>>(&img, arch)
    } else {
        read::<elf::FileHeader32<Endianness>>(&img, arch)
    }
    .unwrap_or_default()
}

fn read<Elf: FileHeader<Endian = Endianness>>(
    img: &Image,
    arch: object::Architecture,
) -> Option<Bindings> {
    let tags = dynamic_tags(img)?;
    let get = |t| tags.iter().rev().find(|&&(k, _)| k == t).map(|&(_, v)| v);
    let table = |tag: i64| img.tail_at(get(tag as u64)?);
    let endian = if img.le {
        Endianness::Little
    } else {
        Endianness::Big
    };
    let count = table(elf::DT_HASH)
        .and_then(|b| HashTable::<Elf>::parse(endian, b).ok())
        .map(|h| h.symbol_table_length())
        .or_else(|| {
            let bytes = table(elf::DT_GNU_HASH)?;
            let hash = GnuHashTable::<Elf>::parse(endian, bytes).ok()?;
            if !chain_index_fits(hash.symbol_base(), bytes.len()) {
                return None;
            }
            hash.symbol_table_length(endian)
        })?;
    if get(DT_SYMENT)? != std::mem::size_of::<Elf::Sym>() as u64 {
        return None;
    }
    let symbols = img
        .tail_at(get(DT_SYMTAB)?)?
        .read_slice_at::<Elf::Sym>(0, count as usize)
        .ok()?;
    let strings = img
        .tail_at(get(DT_STRTAB)?)?
        .get(..usize::try_from(get(elf::DT_STRSZ as u64)?).ok()?)?;
    if strings.last() != Some(&0) {
        return None;
    }
    let named = |sym: &Elf::Sym| {
        strings
            .get(sym.st_name(endian) as usize)
            .is_some_and(|&c| c != 0)
    };
    let mut result = Bindings::default();
    for sym in symbols {
        if sym.st_type() != elf::STT_FUNC
            || !named(sym)
            || !(1..elf::SHN_LORESERVE).contains(&sym.st_shndx(endian))
        {
            continue;
        }
        let mut addr = sym.st_value(endian).into();
        if arch == object::Architecture::Arm {
            addr &= !1
        }
        if img.phdrs.iter().any(|&(kind, flags, _, base, size)| {
            kind == PT_LOAD && flags & PF_X != 0 && addr.checked_sub(base).is_some_and(|d| d < size)
        }) {
            result.definitions.insert(addr);
            if exported_function(sym.st_info(), sym.st_other()) {
                result.exports.insert(addr);
            }
        }
    }
    let mut records = HashSet::new();
    let mut seen = HashSet::new();
    visit_relocations(img, &get, |record, slot, info, addend| {
        if !records.insert(record) {
            return;
        }
        if !seen.insert(slot) {
            result.slots.remove(&slot);
            return;
        }
        let (index, kind) = if img.is64 {
            (info >> 32, info as u32)
        } else {
            (info >> 8, info as u8 as u32)
        };
        if !pointer_relocation(arch, kind) || addend != 0 {
            return;
        }
        if symbols.get(index as usize).is_some_and(|s| {
            s.st_shndx(endian) == elf::SHN_UNDEF
                && named(s)
                && matches!(s.st_type(), elf::STT_FUNC | elf::STT_NOTYPE)
        }) {
            result.slots.insert(slot);
        }
    });
    Some(result)
}

/// The hash walker advances a u32 symbol index once per four-byte chain word.
fn chain_index_fits(base: u32, table_bytes: usize) -> bool {
    u32::try_from(table_bytes / 4)
        .ok()
        .and_then(|words| base.checked_add(words))
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_chain_index_has_room_for_every_file_backed_word() {
        assert!(chain_index_fits(u32::MAX - 1, 4));
        assert!(!chain_index_fits(u32::MAX, 4));
        assert!(!chain_index_fits(u32::MAX - 1, 8));
    }
}
