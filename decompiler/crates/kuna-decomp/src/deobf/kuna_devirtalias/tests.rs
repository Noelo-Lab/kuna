use kuna_num::opcodes::OpCode::*;

use super::super::kuna_symexpr::{ExprId, VarKind};
use super::*;

const GLOBAL: i128 = 0x9000;

struct WritableImage;

impl SymImage for WritableImage {
    fn read_bytes(&self, _addr: u64, _buf: &mut [u8]) -> bool {
        false
    }
    fn is_writable(&self, _addr: u64) -> bool {
        true
    }
}

struct Memory {
    arena: ExprArena,
    state: State,
    frame: VarId,
    p: Base,
    q: Base,
}

impl Memory {
    fn new() -> Self {
        let mut arena = ExprArena::new();
        let mut pointer = |offset| {
            let register = arena.var_of(VarKind::InitReg { offset }, 8, false);
            arena.as_var(register).expect("a variable")
        };
        let (frame, p, q) = (pointer(0x20), pointer(0x08), pointer(0x10));
        Memory { arena, state: State::new(false, (0x200, 0x216)), frame, p: Some(p), q: Some(q) }
    }

    fn read(&mut self, base: Base, offset: i128) -> ExprId {
        self.state.read_mem(&mut self.arena, &WritableImage, base, offset, 8)
    }

    fn store(&mut self, bases: &[Base], placed: Placed) {
        let rule = AliasRule { frame: self.frame, image: &WritableImage };
        rule.store(&mut self.state, &mut self.arena, bases.iter().copied(), placed);
    }

    fn unchanged_by(stored: impl Fn(&Memory) -> Vec<Base>) -> [bool; 4] {
        let mut m = Memory::new();
        let places = [(Some(m.frame), -8), (m.p, 0), (m.q, 0), (None, GLOBAL)];
        let before = places.map(|(base, offset)| m.read(base, offset));
        let bases = stored(&m);
        m.store(&bases, Placed::Exactly);
        let after = places.map(|(base, offset)| m.read(base, offset));
        std::array::from_fn(|i| before[i] == after[i])
    }

    fn survives_a_store_elsewhere(value: impl Fn(&mut ExprArena, ExprId) -> ExprId) -> bool {
        let mut m = Memory::new();
        let sp = m.arena.var_of(VarKind::InitReg { offset: 0x20 }, 8, false);
        let value = value(&mut m.arena, sp);
        let size = m.arena.size(value);
        m.state.write_mem(m.q, 0, value, size);
        m.store(&[m.p], Placed::Exactly);
        m.state.read_mem(&mut m.arena, &WritableImage, m.q, 0, size) == value
    }
}

#[test]
fn a_store_through_a_pointer_renames_only_what_other_pointers_read() {
    assert_eq!(Memory::unchanged_by(|m| vec![m.p]), [true, true, false, true]);
}

#[test]
fn a_store_into_the_frame_or_a_global_renames_nothing() {
    assert_eq!(Memory::unchanged_by(|m| vec![Some(m.frame)]), [true; 4]);
    assert_eq!(Memory::unchanged_by(|_| vec![None]), [true; 4]);
}

#[test]
fn a_store_through_one_of_two_pointers_renames_both() {
    assert_eq!(Memory::unchanged_by(|m| vec![m.p, m.q]), [true, false, false, true]);
}

#[test]
fn an_unplaced_store_renames_the_unread_bytes_of_its_own_base() {
    let mut m = Memory::new();
    let kept = m.read(m.p, 0);
    m.store(&[m.p], Placed::Somewhere);
    assert_eq!(m.read(m.p, 0), kept);
    let unread = m.arena.var_of(VarKind::InitMem { base: m.p, offset: 0x40 }, 8, false);
    assert_ne!(m.read(m.p, 0x40), unread);
}

#[test]
fn only_a_frame_address_survives_a_store_that_may_overwrite_it() {
    assert!(Memory::survives_a_store_elsewhere(|arena, sp| {
        let below = arena.cst(8, -0x20i64 as u64 as u128);
        arena.mk_bin(CPUI_INT_ADD, sp, below, 8)
    }));
    assert!(!Memory::survives_a_store_elsewhere(|arena, _| arena.cst(8, 1)));
}

#[test]
fn a_store_through_a_pointer_read_after_an_overwrite_may_reach_globals() {
    let mut m = Memory::new();
    m.store(&[m.p], Placed::Exactly);
    let global = m.read(None, GLOBAL);
    let read_back = m.read(m.q, 0);
    let through = m.arena.as_var(read_back);
    m.store(&[through], Placed::Exactly);
    assert_ne!(m.read(None, GLOBAL), global);
}

#[test]
fn sides_that_stored_differently_agree_only_on_what_neither_renamed() {
    let mut m = Memory::new();
    let other = m.state.clone();
    m.store(&[m.p], Placed::Exactly);
    let joined = m.state.region_epochs.joined(&other.region_epochs, &mut m.arena);
    assert_eq!([Some(m.frame), m.p, None].map(|base| joined.of(base)), [None; 3]);
    assert!(joined.of(m.q).is_some());
    assert_ne!(joined.of(m.q), m.state.region_epochs.of(m.q));
}

#[test]
fn a_call_ends_what_earlier_stores_renamed() {
    let mut m = Memory::new();
    m.store(&[m.p], Placed::Exactly);
    m.state.clobber_call(&WritableImage, 7, m.frame, Vec::new());
    assert_eq!(m.state.region_epochs, RegionEpochs::default());
    let read = m.read(m.q, 0);
    assert_eq!(m.arena.var_kind(read), Some(VarKind::CallOutputAt { epoch: 7, base: m.q, offset: 0 }));
}
