//! (kuna) A [`LoadImage`] over a memory map: byte-backed regions loaded at
//! caller-stated addresses, beside unbacked zero-filled regions (RAM or
//! peripheral blocks).
//!
//! [`RawLoadImage`](crate::loadimage::RawLoadImage) maps one contiguous file at
//! one base and calls all of it code. Firmware is not shaped like that: flash
//! or ROM holds code and constants (sometimes across several banks or files),
//! RAM and peripheral blocks hold no backing bytes, and only non-writable
//! byte-backed regions are read-only. [`MappedLoadImage`] serves each
//! [`MappedRegion`] as stated: backed regions from their own buffers,
//! zero-filled regions as zeros, and every other address as unmapped.
//!
//! Each primary region is one section (`CODE` when executable, `NOLOAD` when
//! zero-filled, `READONLY` when byte-backed without write access) and one
//! segment with its access. Only a byte-backed region without write access is
//! read-only, so a load from a zero-filled region is never folded to the zeros
//! it serves.
//!
//! Other address spaces can have independent maps at the same offsets.
//! Only the primary map supplies decoder padding and the flat analysis views,
//! including [`LoadImage::get_next_section`]. Use [`MappedLoadImage::spaces`]
//! to enumerate regions with their spaces.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use kuna_base::address::{Address, RangeList};
use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::AddrSpace;

use crate::loadimage::{section_flags, ImageBytes, LoadImage, LoadImageSection};

#[derive(Clone, Debug, PartialEq, Eq)]
enum MappedBacking {
    Bytes(Arc<[u8]>),
    Zero(u64),
}

/// One region of a memory map, in byte offsets of its own space (already
/// scaled by that space's `word_size` from target address units).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappedRegion {
    address: u64,
    backing: MappedBacking,
    write: bool,
    execute: bool,
}

impl MappedRegion {
    /// A byte-backed region loaded at `address`. Defaults to read-only,
    /// non-executable.
    pub fn bytes(address: u64, bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            address,
            backing: MappedBacking::Bytes(bytes.into()),
            write: false,
            execute: false,
        }
    }

    /// A zero-filled region of `size` bytes at `address`. Defaults to writable,
    /// non-executable.
    pub fn zero_filled(address: u64, size: u64) -> Self {
        Self {
            address,
            backing: MappedBacking::Zero(size),
            write: true,
            execute: false,
        }
    }

    /// Set whether the region may be written at run time.
    pub fn writable(mut self, write: bool) -> Self {
        self.write = write;
        self
    }

    /// Set whether the region holds code.
    pub fn executable(mut self, execute: bool) -> Self {
        self.execute = execute;
        self
    }

    /// Byte address of the region's first byte.
    pub fn address(&self) -> u64 {
        self.address
    }

    /// Number of bytes in the region.
    pub fn size(&self) -> u64 {
        match &self.backing {
            MappedBacking::Bytes(data) => data.len() as u64,
            MappedBacking::Zero(size) => *size,
        }
    }

    /// Whether the region may be written at run time.
    pub fn is_writable(&self) -> bool {
        self.write
    }

    /// Whether the region holds code.
    pub fn is_executable(&self) -> bool {
        self.execute
    }

    /// The backing slice, or `None` for a zero-filled region.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match &self.backing {
            MappedBacking::Bytes(data) => Some(data),
            MappedBacking::Zero(_) => None,
        }
    }

    fn end(&self) -> u64 {
        self.address.saturating_add(self.size())
    }

    fn contains(&self, addr: u64) -> bool {
        addr >= self.address && addr < self.end()
    }

    /// Whether Kuna may fold loads from this region into constants.
    pub fn is_readonly(&self) -> bool {
        matches!(self.backing, MappedBacking::Bytes(_)) && !self.write
    }

    fn section_flags(&self) -> u32 {
        let mut flags = if self.execute {
            section_flags::CODE
        } else {
            section_flags::DATA
        };
        if matches!(self.backing, MappedBacking::Zero(_)) {
            flags |= section_flags::NOLOAD;
        }
        if self.is_readonly() {
            flags |= section_flags::READONLY;
        }
        flags
    }

    fn segment_flags(&self) -> u32 {
        let mut flags = if self.execute {
            section_flags::CODE
        } else {
            section_flags::DATA
        };
        if matches!(self.backing, MappedBacking::Zero(_)) {
            flags |= section_flags::NOLOAD;
        }
        if !self.write {
            flags |= section_flags::READONLY;
        }
        flags
    }
}

