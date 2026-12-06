//! (kuna) Cortex-M vector tables whose address the caller states, as a memory
//! map does for a headerless image: the handlers such a table holds, by slot.
//!
//! A stated table needs no signature search. The harvest reuses the ELF
//! oracle's `harvest_vector_slots` loop with the `cortexmvectors` relocation
//! relaxation, so a table that lies above its handlers is not cut short, and
//! bounds an unstated scan to the architectural 512-slot limit.

/// The most slots a Cortex-M vector table may hold: the initial stack pointer,
/// 15 system exceptions, and 496 interrupts.
pub const CORTEXM_MAX_SLOTS: u32 = 512;

/// The result of harvesting a caller-stated Cortex-M vector table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarvestedTable {
    /// Accepted `(slot, target)` pairs in table order.
    pub handlers: Vec<(usize, u64)>,
    /// Number of 4-byte slots consumed by the table, counting word 0.
    pub slots: usize,
}

/// Harvest the Cortex-M vector table whose first word (the initial stack
/// pointer) is `data[0..4]` at `address`. A handler is an odd word whose even
/// target `in_exec` accepts and that does not fall inside the table itself:
/// with `slots`, targets inside `[address, address + slots * 4)` are rejected;
/// without `slots`, targets inside `[address, vma + 4)` (word 0, earlier slots,
/// or the current slot) are rejected.
///
/// Without `slots`, the walk reads up to [`CORTEXM_MAX_SLOTS`] slots within
/// `data` and stops at the first word that is neither zero nor a handler, or
/// where the lowest handler at or above `address` starts. With `slots`, the
/// loop reads that many slots (bounded by `data`), skips non-handler words,
/// and ignores the start-of-code stop; callers validating `slots` against
/// `2..=CORTEXM_MAX_SLOTS` enforce that range before calling.
pub fn harvest_cortexm_table(
    address: u64,
    data: &[u8],
    little_endian: bool,
    in_exec: &dyn Fn(u64) -> bool,
    slots: Option<u32>,
) -> HarvestedTable {
    let (max_slots, fixed_slots) = match slots {
        Some(count) => (count as usize, true),
        None => (CORTEXM_MAX_SLOTS as usize, false),
    };
    let (handlers, consumed) = super::harvest_vector_slot_targets(
        address,
        data,
        little_endian,
        in_exec,
        true,
        max_slots,
        fixed_slots,
        true,
    );
    HarvestedTable {
        handlers,
        slots: consumed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table_le(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn table_be(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    fn in_flash(target: u64) -> bool {
        (0x0800_0000..0x0800_1000).contains(&target)
    }

    #[test]
    fn a_stated_count_reads_exactly_that_many_slots() {
        let data = table_le(&[
            0x2000_4000,
            0x0800_0101,
            0x1234_5678,
            0x0800_0111,
            0x0800_0121,
        ]);
        let all = harvest_cortexm_table(0x0800_0000, &data, true, &in_flash, None);
        assert_eq!(all.handlers, vec![(1, 0x0800_0100)]);
        assert_eq!(all.slots, 2);

        let four = harvest_cortexm_table(0x0800_0000, &data, true, &in_flash, Some(4));
        assert_eq!(four.handlers, vec![(1, 0x0800_0100), (3, 0x0800_0110)]);
        assert_eq!(four.slots, 4);
    }

    #[test]
    fn a_table_above_its_handlers_is_not_cut_short() {
        let data = table_le(&[0x2000_4000, 0x0800_0101, 0, 0x0800_0111]);
        let table = harvest_cortexm_table(0x0800_0800, &data, true, &in_flash, None);
        assert_eq!(table.handlers, vec![(1, 0x0800_0100), (3, 0x0800_0110)]);
        assert_eq!(table.slots, 4);
    }

    #[test]
    fn mixed_below_and_above_handlers_still_stop_at_code_after_table() {
        let data = table_le(&[
            0x2000_4000,
            0x0800_0101,
            0x0800_0811,
            0,
            0x0800_0821,
        ]);
        let table = harvest_cortexm_table(0x0800_0800, &data, true, &in_flash, None);
        assert_eq!(table.handlers, vec![(1, 0x0800_0100), (2, 0x0800_0810)]);
        assert_eq!(table.slots, 4);
    }

    #[test]
    fn intra_table_targets_past_header_are_rejected() {
        let data = table_le(&[
            0x2000_4000,
            0x0800_0101,
            0x0800_0009,
            0x0800_0011,
            0x0800_0111,
        ]);
        let unstated = harvest_cortexm_table(0x0800_0000, &data, true, &in_flash, None);
        assert_eq!(unstated.handlers, vec![(1, 0x0800_0100)]);
        assert_eq!(unstated.slots, 2);

        let stated = harvest_cortexm_table(0x0800_0000, &data, true, &in_flash, Some(5));
        assert_eq!(stated.handlers, vec![(1, 0x0800_0100), (4, 0x0800_0110)]);
        assert_eq!(stated.slots, 5);
    }

    #[test]
    fn boundary_slot_counts_two_and_max_work() {
        let mut words = vec![0x2000_4000u32];
        words.resize(CORTEXM_MAX_SLOTS as usize + 8, 0x0800_0f01);
        let data = table_le(&words);

        let two = harvest_cortexm_table(0x0800_0000, &data, true, &in_flash, Some(2));
        assert_eq!(two.handlers, vec![(1, 0x0800_0f00)]);
        assert_eq!(two.slots, 2);

        let unstated = harvest_cortexm_table(0x0800_0000, &data, true, &in_flash, None);
        assert_eq!(unstated.handlers.len(), CORTEXM_MAX_SLOTS as usize - 1);
        assert_eq!(unstated.slots, CORTEXM_MAX_SLOTS as usize);

        let max = harvest_cortexm_table(
            0x0800_0000,
            &data,
            true,
            &in_flash,
            Some(CORTEXM_MAX_SLOTS),
        );
        assert_eq!(max.handlers.len(), CORTEXM_MAX_SLOTS as usize - 1);
        assert_eq!(max.slots, CORTEXM_MAX_SLOTS as usize);
    }

    #[test]
    fn big_endian_words_are_decoded_in_big_endian_order() {
        let data = table_be(&[0x2000_4000, 0x0800_0101, 0, 0x0800_0111]);
        let table = harvest_cortexm_table(0x0800_0000, &data, false, &in_flash, None);
        assert_eq!(table.handlers, vec![(1, 0x0800_0100), (3, 0x0800_0110)]);
    }

    #[test]
    fn zero_based_table_stops_at_lowest_handler_and_rejects_header_pointers() {
        let in_zero_flash = |target: u64| target < 0x100;
        let data = table_le(&[
            0x2000_4000,
            0x0000_0011,
            0x0000_0015,
            0,
            0x0000_0019,
        ]);
        let table = harvest_cortexm_table(0, &data, true, &in_zero_flash, None);
        assert_eq!(table.handlers, vec![(1, 0x10), (2, 0x14)]);
        assert_eq!(table.slots, 4);

        let bad_reset = table_le(&[0x2000_4000, 0x0000_0001, 0x0000_0015]);
        assert!(harvest_cortexm_table(0, &bad_reset, true, &in_zero_flash, None)
            .handlers
            .is_empty());

        let flag_slot = table_le(&[0x2000_4000, 0x0000_0021, 0x0000_0001, 0x0000_0025]);
        let unstated = harvest_cortexm_table(0, &flag_slot, true, &in_zero_flash, None);
        assert_eq!(unstated.handlers, vec![(1, 0x20)]);
        assert_eq!(unstated.slots, 2);
        let stated = harvest_cortexm_table(0, &flag_slot, true, &in_zero_flash, Some(4));
        assert_eq!(stated.handlers, vec![(1, 0x20), (3, 0x24)]);
    }

    #[test]
    fn truncated_and_invalid_slot1_inputs_do_not_panic() {
        let short = [0u8; 7];
        assert!(harvest_cortexm_table(0x0800_0000, &short, true, &in_flash, None)
            .handlers
            .is_empty());
        assert!(harvest_cortexm_table(0x0800_0000, &short, true, &in_flash, Some(2))
            .handlers
            .is_empty());

        for bad_slot1 in [0u32, 0x0800_0100, 0x2000_0101] {
            let data = table_le(&[0x2000_4000, bad_slot1, 0x0800_0101]);
            let table = harvest_cortexm_table(0x0800_0000, &data, true, &in_flash, None);
            assert_ne!(table.handlers.first().map(|&(slot, _)| slot), Some(1));
        }
    }
}
