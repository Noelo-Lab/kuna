//! Located TASKING Carmel images (`.abs`), in the IEEE-695 or the TIOF form.
//!
//! Carmel is a Harvard machine that addresses words, not bytes. An address is
//! meaningful only with its [`Space`]: CODE word 0x100 and DATA word 0x100 are
//! different storage of different widths. All addresses and sizes here count
//! words of their space, and [`Block`] bytes are little-endian in each word, so
//! `address * space.word_bytes()` is the byte offset in a SLEIGH space with that
//! `wordsize`.
//!
//! A section's extent is reserved storage. Only a [`Block`] is initialized by
//! the file: a hole between blocks has no contents, zero or otherwise.
//!
//! IEEE-695 lists words in address order. TIOF lists the high word first
//! **within each constant**, not within an entire record or section. There is
//! no separate encoding for a ROM copy of initialized data. If a producer
//! swapped or omitted words of such a copy, they stay swapped or absent.
//!
//! Compound (CLIW) definitions are CODE words in a window that starts at word
//! 0xe80000. They keep the order of the file, first definition word first. The
//! hardware's program-memory alias numbers the four words of a definition in the
//! opposite order; a consumer that models copies through it must account for it.
//!
//! [`read`] bounds the environment and debug parts but does not decode them,
//! so its symbols are the public ones, without local names or types. [`debug`]
//! reads functions, variables and types on request.
//!
//! ```
//! use kuna_analysis::loader::carmel_image::{read, Space};
//!
//! let mut image = b"\xe0\x06carmel\x05a.abs\xec\x18\x01\xcc".to_vec();
//! let parts: [&[u8]; 8] = [
//!     b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x01",             // absolute object
//!     b"",
//!     b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x10\xe2\xd3\x01\x04", // CODE 0x10, 4 words
//!     b"\xe8\x20\x04main\xf1\xc9\x20\x00\x08\x82\x01\x81\xe2\xc9\x20\x11",
//!     b"",
//!     b"\xe5\x01\xe2\xd0\x01\x11\xed\x03\x12\x34\x56",     // one word at 0x11
//!     b"\xe2\xc7\xbe\x11\xbf",
//!     b"\xe1",
//! ];
//! let mut offset = image.len() + 32;
//! for (part, bytes) in parts.iter().enumerate() {
//!     image.extend([0xe2, 0xd7, part as u8, if bytes.is_empty() { 0 } else { offset as u8 }]);
//!     offset += bytes.len();
//! }
//! image.extend(parts.concat());
//!
//! let image = read(&image).unwrap();
//! assert_eq!(image.entry, Some(0x11));
//! assert_eq!(image.symbols[0].name, b"main");
//! assert_eq!((image.blocks[0].space, image.blocks[0].address), (Space::Code, 0x11));
//! assert_eq!(image.blocks[0].bytes, [0x56, 0x34, 0x12]);
//! ```

use kuna_base::error::KunaResult;

use super::ieee695::{err, module, Cursor, Id, Module};

pub mod debug;
pub mod startup;

const AS: u8 = 0xe2;
const LR: u8 = 0xe4;
const SB: u8 = 0xe5;
const ST: u8 = 0xe6;
const NI: u8 = 0xe8;
const CO: u8 = 0xea;
const LD: u8 = 0xed;
const NN: u8 = 0xf0;
const AT: u8 = 0xf1;
/// TASKING's word width of a section, where it is not the module's.
const SECTION_MAU: u8 = 0xfb;
const ADD: u8 = 0xa5;
const OPEN: u8 = 0xbe;
const CLOSE: u8 = 0xbf;

/// The wire byte of a variable or section-type letter.
const fn letter(name: u8) -> u8 {
    name | 0x80
}

/// A physical address space. Addresses in different spaces never alias.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Space {
    /// Program memory: 24-bit words, 24-bit addresses.
    Code,
    /// Data memory: 16-bit words, 16-bit addresses. The A/B, single/dual-ported
    /// banks are address ranges of this space.
    Data,
    /// The external register space: 512 16-bit words.
    Ext,
    /// I/O (Y9): addresses 0..=0xffff. A transfer cell is 24 bits even for
    /// a 16-bit port. Keep all three bytes, not just the low 16 bits.
    Io,
}