/// The bytes a memory map serves, readable from any thread.
#[derive(Debug)]
pub struct MappedBytes {
    regions: Vec<MappedRegion>,
}

impl MappedBytes {
    /// The regions, sorted by address. Fails when two regions overlap, or a
    /// region is empty or overflows the address space.
    pub fn new(mut regions: Vec<MappedRegion>) -> Result<MappedBytes, String> {
        regions.sort_by_key(|region| region.address);
        for region in &regions {
            let size = region.size();
            if size == 0 {
                return Err(format!("the region at 0x{:x} is empty", region.address));
            }
            if region.address.checked_add(size).is_none() {
                return Err(format!(
                    "the region at 0x{:x} overflows the address space",
                    region.address
                ));
            }
        }
        for pair in regions.windows(2) {
            if pair[1].address < pair[0].end() {
                return Err(format!(
                    "the regions at 0x{:x} and 0x{:x} overlap",
                    pair[0].address, pair[1].address
                ));
            }
        }
        Ok(MappedBytes { regions })
    }

    /// The regions, sorted by address.
    pub fn regions(&self) -> &[MappedRegion] {
        &self.regions
    }

    fn region_at(&self, addr: u64) -> Option<&MappedRegion> {
        let index = self.regions.partition_point(|region| region.end() <= addr);
        self.regions
            .get(index)
            .filter(|region| region.contains(addr))
    }

    /// Do regions that satisfy `accept` hold every byte in `[lo, hi)`?
    fn covers(&self, lo: u64, hi: u64, accept: impl Fn(&MappedRegion) -> bool) -> bool {
        let mut at = lo;
        while at < hi {
            match self.region_at(at) {
                Some(region) if accept(region) => at = region.end(),
                _ => return false,
            }
        }
        true
    }

    // Only a decoder fetch may read ahead into an unmapped gap or tail.
    fn fill(&self, dst: &mut [u8], start: u64, pad: bool) -> usize {
        let mut done = 0usize;
        while done < dst.len() {
            let Some(addr) = start.checked_add(done as u64) else {
                dst[done..].fill(0);
                return 0;
            };
            let index = self.regions.partition_point(|region| region.end() <= addr);
            match self.regions.get(index) {
                Some(region) if region.address <= addr => {
                    let run = usize::try_from(region.end() - addr)
                        .unwrap_or(usize::MAX)
                        .min(dst.len() - done);
                    let out = &mut dst[done..done + run];
                    match &region.backing {
                        MappedBacking::Bytes(data) => {
                            let from = (addr - region.address) as usize;
                            out.copy_from_slice(&data[from..from + run]);
                        }
                        MappedBacking::Zero(_) => out.fill(0),
                    }
                    done += run;
                }
                _ if done == 0 || !pad => return dst.len() - done,
                Some(next) => {
                    let gap = usize::try_from(next.address - addr)
                        .unwrap_or(usize::MAX)
                        .min(dst.len() - done);
                    dst[done..done + gap].fill(0);
                    done += gap;
                }
                None => {
                    dst[done..].fill(0);
                    return 0;
                }
            }
        }
        0
    }
}

impl ImageBytes for MappedBytes {
    fn fill_span(&self, dst: &mut [u8], start: u64) -> usize {
        self.fill(dst, start, true)
    }

    fn mapped_covers(&self, lo: u64, hi: u64) -> bool {
        self.covers(lo, hi, |_| true)
    }

    /// Byte-backed regions only: the map states no value for zero-filled memory.
    fn supplied_covers(&self, lo: u64, hi: u64) -> bool {
        self.covers(lo, hi, |region| region.as_bytes().is_some())
    }
}

/// (kuna) A load image over a memory map of [`MappedRegion`]s.
#[derive(Debug)]
pub struct MappedLoadImage {
    label: String,
    bytes: Arc<MappedBytes>,
    spaceid: Option<Rc<AddrSpace>>,
    secondary: Vec<(Rc<AddrSpace>, Arc<MappedBytes>)>,
    cursection: Cell<usize>,
}

impl MappedLoadImage {
    /// An image labeled `label` that serves `bytes`, not yet attached to a space.
    pub fn new(label: &str, bytes: MappedBytes) -> MappedLoadImage {
        MappedLoadImage {
            label: label.to_string(),
            bytes: Arc::new(bytes),
            spaceid: None,
            secondary: Vec::new(),
            cursection: Cell::new(0),
        }
    }

