//! (kuna) Checks a [`LoadMap`] against its target and turns it into what the
//! memory-map bootstrap installs: the loader's regions in byte addresses, the
//! executable ranges the ISA paints, the volatile ranges, and the normalized
//! entries with their names.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kuna_sleigh::kuna_mappedimage::MappedRegion;

use crate::kuna_loadmap::{LoadMap, RegionBytes};

/// Defensive ceiling on regions in one map: large enough for SVD-derived
/// peripheral maps (each region adds one binary-search entry), while bounding
/// pathological inputs.
pub(crate) const MAX_REGIONS: usize = 1024;

/// A checked [`LoadMap`], in byte addresses of the code space.
#[derive(Debug)]
pub(crate) struct MapPlan {
    pub(crate) regions: Vec<MappedRegion>,
    pub(crate) executable: Vec<(u64, u64)>,
    pub(crate) volatile: Vec<(u64, u64)>,
    pub(crate) entries: Vec<u64>,
    pub(crate) names: BTreeMap<u64, String>,
}

/// Check `map` against a code space of `word_size`-byte units whose highest
/// byte address is `highest`. `arm32` drops bit 0 of each entry.
pub(crate) fn plan(
    map: &LoadMap,
    word_size: u64,
    highest: u64,
    arm32: bool,
) -> Result<MapPlan, String> {
    if map.regions.is_empty() {
        return Err("a memory map needs at least one region".into());
    }
    if map.regions.len() > MAX_REGIONS {
        return Err(format!("a memory map holds at most {MAX_REGIONS} regions"));
    }
    let to_byte = |value: u64, what: &str| {
        value.checked_mul(word_size).ok_or_else(|| {
            format!("{what} 0x{value:x} overflows the target's {word_size}-byte address units")
        })
    };

    let mut regions: Vec<MappedRegion> = Vec::new();
    let mut volatile = Vec::new();
    for region in &map.regions {
        let size = region.size();
        if size == 0 {
            return Err(format!("region at 0x{:x} is empty", region.address));
        }
        let address = to_byte(region.address, "region address")?;
        let last = address
            .checked_add(size - 1)
            .filter(|&last| last <= highest)
            .ok_or_else(|| {
                format!(
                    "region at 0x{:x} lies outside the target address space",
                    region.address
                )
            })?;
        if last == u64::MAX {
            return Err(format!(
                "region at 0x{:x} ends on the last byte of the 64-bit address space, which a memory map cannot hold",
                region.address
            ));
        }
        let mapped = match &region.bytes {
            RegionBytes::Bytes(data) => {
                if region.volatile {
                    return Err(format!(
                        "region at 0x{:x} is byte-backed, so it cannot be volatile",
                        region.address
                    ));
                }
                MappedRegion::bytes(address, Arc::clone(data))
                    .writable(region.write)
                    .executable(region.execute)
            }
            RegionBytes::Zero(size) => MappedRegion::zero_filled(address, *size)
                .writable(region.write)
                .executable(region.execute),
        };
        if region.volatile {
            volatile.push((address, last - address + 1));
        }
        regions.push(mapped);
    }

    regions.sort_by_key(|region| region.address());
    for pair in regions.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if b.address() <= a.address() + (a.size() - 1) {
            return Err(format!(
                "regions at 0x{:x} and 0x{:x} overlap",
                a.address() / word_size,
                b.address() / word_size,
            ));
        }
    }

    let executable: Vec<(u64, u64)> = regions
        .iter()
        .filter(|region| region.is_executable())
        .map(|region| (region.address(), region.size()))
        .collect();
    if executable.is_empty() {
        return Err("a memory map needs at least one executable region".into());
    }

    if map.entries.is_empty() {
        return Err("a memory map needs at least one entry".into());
    }
    let mut entries = Vec::new();
    let mut seen_entries: BTreeSet<u64> = BTreeSet::new();
    let mut names: BTreeMap<u64, String> = BTreeMap::new();
    let mut used_names: BTreeMap<String, u64> = BTreeMap::new();
    for entry in &map.entries {
        let units = if arm32 {
            entry.address & !1
        } else {
            entry.address
        };
        let at = to_byte(units, "entry")?;
        if !executable
            .iter()
            .any(|&(start, size)| at >= start && at - start < size)
        {
            return Err(format!(
                "entry 0x{:x} is outside every executable region",
                entry.address
            ));
        }
        if seen_entries.insert(at) {
            entries.push(at);
        }
        let Some(name) = &entry.name else { continue };
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(format!("entry 0x{:x} has an empty name", entry.address));
        }
        match names.get(&at) {
            Some(other) if other != trimmed => {
                return Err(format!(
                    "entry 0x{:x} is named both {other:?} and {trimmed:?}",
                    entry.address
                ));
            }
            Some(_) => {}
            None => {
                if let Some(&other_at) = used_names.get(trimmed) {
                    return Err(format!(
                        "entries 0x{:x} and 0x{:x} share the name {trimmed:?}",
                        other_at / word_size,
                        entry.address
                    ));
                }
                let owned = trimmed.to_string();
                used_names.insert(owned.clone(), at);
                names.insert(at, owned);
            }
        }
    }

    Ok(MapPlan {
        regions,
        executable,
        volatile,
        entries,
        names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kuna_loadmap::{LoadEntry, LoadRegion};

    fn map(regions: Vec<LoadRegion>, entries: &[(u64, Option<&str>)]) -> LoadMap {
        let mut map = LoadMap::new();
        for region in regions {
            map = map.region(region);
        }
        for &(address, name) in entries {
            let entry = match name {
                Some(name) => LoadEntry::new(address).named(name),
                None => LoadEntry::new(address),
            };
            map = map.entry(entry);
        }
        map
    }

    fn refusal(map: &LoadMap) -> String {
        plan(map, 1, u64::from(u32::MAX), true).unwrap_err()
    }

    #[test]
    fn a_thumb_entry_drops_its_low_bit_and_keeps_its_name() {
        let map = map(
            vec![LoadRegion::bytes(0x1000, [0u8; 0x100]).executable(true)],
            &[(0x1001, Some("  reset  ")), (0x1000, None)],
        );
        let plan = plan(&map, 1, u64::from(u32::MAX), true).unwrap();
        assert_eq!(plan.entries, vec![0x1000]);
        assert_eq!(plan.names.get(&0x1000).map(String::as_str), Some("reset"));
    }

    #[test]
    fn word_addresses_scale_to_bytes() {
        let map = map(
            vec![LoadRegion::bytes(0x100, [0u8; 0x10]).executable(true)],
            &[(0x101, None)],
        );
        let plan = plan(&map, 2, 0xffff, false).unwrap();
        assert_eq!(plan.regions[0].address(), 0x200);
        assert_eq!(plan.entries, vec![0x202]);
    }

    #[test]
    fn word_addressed_overlap_reports_target_units() {
        let map = map(
            vec![
                LoadRegion::bytes(0x100, [0u8; 0x10]).executable(true),
                LoadRegion::zero_filled(0x104, 4),
            ],
            &[(0x100, None)],
        );
        let err = plan(&map, 2, 0xffff, false).unwrap_err();
        assert!(err.contains("0x100") && err.contains("0x104"), "{err}");
    }

    #[test]
    fn refuses_region_ending_at_u64_max_and_whitespace_entry_names() {
        let top = map(
            vec![
                LoadRegion::bytes(0x1000, [0u8; 8]).executable(true),
                LoadRegion::zero_filled(u64::MAX - 3, 4),
            ],
            &[(0x1000, None)],
        );
        let err = plan(&top, 1, u64::MAX, false).unwrap_err();
        assert!(err.contains("last byte of the 64-bit address space"), "{err}");
        let past = map(
            vec![
                LoadRegion::bytes(0x1000, [0u8; 8]).executable(true),
                LoadRegion::zero_filled(u64::MAX - 3, 8),
            ],
            &[(0x1000, None)],
        );
        let err = plan(&past, 1, u64::MAX, false).unwrap_err();
        assert!(err.contains("outside the target address space"), "{err}");

        let blank = map(
            vec![LoadRegion::bytes(0x1000, [0u8; 8]).executable(true)],
            &[(0x1000, Some("   \t "))],
        );
        let err = refusal(&blank);
        assert!(err.contains("empty name"), "{err}");

        let mut at_limit = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, [0u8; 4]).executable(true))
            .entry(LoadEntry::new(0x1000));
        for i in 1..MAX_REGIONS {
            at_limit = at_limit.region(LoadRegion::zero_filled(0x2000 + (i as u64) * 0x10, 4));
        }
        assert!(plan(&at_limit, 1, u64::from(u32::MAX), true).is_ok());
        let over_limit = at_limit.region(LoadRegion::zero_filled(0x2000 + (MAX_REGIONS as u64) * 0x10, 4));
        assert!(refusal(&over_limit).contains(&format!("at most {MAX_REGIONS}")));
    }

    #[test]
    fn refuses_what_a_map_cannot_mean() {
        let flash = || LoadRegion::bytes(0x1000, [0u8; 0x80]).executable(true);
        let cases = [
            (
                map(
                    vec![flash(), LoadRegion::zero_filled(0x107f, 4)],
                    &[(0x1000, None)],
                ),
                "overlap",
            ),
            (
                map(vec![LoadRegion::bytes(0x1000, [])], &[(0x1000, None)]),
                "is empty",
            ),
            (
                map(vec![flash()], &[(0x1080, None)]),
                "outside every executable region",
            ),
            (
                map(vec![LoadRegion::zero_filled(0, 4)], &[(0, None)]),
                "executable region",
            ),
            (map(vec![flash()], &[]), "at least one entry"),
            (
                map(
                    vec![LoadRegion::zero_filled(0xffff_fffe, 4), flash()],
                    &[(0x1000, None)],
                ),
                "address space",
            ),
        ];
        for (map, expected) in cases {
            let err = refusal(&map);
            assert!(err.contains(expected), "{err:?} does not say {expected:?}");
        }
        let code_in_ram = map(
            vec![flash(), LoadRegion::zero_filled(0x2000, 4).executable(true)],
            &[(0x1000, None), (0x2000, Some("ramfunc"))],
        );
        let planned = plan(&code_in_ram, 1, u64::from(u32::MAX), true).unwrap();
        assert_eq!(planned.executable, vec![(0x1000, 0x80), (0x2000, 4)]);
        assert_eq!(planned.entries, vec![0x1000, 0x2000]);
        let volatile_flash = map(vec![flash().volatile(true)], &[(0x1000, None)]);
        assert!(refusal(&volatile_flash).contains("cannot be volatile"));
        let dup_name = map(
            vec![flash()],
            &[(0x1000, Some("init")), (0x1010, Some("init"))],
        );
        assert!(refusal(&dup_name).contains("share the name"));
        let same_entry_same_name = map(
            vec![flash()],
            &[(0x1001, Some("init")), (0x1000, Some("  init  "))],
        );
        assert!(plan(&same_entry_same_name, 1, u64::from(u32::MAX), true).is_ok());
    }
}