impl Space {
    /// The space behind an addressing mode. A mode does not identify a bank:
    /// the locator writes one CODE mode for ordinary and compound code alike.
    fn from_mode(mode: u64) -> Option<Self> {
        Some(match mode {
            1 | 3 => Self::Code,
            2 | 4..=7 => Self::Data,
            8 => Self::Ext,
            9 => Self::Io,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Code => "CODE",
            Self::Data => "DATA",
            Self::Ext => "EXT",
            Self::Io => "IO",
        }
    }

    /// Bytes in one addressable transfer unit of the located image. This
    /// is not the width of a program's address or the type of a variable.
    pub const fn word_bytes(self) -> usize {
        match self {
            Self::Code | Self::Io => 3,
            Self::Data | Self::Ext => 2,
        }
    }

    /// Addressable words, one past the highest address.
    pub fn words(self) -> u32 {
        match self {
            Self::Code => 1 << 24,
            Self::Data | Self::Io => 1 << 16,
            Self::Ext => 1 << 9,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// LD contains words in address order.
    Ieee695,
    /// LD carries one constant; LR can carry several, each high word first.
    Tiof,
}

/// A located output section. Extents may overlap; loaded blocks may not.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Section<'a> {
    /// One-based index, as [`Block::section`] refers to it.
    pub index: Id,
    pub name: &'a [u8],
    pub space: Space,
    /// First word.
    pub address: u32,
    /// Extent in words.
    pub size: u32,
    flags: u32,
}

impl Section<'_> {
    /// Whether the section type has this letter: `W` writable, `R` readable,
    /// `X` executable, `B` cleared at startup, and so on. The IEEE-695 form
    /// declares no access at all, and TIOF does not mark CODE with `X`, so an
    /// absent letter does not deny the access.
    pub fn has_flag(&self, flag: u8) -> bool {
        flag.is_ascii_uppercase() && self.flags & (1 << (flag - b'A')) != 0
    }
}

/// A maximal run of contiguous initialized words of one section.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Block {
    pub section: Id,
    pub space: Space,
    /// First word.
    pub address: u32,
    /// Whole transfer words in address order, each little-endian, including
    /// the high byte of each I/O cell.
    pub bytes: Vec<u8>,
}

impl Block {
    /// One past the last word.
    pub fn end(&self) -> u32 {
        self.address + (self.bytes.len() / self.space.word_bytes()) as u32
    }
}

/// A public symbol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Symbol<'a> {
    pub name: &'a [u8],
    /// The space `value` addresses, or none for a constant.
    pub space: Option<Space>,
    /// A word address, possibly one past the end of the space, or a constant.
    pub value: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Image<'a> {
    pub format: Format,
    /// In file order: section `n` is at `n - 1`.
    pub sections: Vec<Section<'a>>,
    /// Disjoint, ordered by space and address.
    pub blocks: Vec<Block>,
    /// In file order.
    pub symbols: Vec<Symbol<'a>>,
    /// Start address, a CODE word.
    pub entry: Option<u32>,
}

/// Recognize the module header of a Carmel object, located or not.
pub fn recognizes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xe0\x06carmel")
}

/// Open the envelope of a Carmel module.
fn open(bytes: &[u8]) -> KunaResult<Module<'_>> {
    let module = module(bytes)?;
    if module.processor != b"carmel" {
        return Err(err(0, "expected processor carmel"));
    }
    if (module.bits_per_mau, module.maus_per_address, module.order) != (24, Some(1), Some(letter(b'L'))) {
        return Err(err(0, "unsupported Carmel address descriptor"));
    }
    Ok(module)
}

/// Read a located image. An unlocated object, another target, and any record
/// whose effect on the image is not understood are errors.
pub fn read(bytes: &[u8]) -> KunaResult<Image<'_>> {
    let [version, _, sections, symbols, _, loads, start, _] = open(bytes)?.parts;
    let format = read_format(version)?;
    let sections = read_sections(sections, format)?;
    Ok(Image {
        format,
        blocks: read_blocks(loads, format, &sections)?,
        symbols: read_symbols(symbols, format, &sections)?,
        entry: read_entry(start, format)?,
        sections,
    })
}

/// TIOF states the object format in a comment, IEEE-695 in an attribute.
fn read_format(mut input: Cursor<'_>) -> KunaResult<Format> {
    const OBJECT_VERSION: u64 = 37;
    const OBJECT_FORMAT: u64 = 38;
    const NAME_CASE: u64 = 39;
    let start = input.offset;
    let mut format = None;
    while input.peek().is_some() {
        let at = input.offset;
        let (found, absolute) = match input.byte()? {
            CO => {
                let level = input.num()?;
                let text = input.name()?;
                if level != OBJECT_FORMAT { continue; }
                (Format::Tiof, text == b"Object format: Absolute")
            }
            NN => {
                input.id()?;
                input.name()?;
                continue;
            }
            AT => {
                input.expect(&[letter(b'N')])?;
                input.id()?;
                input.num()?; // type
                match input.num()? {
                    OBJECT_VERSION => {
                        input.num()?;
                        input.num()?;
                        continue;
                    }
                    OBJECT_FORMAT => (Format::Ieee695, input.num()? == 1),
                    NAME_CASE => {
                        input.num()?;
                        continue;
                    }
                    tag => return Err(err(at, format_args!("unsupported version attribute {tag}"))),
                }
            }
            tag => return Err(err(at, format_args!("unexpected version record {tag:#04x}"))),
        };
        if !absolute {
            return Err(err(at, "the object is not located"));
        }
        if format.replace(found).is_some() {
            return Err(err(at, "repeated object format"));
        }
    }
    format.ok_or_else(|| err(start, "missing object format"))
}