    /// Attach the primary map to its space. Switching to another engine's
    /// space also detaches the old engine's secondary maps.
    pub fn attach_to_space(&mut self, id: Rc<AddrSpace>) {
        if self
            .spaceid
            .as_ref()
            .is_some_and(|old| !Rc::ptr_eq(old, &id))
        {
            self.secondary.clear();
        }
        self.spaceid = Some(id);
    }

    /// Map another space from the same engine after attaching the primary.
    /// Each space index can occur only once, as in a [`RangeList`].
    pub fn add_space(&mut self, space: Rc<AddrSpace>, bytes: Arc<MappedBytes>) -> Result<(), String> {
        let Some(primary) = self.spaceid.as_ref() else {
            return Err("attach the primary space before adding another space".into());
        };
        if self
            .spaces()
            .any(|(id, _)| id.get_index() == space.get_index())
        {
            return Err(format!("space index {} is already mapped", space.get_index()));
        }
        for (id, map) in [(primary, &self.bytes), (&space, &bytes)] {
            if map
                .regions()
                .last()
                .is_some_and(|r| r.end() - 1 > id.get_highest())
            {
                return Err(format!("region exceeds the {} address space", id.get_name()));
            }
        }
        self.secondary.push((space, bytes));
        Ok(())
    }

    /// All attached maps, primary first, then in insertion order. Iterate
    /// [`MappedBytes::regions`] on each map for space-qualified sections, or
    /// clone its `Arc` to retain it after installing the loader.
    pub fn spaces(&self) -> impl Iterator<Item = (&Rc<AddrSpace>, &Arc<MappedBytes>)> {
        self.spaceid
            .iter()
            .map(|space| (space, &self.bytes))
            .chain(self.secondary.iter().map(|(space, bytes)| (space, bytes)))
    }

    /// The primary regions, sorted by address.
    pub fn regions(&self) -> &[MappedRegion] {
        self.bytes.regions()
    }

    /// The primary map, shared with readers of the flat image.
    pub fn bytes(&self) -> &Arc<MappedBytes> {
        &self.bytes
    }

    /// The `(address, size, section_flags)` of every primary region, matching
    /// `ObjectLoadImage::section_snapshot`.
    pub fn section_snapshot(&self) -> Vec<(u64, u64, u32)> {
        self.bytes
            .regions()
            .iter()
            .map(|region| (region.address, region.size(), region.section_flags()))
            .collect()
    }

    fn covers(
        &self,
        addr: &Address,
        size: u32,
        accepts: impl FnOnce(&MappedBytes, u64, u64) -> bool,
    ) -> Option<bool> {
        let Some((space, bytes)) = addr
            .get_space()
            .and_then(|id| self.spaces().find(|(space, _)| Rc::ptr_eq(space, id)))
        else {
            return Some(false);
        };
        crate::loadimage::supplied_span(Some(space), addr, size, |lo, hi| accepts(bytes, lo, hi))
    }

    fn space(&self) -> &Rc<AddrSpace> {
        self.spaceid
            .as_ref()
            .expect("MappedLoadImage used before attach_to_space")
    }
}

impl LoadImage for MappedLoadImage {
    fn get_file_name(&self) -> &str {
        &self.label
    }

    fn mapped_bytes(&self, addr: &Address, size: u32) -> Option<bool> {
        self.covers(addr, size, MappedBytes::mapped_covers)
    }

    fn supplied_bytes(&self, addr: &Address, size: u32) -> Option<bool> {
        self.covers(addr, size, MappedBytes::supplied_covers)
    }

    fn load_fill(&mut self, ptr: &mut [u8], addr: &Address) -> KunaResult<()> {
        let Some(space) = addr.get_space() else {
            return Err(KunaError::data_unavail(format!(
                "Unable to load {} bytes from an invalid address",
                ptr.len()
            )));
        };
        let remaining = if self.spaceid.as_ref().is_some_and(|id| Rc::ptr_eq(id, space)) {
            self.bytes.fill_span(ptr, addr.get_offset())
        } else if let Some((_, bytes)) = self.secondary.iter().find(|(id, _)| Rc::ptr_eq(id, space)) {
            bytes.fill(ptr, addr.get_offset(), false)
        } else {
            return Err(KunaError::data_unavail(format!(
                "Trying to get loadimage bytes from space: {}",
                space.get_name()
            )));
        };
        if remaining != 0 {
            let mut errmsg = format!(
                "Unable to load {} bytes at {}",
                ptr.len(),
                addr.get_shortcut()
            );
            addr.print_raw(&mut errmsg)?;
            return Err(KunaError::data_unavail(errmsg));
        }
        Ok(())
    }

