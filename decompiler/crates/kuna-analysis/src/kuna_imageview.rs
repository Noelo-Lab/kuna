//! (kuna) `ImageView`: the image a whole-image walk reads, without an
//! `object::File`.
//!
//! The reference walk ([`crate::listing::xrefs::build_in`]), its seeds
//! ([`crate::listing::xrefs::discovery_seeds_in`]) and the string inventory
//! ([`crate::strings::kuna_stringinv::inventory_in`]) read an image's section
//! partition: which addresses are code, which are mapped, and their bytes.
//! An [`ImageView`] answers exactly that, plus the architecture and byte order
//! the walks decode at. [`ObjectView`] answers it for an object
//! file and [`MappedView`] for a memory map
//! ([`MappedLoadImage`](kuna_sleigh::kuna_mappedimage::MappedLoadImage)).
//!
//! Some walks also read what only an object file holds: symbols, the GOT,
//! relocations. A view answers those through [`ImageView::object`], which
//! [`ObjectView`] fills and every other view leaves empty; the walks then run
//! without them, as they do for an object file that lacks them.

use object::read::{Object, ObjectSection, ObjectSegment};
use object::{Architecture, SegmentFlags};

use kuna_sleigh::kuna_mappedimage::MappedBytes;

/// One mapped region of an image.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRegion<'a> {
    /// The region's name (such as a section name).
    pub name: Option<&'a str>,
    /// Address of the region's first byte.
    pub address: u64,
    /// Number of bytes the region maps.
    pub size: u64,
    /// The region's bytes, or `&[]` when it maps `size` bytes the image does
    /// not hold (`.bss`, RAM) or when `size` is 0. May be shorter than `size`.
    pub bytes: &'a [u8],
    /// The region holds code.
    pub code: bool,
    /// The region may be written at run time.
    pub write: bool,
}

impl<'a> ImageRegion<'a> {
    /// A zero-filled, non-executable, writable region of `size` bytes at `address`.
    pub fn new(address: u64, size: u64) -> Self {
        Self {
            name: None,
            address,
            size,
            bytes: &[],
            code: false,
            write: true,
        }
    }

    /// Set the region's optional name.
    pub fn name(mut self, name: Option<&'a str>) -> Self {
        self.name = name;
        self
    }

    /// Set the region's backing bytes.
    pub fn bytes(mut self, bytes: &'a [u8]) -> Self {
        self.bytes = bytes;
        self
    }

    /// Set whether the region holds executable code.
    pub fn code(mut self, code: bool) -> Self {
        self.code = code;
        self
    }

    /// Set whether the region may be written at run time.
    pub fn write(mut self, write: bool) -> Self {
        self.write = write;
        self
    }

    /// The region's bytes clamped to [`Self::size`], or `&[]` when `size` is 0
    /// or no bytes are backed.
    pub fn byte_slice(&self) -> &'a [u8] {
        let len = self.bytes.len().min(usize::try_from(self.size).unwrap_or(usize::MAX));
        if len == 0 {
            &[]
        } else {
            &self.bytes[..len]
        }
    }

    /// One past the region's last address.
    pub fn end(&self) -> u64 {
        self.address.saturating_add(self.size)
    }
}

/// What a whole-image walk reads from an image.
pub trait ImageView {
    /// The image's instruction set architecture.
    fn architecture(&self) -> Architecture;
    /// Whether the image stores words least significant byte first.
    fn is_little_endian(&self) -> bool;
    /// The mapped regions, in image order.
    fn regions(&self) -> Vec<ImageRegion<'_>>;
    /// The object file behind the view, for what only an object file holds.
    fn object(&self) -> Option<&object::File<'_>> {
        None
    }
}

/// An [`ImageView`] over an object file.
#[derive(Clone, Copy)]
pub struct ObjectView<'a, 'd> {
    file: &'a object::File<'d>,
}

impl<'a, 'd> ObjectView<'a, 'd> {
    /// The view of `file`.
    pub fn new(file: &'a object::File<'d>) -> Self {
        ObjectView { file }
    }
}

