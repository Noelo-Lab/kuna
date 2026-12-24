//! (kuna `dynrelocs`) The MIPS primary-GOT entries a linked image's dynamic
//! linker fills with an address the image itself defines, reported constant so
//! a load from one folds: `lw $25,%call16(add64)($gp); jalr $25` becomes a call
//! to `add64`, and `lw $2,%got(counter)($gp); lw $2,%lo(counter)($2)` a read of
//! `counter`.
//!
//! A MIPS dynamic image relocates its primary GOT with no relocation records
//! (glibc's `elf_machine_got_rel`). Its first `DT_MIPS_LOCAL_GOTNO` entries are
//! local: page or full link-time addresses, to which the run-time loader adds
//! the load bias. Entry 0 is the lazy resolver's address and entry 1, when its
//! top bit is set, the module pointer (a GNU extension); both are written at
//! run time and stay variable. The global entries that follow map one-to-one
//! onto `.dynsym` from `DT_MIPS_GOTSYM` to `DT_MIPS_SYMTABNO`; for a symbol the
//! image defines, the loader stores the address its lookup binds the name to,
//! which the linker wrote as the symbol's value. kuna maps the image at its
//! link-time addresses, so each of these slots already holds its run-time
//! value; none is written by program code.
//!
//! A default-visibility definition in a shared object can be interposed: the
//! lookup may bind the name to another object's definition first. The fold
//! still names the symbol the call or access binds by, and gives it the body
//! this image carries, as `dynrelocs` does for a `GLOB_DAT` slot of a defined
//! symbol and `pltlocal` for a PLT stub.
//!
//! Undefined symbols are imports, whose stub slots `elf_plt` folds; common,
//! absolute, TLS and `STT_GNU_IFUNC` symbols, and a slot whose contents are not
//! the symbol's value, are skipped. Secondary GOTs of a multi-GOT image are
//! relocated by `R_MIPS_REL32` records instead and are not covered.

use object::read::{Object, ObjectSection, ObjectSymbol};
use object::{Architecture, SymbolFlags, SymbolSection};

/// `STT_TLS`.
const STT_TLS: u8 = 6;
/// `STT_GNU_IFUNC`.
const STT_GNU_IFUNC: u8 = 10;

/// The primary GOT's layout, read off `.dynamic`.
struct Layout {
    base: u64,
    local: u64,
    gotsym: u64,
    symtabno: Option<u64>,
}

/// The primary GOT of a linked MIPS image.
struct Got<'a> {
    layout: Layout,
    bytes: &'a [u8],
    ptr: u64,
    little_endian: bool,
}

impl<'a> Got<'a> {
    /// `None` off-MIPS, for a relocatable object, or without the `DT_MIPS_*` tags.
    fn read(file: &'a object::File) -> Option<Self> {
        if !matches!(file.architecture(), Architecture::Mips | Architecture::Mips64 | Architecture::Mips64_N32)
            || file.kind() == object::ObjectKind::Relocatable
        {
            return None;
        }
        let layout = layout(file)?;
        let bytes = got_bytes(file, layout.base)?;
        Some(Got { layout, bytes, ptr: if file.is_64() { 8 } else { 4 }, little_endian: file.is_little_endian() })
    }

    fn word(&self, index: u64) -> Option<u64> {
        let at = usize::try_from(index.checked_mul(self.ptr)?).ok()?;
        Some(uint(self.bytes.get(at..at.checked_add(self.ptr as usize)?)?, self.little_endian))
    }

    /// Does a secondary GOT follow? The dynamic linker relocates its entries by
    /// `R_MIPS_REL32` records, which the primary GOT has none of.
    fn is_followed(&self, file: &object::File) -> bool {
        const R_MIPS_REL32: u32 = 3;
        let globals = self.layout.symtabno.unwrap_or(self.layout.gotsym).saturating_sub(self.layout.gotsym);
        let start = self.layout.local.saturating_add(globals).saturating_mul(self.ptr).saturating_add(self.layout.base);
        let end = self.layout.base.saturating_add(self.bytes.len() as u64);
        let relative = |flags| matches!(flags, object::RelocationFlags::Elf { r_type } if r_type & 0xff == R_MIPS_REL32);
        file.dynamic_relocations().is_some_and(|mut relocs| relocs.any(|(at, r)| (start..end).contains(&at) && relative(r.flags())))
    }

    /// The local entries that hold a link-time address, as `(index, word)`.
    fn local_entries(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        let module_ptr = self.word(1).is_some_and(|w| w >> (self.ptr * 8 - 1) != 0);
        let first = if module_ptr { 2 } else { 1 };
        (first..self.layout.local).map_while(|i| self.word(i).map(|w| (i, w)))
    }
}

