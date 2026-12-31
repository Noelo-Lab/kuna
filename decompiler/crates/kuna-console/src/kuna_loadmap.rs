//! (kuna) A memory map for a headerless image: regions of initialized bytes
//! placed at caller-stated addresses, unbacked zero-filled regions (RAM or
//! peripheral blocks), explicit entry points, and hardware vector tables.
//!
//! A caller builds a [`LoadMap`] and passes it to
//! `kuna_console::engine::Bootstrap::memory_map`. Each backed region carries
//! its own bytes (`Arc<[u8]>`), so a single map can combine slices of one
//! file, separate firmware images, or buffers built in memory without Kuna
//! touching the filesystem.
//!
//! Regions attach to the default code space unless [`LoadMap::data_region`]
//! names another memory space. Addresses count the named space's address
//! units, sizes count bytes. The flat whole-image view covers only the
//! default code space and uses byte offsets.

use std::collections::BTreeMap;
use std::sync::Arc;

/// The regions of memory an image occupies and the entries and vector tables
/// that seed function discovery.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadMap {
    /// Non-overlapping regions in the default code space.
    pub regions: Vec<LoadRegion>,
    /// Additional non-executable regions, grouped by SLEIGH memory space.
    pub data_regions: BTreeMap<String, Vec<LoadRegion>>,
    /// Addresses where code starts, each inside an executable region.
    pub entries: Vec<LoadEntry>,
    /// Hardware vector tables whose handlers seed discovery alongside
    /// `entries`.
    pub vector_tables: Vec<VectorTable>,
}

impl LoadMap {
    /// An empty memory map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a region to the map.
    pub fn region(mut self, region: LoadRegion) -> Self {
        self.regions.push(region);
        self
    }

    /// Map data in a separate memory space, using the space's own address
    /// units. For example, an AVR map can have flash at code word `0x100`
    /// and `.data_region("mem", LoadRegion::bytes(0x200, [42]))` at the
    /// same byte offset. Only regions within one space must be disjoint.
    pub fn data_region(mut self, space: impl Into<String>, region: LoadRegion) -> Self {
        self.data_regions.entry(space.into()).or_default().push(region);
        self
    }

    /// Append a discovery entry to the map.
    pub fn entry(mut self, entry: LoadEntry) -> Self {
        self.entries.push(entry);
        self
    }

    /// Append a vector table to the map.
    pub fn vector_table(mut self, table: VectorTable) -> Self {
        self.vector_tables.push(table);
        self
    }
}

/// One address range of a [`LoadMap`]. Addresses are in the target's address
/// units (scaled to byte offsets in
/// [`kuna_sleigh::kuna_mappedimage::MappedRegion`] during loading).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadRegion {
    /// Where the region's first byte loads, in the target's address units.
    pub address: u64,
    /// Where the region's bytes come from (and its length in bytes).
    pub bytes: RegionBytes,
    /// The region may be written. A byte-backed region without it is
    /// read-only, so loads from it fold into constants.
    pub write: bool,
    /// The region holds code. Zero-filled regions may also be marked
    /// executable (`CODE | NOLOAD`, matching uninitialized executable RAM).
    pub execute: bool,
    /// Every access to the region is a device access the decompiler keeps.
    /// Only a zero-filled region may be volatile.
    pub volatile: bool,
}

impl LoadRegion {
    /// A region of initialized `bytes` loaded at `address`. Defaults to
    /// read-only, non-executable, and non-volatile.
    pub fn bytes(address: u64, bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            address,
            bytes: RegionBytes::Bytes(bytes.into()),
            write: false,
            execute: false,
            volatile: false,
        }
    }

    /// A zero-filled region of `size` bytes at `address` with no backing
    /// bytes (such as RAM or a peripheral block). Defaults to writable,
    /// non-executable, and non-volatile.
    pub fn zero_filled(address: u64, size: u64) -> Self {
        Self {
            address,
            bytes: RegionBytes::Zero(size),
            write: true,
            execute: false,
            volatile: false,
        }
    }

    /// The region's length in bytes.
    pub fn size(&self) -> u64 {
        match &self.bytes {
            RegionBytes::Bytes(data) => data.len() as u64,
            RegionBytes::Zero(size) => *size,
        }
    }

    /// Set whether the region may be written at run time.
    pub fn writable(mut self, write: bool) -> Self {
        self.write = write;
        self
    }

    /// Set whether the region holds executable code.
    pub fn executable(mut self, execute: bool) -> Self {
        self.execute = execute;
        self
    }

    /// Set whether every access to the region is a volatile device access.
    pub fn volatile(mut self, volatile: bool) -> Self {
        self.volatile = volatile;
        self
    }
}

/// Where a [`LoadRegion`]'s bytes come from.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegionBytes {
    /// Initialized bytes loaded at the region's address.
    Bytes(Arc<[u8]>),
    /// No backing bytes: `size` bytes of memory whose contents are unknown,
    /// such as RAM or a peripheral block. It reads as zeros but is never
    /// read-only.
    Zero(u64),
}

/// An address where code starts, with the optional name the function takes.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadEntry {
    /// The entry's address. On 32-bit ARM, bit 0 is ignored: the bootstrap's
    /// ISA decides the decode mode.
    pub address: u64,
    /// The function's name; `None` takes Kuna's generated name.
    pub name: Option<String>,
}

impl LoadEntry {
    /// An entry at `address` that takes Kuna's generated name.
    pub fn new(address: u64) -> Self {
        Self {
            address,
            name: None,
        }
    }

    /// Give the entry an explicit symbol name.
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
}

/// A hardware vector table whose handler pointers seed discovery alongside
/// explicit [`LoadEntry`] entries.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VectorTable {
    /// A Cortex-M vector table: word 0 is the initial stack pointer, then one
    /// Thumb handler pointer per slot. Slot 1's handler takes `Reset_Handler`;
    /// another system exception's handler (slots 2–7, 11–12, 14–15, where slot
    /// 7 is ARMv8-M `SecureFault_Handler` and is reserved/zero on ARMv6-M and
    /// ARMv7-M) takes its CMSIS name only when no other slot number across any
    /// table points at it. An explicit [`LoadEntry`] name beats either, and
    /// the first table in the map keeps a CMSIS name two tables would both
    /// claim.
    #[non_exhaustive]
    CortexM {
        /// The table's address, in a byte-backed region and aligned to 4.
        address: u64,
        /// The number of slots, counting the stack pointer, from 2 to 512.
        /// `None` scans up to 512 slots within the containing byte-backed
        /// region, stopping at the first word that is neither zero nor a Thumb
        /// pointer into an executable region, or at the lowest handler address
        /// at or above `address`.
        slots: Option<u32>,
    },
}

impl VectorTable {
    /// A Cortex-M vector table at `address`, scanning up to 512 slots within
    /// its containing region until the handler run ends or reaches the lowest
    /// handler at or above `address`.
    pub fn cortex_m(address: u64) -> Self {
        Self::CortexM {
            address,
            slots: None,
        }
    }

    /// A Cortex-M vector table at `address` with an explicit slot count
    /// (counting the initial stack pointer, from 2 to 512).
    pub fn cortex_m_with_slots(address: u64, slots: u32) -> Self {
        Self::CortexM {
            address,
            slots: Some(slots),
        }
    }

    /// The table's address in target address units.
    pub fn address(&self) -> u64 {
        match *self {
            Self::CortexM { address, .. } => address,
        }
    }

    /// The caller-stated slot count, or `None` when the scan stops
    /// automatically.
    pub fn slots(&self) -> Option<u32> {
        match *self {
            Self::CortexM { slots, .. } => slots,
        }
    }
}
