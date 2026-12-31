use std::collections::HashMap;

use super::*;

const TREES_CHECKED: usize = 60;

impl Sample {
    fn byte_at(&mut self, whole: VarnodeId, skipped: u64) -> VarnodeId {
        let skipped = self.fd.new_constant(4, skipped);
        insert(
            &mut self.fd,
            self.anchor,
            CPUI_SUBPIECE,
            1,
            &[whole, skipped],
        )
    }

    fn on_every_input(&self, root: VarnodeId) -> Vec<u64> {
        let whole = self.vars[0];
        (0..0x1_0000)
            .map(|value| evaluate_memo(&self.fd, root, &[(whole, value)], &mut HashMap::new()))
            .collect()
    }

    fn last_phase(&mut self, root: VarnodeId) -> bool {
        self.fd.kuna_mba_rewrote = true;
        let op = self.fd.vbank().get(root).unwrap().get_def().unwrap();
        RuleMba::last("analysis").apply_op(op, &mut self.fd) == 1
    }
}

#[test]
fn a_byte_is_the_low_part_of_a_shift_by_its_own_distance_only() {
    for (distance, skipped, joins) in [(8, 1, true), (4, 1, false), (8, 0, false)] {
        let mut s = Sample::new(2, 1);
        let whole = s.vars[0];
        let shifted = s.shift(CPUI_INT_RIGHT, whole, distance);
        let sum = s.op(CPUI_INT_ADD, &[whole, shifted]);
        let (minus_one, one) = (s.fd.new_constant(2, 0xffff), s.fd.new_constant(2, 1));
        let high = s.op(CPUI_INT_ADD, &[sum, minus_one]);
        let high = s.op(CPUI_INT_OR, &[high, one]);
        let (low, piece) = (s.byte_at(whole, 0), s.byte_at(whole, skipped));
        let parity = s.byte_op(CPUI_INT_XOR, &[low, piece]);
        let (minus_one, one) = (s.fd.new_constant(1, 0xff), s.fd.new_constant(1, 1));
        let parity = s.byte_op(CPUI_INT_ADD, &[parity, minus_one]);
        let parity = s.byte_op(CPUI_INT_AND, &[parity, one]);
        let parity = s.op(CPUI_INT_ZEXT, &[parity]);
        let root = s.op(CPUI_INT_ADD, &[high, parity]);
        let before = s.on_every_input(root);
        s.last_phase(root);
        assert_eq!(s.on_every_input(root), before);
        let text = s.show_any(root);
        let is_the_sum = text == "CPUI_COPY(CPUI_INT_ADD(a, CPUI_INT_RIGHT(a, #8)))";
        assert_eq!(is_the_sum, joins, "{distance} {skipped} {text}");
    }
}

fn random_tree_over_pieces(rng: &mut Rng) -> (Sample, VarnodeId) {
    let codes = [
        CPUI_INT_AND,
        CPUI_INT_OR,
        CPUI_INT_XOR,
        CPUI_INT_ADD,
        CPUI_INT_SUB,
    ];
    let mut s = Sample::new(2, 1);
    let whole = s.vars[0];
    let shifted = s.shift(CPUI_INT_RIGHT, whole, 8);
    let mut bytes = vec![s.byte_at(whole, 0), s.byte_at(whole, 1)];
    let mut words = vec![whole, shifted];
    for (width, values) in [(1, &mut bytes), (2, &mut words)] {
        for _ in 0..3 {
            let a = values[values.len() - 1];
            let b = match rng.below(3) {
                0 => s.fd.new_constant(
                    width,
                    calc_mask(width) - [0, 1, 0xfe][rng.below(3) as usize],
                ),
                _ => values[rng.below(values.len() as u64) as usize],
            };
            let code = codes[rng.below(5) as usize];
            values.push(insert(&mut s.fd, s.anchor, code, width, &[a, b]));
        }
    }
    let extended = s.op(CPUI_INT_ZEXT, &[bytes[bytes.len() - 1]]);
    let root = s.op(
        codes[rng.below(5) as usize],
        &[words[words.len() - 1], extended],
    );
    (s, root)
}

#[test]
fn trees_over_a_value_its_shift_and_its_bytes_keep_their_value() {
    let mut checked = 0;
    for round in 1..=4_000u64 {
        let seed = round.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let (mut s, root) = random_tree_over_pieces(&mut Rng(seed));
        if !s.last_phase(root) {
            continue;
        }
        let (kept, same_root) = random_tree_over_pieces(&mut Rng(seed));
        assert_eq!(
            s.on_every_input(root),
            kept.on_every_input(same_root),
            "{} became {}",
            kept.show_any(same_root),
            s.show_any(root)
        );
        checked += 1;
        if checked == TREES_CHECKED {
            return;
        }
    }
    panic!("{checked} trees rewritten");
}