/// `[start, stop]` (inclusive) of every primary-GOT slot whose run-time value is
/// an address the image defines, ascending and coalesced. Empty off-MIPS, for a
/// relocatable object, or without the `DT_MIPS_*` tags.
pub fn const_ranges(file: &object::File) -> Vec<(u64, u64)> {
    let Some(got) = Got::read(file) else { return Vec::new() };
    let (layout, ptr) = (&got.layout, got.ptr);
    let slot_of = |index: u64| layout.base.wrapping_add(index * ptr);

    let mut slots: Vec<u64> = got.local_entries().map(|(i, _)| slot_of(i)).collect();

    let mut defined: Vec<(u64, u64)> = Vec::new();
    for sym in file.dynamic_symbols() {
        let index = sym.index().0 as u64;
        if index < layout.gotsym || layout.symtabno.is_some_and(|n| index >= n) {
            continue;
        }
        let SymbolFlags::Elf { st_info, .. } = sym.flags() else { continue };
        if !matches!(sym.section(), SymbolSection::Section(_)) || matches!(st_info & 0xf, STT_TLS | STT_GNU_IFUNC) {
            continue;
        }
        if let Some(got_index) = layout.local.checked_add(index - layout.gotsym) {
            defined.push((got_index, sym.address()));
        }
    }
    for (got_index, value) in defined {
        if got.word(got_index) == Some(value) {
            slots.push(slot_of(got_index));
        }
    }

    slots.sort_unstable();
    slots.dedup();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for slot in slots {
        let stop = slot + (ptr - 1);
        match out.last_mut() {
            Some(last) if last.1.wrapping_add(1) == slot => last.1 = stop,
            _ => out.push((slot, stop)),
        }
    }
    out
}

/// How far `$gp` points past the start of the GOT.
const GP_BIAS: i64 = 0x7ff0;

/// The `$gp` displacements of the local entries that hold page 0, the page of
/// every address below 0x8000: code that loads one and adds `%lo(f)` adds the
/// whole address of `f`. `None` where [`const_ranges`] finds no GOT, where a
/// second GOT follows the primary one, and where a displacement does not fit
/// one instruction.
pub(crate) fn zero_page_displacements(file: &object::File) -> Option<Vec<i16>> {
    let got = Got::read(file)?;
    if got.is_followed(file) {
        return None;
    }
    let zero = got.local_entries().filter(|&(_, word)| word == 0);
    zero.map(|(i, _)| i16::try_from(i64::try_from(i.checked_mul(got.ptr)?).ok()? - GP_BIAS).ok()).collect()
}

/// Is the code of a linked image plain MIPS I to MIPS64r5, by its ELF flags: no
/// release 6 (branches without delay slots), no MIPS16 or microMIPS, and no
/// processor's own instructions?
pub(crate) fn is_plain_mips(file: &object::File) -> bool {
    const EF_MIPS_ARCH_32R6: u32 = 0x9000_0000;
    const EF_MIPS_MACH: u32 = 0x00ff_0000;
    const EF_MIPS_ARCH_ASE_M16: u32 = 0x0400_0000;
    const EF_MIPS_MICROMIPS: u32 = 0x0200_0000;
    matches!(file.flags(), object::FileFlags::Elf { e_flags, .. }
        if e_flags < EF_MIPS_ARCH_32R6 && e_flags & (EF_MIPS_MACH | EF_MIPS_ARCH_ASE_M16 | EF_MIPS_MICROMIPS) == 0)
}

/// `DT_PLTGOT`, `DT_MIPS_LOCAL_GOTNO`, `DT_MIPS_GOTSYM` and `DT_MIPS_SYMTABNO`
/// from the `.dynamic` section; `None` without the first three.
fn layout(file: &object::File) -> Option<Layout> {
    const DT_NULL: u64 = 0;
    const DT_PLTGOT: u64 = 3;
    const DT_MIPS_LOCAL_GOTNO: u64 = 0x7000_000a;
    const DT_MIPS_SYMTABNO: u64 = 0x7000_0011;
    const DT_MIPS_GOTSYM: u64 = 0x7000_0013;

    let data = file.section_by_name(".dynamic")?.data().ok()?;
    let width = if file.is_64() { 8 } else { 4 };
    let le = file.is_little_endian();
    let (mut base, mut local, mut gotsym, mut symtabno) = (None, None, None, None);
    for entry in data.chunks_exact(width * 2) {
        let (tag, val) = (uint(&entry[..width], le), uint(&entry[width..], le));
        match tag {
            DT_NULL => break,
            DT_PLTGOT => base = Some(val),
            DT_MIPS_LOCAL_GOTNO => local = Some(val),
            DT_MIPS_GOTSYM => gotsym = Some(val),
            DT_MIPS_SYMTABNO => symtabno = Some(val),
            _ => {}
        }
    }
    Some(Layout { base: base?, local: local?, gotsym: gotsym?, symtabno })
}

/// The bytes from `base` to the end of the allocated section holding it, so no
/// entry is read past the GOT's own section however large the counts claim.
fn got_bytes<'a>(file: &'a object::File, base: u64) -> Option<&'a [u8]> {
    const SHF_ALLOC: u64 = 2;
    let sec = file.sections().find(|s| {
        matches!(s.flags(), object::SectionFlags::Elf { sh_flags } if sh_flags & SHF_ALLOC != 0)
            && base >= s.address()
            && base - s.address() < s.size()
    })?;
    let data = sec.data().ok()?;
    data.get(usize::try_from(base - sec.address()).ok()?..)
}

fn uint(bytes: &[u8], le: bool) -> u64 {
    let fold = |acc: u64, b: &u8| (acc << 8) | u64::from(*b);
    if le {
        bytes.iter().rev().fold(0, fold)
    } else {
        bytes.iter().fold(0, fold)
    }
}

#[cfg(test)]
mod tests;