    fn open_section_info(&self) {
        self.cursection.set(0);
    }

    /// Primary only: consumers pair these offsets with `shared_bytes`.
    /// The last record is valid even though it returns `false`.
    fn get_next_section(&self, record: &mut LoadImageSection) -> bool {
        let index = self.cursection.get();
        let regions = self.bytes.regions();
        let Some(region) = regions.get(index) else {
            record.size = 0;
            return false;
        };
        record.address = Address::new(Rc::clone(self.space()), region.address);
        record.size = region.size();
        record.flags = region.section_flags();
        self.cursection.set(index + 1);
        index + 1 < regions.len()
    }

    fn get_segments(&self) -> Vec<(u64, u64, u32)> {
        self.bytes
            .regions()
            .iter()
            .map(|region| (region.address, region.size(), region.segment_flags()))
            .collect()
    }

    fn shared_bytes(&self) -> Option<Arc<dyn ImageBytes>> {
        Some(Arc::clone(&self.bytes) as Arc<dyn ImageBytes>)
    }

    fn get_readonly(&self, list: &mut RangeList) {
        for (space, bytes) in self.spaces() {
            for region in bytes.regions().iter().filter(|region| region.is_readonly()) {
                list.insert_range(Rc::clone(space), region.address, region.end() - 1);
            }
        }
    }

    fn get_arch_type(&self) -> Vec<u8> {
        b"unknown".to_vec()
    }

    /// The map states every address, so there is nothing to adjust.
    fn adjust_vma(&mut self, _adjust: i64) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flash_and_ram() -> MappedBytes {
        MappedBytes::new(vec![
            MappedRegion::zero_filled(0x2000, 4),
            MappedRegion::bytes(0x1000, [2u8, 3, 4, 5]),
        ])
        .unwrap()
    }

    #[test]
    fn serves_backed_bytes_and_zero_fill() {
        let bytes = flash_and_ram();
        let mut flash = [0xffu8; 4];
        assert_eq!(bytes.fill_span(&mut flash, 0x1000), 0);
        assert_eq!(flash, [2, 3, 4, 5]);
        let mut ram = [0xffu8; 4];
        assert_eq!(bytes.fill_span(&mut ram, 0x2000), 0);
        assert_eq!(ram, [0; 4]);
        let mut tail = [0xffu8; 4];
        assert_eq!(bytes.fill_span(&mut tail, 0x1002), 0);
        assert_eq!(tail, [4, 5, 0, 0]);
    }

    #[test]
    fn region_bytes_are_the_slice_or_none_for_zero_fill() {
        let bytes = flash_and_ram();
        let [flash, ram] = bytes.regions() else { panic!("two regions") };
        assert_eq!(flash.as_bytes(), Some(&[2u8, 3, 4, 5][..]));
        assert_eq!(ram.as_bytes(), None);
    }

    #[test]
    fn an_address_in_no_region_is_unmapped() {
        let bytes = flash_and_ram();
        assert_eq!(bytes.fill_span(&mut [0u8; 2], 0x1004), 2);
        assert!(bytes.mapped_covers(0x1000, 0x1004));
        assert!(!bytes.mapped_covers(0x1000, 0x1005));
    }

    #[test]
    fn refuses_overlap_and_empty_regions() {
        let overlap = vec![
            MappedRegion::bytes(0x1000, [0u8; 8]),
            MappedRegion::zero_filled(0x1004, 4),
        ];
        assert!(MappedBytes::new(overlap).unwrap_err().contains("overlap"));
        assert!(MappedBytes::new(vec![MappedRegion::bytes(0x1000, [])])
            .unwrap_err()
            .contains("is empty"));
    }

    #[test]
    fn fill_span_skips_unmapped_gaps_and_reads_following_region() {
        let bytes = MappedBytes::new(vec![
            MappedRegion::bytes(0x1000, [0xaa, 0xbb]),
            MappedRegion::bytes(0x1008, [0xcc, 0xdd]),
        ])
        .unwrap();
        let mut span = [0xffu8; 12];
        assert_eq!(bytes.fill_span(&mut span, 0x1000), 0);
        assert_eq!(span, [0xaa, 0xbb, 0, 0, 0, 0, 0, 0, 0xcc, 0xdd, 0, 0]);
    }

