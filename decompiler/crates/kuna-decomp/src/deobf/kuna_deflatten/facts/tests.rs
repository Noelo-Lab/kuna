use super::*;

struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }

    fn key(&mut self) -> Key {
        let places = [Place::Register, Place::Temporary, Place::Frame];
        let place = places[self.below(3) as usize];
        (place, self.below(640) as i64 - 320)
    }
}

fn listed<'a>(entries: impl Iterator<Item = (&'a Key, &'a Held<Val>)>) -> Vec<(Key, Held<Val>)> {
    entries.map(|(&key, held)| (key, held.clone())).collect()
}

fn slot(at: i64, size: u8) -> Loc {
    Loc {
        place: Place::Frame,
        at,
        size,
    }
}

#[test]
fn pages_answer_like_one_map() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut pages, mut plain) = (Pages::default(), Known::new());
    let mut snapshots = Vec::new();
    for step in 0..3000 {
        let key = random.key();
        match random.below(8) {
            0..=3 => {
                let held = (1, Val::Const(step));
                pages.insert(key, held.clone());
                plain.insert(key, held);
            }
            4 | 5 => {
                pages.remove(key);
                plain.remove(&key);
            }
            6 => {
                let lost = key.1..key.1 + 40;
                pages.retain(|key, _| !lost.contains(&key.1));
                plain.retain(|key, _| !lost.contains(&key.1));
            }
            _ => {
                pages = Pages::sharing(plain.clone(), &pages);
                snapshots.push((pages.clone(), plain.clone()));
            }
        }
        let probe = random.key();
        assert_eq!(pages.get(probe), plain.get(&probe));
        assert_eq!(
            listed(pages.range_from(probe)),
            listed(plain.range(probe..))
        );
        assert_eq!(listed(pages.iter()), listed(plain.iter()));
        assert_eq!(pages, Pages::sharing(plain.clone(), &Pages::default()));
    }
    for (pages, plain) in snapshots {
        assert_eq!(listed(pages.iter()), listed(plain.iter()));
    }
}

#[test]
fn a_slot_is_found_from_the_page_after_it() {
    for start in [124, -4, -132] {
        let mut facts = Facts::default();
        facts.write(slot(start, 8), Val::Const(0x1122_3344_5566_7788));
        assert_eq!(facts.read(slot(start + 4, 4)), Val::Const(0x1122_3344));
        facts.write(slot(start + 6, 2), Val::Const(0));
        let left = Val::Const(0x3344_5566_7788);
        assert_eq!(facts.read(slot(start, 8)), left);
    }
}

#[test]
fn only_a_page_that_changes_is_copied() {
    let mut facts = Facts::default();
    for number in 0..64 {
        facts.write(slot(8 * number, 8), Val::Const(1));
    }
    let before: Vec<_> = facts.pages().collect();
    let mut other = facts.clone();
    other.write(slot(0, 8), Val::Const(1));
    assert_eq!(other.pages().collect::<Vec<_>>(), before);
    other.write(slot(8 * 63, 8), Val::Const(2));
    assert!(facts.join(&other));
    let after: Vec<_> = facts.pages().collect();
    assert_eq!(after.len(), 4);
    assert_eq!(after[..3], before[..3]);
    assert_ne!(after[3], before[3]);
    assert!(matches!(facts.read(slot(8 * 63, 8)), Val::DecidedBy(_)));
}

#[test]
fn page_order_survives_sparse_writes_and_temporary_resets() {
    let places = [Place::Register, Place::Temporary, Place::Frame];
    let mut random = Random(0x243f_6a88_85a3_08d3);
    let mut pages = Pages::default();
    let mut plain = Known::new();
    for at in [i64::MAX, 0, i64::MIN, -1, 128, -128, -129] {
        for place in places {
            let key = (place, at);
            pages.insert(key, (1, Val::Const(1)));
            plain.insert(key, (1, Val::Const(1)));
        }
    }
    for i in 0..512 {
        let place = places[random.below(3) as usize];
        let key = (place, random.below(u64::MAX) as i64);
        pages.insert(key, (1, Val::Const(i)));
        plain.insert(key, (1, Val::Const(i)));
        assert_eq!(pages.get(key), plain.get(&key));
        assert_eq!(listed(pages.range_from(key)), listed(plain.range(key..)));
    }
    let snapshot = pages.clone();
    assert_eq!(snapshot, Pages::sharing(plain.clone(), &Pages::default()));
    pages.forget_temporaries();
    assert_eq!(listed(snapshot.iter()), listed(plain.iter()));
    plain.retain(|&(place, _), _| place != Place::Temporary);
    assert_eq!(listed(pages.iter()), listed(plain.iter()));
    for key in plain.keys().copied().rev() {
        pages.remove(key);
        assert!(pages.get(key).is_none());
    }
    assert_eq!(pages, Pages::default());
}

#[test]
fn sparse_store_snapshots_share_the_page_index() {
    fn count(root: &Directory<Val>, seen: &mut BTreeSet<usize>) {
        if let Directory::Fork { children, .. } = root {
            if seen.insert(Rc::as_ptr(children) as usize) {
                for child in children.iter() {
                    count(child, seen);
                }
            }
        }
    }

    const STORES: usize = 1024;
    let mut facts = Facts::default();
    let mut snapshots = Vec::new();
    for i in 1..=STORES {
        facts.write(slot(-(i as i64) << PAGE_BITS, 8), Val::Const(i as u64));
        snapshots.push(facts.clone());
    }
    let mut seen = BTreeSet::new();
    for (i, snapshot) in snapshots.iter().enumerate() {
        count(&snapshot.known.0[Place::Frame as usize], &mut seen);
        let at = -((i + 1) as i64) << PAGE_BITS;
        assert_eq!(snapshot.read(slot(at, 8)), Val::Const((i + 1) as u64));
        assert_eq!(snapshot.read(slot(at - (1 << PAGE_BITS), 8)), Val::Unknown);
    }
    // A dense run of 2^k page numbers needs at most k new forks per write.
    assert!(seen.len() <= STORES * STORES.ilog2() as usize);
}
