//! (kuna) Checks a [`LoadMap`] against its target and turns it into what the
//! memory-map bootstrap installs: the loader's regions in byte addresses, the
//! executable ranges the ISA paints, the volatile ranges, and the normalized
//! entries, including handlers harvested from vector tables, with their names.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kuna_analysis::analyzers::entry::kuna_mapvectors::{
    harvest_cortexm_table, CORTEXM_MAX_SLOTS,
};
use kuna_sleigh::kuna_mappedimage::MappedRegion;

use crate::kuna_loadmap::{LoadMap, LoadRegion, RegionBytes, VectorTable};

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
    pub(crate) table_names: BTreeMap<u64, String>,
    pub(crate) vector_table_spans: Vec<(u64, u64)>,
}

fn byte_offset(value: u64, word_size: u64, what: &str) -> Result<u64, String> {
    value.checked_mul(word_size).ok_or_else(|| {
        format!("{what} 0x{value:x} overflows the target's {word_size}-byte address units")
    })
}

pub(crate) struct SpaceRegions {
    pub(crate) regions: Vec<MappedRegion>,
    pub(crate) volatile: Vec<(u64, u64)>,
}

/// Scale and validate one memory independently of all other spaces.
pub(crate) fn map_regions(
    source: &[LoadRegion],
    word_size: u64,
    highest: u64,
) -> Result<SpaceRegions, String> {
    let mut regions = Vec::with_capacity(source.len());
    let mut volatile = Vec::new();
    for region in source {
        let size = region.size();
        if size == 0 {
            return Err(format!("region at 0x{:x} is empty", region.address));
        }
        let address = byte_offset(region.address, word_size, "region address")?;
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

    Ok(SpaceRegions { regions, volatile })
}

/// Check the primary map against a code space of `word_size`-byte units whose
/// highest byte address is `highest`. `arm32` drops bit 0 of each entry; `arm32`
/// and `thumb` allow Cortex-M vector tables in the language's data byte order.
pub(crate) fn plan(
    map: &LoadMap,
    view: bool,
    word_size: u64,
    highest: u64,
    arm32: bool,
    thumb: bool,
    big_endian: bool,
) -> Result<MapPlan, String> {
    if map.regions.is_empty() {
        return Err("a memory map needs at least one region".into());
    }
    if map.regions.len() + map.data_regions.values().map(Vec::len).sum::<usize>() > MAX_REGIONS {
        return Err(format!("a memory map holds at most {MAX_REGIONS} regions"));
    }
    let SpaceRegions { regions, volatile } = map_regions(&map.regions, word_size, highest)?;
    let executable: Vec<(u64, u64)> = regions
        .iter()
        .filter(|region| region.is_executable())
        .map(|region| (region.address(), region.size()))
        .collect();
    if executable.is_empty() {
        return Err("a memory map needs at least one executable region".into());
    }

    if !view && map.entries.is_empty() && map.vector_tables.is_empty() {
        return Err("a memory map needs at least one entry or one vector table".into());
    }
    let in_exec = |at: u64| {
        executable
            .iter()
            .any(|&(start, size)| at >= start && at - start < size)
    };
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
        let at = byte_offset(units, word_size, "entry")?;
        if !in_exec(at) {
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

    let mut seen_tables: BTreeSet<u64> = BTreeSet::new();
    let mut handlers: Vec<(usize, u64)> = Vec::new();
    let mut vector_table_spans: Vec<(u64, u64)> = Vec::new();
    for table in &map.vector_tables {
        match *table {
            VectorTable::CortexM { address, slots } => {
                if !arm32 {
                    return Err(format!(
                        "vector table 0x{address:x}: only a 32-bit ARM target has Cortex-M vector tables"
                    ));
                }
                if !thumb {
                    return Err(format!(
                        "vector table 0x{address:x}: Cortex-M vector tables require Thumb mode"
                    ));
                }
                let at = byte_offset(address, word_size, "vector table")?;
                if !seen_tables.insert(at) {
                    return Err(format!("two vector tables start at 0x{address:x}"));
                }
                if let Some(count) = slots {
                    if !(2..=CORTEXM_MAX_SLOTS).contains(&count) {
                        let unit = if count == 1 { "slot" } else { "slots" };
                        return Err(format!(
                            "vector table 0x{address:x} states {count} {unit}, not 2 to {CORTEXM_MAX_SLOTS}"
                        ));
                    }
                }
                let Some((region, bytes)) = regions.iter().find_map(|region| {
                    let bytes = region.as_bytes()?;
                    (at >= region.address() && at - region.address() < region.size())
                        .then_some((region, bytes))
                }) else {
                    return Err(format!(
                        "vector table 0x{address:x} is outside every byte-backed region"
                    ));
                };
                if at % 4 != 0 {
                    return Err(format!("vector table 0x{address:x} is not aligned to 4"));
                }
                let start = (at - region.address()) as usize;
                let slice = match slots {
                    Some(count) => {
                        let needed = count as usize * 4;
                        if bytes.len() - start < needed {
                            return Err(format!(
                                "vector table 0x{address:x}'s {count} slots run past the end of region at 0x{:x}",
                                region.address() / word_size,
                            ));
                        }
                        &bytes[start..start + needed]
                    }
                    None => &bytes[start..],
                };
                if slice.len() < 8 {
                    return Err(format!(
                        "vector table 0x{address:x} runs past the end of region at 0x{:x} before slot 1",
                        region.address() / word_size,
                    ));
                }
                let harvested = harvest_cortexm_table(at, slice, !big_endian, &in_exec, slots);
                if harvested.handlers.first().map(|&(slot, _)| slot) != Some(1) {
                    return Err(format!(
                        "vector table 0x{address:x}: slot 1 holds no valid Thumb handler pointer into an executable region"
                    ));
                }
                vector_table_spans.push((at, at.saturating_add((harvested.slots as u64) * 4)));
                handlers.extend(harvested.handlers);
            }
        }
    }
    let mut table_names: BTreeMap<u64, String> = BTreeMap::new();
    for (target, name) in cmsis_handler_names(&handlers) {
        if !names.contains_key(&target)
            && !table_names.contains_key(&target)
            && !used_names.contains_key(name)
        {
            let owned = name.to_string();
            used_names.insert(owned.clone(), target);
            table_names.insert(target, owned);
        }
    }
    for &(_, target) in &handlers {
        if seen_entries.insert(target) {
            entries.push(target);
        }
    }

    Ok(MapPlan {
        regions,
        executable,
        volatile,
        entries,
        names,
        table_names,
        vector_table_spans,
    })
}

/// The CMSIS handler name of system exception `slot` (1 to 15); `None` for a
/// reserved slot or an external interrupt.
fn cmsis_exception_name(slot: usize) -> Option<&'static str> {
    Some(match slot {
        1 => "Reset_Handler",
        2 => "NMI_Handler",
        3 => "HardFault_Handler",
        4 => "MemManage_Handler",
        5 => "BusFault_Handler",
        6 => "UsageFault_Handler",
        7 => "SecureFault_Handler",
        11 => "SVC_Handler",
        12 => "DebugMon_Handler",
        14 => "PendSV_Handler",
        15 => "SysTick_Handler",
        _ => return None,
    })
}

/// The CMSIS names `handlers` (every table's `(slot, target)` pairs in map
/// order) suggest, in the same order. Slot 1's target takes `Reset_Handler`
/// whatever else points at it; another system exception's target takes its
/// CMSIS name only when no other slot number across any table points at it,
/// so shared default handlers stay unnamed while identical slots across
/// multiple tables keep their name.
fn cmsis_handler_names(handlers: &[(usize, u64)]) -> Vec<(u64, &'static str)> {
    let mut slots_by_target: BTreeMap<u64, BTreeSet<usize>> = BTreeMap::new();
    for &(slot, target) in handlers {
        slots_by_target.entry(target).or_default().insert(slot);
    }
    handlers
        .iter()
        .filter_map(|&(slot, target)| {
            let name = cmsis_exception_name(slot)?;
            (slot == 1 || slots_by_target[&target].len() == 1).then_some((target, name))
        })
        .collect()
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
        plan(map, false, 1, u64::from(u32::MAX), true, true, false).unwrap_err()
    }

    fn resolved_name<'a>(planned: &'a MapPlan, at: u64) -> Option<&'a str> {
        planned
            .names
            .get(&at)
            .or_else(|| planned.table_names.get(&at))
            .map(String::as_str)
    }

    #[test]
    fn a_thumb_entry_drops_its_low_bit_and_keeps_its_name() {
        let map = map(
            vec![LoadRegion::bytes(0x1000, [0u8; 0x100]).executable(true)],
            &[(0x1001, Some("  reset  ")), (0x1000, None)],
        );
        let plan = plan(&map, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
        assert_eq!(plan.entries, vec![0x1000]);
        assert_eq!(plan.names.get(&0x1000).map(String::as_str), Some("reset"));
    }

    #[test]
    fn word_addresses_scale_to_bytes() {
        let map = map(
            vec![LoadRegion::bytes(0x100, [0u8; 0x10]).executable(true)],
            &[(0x101, None)],
        );
        let plan = plan(&map, false, 2, 0xffff, false, false, false).unwrap();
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
        let err = plan(&map, false, 2, 0xffff, false, false, false).unwrap_err();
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
        let err = plan(&top, false, 1, u64::MAX, false, false, false).unwrap_err();
        assert!(err.contains("last byte of the 64-bit address space"), "{err}");
        let past = map(
            vec![
                LoadRegion::bytes(0x1000, [0u8; 8]).executable(true),
                LoadRegion::zero_filled(u64::MAX - 3, 8),
            ],
            &[(0x1000, None)],
        );
        let err = plan(&past, false, 1, u64::MAX, false, false, false).unwrap_err();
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
        assert!(plan(&at_limit, false, 1, u64::from(u32::MAX), true, true, false).is_ok());
        let over_limit =
            at_limit.region(LoadRegion::zero_filled(0x2000 + (MAX_REGIONS as u64) * 0x10, 4));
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
        let planned = plan(&code_in_ram, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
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
        assert!(plan(&same_entry_same_name, false, 1, u64::from(u32::MAX), true, true, false).is_ok());
    }

    #[test]
    fn a_vector_table_alone_supplies_the_entries_and_span() {
        let mut flash = vec![0u8; 0x100];
        for (slot, word) in [(0, 0x2000_1000u32), (1, 0x1041), (2, 0x1041)] {
            flash[slot * 4..slot * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        let map = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, flash).executable(true))
            .vector_table(VectorTable::cortex_m(0x1000));
        let planned = plan(&map, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
        assert_eq!(planned.entries, vec![0x1040]);
        assert_eq!(
            resolved_name(&planned, 0x1040),
            Some("Reset_Handler"),
            "reset names its handler even when NMI shares it"
        );
        assert!(planned.names.is_empty());
        assert_eq!(planned.table_names.len(), 1);
        assert_eq!(planned.vector_table_spans, vec![(0x1000, 0x1040)]);
        let err = plan(&map, false, 1, u64::from(u32::MAX), false, false, false).unwrap_err();
        assert!(err.contains("32-bit ARM"), "{err}");
        let err = plan(&map, false, 1, u64::from(u32::MAX), true, false, false).unwrap_err();
        assert!(err.contains("Thumb mode"), "{err}");
    }

    #[test]
    fn all_eleven_cmsis_exceptions_are_named_and_reserved_or_irq_slots_stay_unnamed() {
        let mut flash = vec![0u8; 0x200];
        flash[0..4].copy_from_slice(&0x2000_1000u32.to_le_bytes());
        for slot in 1..=18usize {
            let target = 0x1100u32 + (slot as u32) * 4;
            flash[slot * 4..slot * 4 + 4].copy_from_slice(&(target | 1).to_le_bytes());
        }
        let map = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, flash).executable(true))
            .vector_table(VectorTable::cortex_m(0x1000));
        let planned = plan(&map, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
        let expected = [
            (1, Some("Reset_Handler")),
            (2, Some("NMI_Handler")),
            (3, Some("HardFault_Handler")),
            (4, Some("MemManage_Handler")),
            (5, Some("BusFault_Handler")),
            (6, Some("UsageFault_Handler")),
            (7, Some("SecureFault_Handler")),
            (8, None),
            (9, None),
            (10, None),
            (11, Some("SVC_Handler")),
            (12, Some("DebugMon_Handler")),
            (13, None),
            (14, Some("PendSV_Handler")),
            (15, Some("SysTick_Handler")),
            (16, None),
            (17, None),
            (18, None),
        ];
        for (slot, name) in expected {
            assert_eq!(
                resolved_name(&planned, 0x1100 + (slot as u64) * 4),
                name,
                "slot {slot}"
            );
        }
    }

    fn two_tables_bytes() -> Vec<u8> {
        let mut flash = vec![0u8; 0x100];
        let words = [
            (0x00, 0x2000_1000u32),
            (0x04, 0x1041),
            (0x08, 0x1051),
            (0x0c, 0x1061),
            (0x10, 0x1081),
            (0x80, 0x2000_1000),
            (0x84, 0x1071),
            (0x88, 0x1061),
            (0x8c, 0x1091),
            (0x90, 0x1081),
        ];
        for (at, word) in words {
            flash[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        flash
    }

    #[test]
    fn slots_are_counted_across_every_table_and_the_first_table_names_reset() {
        let map = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, two_tables_bytes()).executable(true))
            .vector_table(VectorTable::cortex_m(0x1000))
            .vector_table(VectorTable::cortex_m(0x1080));
        let planned = plan(&map, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
        assert_eq!(resolved_name(&planned, 0x1040), Some("Reset_Handler"));
        assert_eq!(resolved_name(&planned, 0x1050), Some("NMI_Handler"));
        assert_eq!(
            resolved_name(&planned, 0x1060),
            None,
            "HardFault in table 1 and NMI in table 2 stay unnamed"
        );
        assert_eq!(
            resolved_name(&planned, 0x1070),
            None,
            "table 1 already claimed Reset_Handler"
        );
        assert_eq!(
            resolved_name(&planned, 0x1080),
            Some("MemManage_Handler"),
            "same slot number in both tables keeps its CMSIS name"
        );
        assert_eq!(resolved_name(&planned, 0x1090), Some("HardFault_Handler"));
        let mut entries = planned.entries.clone();
        entries.sort_unstable();
        assert_eq!(entries, vec![0x1040, 0x1050, 0x1060, 0x1070, 0x1080, 0x1090]);
    }

    #[test]
    fn explicit_entry_name_blocks_cmsis_name_collision_and_lets_second_table_claim_reset() {
        let map = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, two_tables_bytes()).executable(true))
            .entry(LoadEntry::new(0x1041).named("boot_reset"))
            .entry(LoadEntry::new(0x10a1).named("NMI_Handler"))
            .vector_table(VectorTable::cortex_m(0x1000))
            .vector_table(VectorTable::cortex_m(0x1080));
        let planned = plan(&map, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
        assert_eq!(resolved_name(&planned, 0x1040), Some("boot_reset"));
        assert_eq!(resolved_name(&planned, 0x1070), Some("Reset_Handler"));
        assert_eq!(resolved_name(&planned, 0x1050), None);
        assert_eq!(resolved_name(&planned, 0x10a0), Some("NMI_Handler"));
    }

    #[test]
    fn non_executable_backed_writable_ramfunc_and_big_endian_tables_harvest_handlers() {
        let mut table_bytes = Vec::new();
        for word in [0x2000_1000u32, 0x2001, 0x3001, 0, 0, 0, 0, 0x2009] {
            table_bytes.extend(word.to_be_bytes());
        }
        let map = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, table_bytes).writable(true))
            .region(LoadRegion::bytes(0x2000, [0u8; 0x40]).executable(true))
            .region(LoadRegion::zero_filled(0x3000, 0x40).executable(true))
            .vector_table(VectorTable::cortex_m(0x1000));
        let planned = plan(&map, false, 1, u64::from(u32::MAX), true, true, true).unwrap();
        assert_eq!(planned.entries, vec![0x2000, 0x3000, 0x2008]);
        assert_eq!(resolved_name(&planned, 0x2000), Some("Reset_Handler"));
        assert_eq!(resolved_name(&planned, 0x3000), Some("NMI_Handler"));
        assert_eq!(
            resolved_name(&planned, 0x2008),
            Some("SecureFault_Handler")
        );
    }

    #[test]
    fn boundary_slot_counts_two_and_max_are_accepted() {
        let mut flash = vec![0u8; (CORTEXM_MAX_SLOTS as usize) * 4 + 0x10];
        flash[0..4].copy_from_slice(&0x2000_1000u32.to_le_bytes());
        let code_at = 0x1000u32 + (CORTEXM_MAX_SLOTS * 4);
        for slot in 1..CORTEXM_MAX_SLOTS as usize {
            flash[slot * 4..slot * 4 + 4].copy_from_slice(&(code_at | 1).to_le_bytes());
        }
        let min_map = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, flash.clone()).executable(true))
            .vector_table(VectorTable::cortex_m_with_slots(0x1000, 2));
        let min_plan = plan(&min_map, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
        assert_eq!(min_plan.vector_table_spans, vec![(0x1000, 0x1008)]);

        let max_map = LoadMap::new()
            .region(LoadRegion::bytes(0x1000, flash).executable(true))
            .vector_table(VectorTable::cortex_m_with_slots(0x1000, CORTEXM_MAX_SLOTS));
        let max_plan = plan(&max_map, false, 1, u64::from(u32::MAX), true, true, false).unwrap();
        assert_eq!(
            max_plan.vector_table_spans,
            vec![(0x1000, 0x1000 + u64::from(CORTEXM_MAX_SLOTS) * 4)]
        );
    }

    #[test]
    fn refuses_invalid_vector_tables() {
        let flash = two_tables_bytes();
        let base = || {
            LoadMap::new()
                .region(LoadRegion::bytes(0x1000, flash.clone()).executable(true))
                .region(LoadRegion::zero_filled(0x2000, 0x100))
        };
        let mut even_slot1 = vec![0u8; 0x20];
        even_slot1[4..8].copy_from_slice(&0x1010u32.to_le_bytes());
        let mut nonexec_slot1 = vec![0u8; 0x20];
        nonexec_slot1[4..8].copy_from_slice(&0x2001u32.to_le_bytes());

        let cases = [
            (
                base()
                    .vector_table(VectorTable::cortex_m(0x1000))
                    .vector_table(VectorTable::cortex_m(0x1000)),
                "two vector tables start at 0x1000",
            ),
            (
                base().vector_table(VectorTable::cortex_m(0x1002)),
                "not aligned to 4",
            ),
            (
                base().vector_table(VectorTable::cortex_m(0x2000)),
                "outside every byte-backed region",
            ),
            (
                base().vector_table(VectorTable::cortex_m(0x3002)),
                "outside every byte-backed region",
            ),
            (
                base().vector_table(VectorTable::cortex_m_with_slots(0x1000, 1)),
                "states 1 slot, not 2 to 512",
            ),
            (
                base().vector_table(VectorTable::cortex_m_with_slots(0x1000, 513)),
                "states 513 slots, not 2 to 512",
            ),
            (
                base().vector_table(VectorTable::cortex_m_with_slots(0x10f0, 8)),
                "run past the end",
            ),
            (
                base().vector_table(VectorTable::cortex_m(0x1020)),
                "slot 1",
            ),
            (
                base().vector_table(VectorTable::cortex_m(0x10fc)),
                "before slot 1",
            ),
            (
                LoadMap::new()
                    .region(LoadRegion::bytes(0x1000, even_slot1).executable(true))
                    .vector_table(VectorTable::cortex_m(0x1000)),
                "slot 1",
            ),
            (
                LoadMap::new()
                    .region(LoadRegion::bytes(0x1000, nonexec_slot1).executable(true))
                    .region(LoadRegion::zero_filled(0x2000, 0x100))
                    .vector_table(VectorTable::cortex_m(0x1000)),
                "slot 1",
            ),
        ];
        for (map, expected) in cases {
            let err = refusal(&map);
            assert!(err.contains(expected), "{err:?} does not say {expected:?}");
        }
    }
}