    #[test]
    fn zero_filled_regions_mark_noload_on_sections_and_segments() {
        let bytes = MappedBytes::new(vec![
            MappedRegion::zero_filled(0x1000, 4).writable(false),
            MappedRegion::zero_filled(0x2000, 4).executable(true),
        ])
        .unwrap();
        let image = MappedLoadImage::new("rom", bytes);
        let [(_, _, sec_flags), (_, _, exec_sec_flags)] = image.section_snapshot()[..] else {
            panic!("two sections")
        };
        let [(_, _, seg_flags), (_, _, exec_seg_flags)] = image.get_segments()[..] else {
            panic!("two segments")
        };
        assert_ne!(sec_flags & section_flags::NOLOAD, 0);
        assert_eq!(sec_flags & section_flags::READONLY, 0);
        assert_ne!(seg_flags & section_flags::NOLOAD, 0);
        assert_ne!(seg_flags & section_flags::READONLY, 0);
        assert_ne!(exec_sec_flags & section_flags::CODE, 0);
        assert_ne!(exec_sec_flags & section_flags::NOLOAD, 0);
        assert_eq!(exec_sec_flags & section_flags::READONLY, 0);
        assert_ne!(exec_seg_flags & section_flags::CODE, 0);
        assert_ne!(exec_seg_flags & section_flags::NOLOAD, 0);
    }

    #[test]
    fn independent_maps_share_offsets_but_not_coverage_or_permissions() {
        let code = space("program", 1, 3);
        let data = space("data", 2, 2);
        let ports = space("ports", 3, 1);
        let ext = space("external", 4, 2);
        let mut image = MappedLoadImage::new(
            "board",
            MappedBytes::new(vec![MappedRegion::bytes(6, [7, 8, 9]).executable(true)]).unwrap(),
        );
        image.attach_to_space(Rc::clone(&code));
        let ram = Arc::new(
            MappedBytes::new(vec![
                MappedRegion::bytes(6, [1, 2]).writable(true),
                MappedRegion::bytes(8, [3, 4]),
                MappedRegion::bytes(12, [5, 6]),
            ])
            .unwrap(),
        );
        let io = MappedBytes::new(vec![MappedRegion::zero_filled(6, 1).writable(false)]).unwrap();
        let rom = MappedBytes::new(vec![MappedRegion::bytes(6, [11, 12])]).unwrap();
        image.add_space(Rc::clone(&data), Arc::clone(&ram)).unwrap();
        image.add_space(Rc::clone(&ports), Arc::new(io)).unwrap();
        image.add_space(Rc::clone(&ext), Arc::new(rom)).unwrap();

        let at = |id: &Rc<AddrSpace>| Address::new(Rc::clone(id), 6);
        assert_eq!(image.load(3, &at(&code)).unwrap(), [7, 8, 9]);
        assert_eq!(image.load(4, &at(&data)).unwrap(), [1, 2, 3, 4]);
        assert_eq!(image.load(1, &at(&ports)).unwrap(), [0]);
        assert_eq!(image.load(2, &at(&ext)).unwrap(), [11, 12]);
        assert_eq!(image.supplied_bytes(&at(&code), 4), Some(false));
        assert_eq!(image.supplied_bytes(&at(&data), 4), Some(true));
        assert_eq!(image.mapped_bytes(&at(&ports), 1), Some(true));
        assert_eq!(image.supplied_bytes(&at(&ports), 1), Some(false));
        assert_eq!(image.mapped_bytes(&at(&ports), 2), Some(false));
        assert_eq!(image.supplied_bytes(&at(&ext), 3), Some(false));
        assert!(image.load(3, &at(&ext)).is_err());
        let hole = Address::new(Rc::clone(&data), 10);
        assert!(image.load(1, &hole).is_err());
        assert_eq!(image.mapped_bytes(&hole, 1), Some(false));
        assert!(image.load(8, &at(&data)).is_err());
        assert_eq!(image.supplied_bytes(&at(&data), 8), Some(false));
        let foreign = space("data", 2, 2);
        assert!(image.load(1, &at(&foreign)).is_err());
        assert_eq!(image.supplied_bytes(&at(&foreign), 1), Some(false));

        let mut readonly = RangeList::new();
        image.get_readonly(&mut readonly);
        assert!(readonly.in_range(&at(&code), 3));
        assert!(!readonly.in_range(&at(&data), 1));
        assert!(readonly.in_range(&Address::new(Rc::clone(&data), 8), 2));
        assert!(!readonly.in_range(&hole, 1));
        assert!(!readonly.in_range(&at(&ports), 1));
        assert!(readonly.in_range(&at(&ext), 2));
        assert!(image
            .spaces()
            .any(|(id, map)| Rc::ptr_eq(id, &data) && Arc::ptr_eq(map, &ram)));

        let mut flat = [0xff; 8];
        assert_eq!(image.shared_bytes().unwrap().fill_span(&mut flat, 6), 0);
        assert_eq!(flat, [7, 8, 9, 0, 0, 0, 0, 0]);
        let code_flags = section_flags::CODE | section_flags::READONLY;
        assert_eq!(image.section_snapshot(), [(6, 3, code_flags)]);
        assert_eq!(image.get_segments(), [(6, 3, code_flags)]);
        let mut record = LoadImageSection::default();
        image.open_section_info();
        assert!(!image.get_next_section(&mut record));
        assert_eq!(record.address, at(&code));
        assert_eq!((record.size, record.flags), (3, code_flags));
        assert!(!image.get_next_section(&mut record));
        assert_eq!(record.size, 0);
        image.close_section_info();
    }

