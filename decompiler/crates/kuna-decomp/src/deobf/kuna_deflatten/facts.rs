use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use kuna_base::address::calc_mask;

use super::bits::{Bits, Sealed};

const MAX_CAUSES: usize = 32;
const MAX_CHOICES: usize = 8;
const WIDEST: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Place {
    Register,
    Temporary,
    Frame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Loc {
    pub place: Place,
    pub at: i64,
    pub size: u8,
}

impl Loc {
    pub fn end(&self) -> i64 {
        self.at.saturating_add(self.size as i64)
    }

    pub fn overlaps(&self, other: Loc) -> bool {
        self.place == other.place && self.at < other.end() && other.at < self.end()
    }

    pub fn covers(&self, other: Loc) -> bool {
        self.place == other.place && self.at <= other.at && other.end() <= self.end()
    }
}

pub(super) type At = (u64, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Cause {
    Merge(Loc),
    Flag(At),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Val {
    Const(u64),
    FrameAddress(i64),
    SomeFrameAddress,
    DecidedBy(BTreeSet<Cause>),
    Unknown,
}

impl Val {
    pub fn points_into_frame(&self) -> bool {
        matches!(self, Val::FrameAddress(_) | Val::SomeFrameAddress)
    }

    pub fn is_constant(&self) -> bool {
        matches!(self, Val::Const(_))
    }

    pub fn causes(&self) -> Option<BTreeSet<Cause>> {
        match self {
            Val::Const(_) => Some(BTreeSet::new()),
            Val::DecidedBy(causes) => Some(causes.clone()),
            _ => None,
        }
    }

    pub fn decided_by(causes: BTreeSet<Cause>) -> Val {
        Val::DecidedBy(causes.into_iter().take(MAX_CAUSES).collect())
    }

    fn part(&self, skipped: i64, size: u8) -> Val {
        match self {
            Val::Const(c) => Val::Const(c >> (8 * skipped) & calc_mask(size as i32)),
            Val::FrameAddress(_) => Val::SomeFrameAddress,
            _ => self.clone(),
        }
    }

    fn joined(&self, other: &Val, loc: Loc) -> Val {
        if self == other {
            return self.clone();
        }
        if self.points_into_frame() || other.points_into_frame() {
            return Val::SomeFrameAddress;
        }
        match (self.causes(), other.causes()) {
            (Some(mut causes), Some(others)) => {
                causes.extend(others);
                causes.insert(Cause::Merge(loc));
                Val::decided_by(causes)
            }
            _ => Val::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Reads {
    settled: bool,
    other: bool,
    pub any: bool,
}

impl Reads {
    pub fn note(&mut self, settled: bool) {
        self.any = true;
        self.settled |= settled;
        self.other |= !settled;
    }

    pub fn only_for_dispatch(self) -> bool {
        self.settled && !self.other
    }

    fn joined(self, other: Reads) -> Reads {
        Reads {
            settled: self.settled && other.settled,
            other: self.other || other.other,
            any: self.any || other.any,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SetSinceDispatch {
    pub first: bool,
    pub second: bool,
}

impl SetSinceDispatch {
    fn joined(self, other: Self) -> Self {
        Self {
            first: self.first && other.first,
            second: self.second || other.second,
        }
    }
}

type Key = (Place, i64);
type Held<V> = (u8, V);
type Known = BTreeMap<Key, Held<Val>>;
type Page<V> = Vec<(Key, Held<V>)>;

const PAGE_BITS: u32 = 7;

fn page_of((place, at): Key) -> Key {
    (place, at >> PAGE_BITS)
}

mod directory;

use directory::Directory;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pages<V>([Directory<V>; 3]);

impl<V> Default for Pages<V> {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Directory::Empty))
    }
}

impl<V: Clone + PartialEq> Pages<V> {
    fn pages(&self) -> impl Iterator<Item = &Rc<Page<V>>> {
        self.0.iter().flat_map(|root| root.from(i64::MIN))
    }

    fn iter(&self) -> impl Iterator<Item = (&Key, &Held<V>)> {
        self.pages()
            .flat_map(|page| page.iter())
            .map(|(key, held)| (key, held))
    }

    fn range_from(&self, from: Key) -> impl Iterator<Item = (&Key, &Held<V>)> {
        let (place, number) = page_of(from);
        let roots = self.0[place as usize..].iter().enumerate();
        let pages =
            roots.flat_map(move |(i, root)| root.from(if i == 0 { number } else { i64::MIN }));
        let slots = pages.flat_map(move |page| {
            let first = page.partition_point(|slot| slot.0 < from);
            &page[first..]
        });
        slots.map(|(key, held)| (key, held))
    }

    fn overlapping(&self, loc: Loc) -> impl Iterator<Item = (Loc, &V)> {
        let first = loc.at.saturating_sub(WIDEST as i64 - 1);
        let end = loc.end();
        let root = &self.0[loc.place as usize];
        let pages = (first >> PAGE_BITS)..=(end.saturating_sub(1) >> PAGE_BITS);
        pages
            .filter_map(move |number| root.get(number))
            .flat_map(move |page| {
                let start = page.partition_point(|slot| slot.0 .1 < first);
                &page[start..]
            })
            .take_while(move |entry| entry.0 .1 < end)
            .map(|(key, held)| (loc_of((key, held)), &held.1))
            .filter(move |(held, _)| held.end() > loc.at)
    }

    fn get(&self, key: Key) -> Option<&Held<V>> {
        let (place, number) = page_of(key);
        let page = self.0[place as usize].get(number)?;
        let at = page.binary_search_by_key(&key, |slot| slot.0).ok()?;
        Some(&page[at].1)
    }

    fn insert(&mut self, key: Key, held: Held<V>) {
        let (place, number) = page_of(key);
        self.0[place as usize].edit(number, |page| {
            let page = Rc::make_mut(page);
            match page.binary_search_by_key(&key, |slot| slot.0) {
                Ok(at) => page[at].1 = held,
                Err(at) => page.insert(at, (key, held)),
            }
        });
    }

    fn remove(&mut self, key: Key) {
        let (place, number) = page_of(key);
        self.0[place as usize].edit(number, |page| {
            if let Ok(at) = page.binary_search_by_key(&key, |slot| slot.0) {
                Rc::make_mut(page).remove(at);
            }
        });
    }

    fn retain(&mut self, mut keep: impl FnMut(&Key, &Held<V>) -> bool) {
        let mut changed = Vec::new();
        for page in self.pages() {
            if !page.iter().all(|(key, held)| keep(key, held)) {
                let mut retained = page.as_ref().clone();
                retained.retain(|(key, held)| keep(key, held));
                changed.push((page_of(page[0].0), Rc::new(retained)));
            }
        }
        for ((place, number), retained) in changed {
            self.0[place as usize].edit(number, |page| *page = retained);
        }
    }

    fn forget_temporaries(&mut self) {
        self.0[Place::Temporary as usize] = Directory::Empty;
    }

    fn sharing(known: BTreeMap<Key, Held<V>>, old: &Self) -> Self {
        let mut split: BTreeMap<Key, Page<V>> = BTreeMap::new();
        for slot in known {
            split.entry(page_of(slot.0)).or_default().push(slot);
        }
        let mut pages = Self::default();
        for ((place, number), page) in split {
            let shared = match old.0[place as usize].get(number) {
                Some(held) if **held == page => Rc::clone(held),
                _ => Rc::new(page),
            };
            pages.0[place as usize].edit(number, |slot| *slot = shared);
        }
        pages
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Facts {
    known: Pages<Val>,
    bits: Pages<Sealed>,
    choices: Pages<Rc<Vec<u64>>>,
    frame_escaped: bool,
    pub aligned_below: Option<i64>,
    pub second_return: Reads,
    pub results_set: SetSinceDispatch,
}

fn loc_of<V>((&(place, at), (size, _)): (&Key, &Held<V>)) -> Loc {
    Loc {
        place,
        at,
        size: *size,
    }
}

fn cut_at(known: &Pages<Val>, bounds: &BTreeSet<Key>) -> Known {
    let mut pieces = Known::new();
    for entry in known.iter() {
        let (held, val) = (loc_of(entry), &entry.1 .1);
        let inner = (held.place, held.at + 1)..(held.place, held.end());
        let mut starts = vec![held.at];
        starts.extend(bounds.range(inner).map(|&(_, at)| at));
        if starts.len() == 1 {
            pieces.insert(*entry.0, entry.1.clone());
            continue;
        }
        let ends = starts[1..].iter().copied().chain([held.end()]);
        for (&start, end) in starts.iter().zip(ends) {
            let size = (end - start) as u8;
            pieces.insert((held.place, start), (size, val.part(start - held.at, size)));
        }
    }
    pieces
}

impl Facts {
    pub fn bits(&self, loc: Loc) -> Option<Rc<Bits>> {
        let (size, bits) = self.bits.get((loc.place, loc.at))?;
        let bits = bits.bits();
        match loc.size {
            wanted if wanted == *size => Some(Rc::clone(bits)),
            wanted if wanted < *size => Some(Rc::new(bits.within(calc_mask(wanted as i32)))),
            _ => None,
        }
    }

    pub fn set_bits(&mut self, loc: Loc, bits: Rc<Bits>) {
        self.forget_bits(loc);
        self.bits
            .insert((loc.place, loc.at), (loc.size, Sealed::new(bits)));
    }

    fn forget_bits(&mut self, loc: Loc) {
        let lost: Vec<Loc> = self.bits.overlapping(loc).map(|(held, _)| held).collect();
        for held in lost {
            self.bits.remove((held.place, held.at));
        }
    }

    pub fn choices(&self, loc: Loc) -> Option<Rc<Vec<u64>>> {
        let (size, choices) = self.choices.get((loc.place, loc.at))?;
        if *size == loc.size {
            return Some(Rc::clone(choices));
        }
        let low: BTreeSet<u64> = choices
            .iter()
            .map(|c| c & calc_mask(loc.size as i32))
            .collect();
        (loc.size < *size).then(|| Rc::new(low.into_iter().collect()))
    }

    pub fn set_choices(&mut self, loc: Loc, choices: Rc<Vec<u64>>) {
        self.forget_choices(loc);
        self.choices
            .insert((loc.place, loc.at), (loc.size, choices));
    }

    fn forget_choices(&mut self, loc: Loc) {
        let held = self.choices.overlapping(loc).map(|(held, _)| held);
        for held in held.collect::<Vec<Loc>>() {
            self.choices.remove((held.place, held.at));
        }
    }

    fn possible(&self, loc: Loc, val: &Val) -> Option<Rc<Vec<u64>>> {
        match val {
            Val::Const(c) => Some(Rc::new(vec![*c])),
            _ => self.choices(loc),
        }
    }

    pub fn forget_atoms_in(&mut self, sites: &[u64]) {
        self.bits.retain(|_, (_, bits)| !bits.set_in(sites));
    }

    pub fn forget_atoms_set_again(&mut self, at: At) {
        self.bits.retain(|_, (_, bits)| !bits.is_set_again(at));
    }

    pub fn read(&self, loc: Loc) -> Val {
        let (mut covered_to, mut gap) = (loc.at, false);
        let (mut constant, mut causes) = (0, BTreeSet::new());
        for (held, val) in self.known.overlapping(loc) {
            if held == loc {
                return val.clone();
            }
            if val.points_into_frame() {
                return Val::SomeFrameAddress;
            }
            if loc.size > WIDEST {
                continue;
            }
            gap |= held.at > covered_to;
            covered_to = held.end();
            let start = held.at.max(loc.at);
            let size = held.end().min(loc.end()) - start;
            match val.part(start - held.at, size as u8) {
                Val::Const(c) => constant |= c << (8 * (start - loc.at)),
                Val::DecidedBy(more) => causes.extend(more),
                _ => {}
            }
        }
        if gap || covered_to < loc.end() {
            Val::Unknown
        } else if causes.is_empty() {
            Val::Const(constant)
        } else {
            Val::decided_by(causes)
        }
    }

    pub fn write(&mut self, loc: Loc, val: Val) {
        self.forget_bits(loc);
        self.forget_choices(loc);
        let held = self.known.get((loc.place, loc.at));
        if held.is_some_and(|(size, held)| *size == loc.size && *held == val) {
            return;
        }
        let replaced: Vec<(Loc, Val)> = self
            .known
            .overlapping(loc)
            .map(|(held, val)| (held, val.clone()))
            .collect();
        for (held, val) in replaced {
            self.known.remove((held.place, held.at));
            let covered = loc.at <= held.at && held.end() <= loc.end();
            if val.points_into_frame() {
                self.frame_escaped |= !covered;
                continue;
            }
            for (start, end) in [(held.at, loc.at), (loc.end(), held.end())] {
                if start >= held.at && start < end {
                    let size = (end - start) as u8;
                    let rest = val.part(start - held.at, size);
                    self.known.insert((held.place, start), (size, rest));
                }
            }
        }
        if val == Val::Unknown {
            return;
        }
        if loc.size > WIDEST {
            self.frame_escaped |= val.points_into_frame();
            return;
        }
        self.known.insert((loc.place, loc.at), (loc.size, val));
    }

    pub fn frame_escaped(&self) -> bool {
        self.frame_escaped
    }

    pub fn frame_holds_its_own_address(&self, from: i64) -> bool {
        let mut held = self.known.range_from((Place::Frame, from));
        held.any(|(_, (_, val))| val.points_into_frame())
    }

    pub fn let_frame_escape(&mut self) {
        self.frame_escaped = true;
    }

    pub fn forget(&mut self, mut lost: impl FnMut(Loc) -> bool) {
        let mut pointer_lost = false;
        self.known.retain(|key, held| {
            let drop = lost(loc_of((key, held)));
            pointer_lost |= drop && key.0 == Place::Frame && held.1.points_into_frame();
            !drop
        });
        self.bits.retain(|key, held| !lost(loc_of((key, held))));
        self.choices.retain(|key, held| !lost(loc_of((key, held))));
        self.frame_escaped |= pointer_lost;
    }

    pub fn end_frames_below(&mut self, top: i64) {
        let ended = |key: &Key| key.0 == Place::Frame && key.1 < top;
        self.known.retain(|key, _| !ended(key));
        self.bits.retain(|key, _| !ended(key));
        self.choices.retain(|key, _| !ended(key));
    }

    pub fn forget_frame(&mut self) {
        self.forget(|loc| loc.place == Place::Frame);
    }

    pub fn forget_temporaries(&mut self) {
        self.known.forget_temporaries();
        self.bits.forget_temporaries();
        self.choices.forget_temporaries();
    }

    #[cfg(test)]
    pub(super) fn pages(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let pages = self.known.pages();
        pages.map(|page| (Rc::as_ptr(page) as usize, page.len()))
    }

    pub fn join(&mut self, other: &Facts) -> bool {
        let mut bounds = BTreeSet::new();
        for loc in self.known.iter().chain(other.known.iter()).map(loc_of) {
            bounds.extend([(loc.place, loc.at), (loc.place, loc.end())]);
        }
        let (mine, theirs) = (cut_at(&self.known, &bounds), cut_at(&other.known, &bounds));
        let (mut joined, mut choices) = (Known::new(), BTreeMap::new());
        for (key, entry) in mine
            .iter()
            .chain(theirs.iter().filter(|e| !mine.contains_key(e.0)))
        {
            let loc = loc_of((key, entry));
            let val = |side: &Known| side.get(key).map_or(Val::Unknown, |held| held.1.clone());
            let (ours, others) = (val(&mine), val(&theirs));
            let val = ours.joined(&others, loc);
            if let Val::DecidedBy(_) = val {
                let possible = self.possible(loc, &ours).zip(other.possible(loc, &others));
                let all: Option<BTreeSet<u64>> =
                    possible.map(|(a, b)| a.iter().chain(b.iter()).copied().collect());
                if let Some(all) = all.filter(|all| all.len() <= MAX_CHOICES) {
                    choices.insert(*key, (loc.size, Rc::new(all.into_iter().collect())));
                }
            }
            if val != Val::Unknown {
                joined.insert(*key, (loc.size, val));
            }
        }
        let mut bits = self.bits.clone();
        bits.retain(|key, held| other.bits.get(*key) == Some(held));
        let joined = Facts {
            known: Pages::sharing(joined, &self.known),
            bits,
            choices: Pages::sharing(choices, &self.choices),
            frame_escaped: self.frame_escaped || other.frame_escaped,
            aligned_below: self.aligned_below.max(other.aligned_below),
            second_return: self.second_return.joined(other.second_return),
            results_set: self.results_set.joined(other.results_set),
        };
        let changed = joined != *self;
        *self = joined;
        changed
    }
}

#[cfg(test)]
mod tests;