impl ImageView for ObjectView<'_, '_> {
    fn architecture(&self) -> Architecture {
        self.file.architecture()
    }

    fn is_little_endian(&self) -> bool {
        self.file.is_little_endian()
    }

    /// The allocated sections, or the loadable segments of an image with no
    /// section table.
    fn regions(&self) -> Vec<ImageRegion<'_>> {
        if self.file.sections().next().is_none() {
            return self
                .file
                .segments()
                .filter(|seg| seg.size() != 0)
                .map(|seg| {
                    let (code, write) = match seg.flags() {
                        SegmentFlags::Elf { p_flags } => (
                            p_flags & object::elf::PF_X != 0,
                            p_flags & object::elf::PF_W != 0,
                        ),
                        SegmentFlags::MachO { initprot, .. } => (
                            initprot & object::macho::VM_PROT_EXECUTE != 0,
                            initprot & object::macho::VM_PROT_WRITE != 0,
                        ),
                        SegmentFlags::Coff { characteristics } => (
                            characteristics & object::pe::IMAGE_SCN_MEM_EXECUTE != 0,
                            characteristics & object::pe::IMAGE_SCN_MEM_WRITE != 0,
                        ),
                        _ => (false, true),
                    };
                    ImageRegion {
                        name: None,
                        address: seg.address(),
                        size: seg.size(),
                        bytes: seg.data().unwrap_or(&[]),
                        code,
                        write,
                    }
                })
                .collect();
        }
        self.file
            .sections()
            .filter(|sec| sec.address() != 0 && sec.size() != 0 && crate::listing::xrefs::is_mapped_section(sec))
            .map(|sec| ImageRegion {
                name: sec.name().ok().filter(|n| !n.is_empty()),
                address: sec.address(),
                size: sec.size(),
                bytes: sec.data().unwrap_or(&[]),
                code: crate::entry::is_executable(&sec),
                write: !crate::listing::kuna_poolref::is_read_only(&sec),
            })
            .collect()
    }

    fn object(&self) -> Option<&object::File<'_>> {
        Some(self.file)
    }
}

/// An [`ImageView`] over a memory map's bytes
/// ([`MappedLoadImage::bytes`](kuna_sleigh::kuna_mappedimage::MappedLoadImage::bytes)).
/// The map states no architecture or byte order, so the caller gives them from
/// the language it loaded the map with. Region addresses and walk results are
/// byte offsets of the default code space (already scaled by `word_size` on
/// word-addressed targets).
#[derive(Clone)]
pub struct MappedView<'a> {
    bytes: &'a MappedBytes,
    architecture: Architecture,
    little_endian: bool,
}

impl<'a> MappedView<'a> {
    /// The view of `bytes` for a target of `architecture` and byte order.
    pub fn new(bytes: &'a MappedBytes, architecture: Architecture, little_endian: bool) -> Self {
        MappedView { bytes, architecture, little_endian }
    }
}

impl ImageView for MappedView<'_> {
    fn architecture(&self) -> Architecture {
        self.architecture
    }

    fn is_little_endian(&self) -> bool {
        self.little_endian
    }

    fn regions(&self) -> Vec<ImageRegion<'_>> {
        self.bytes
            .regions()
            .iter()
            .map(|region| ImageRegion {
                name: None,
                address: region.address(),
                size: region.size(),
                bytes: region.as_bytes().unwrap_or(&[]),
                code: region.is_executable(),
                write: region.is_writable(),
            })
            .collect()
    }
}