/// Read the index of a record that must describe `index`.
fn same_index(input: &mut Cursor<'_>, index: Id) -> KunaResult<()> {
    let at = input.offset;
    match input.id()? {
        found if found == index => Ok(()),
        found => Err(err(at, format_args!("expected index {index}, got {found}"))),
    }
}

fn section_at<'s, 'a>(sections: &'s [Section<'a>], index: Id, at: usize) -> KunaResult<&'s Section<'a>> {
    (index as usize).checked_sub(1).and_then(|i| sections.get(i))
        .ok_or_else(|| err(at, format_args!("undefined section {index}")))
}

fn read_sections(mut input: Cursor<'_>, format: Format) -> KunaResult<Vec<Section<'_>>> {
    let mut sections = Vec::new();
    while input.peek().is_some() {
        let at = input.offset;
        input.expect(&[ST])?;
        let index = Id::try_from(sections.len() + 1).map_err(|_| err(at, "too many sections"))?;
        same_index(&mut input, index)?;
        let mut flags = 0;
        let (name, mode) = match format {
            Format::Ieee695 => {
                input.expect(&[letter(b'A'), letter(b'S')])?; // absolute, separate
                flags = 1 | (1 << (b'S' - b'A'));
                (input.name()?, input.num()?)
            }
            Format::Tiof => {
                // Access and initialization flags precede the addressing mode.
                for &flag in b"WRXAGB" {
                    if input.peek() == Some(letter(flag)) {
                        input.byte()?;
                        flags |= 1 << (flag - b'A');
                    } else if flag == b'A' {
                        return Err(err(at, "section is not absolute"));
                    }
                }
                let mode = match input.byte()? {
                    tag if tag == letter(b'Z') => 1,
                    tag if tag == letter(b'Y') => input.num()?,
                    _ => return Err(err(at, "missing TIOF section addressing mode")),
                };
                (input.name()?, mode)
            }
        };
        let space = Space::from_mode(mode)
            .ok_or_else(|| err(at, format_args!("unsupported section addressing mode {mode}")))?;
        if format == Format::Tiof {
            let mut bits = 24;
            if input.peek() == Some(SECTION_MAU) {
                input.byte()?;
                same_index(&mut input, index)?;
                bits = input.num()?;
            }
            if bits != 8 * space.word_bytes() as u64 {
                return Err(err(at, format_args!("{bits}-bit words in {}", space.name())));
            }
        }
        input.expect(&[AS, letter(b'L')])?;
        same_index(&mut input, index)?;
        let address = input.num()?;
        input.expect(&[AS, letter(b'S')])?;
        same_index(&mut input, index)?;
        let size = input.num()?;
        let limit = u64::from(space.words());
        if address >= limit || size > limit - address {
            return Err(err(at, format_args!("section exceeds {}", space.name())));
        }
        sections.push(Section { index, name, space, address: address as u32, size: size as u32, flags });
    }
    if sections.is_empty() {
        return Err(err(input.offset, "no sections"));
    }
    Ok(sections)
}

/// The space of a symbol class: its word width and addressing mode.
fn class_space(class: u64) -> Option<Space> {
    // Older objects qualify I/O symbols as 16-bit. This describes
    // the symbol, not a change to the section's transfer width.
    if class == 0x109 { return Some(Space::Io); }
    Space::from_mode(class & 0xf).filter(|space| class >> 4 == 8 * space.word_bytes() as u64)
}

fn read_symbols<'a>(mut input: Cursor<'a>, format: Format, sections: &[Section<'_>]) -> KunaResult<Vec<Symbol<'a>>> {
    const GLOBAL: u64 = 8;
    let mut symbols = Vec::new();
    while input.peek().is_some() {
        let at = input.offset;
        input.expect(&[NI])?;
        let index = input.id()?;
        let name = input.name()?;
        input.expect(&[AT, letter(b'I')])?;
        same_index(&mut input, index)?;
        input.num()?; // type
        if format == Format::Ieee695 && input.num()? != GLOBAL {
            return Err(err(at, "unsupported public symbol attribute"));
        }
        // Word width and addressing mode, zero for a constant.
        let class = input.num()?;
        if format == Format::Tiof && matches!(input.peek(), Some(0..=0x88)) {
            input.num()?; // debugger attributes
        }
        let space = match class {
            0 => None,
            _ => Some(class_space(class)
                .ok_or_else(|| err(at, format_args!("unsupported symbol space {class:#x}")))?),
        };
        input.expect(&[AS, letter(b'I')])?;
        same_index(&mut input, index)?;
        let mut value = input.num()?;
        // TIOF counts from the first section whose range holds the number, even
        // one of another space: the base is good, but not the section identity.
        if format == Format::Tiof && input.peek() == Some(letter(b'L')) {
            input.byte()?;
            let base = section_at(sections, input.id()?, at)?.address;
            input.expect(&[ADD])?;
            value = value.checked_add(base.into()).ok_or_else(|| err(at, "symbol value overflow"))?;
        }
        if let Some(space) = space.filter(|space| value > space.words().into()) {
            return Err(err(at, format_args!("symbol address {value:#x} exceeds {}", space.name())));
        }
        symbols.push(Symbol { name, space, value });
    }
    Ok(symbols)
}

fn read_blocks(mut input: Cursor<'_>, format: Format, sections: &[Section<'_>]) -> KunaResult<Vec<Block>> {
    let start = input.offset;
    let mut blocks: Vec<Block> = Vec::new();
    let mut section = None;
    let mut pc = None;
    while input.peek().is_some() {
        let at = input.offset;
        match input.byte()? {
            SB => {
                section = Some(section_at(sections, input.id()?, at)?);
                pc = None;
            }
            AS => {
                input.expect(&[letter(b'P')])?;
                let section = section.ok_or_else(|| err(at, "address without a section"))?;
                same_index(&mut input, section.index)?;
                let address = input.num()?;
                if address < section.address.into() || address > (section.address + section.size).into() {
                    return Err(err(at, format_args!("address {address:#x} outside section {}", section.index)));
                }
                pc = Some(address as u32);
            }
            tag if tag == LD || (tag == LR && format == Format::Tiof) => loop {
                let (Some(section), Some(address)) = (section, pc) else {
                    return Err(err(at, "load without a section address"));
                };
                let size = input.read_length()?;
                let data = input.take(size)?;
                let width = section.space.word_bytes();
                if size == 0 || size % width != 0 {
                    return Err(err(at, format_args!("load of {size} bytes in {}", section.space.name())));
                }
                let words = size / width;
                if words > (section.address + section.size - address) as usize {
                    return Err(err(at, format_args!("load at {address:#x} is outside section {}", section.index)));
                }
                pc = Some(address + words as u32);
                if blocks.last().is_none_or(|last| last.section != section.index || last.end() != address) {
                    blocks.push(Block { section: section.index, space: section.space, address, bytes: Vec::new() });
                }
                let bytes = &mut blocks.last_mut().unwrap().bytes;
                bytes.reserve(size);
                match format {
                    // Ascending words, each most significant byte first.
                    Format::Ieee695 => bytes.extend(data.chunks_exact(width).flat_map(|word| word.iter().rev())),
                    // One number, most significant byte first, over all its words.
                    Format::Tiof => bytes.extend(data.iter().rev()),
                }
                // One LR carries several loads.
                if tag == LD || !matches!(input.peek(), Some(0..=0x88)) { break; }
            },
            tag => return Err(err(at, format_args!("unsupported load record {tag:#04x}"))),
        }
    }
    blocks.sort_unstable_by_key(|block| (block.space, block.address));
    if let Some(pair) = blocks.windows(2).find(|pair| pair[0].space == pair[1].space && pair[0].end() > pair[1].address) {
        let (space, address) = (pair[1].space.name(), pair[1].address);
        return Err(err(start, format_args!("{space} word {address:#x} is loaded twice")));
    }
    blocks.dedup_by(|next, block| {
        let joined = next.section == block.section && block.end() == next.address;
        if joined { block.bytes.append(&mut next.bytes); }
        joined
    });
    Ok(blocks)
}

fn read_entry(mut input: Cursor<'_>, format: Format) -> KunaResult<Option<u32>> {
    if input.peek().is_none() { return Ok(None); }
    let at = input.offset;
    input.expect(&[AS, letter(b'G')])?;
    if format == Format::Ieee695 { input.expect(&[OPEN])?; }
    let entry = input.num()?;
    if format == Format::Ieee695 { input.expect(&[CLOSE])?; }
    input.end()?;
    if entry >= Space::Code.words().into() {
        return Err(err(at, format_args!("start address {entry:#x} exceeds CODE")));
    }
    Ok(Some(entry as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IEEE: &[u8] = b"\xf0\x20\x00\xf1\xce\x20\x00\x25\x01\x01\xf1\xce\x20\x00\x26\x01\xf1\xce\x20\x00\x27\x01";
    const TIOF: &[u8] = b"\xea\x25\x13Object version: 1.1\xea\x26\x17Object format: Absolute";

    type Parts = [Vec<u8>; 8];

    fn encode(head: &[u8], parts: &Parts) -> Vec<u8> {
        let mut bytes = head.to_vec();
        let mut offset = head.len() + 8 * 8;
        for (part, body) in parts.iter().enumerate() {
            bytes.extend([0xe2, 0xd7, part as u8, 0x84]);
            bytes.extend((if body.is_empty() { 0 } else { offset as u32 }).to_be_bytes());
            offset += body.len();
        }
        bytes.extend(parts.concat());
        bytes
    }

    fn image(parts: &Parts) -> Vec<u8> {
        encode(b"\xe0\x06carmel\x05a.abs\xec\x18\x01\xcc", parts)
    }

    fn ieee() -> Parts {
        [
            IEEE.to_vec(),
            vec![],
            [
                &b"\xe6\x01\xc1\xd3\x04text\x03\xe2\xcc\x01\x10\xe2\xd3\x01\x08"[..],
                b"\xe6\x02\xc1\xd3\x04data\x02\xe2\xcc\x02\x10\xe2\xd3\x02\x04",
            ].concat(),
            [
                &b"\xe8\x20\x04main\xf1\xc9\x20\x00\x08\x82\x01\x81\xe2\xc9\x20\x12"[..],
                b"\xe8\x21\x03var\xf1\xc9\x21\x00\x08\x82\x01\x02\xe2\xc9\x21\x12",
                b"\xe8\x22\x03top\xf1\xc9\x22\x00\x08\x82\x01\x02\xe2\xc9\x22\x83\x01\x00\x00",
                b"\xe8\x23\x01k\xf1\xc9\x23\x00\x08\x00\xe2\xc9\x23\x88\xff\xff\xff\xff\xff\xff\xff\xff",
            ].concat(),
            vec![],
            [
                &b"\xe5\x02\xe2\xd0\x02\x12\xed\x02\xab\xcd"[..],
                b"\xe5\x01\xe2\xd0\x01\x12\xed\x03\x07\x08\x09\xed\x03\x0a\x0b\x0c",
                b"\xe2\xd0\x01\x10\xed\x06\x01\x02\x03\x04\x05\x06",
                b"\xe2\xd0\x01\x17\xed\x03\x0d\x0e\x0f",
            ].concat(),
            b"\xe2\xc7\xbe\x12\xbf".to_vec(),
            vec![0xe1],
        ]
    }

    fn tiof() -> Parts {
        [
            TIOF.to_vec(),
            vec![],
            [
                &b"\xe6\x01\xd2\xc1\xd9\x03\x04text\xe2\xcc\x01\x20\xe2\xd3\x01\x08"[..],
                b"\xe6\x02\xd7\xc1\xd9\x02\x04data\xfb\x02\x10\xe2\xcc\x02\x10\xe2\xd3\x02\x40",
            ].concat(),
            [
                &b"\xe8\x20\x04main\xf1\xc9\x20\x00\x82\x01\x81\xe2\xc9\x20\x02\xcc\x01\xa5"[..],
                // A DATA address inside the CODE section's range.
                b"\xe8\x21\x03var\xf1\xc9\x21\x82\x01\x0b\x82\x01\x02\x20\xe2\xc9\x21\x05\xcc\x01\xa5",
            ].concat(),
            vec![],
            [
                &b"\xe5\x01\xe2\xd0\x01\x20\xe4\x03\x01\x02\x03\x06\x04\x05\x06\x07\x08\x09"[..],
                b"\xed\x03\x0a\x0b\x0c\xe5\x02\xe2\xd0\x02\x10\xed\x04\x12\x34\x56\x78",
            ].concat(),
            b"\xe2\xc7\x22".to_vec(),
            vec![0xe1],
        ]
    }

    fn block(section: Id, space: Space, address: u32, bytes: &[u8]) -> Block {
        Block { section, space, address, bytes: bytes.to_vec() }
    }

    fn failure(bytes: &[u8]) -> String {
        read(bytes).unwrap_err().explain().to_string()
    }

    #[test]
    fn keeps_spaces_apart_and_gaps_open() {
        let bytes = image(&ieee());
        assert!(recognizes(&bytes));
        let image = read(&bytes).unwrap();
        assert_eq!((image.format, image.entry), (Format::Ieee695, Some(0x12)));
        assert_eq!(image.blocks, [
            block(1, Space::Code, 0x10, &[3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10]),
            block(1, Space::Code, 0x17, &[15, 14, 13]),
            block(2, Space::Data, 0x12, &[0xcd, 0xab]),
        ]);
        let data = &image.sections[1];
        assert_eq!((data.index, data.name, data.space, data.address, data.size), (2, &b"data"[..], Space::Data, 0x10, 4));
        let symbols: Vec<_> = image.symbols.iter().map(|s| (s.name, s.space, s.value)).collect();
        assert_eq!(symbols, [
            (&b"main"[..], Some(Space::Code), 0x12),
            (b"var", Some(Space::Data), 0x12),
            (b"top", Some(Space::Data), 0x10000),
            (b"k", None, u64::MAX),
        ]);
    }

    #[test]
    fn lays_out_tiof_numbers_and_section_relative_symbols() {
        let bytes = image(&tiof());
        let image = read(&bytes).unwrap();
        assert_eq!((image.format, image.entry), (Format::Tiof, Some(0x22)));
        assert_eq!(image.blocks, [
            block(1, Space::Code, 0x20, &[3, 2, 1, 9, 8, 7, 6, 5, 4, 12, 11, 10]),
            block(2, Space::Data, 0x10, &[0x78, 0x56, 0x34, 0x12]),
        ]);
        assert!(image.sections[1].has_flag(b'W') && !image.sections[0].has_flag(b'W'));
        assert_eq!((image.symbols[0].space, image.symbols[0].value), (Some(Space::Code), 0x22));
        assert_eq!((image.symbols[1].space, image.symbols[1].value), (Some(Space::Data), 0x25));
    }

    #[test]
    fn keeps_all_io_transfer_bits_and_distinguishes_ext() {
        let mut parts = ieee();
        parts[2].extend(b"\xe6\x03\xc1\xd3\x01p\x09\xe2\xcc\x03\x10\xe2\xd3\x03\x04");
        parts[2].extend(b"\xe6\x04\xc1\xd3\x01e\x08\xe2\xcc\x04\x10\xe2\xd3\x04\x04");
        parts[3].extend(b"\xe8\x24\x01p\xf1\xc9\x24\x00\x08\x82\x01\x89\xe2\xc9\x24\x12");
        parts[3].extend(b"\xe8\x25\x01q\xf1\xc9\x25\x00\x08\x82\x01\x09\xe2\xc9\x25\x13");
        parts[5].extend(b"\xe5\x03\xe2\xd0\x03\x12\xed\x06\x00\xdc\x27\xef\x60\x14");
        parts[5].extend(b"\xe5\x04\xe2\xd0\x04\x12\xed\x02\xaf\x05");
        let bytes = image(&parts);
        let image = read(&bytes).unwrap();
        assert_eq!(image.blocks[3], block(4, Space::Ext, 0x12, &[5, 0xaf]));
        assert_eq!(image.blocks[4], block(3, Space::Io, 0x12, &[0x27, 0xdc, 0, 0x14, 0x60, 0xef]));
        assert_eq!(image.blocks[4].end(), 0x14);
        assert_eq!(image.symbols[4], Symbol { name: b"p", space: Some(Space::Io), value: 0x12 });
        assert_eq!(image.symbols[5], Symbol { name: b"q", space: Some(Space::Io), value: 0x13 });
    }

    #[test]
    fn tiof_reverses_each_constant_not_the_record_and_never_fills_a_hole() {
        let mut parts = tiof();
        parts[2].extend(b"\xe6\x03\xd7\xc1\xd9\x09\x01p\xe2\xcc\x03\x82\xff\xfe\xe2\xd3\x03\x02");
        parts[5] = [
            &b"\xe5\x01\xe2\xd0\x01\x20\xe4\x06\x73\xa2\x10\x47\x81\xbd\x03\x00\xca\xfe"[..],
            b"\xed\x06\x00\x00\x3c\x42\xb1\xda",
            b"\xe2\xd0\x01\x27\xed\x03\x00\x00\x00",
            b"\xe5\x03\xe2\xd0\x03\x82\xff\xfe\xed\x06\x00\x86\xeb\x00\x3d\x19",
        ].concat();
        let bytes = image(&parts);
        let image = read(&bytes).unwrap();
        assert_eq!(image.blocks, [
            // A pair, a single padded remainder, then a padded pair.
            block(1, Space::Code, 0x20, &[
                0xbd, 0x81, 0x47, 0x10, 0xa2, 0x73, 0xfe, 0xca, 0,
                0xda, 0xb1, 0x42, 0x3c, 0, 0,
            ]),
            // No words at 0x25 and 0x26. An explicit zero is different.
            block(1, Space::Code, 0x27, &[0, 0, 0]),
            block(3, Space::Io, 0xfffe, &[0x19, 0x3d, 0, 0xeb, 0x86, 0]),
        ]);
    }

    #[test]
    fn rejects_other_targets_and_unlocated_objects() {
        let parts = ieee();
        let other = encode(b"\xe0\x06m68000\x05a.abs\xec\x18\x01\xcc", &parts);
        assert!(!recognizes(&other));
        assert!(failure(&other).contains("expected processor carmel"));
        for descriptor in [b"\xec\x08\x01\xcc", b"\xec\x18\x02\xcc", b"\xec\x18\x01\xcd"] {
            let bytes = encode(&[b"\xe0\x06carmel\x05a.abs", &descriptor[..]].concat(), &parts);
            assert!(failure(&bytes).contains("address descriptor"));
        }
        for version in [&b"\xea\x26\x1aObject format: Relocatable"[..], b"\xf0\x20\x00\xf1\xce\x20\x00\x26\x02"] {
            let mut parts = ieee();
            parts[0] = version.to_vec();
            assert!(failure(&image(&parts)).contains("not located"));
        }
        let mut parts = ieee();
        parts[0] = vec![];
        assert!(read(&image(&parts)).is_err());
    }

    #[test]
    fn rejects_records_it_cannot_place() {
        let cases: &[(usize, &[u8], &str)] = &[
            (2, b"", "no sections"),
            (2, b"\xe6\x02\xc1\xd3\x01t\x03\xe2\xcc\x02\x00\xe2\xd3\x02\x08", "expected index 1"),
            (2, b"\xe6\x01\xc1\xd3\x01t\x0a\xe2\xcc\x01\x00\xe2\xd3\x01\x08", "addressing mode"),
            (2, b"\xe6\x01\xd3\x01t\x03\xe2\xcc\x01\x00\xe2\xd3\x01\x08", "expected record bytes"),
            (2, b"\xe6\x01\xc1\xd3\x01p\x09\xe2\xcc\x01\x82\xff\xff\xe2\xd3\x01\x02", "exceeds IO"),
            (2, b"\xe6\x01\xc1\xd3\x01p\x09\xe2\xcc\x01\x83\x01\x00\x00\xe2\xd3\x01\x00", "exceeds IO"),
            (2, b"\xe6\x01\xc1\xd3\x01e\x08\xe2\xcc\x01\x82\x01\xff\xe2\xd3\x01\x02", "exceeds EXT"),
            (2, b"\xe6\x01\xc1\xd3\x01c\x01\xe2\xcc\x01\x01\xe2\xd3\x01\x88\xff\xff\xff\xff\xff\xff\xff\xff", "exceeds CODE"),
            (2, b"\xe6\x01\xc1\xd3\x01t\x02\xe2\xcc\x01\x82\xff\xff\xe2\xd3\x01\x02", "exceeds DATA"),
            (2, b"\xe6\x01\xc1\xd3\x01t\x02\xe2\xcc\x01\x88\xff\xff\xff\xff\xff\xff\xff\xff\xe2\xd3\x01\x02", "exceeds DATA"),
            (3, b"\xe8\x20\x01x\xf1\xc9\x20\x00\x08\x81\x81\xe2\xc9\x20\x00", "symbol space"),
            (3, b"\xe8\x20\x01x\xf1\xc9\x20\x00\x08\x82\x01\x02\xe2\xc9\x20\x83\x01\x00\x01", "exceeds DATA"),
            (5, b"\xed\x03\x01\x02\x03", "without a section address"),
            (5, b"\xe2\xd0\x00\x01", "address without a section"),
            (5, b"\xe5\x01\xe2\xd0\x01\x88\xff\xff\xff\xff\xff\xff\xff\xff", "outside section 1"),
            (5, b"\xe5\x01\xe2\xd0\x01\x10\xed\x88\xff\xff\xff\xff\xff\xff\xff\xff", "truncated"),
            (5, b"\xe5\x01\xed\x03\x01\x02\x03", "without a section address"),
            (5, b"\xe5\x03", "undefined section 3"),
            (5, b"\xe5\x00", "undefined section 0"),
            (5, b"\xe5\x01\xe2\xd0\x02\x10", "expected index 1"),
            (5, b"\xe5\x01\xe2\xd0\x01\x10\xed\x04\x01\x02\x03\x04", "load of 4 bytes in CODE"),
            (5, b"\xe5\x01\xe2\xd0\x01\x0f\xed\x03\x01\x02\x03", "outside section 1"),
            (5, b"\xe5\x01\xe2\xd0\x01\x17\xed\x06\x01\x02\x03\x04\x05\x06", "outside section 1"),
            (5, b"\xe5\x01\xe2\xd0\x01\x10\xe4\x03\x01\x02\x03", "unsupported load record 0xe4"),
            (5, b"\xe5\x01\xe2\xd0\x01\x10\xf7\x02\xed\x03\x01\x02\x03", "unsupported load record 0xf7"),
            (5, b"\xe5\x01\xe2\xd0\x01\x10\xed\x06\x01\x02\x03\x04\x05\x06\xe2\xd0\x01\x11\xed\x03\x04\x05\x06", "loaded twice"),
            (5, b"\xe5\x01\xe2\xd0\x01\x10\xed\x06\x01\x02\x03", "truncated"),
            (6, b"\xe2\xc7\xbe\x84\x01\x00\x00\x00\xbf", "exceeds CODE"),
            (6, b"\xe2\xc7\xbe\x12\xbf\xbf", "trailing record"),
        ];
        for &(part, body, expected) in cases {
            let mut parts = ieee();
            parts[part] = body.to_vec();
            let error = failure(&image(&parts));
            assert!(error.contains(expected), "{body:02x?}: {error}");
        }
        let cases: &[(usize, &[u8], &str)] = &[
            (2, b"\xe6\x01\xd7\xc1\xd9\x02\x01d\xe2\xcc\x01\x20\xe2\xd3\x01\x08", "24-bit words in DATA"),
            (2, b"\xe6\x01\xd7\xd9\x02\x01d\xfb\x01\x10\xe2\xcc\x01\x20\xe2\xd3\x01\x08", "not absolute"),
            (2, b"\xe6\x01\xd7\xc1\xd9\x09\x01p\xfb\x01\x10\xe2\xcc\x01\x20\xe2\xd3\x01\x08", "16-bit words in IO"),
            (3, b"\xe8\x20\x01x\xf1\xc9\x20\x00\x00\xe2\xc9\x20\x88\xff\xff\xff\xff\xff\xff\xff\xff\xcc\x01\xa5", "symbol value overflow"),
            (5, b"\xe5\x01\xe2\xd0\x01\x27\xe4\x03\x00\x00\x00\x03\x00\x00\x01", "outside section 1"),
            (5, b"\xe5\x01\xe2\xd0\x01\x20\xe4\x03\x00\x00\x00\x03\x00", "truncated"),
            (6, b"\xe2\xc7\xbe\x12\xbf", "expected number"),
            (5, b"\xe5\x01\xe2\xd0\x01\x20\xe4\xbe\xd2\x01\xbf", "expected number"),
        ];
        for &(part, body, expected) in cases {
            let mut parts = tiof();
            parts[part] = body.to_vec();
            let error = failure(&image(&parts));
            assert!(error.contains(expected), "{body:02x?}: {error}");
        }
    }

    #[test]
    fn rejects_partial_io_writes_even_when_the_total_is_whole() {
        for mut parts in [ieee(), tiof()] {
            let port = if parts[0] == IEEE {
                &b"\xe6\x03\xc1\xd3\x01p\x09\xe2\xcc\x03\x00\xe2\xd3\x03\x02"[..]
            } else {
                b"\xe6\x03\xd7\xc1\xd9\x09\x01p\xe2\xcc\x03\x00\xe2\xd3\x03\x02"
            };
            parts[2].extend(port);
            parts[5].extend(b"\xe5\x03\xe2\xd0\x03\x00\xed\x02\x7a\x49\xed\x04\x13\x15\x24\x31");
            assert!(failure(&image(&parts)).contains("load of 2 bytes in IO"));
        }
        let mut parts = tiof();
        parts[5].extend(b"\xe4\x03\x11\x22\x33\x01\x44");
        assert!(failure(&image(&parts)).contains("load of 3 bytes in DATA"));
    }

    #[test]
    fn rejects_every_truncation() {
        for parts in [ieee(), tiof()] {
            let bytes = image(&parts);
            assert!((0..bytes.len()).all(|end| read(&bytes[..end]).is_err()));
        }
    }
}
