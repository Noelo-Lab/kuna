//! (kuna) A memory map for a headerless image: regions of initialized bytes
//! placed at caller-stated addresses, unbacked zero-filled regions (RAM or
//! peripheral blocks), and entry points where code starts.
//!
//! A caller builds a [`LoadMap`] and passes it to
//! `kuna_console::engine::Bootstrap::memory_map`. Each backed region carries
//! its own bytes (`Arc<[u8]>`), so a single map can combine slices of one
//! file, separate firmware images, or buffers built in memory without Kuna
//! touching the filesystem.
//!
//! All regions attach to the target's default code space (suited to
//! unified-address-space targets such as ARM, x86, RISC-V, MIPS, PowerPC and
//! MSP430; on Harvard architectures with separate data spaces, RAM and
//! peripheral spaces are not modeled here). Addresses in [`LoadMap`] are in
//! the target's address units, as `bootstrap_from_raw`'s base and entries are,
//! while sizes are in bytes; once loaded, `MappedBytes` and whole-image walks
//! (`ImageView`) operate in byte offsets.

use std::sync::Arc;

/// The regions of memory an image occupies and the entries that seed function
/// discovery.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadMap {
    /// The regions, which must not overlap in memory.
    pub regions: Vec<LoadRegion>,
    /// Addresses where code starts, each inside an executable region.
    pub entries: Vec<LoadEntry>,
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

    /// Append a discovery entry to the map.
    pub fn entry(mut self, entry: LoadEntry) -> Self {
        self.entries.push(entry);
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