    fn space(name: &str, index: i32, word_size: u32) -> Rc<AddrSpace> {
        use kuna_base::space::{addrspace_flags, spacetype};

        Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            name,
            false,
            1,
            word_size,
            index,
            addrspace_flags::hasphysical,
            1,
            1,
        ))
    }

    #[test]
    fn rejects_conflicting_maps_and_truncated_words() {
        let code = space("program", 1, 3);
        let data = space("data", 2, 2);
        let word = Arc::new(MappedBytes::new(vec![MappedRegion::bytes(510, [1, 2])]).unwrap());
        let mut image = MappedLoadImage::new("board", flash_and_ram());
        assert!(image.add_space(Rc::clone(&data), Arc::clone(&word)).is_err());
        image.attach_to_space(Rc::clone(&code));
        assert!(image.add_space(Rc::clone(&data), Arc::clone(&word)).is_err());

        let mut image = MappedLoadImage::new("board", MappedBytes::new(vec![]).unwrap());
        image.attach_to_space(Rc::clone(&code));
        assert!(image.add_space(Rc::clone(&code), Arc::clone(&word)).is_err());
        let past_end = MappedBytes::new(vec![MappedRegion::bytes(511, [3, 4])]).unwrap();
        assert!(image.add_space(Rc::clone(&data), Arc::new(past_end)).is_err());
        image.add_space(Rc::clone(&data), Arc::clone(&word)).unwrap();
        assert!(image.add_space(space("other", 2, 2), word).is_err());
        let last = Address::new(data, 510);
        assert_eq!(image.load(2, &last).unwrap(), [1, 2]);
        assert_eq!(image.supplied_bytes(&last, 2), Some(true));
        assert_eq!(image.supplied_bytes(&last, 3), Some(false));
        assert!(image.load(3, &last).is_err());
        image.attach_to_space(space("program", 1, 3));
        assert!(image.load(1, &last).is_err());
    }

    #[test]
    fn load_fill_and_get_readonly_handle_unattached_and_invalid_addresses() {
        use kuna_base::space::{addrspace_flags, spacetype};

        let mut image = MappedLoadImage::new("flash", flash_and_ram());
        let mut readonly = RangeList::new();
        image.get_readonly(&mut readonly);
        assert!(readonly.empty());

        let mut buf = [0u8; 4];
        let invalid = Address::new_invalid();
        assert!(image.load_fill(&mut buf, &invalid).is_err());

        let ram = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "ram",
            false,
            4,
            1,
            1,
            addrspace_flags::hasphysical,
            1,
            1,
        ));
        let other = Rc::new(AddrSpace::new(
            spacetype::IPTR_PROCESSOR,
            "other",
            false,
            4,
            1,
            2,
            addrspace_flags::hasphysical,
            1,
            1,
        ));
        image.attach_to_space(Rc::clone(&ram));
        assert!(image
            .load_fill(&mut buf, &Address::new(other, 0x1000))
            .is_err());
        image
            .load_fill(&mut buf, &Address::new(ram, 0x1000))
            .unwrap();
        assert_eq!(buf, [2, 3, 4, 5]);
    }
}