/// The `object` architecture of a SLEIGH language id, by its processor and
/// size; `Unknown` for a processor `object` does not name (including 16-bit
/// x86 real mode, since `Architecture::I386` selects 32-bit x86 rules across
/// analysis passes).
pub fn object_architecture(arch_id: &str) -> Architecture {
    use Architecture as A;
    let mut parts = arch_id.split(':');
    match (parts.next(), parts.nth(1)) {
        (Some("ARM"), Some("32")) => A::Arm,
        (Some("AARCH64"), Some("32")) => A::Aarch64_Ilp32,
        (Some("AARCH64"), _) => A::Aarch64,
        (Some("x86"), Some("64")) => A::X86_64,
        (Some("x86"), Some("32")) => A::I386,
        (Some("MIPS"), Some("32")) => A::Mips,
        (Some("MIPS"), Some("64")) => A::Mips64,
        (Some("PowerPC"), Some("32")) => A::PowerPc,
        (Some("PowerPC"), Some("64")) => A::PowerPc64,
        (Some("RISCV"), Some("32")) => A::Riscv32,
        (Some("RISCV"), Some("64")) => A::Riscv64,
        (Some("sparc"), Some("32")) => A::Sparc,
        (Some("sparc"), Some("64")) => A::Sparc64,
        (Some("eBPF"), _) => A::Bpf,
        (Some("TI_MSP430" | "TI_MSP430X"), _) => A::Msp430,
        (Some("avr8"), _) => A::Avr,
        (Some("68000"), _) => A::M68k,
        (Some("Hexagon"), _) => A::Hexagon,
        (Some("Loongarch"), Some("32")) => A::LoongArch32,
        (Some("Loongarch"), Some("64")) => A::LoongArch64,
        (Some("pa-risc"), _) => A::Hppa,
        (Some("SuperH" | "SuperH4"), _) => A::SuperH,
        (Some("Xtensa"), _) => A::Xtensa,
        _ => A::Unknown,
    }
}

/// The width of a pointer in bytes: 8 or 4 for an object file (matching
/// `object::File::is_64`), or the architecture's default data-space address
/// size for any other view.
pub fn pointer_width(
    view: &dyn ImageView,
    arch: &kuna_decomp::architecture::Architecture,
) -> u32 {
    match view.object() {
        Some(file) => {
            if file.is_64() { 8 } else { 4 }
        }
        None => arch
            .manage()
            .get_default_data_space()
            .map_or(4, |space| space.get_addr_size()),
    }
}

/// The `(start, end)` of each code region, as
/// [`crate::entry::executable_sections`] gives them for an object file.
pub(crate) fn executable_ranges(view: &dyn ImageView) -> Vec<(u64, u64)> {
    match view.object() {
        Some(file) => crate::entry::executable_sections(file)
            .into_iter()
            .map(|(lo, hi, _)| (lo, hi))
            .collect(),
        None => view
            .regions()
            .into_iter()
            .filter(|r| r.code && r.size != 0)
            .map(|r| (r.address, r.end()))
            .collect(),
    }
}

/// The `(start, end)` of every mapped region, sorted.
pub(crate) fn mapped_ranges(view: &dyn ImageView) -> Vec<(u64, u64)> {
    match view.object() {
        Some(file) => crate::listing::xrefs::mapped_ranges(file),
        None => {
            let mut out: Vec<(u64, u64)> =
                view.regions().into_iter().filter(|r| r.size != 0).map(|r| (r.address, r.end())).collect();
            out.sort_unstable();
            out
        }
    }
}

