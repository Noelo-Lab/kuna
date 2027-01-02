use super::table::Header;
use object::read::elf::{Dyn, GnuHashTable, HashTable, SectionHeader, Sym};
use object::{elf, Endianness, ReadRef};

// An untagged start can cover Thumb instructions or literal data.
// Consult symbols at the requested PC, even for a shared record.
#[derive(Default)]
pub(super) struct Mode {
    unsupported_index: bool,
    thumb_only: bool,
    attribute_bytes: usize,
    count: usize,
    mapping: Option<(u64, &'static str)>,
    function: Option<&'static str>,
}

impl Mode {
    pub(super) fn attributes(
        &mut self,
        bytes: &[u8],
        endian: Endianness,
    ) -> Result<(), &'static str> {
        self.attribute_bytes += bytes.len();
        if self.attribute_bytes > 1 << 20 {
            return Err("ARM attributes budget");
        }
        self.thumb_only |= kuna_analysis::loader::kuna_armfloatabi::thumb_only_attributes(
            bytes,
            endian == Endianness::Little,
        );
        Ok(())
    }

    pub(super) fn scan(
        &mut self,
        sh: &elf::SectionHeader32<Endianness>,
        sections: &[elf::SectionHeader32<Endianness>],
        endian: Endianness,
        data: &[u8],
        pc: u64,
    ) -> Result<(), &'static str> {
        if sh.sh_entsize(endian) != 16 {
            return Err("invalid symbol entry size");
        }
        let symbols = sh
            .data_as_array::<elf::Sym32<Endianness>, _>(endian, data)
            .map_err(|_| "invalid symbols")?;
        self.count += symbols.len();
        if self.count > 1 << 20 {
            return Err("symbol budget");
        }
        let names = sections
            .get(sh.sh_link(endian) as usize)
            .filter(|s| s.sh_type(endian) == elf::SHT_STRTAB)
            .and_then(|s| s.data(endian, data).ok())
            .ok_or("invalid symbol strings")?;
        for symbol in symbols {
            if symbol.st_shndx(endian) == elf::SHN_XINDEX {
                self.unsupported_index = true;
                continue;
            }
            let Some(section) = sections.get(symbol.st_shndx(endian) as usize) else {
                continue;
            };
            let lo = u64::from(section.sh_addr(endian));
            if section.sh_flags(endian) & elf::SHF_EXECINSTR == 0
                || !(lo..lo + u64::from(section.sh_size(endian))).contains(&pc)
            {
                continue;
            }
            let at = u64::from(symbol.st_value(endian));
            if symbol.st_type() == elf::STT_FUNC {
                self.function_at(at, u64::from(symbol.st_size(endian)), pc);
                continue;
            }
            if at < lo || at > pc || self.mapping.is_some_and(|(prev, _)| prev > at) {
                continue;
            }
            let name = symbol.st_name(endian) as usize;
            let tag = match names.get(name..).and_then(|s| s.get(..3)) {
                Some([b'$', b'a', 0 | b'.']) => "a32",
                Some([b'$', b't', 0 | b'.']) => "thumb",
                Some([b'$', b'd', 0 | b'.']) => "data",
                _ => continue,
            };
            if self
                .mapping
                .is_some_and(|(prev, kind)| prev == at && kind != tag)
            {
                self.mapping = Some((at, "conflict"));
            } else {
                self.mapping = Some((at, tag));
            }
        }
        Ok(())
    }

    fn function_at(&mut self, at: u64, size: u64, pc: u64) {
        let start = at & !1;
        if start == pc || (start..start + size).contains(&pc) {
            if start != at {
                self.function = Some("thumb");
            } else {
                self.function.get_or_insert("a32");
            }
        }
    }

    // A stripped image can still describe exported functions through
    // PT_DYNAMIC. Derive the count from the hash table, never by guessing
    // how many records might fit before an unrelated table.
    pub(super) fn dynamic<'a>(
        &mut self,
        tags: &[elf::Dyn32<Endianness>],
        endian: Endianness,
        pc: u64,
        bytes: impl Fn(u64) -> Option<&'a [u8]>,
    ) -> Result<(), &'static str> {
        let tag = |key: i64| {
            tags.iter()
                .take_while(|t| t.d_tag(endian) != 0)
                .find(|t| i64::from(t.d_tag(endian)) == key)
                .map(|t| u64::from(t.d_val(endian)))
        };
        let Some(sym) = tag(elf::DT_SYMTAB) else {
            return Ok(());
        };
        if tag(elf::DT_SYMENT) != Some(16) {
            return Err("dynamic symbol size");
        }
        let count = if let Some(at) = tag(elf::DT_HASH) {
            HashTable::<Header>::parse(endian, bytes(at).ok_or("unmapped hash")?)
                .map_err(|_| "dynamic hash")?
                .symbol_table_length()
        } else if let Some(at) = tag(elf::DT_GNU_HASH) {
            let hash = GnuHashTable::<Header>::parse(endian, bytes(at).ok_or("unmapped GNU hash")?)
                .map_err(|_| "GNU hash")?;
            if hash.symbol_base() > 1 << 20 {
                return Err("symbol budget");
            }
            hash.symbol_table_length(endian)
                .ok_or("dynamic symbol count")?
        } else {
            return Err("missing dynamic symbol count");
        };
        self.count += count as usize;
        if self.count > 1 << 20 {
            return Err("symbol budget");
        }
        let symbols = bytes(sym)
            .ok_or("unmapped symbols")?
            .read_slice_at::<elf::Sym32<Endianness>>(0, count as usize)
            .map_err(|_| "dynamic symbols")?;
        for symbol in symbols {
            if symbol.st_type() == elf::STT_FUNC && symbol.st_shndx(endian) != elf::SHN_UNDEF {
                self.function_at(
                    symbol.st_value(endian).into(),
                    symbol.st_size(endian).into(),
                    pc,
                );
            }
        }
        Ok(())
    }

    pub(super) fn result(&self) -> Option<&'static str> {
        if self.unsupported_index {
            Some("extended_section_index")
        } else if self.thumb_only {
            Some("thumb")
        } else {
            self.mapping.map(|(_, kind)| kind).or(self.function)
        }
    }
}
