use std::cell::Cell;

use super::*;

fn dying_by_rescanning(
    data: &Funcdata,
    expanded: &[VarnodeId],
    root: VarnodeId,
) -> BTreeSet<VarnodeId> {
    let mut dying = BTreeSet::from([root]);
    let mut pending: Vec<VarnodeId> = expanded.iter().copied().filter(|&v| v != root).collect();
    loop {
        let before = pending.len();
        pending.retain(|&vn| {
            let dies = data.vbank().get(vn).is_some_and(|v| {
                !v.is_auto_live()
                    && v.descend_iter().all(|op| {
                        data.obank()
                            .get(op)
                            .and_then(|o| o.get_out())
                            .is_some_and(|out| dying.contains(&out))
                    })
            });
            if dies {
                dying.insert(vn);
            }
            !dies
        });
        if pending.len() == before {
            return dying;
        }
    }
}

#[test]
fn counting_live_readers_finds_the_values_a_rescan_finds() {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let (mut died, mut lived) = (0, 0);
    for _ in 0..300 {
        let (mut fd, anchor) = fixture_in(|_| {});
        let at = fd.obank().get(anchor).unwrap().get_addr().clone();
        let mut pool = vec![input(&mut fd, 4, 0x100), input(&mut fd, 4, 0x200)];
        for _ in 0..2 + rng.below(24) {
            let recent = pool.len().min(6) as u64;
            let a = pool[pool.len() - 1 - rng.below(recent) as usize];
            let b = pool[pool.len() - 1 - rng.below(recent) as usize];
            pool.push(insert(&mut fd, anchor, CPUI_INT_ADD, 4, &[a, b]));
        }
        let made = pool.split_off(2);
        for &vn in &made {
            if rng.below(16) == 0 {
                fd.vbank_mut().get_mut(vn).unwrap().set_auto_live_hold();
            }
            if rng.below(16) == 0 {
                let returns = fd.new_op(1, at.clone());
                set_op(&mut fd, returns, CPUI_RETURN, &[vn]);
                fd.op_insert_before(returns, anchor);
            }
        }
        let root = made[made.len() - 1];
        let mut expanded = Vec::new();
        for &vn in &made {
            if rng.below(12) != 0 {
                expanded.insert(rng.below(expanded.len() as u64 + 1) as usize, vn);
            }
            if rng.below(12) == 0 {
                expanded.push(vn);
            }
        }
        let mut tree = Tree::new(4, Method::Full);
        tree.expanded = expanded.clone();
        let dying = tree.dying(&fd, root);
        assert_eq!(dying, dying_by_rescanning(&fd, &expanded, root));
        died += dying.len() - 1;
        lived += expanded.iter().filter(|vn| !dying.contains(vn)).count();
    }
    assert!(died > 300, "{died} values die");
    assert!(lived > 300, "{lived} values live");
}

#[test]
fn a_chain_of_shared_values_is_asked_about_each_reader_once() {
    let length = 500u32;
    let listed: Vec<u32> = (1..=length).rev().chain(1..=length).collect();
    let (values, readers) = (Cell::new(0), Cell::new(0));
    let counted = &readers;
    let dying = dying_with(0, &listed, |value| {
        values.set(values.get() + 1);
        let outputs = [Some(value - 1), Some(0)].into_iter();
        Some(outputs.inspect(move |_| counted.set(counted.get() + 1)))
    });
    assert_eq!(dying.len(), length as usize + 1);
    assert_eq!(values.get(), length);
    assert_eq!(readers.get(), 2 * length);
}