/// The `(start, end, bytes)` of every region that is read-only and holds
/// bytes, as [`crate::listing::kuna_poolref`] reads pool words from.
pub(crate) fn read_only(view: &dyn ImageView) -> Vec<(u64, u64, &[u8])> {
    view.regions()
        .into_iter()
        .filter(|r| !r.write)
        .filter_map(|r| {
            let data = r.byte_slice();
            (!data.is_empty()).then(|| (r.address, r.address.saturating_add(data.len() as u64), data))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuna_sleigh::kuna_mappedimage::MappedRegion;

    fn map() -> MappedBytes {
        MappedBytes::new(vec![
            MappedRegion::zero_filled(0x2000_0000, 0x100),
            MappedRegion::bytes(0x0800_0000, [1u8, 2, 3, 4]).executable(true),
        ])
        .unwrap()
    }

    #[test]
    fn a_mapped_view_serves_file_regions_and_zero_fill_in_address_order() {
        let bytes = map();
        let view = MappedView::new(&bytes, Architecture::Arm, true);
        assert_eq!(
            view.regions(),
            vec![
                ImageRegion::new(0x0800_0000, 4).bytes(&[1, 2, 3, 4]).code(true).write(false),
                ImageRegion::new(0x2000_0000, 0x100),
            ]
        );
        assert!(view.object().is_none());
        assert_eq!(executable_ranges(&view), vec![(0x0800_0000, 0x0800_0004)]);
        assert_eq!(mapped_ranges(&view), vec![(0x0800_0000, 0x0800_0004), (0x2000_0000, 0x2000_0100)]);
        assert_eq!(read_only(&view), vec![(0x0800_0000, 0x0800_0004, &[1u8, 2, 3, 4][..])]);
    }

    #[test]
    fn byte_slice_clamps_to_size_and_returns_empty_for_zero_size() {
        let zero = ImageRegion::new(0x1000, 0).bytes(&[1, 2, 3, 4]).write(false);
        assert_eq!(zero.byte_slice(), &[]);
        let clipped = ImageRegion::new(0x2000, 2).bytes(&[1, 2, 3, 4]).write(false);
        assert_eq!(clipped.byte_slice(), &[1, 2]);
        let unbacked = ImageRegion::new(0x3000, 8).write(false);
        assert_eq!(unbacked.byte_slice(), &[]);

        struct OversizedView<'a>(Vec<ImageRegion<'a>>);
        impl ImageView for OversizedView<'_> {
            fn architecture(&self) -> Architecture {
                Architecture::Arm
            }
            fn is_little_endian(&self) -> bool {
                true
            }
            fn regions(&self) -> Vec<ImageRegion<'_>> {
                self.0.clone()
            }
        }

        let view = OversizedView(vec![
            ImageRegion::new(0x1000, 0).bytes(b"hidden string\0").write(false),
            ImageRegion::new(0x2000, 4)
                .bytes(&[0x00, 0x30, 0x00, 0x00, 0x04, 0x30, 0x00, 0x00])
                .write(false),
        ]);
        assert_eq!(
            read_only(&view),
            vec![(0x2000, 0x2004, &[0x00, 0x30, 0x00, 0x00][..])]
        );
        let q = crate::analyzers::strings::kuna_stringinv::Query {
            min_len: 4,
            ascii: true,
            utf8: false,
            utf16: false,
            section: None,
            termination: crate::analyzers::strings::kuna_stringinv::Termination::Nul,
        };
        assert!(crate::analyzers::strings::kuna_stringinv::inventory_in(&view, &q).strings.is_empty());
        let evidence = crate::aif::kuna_aifbracket::BracketEvidence::from_view(
            &view,
            &[(0x3000, 0x3100)],
            4,
        );
        assert!(evidence.contains_for_test(0x3000));
        assert!(!evidence.contains_for_test(0x3004));
    }

    #[test]
    fn an_object_view_maps_the_allocated_sections() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/poolref_arm_le32");
        let data = std::fs::read(path).unwrap();
        let file = object::File::parse(&*data).unwrap();
        let view = ObjectView::new(&file);
        assert_eq!((view.architecture(), view.is_little_endian()), (Architecture::Arm, true));
        let regions = view.regions();
        let text = regions.iter().find(|r| r.name == Some(".text")).expect(".text is mapped");
        assert!(text.code && !text.write && !text.byte_slice().is_empty());
        let mut spans: Vec<(u64, u64)> = regions.iter().map(|r| (r.address, r.end())).collect();
        spans.sort_unstable();
        assert_eq!(spans, mapped_ranges(&view));
        for (lo, hi) in executable_ranges(&view) {
            assert!(regions.iter().any(|r| r.code && r.address == lo && r.end() == hi));
        }
    }

    #[test]
    fn object_architecture_maps_sleigh_language_ids() {
        assert_eq!(object_architecture("ARM:LE:32:Cortex"), Architecture::Arm);
        assert_eq!(object_architecture("x86:LE:64:default"), Architecture::X86_64);
        assert_eq!(object_architecture("x86:LE:32:default"), Architecture::I386);
        assert_eq!(object_architecture("x86:LE:16:Real Mode"), Architecture::Unknown);
        assert_eq!(object_architecture("TI_MSP430:LE:16:default"), Architecture::Msp430);
    }
}
