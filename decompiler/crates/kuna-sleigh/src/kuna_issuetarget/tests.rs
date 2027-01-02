//! Tests for the direct branch behind a counted delay group.

use kuna_base::space::{addrspace_flags, ConstantSpace, UniqueSpace};

use super::super::PcodeData;
use super::*;

type Place = (char, u64, u32);

struct Group {
    cache: PcodeCacher,
    constant: Rc<AddrSpace>,
    unique: Rc<AddrSpace>,
    register: Rc<AddrSpace>,
    code: Rc<AddrSpace>,
}

const T: Place = ('u', 0x100, 4);
const LOW: Place = ('u', 0x100, 3);

fn c(value: u64) -> Place {
    ('c', value, 4)
}

impl Group {
    /// An empty group in a space of `size`-byte addresses of `word`-byte units.
    fn new(size: u32, word: u32, big: bool) -> Group {
        let processor = |name, index, size, word| {
            Rc::new(AddrSpace::new(
                spacetype::IPTR_PROCESSOR, name, false, size, word, index, addrspace_flags::hasphysical, 1, 1,
            ))
        };
        Group {
            cache: PcodeCacher::new(),
            constant: Rc::new(ConstantSpace::new()),
            unique: Rc::new(UniqueSpace::new(1, 0, big)),
            register: processor("register", 2, 4, 1),
            code: processor("CODE", 3, size, word),
        }
    }

    fn place(&self, (kind, offset, size): Place) -> VarnodeData {
        let space = match kind {
            'c' => &self.constant,
            'u' => &self.unique,
            _ => &self.register,
        };
        VarnodeData { space: Some(Rc::clone(space)), offset, size }
    }

    fn op(&mut self, opc: OpCode, out: Option<Place>, ins: &[Place]) -> &mut Self {
        let invar = self.cache.allocate_varnodes(ins.len() as u32);
        for (i, &input) in ins.iter().enumerate() {
            self.cache.pool[invar + i] = self.place(input);
        }
        let outvar = out.map(|out| {
            let at = self.cache.allocate_varnodes(1);
            self.cache.pool[at] = self.place(out);
            at
        });
        self.cache.issued.push(PcodeData { outvar, invar: Some(invar), opc, isize: ins.len() as i32 });
        self
    }

    /// A conditional branch to label `id`, as the builder files it.
    fn edge(&mut self, id: u64) -> &mut Self {
        let input = self.cache.pool.len();
        self.cache.add_label_ref(input);
        self.op(CPUI_CBRANCH, None, &[('c', id, 4), ('r', 0, 1)])
    }

    fn label(&mut self, id: u32) -> &mut Self {
        self.cache.add_label(id);
        self
    }

    /// `T = next; T = T / 3; T = T + 1; T = T & 0xfffffe`.
    fn round(&mut self, next: u64) -> &mut Self {
        self.op(CPUI_COPY, Some(T), &[c(next)])
            .op(CPUI_INT_DIV, Some(T), &[T, c(3)])
            .op(CPUI_INT_ADD, Some(T), &[T, c(1)])
            .op(CPUI_INT_AND, Some(T), &[T, c(0xfffffe)])
    }

    /// Where the last operation branches, if directly. Everything else must
    /// come out as it went in.
    fn finish(&mut self) -> Option<(u64, u32)> {
        let shape = |cache: &PcodeCacher, n: usize| format!("{:?}", &cache.issued[..n]);
        let (count, pool) = (self.cache.issued.len(), self.cache.pool.clone());
        let (before, all) = (shape(&self.cache, count - 1), shape(&self.cache, count));
        finish(&mut self.cache, &self.code);
        assert_eq!(self.cache.issued.len(), count);
        assert_eq!(shape(&self.cache, count - 1), before);
        assert!(self.cache.pool[..pool.len()] == pool[..]);
        let last = &self.cache.issued[count - 1];
        if last.opc != CPUI_BRANCH {
            assert_eq!(shape(&self.cache, count), all);
            return None;
        }
        let to = &self.cache.pool[last.invar.unwrap()];
        assert!(Rc::ptr_eq(to.space.as_ref().unwrap(), &self.code) && last.isize == 1 && last.outvar.is_none());
        Some((to.offset, to.size))
    }
}

#[test]
fn a_rounded_end_becomes_a_direct_branch_in_bytes() {
    for (next, word) in [(0x28 * 3, 0x28), (0x29 * 3, 0x2a), (0xfffffd * 3, 0xfffffe)] {
        let mut g = Group::new(3, 3, false);
        assert_eq!(g.round(next).op(CPUI_BRANCHIND, None, &[LOW]).finish(), Some((word * 3, 3)), "{next:x}");
    }
}

/// The branch reads three bytes of a four-byte temporary.
#[test]
fn a_narrow_read_takes_the_bytes_the_space_puts_there() {
    for (big, read, expected) in [
        (false, ('u', 0x100, 2), 0x3344), (false, ('u', 0x101, 2), 0x2233), (false, ('u', 0x102, 2), 0x1122),
        (true, ('u', 0x100, 2), 0x1122), (true, ('u', 0x101, 2), 0x2233), (true, ('u', 0x102, 2), 0x3344),
    ] {
        let mut g = Group::new(4, 1, big);
        g.op(CPUI_COPY, Some(T), &[c(0x11223344)]).op(CPUI_BRANCHIND, None, &[read]);
        assert_eq!(g.finish(), Some((expected, 4)), "{big} {read:?}");
    }
    // Arithmetic wraps at the width of its result, not of the evaluator.
    let mut g = Group::new(4, 1, false);
    g.op(CPUI_INT_ADD, Some(T), &[c(0xffffffff), c(5)]).op(CPUI_BRANCHIND, None, &[T]);
    assert_eq!(g.finish(), Some((4, 4)));
}

#[test]
fn a_target_past_the_end_of_the_space_stays_indirect() {
    // Three-byte words behind a two-byte address: 0xffff is the last one.
    for (word, expected) in [(0xffff, Some((0xffff * 3, 2))), (0x10000, None), (0xffffffff, None)] {
        let mut g = Group::new(2, 3, false);
        g.op(CPUI_COPY, Some(T), &[c(word)]).op(CPUI_BRANCHIND, None, &[T]);
        assert_eq!(g.finish(), expected, "{word:x}");
    }
    let mut g = Group::new(8, 3, false);
    let wide = ('u', 0x100, 8);
    g.op(CPUI_COPY, Some(wide), &[('c', u64::MAX / 2, 8)]).op(CPUI_BRANCHIND, None, &[wide]);
    assert_eq!(g.finish(), None);
}

/// Labels of the group: 0 in front of the chain, 1 inside it, 2 at the branch and
/// 3 behind it. The edge comes first, or loops back from inside the group.
#[test]
fn only_an_edge_into_the_chain_or_to_the_branch_keeps_it_indirect() {
    for (label, direct) in [(0, true), (1, false), (2, false), (3, true)] {
        let mut g = Group::new(3, 3, false);
        g.edge(label).label(0).op(CPUI_COPY, Some(T), &[c(0x7b)]).label(1);
        g.op(CPUI_INT_DIV, Some(T), &[T, c(3)]).label(2).op(CPUI_BRANCHIND, None, &[LOW]).label(3);
        assert_eq!(g.finish().is_some(), direct, "label {label}");
    }
    // The branch's own label, from an edge behind which the target is set.
    let mut g = Group::new(3, 3, false);
    g.op(CPUI_COPY, Some(T), &[c(0x7b)]).edge(0).label(0).op(CPUI_BRANCHIND, None, &[LOW]);
    assert_eq!(g.finish(), None);
    // A loop closed before the chain starts, as a repeat closes its own.
    let mut g = Group::new(3, 3, false);
    g.label(0).op(CPUI_INT_SUB, Some(('u', 0x200, 2)), &[('u', 0x200, 2), ('c', 1, 2)]).edge(0);
    assert_eq!(g.round(0x29 * 3).op(CPUI_BRANCHIND, None, &[LOW]).finish(), Some((0x2a * 3, 3)));
    // An undefined label is an error later on, not an edge to anywhere.
    let mut g = Group::new(3, 3, false);
    assert!(g.edge(7).round(0x29 * 3).op(CPUI_BRANCHIND, None, &[LOW]).finish().is_some());
}

/// A backward edge can only come from in front of the branch, which ends the
/// group: it re-enters the chain with what the last pass left.
#[test]
fn a_backward_edge_into_the_chain_keeps_it_indirect() {
    let mut g = Group::new(3, 3, false);
    g.op(CPUI_COPY, Some(T), &[c(3)]).label(0).op(CPUI_INT_ADD, Some(T), &[T, c(3)]).edge(0);
    assert_eq!(g.op(CPUI_BRANCHIND, None, &[LOW]).finish(), None);
}

#[test]
fn anything_but_constants_in_a_straight_line_stays_indirect() {
    let register = ('r', 8, 4);
    let cases: [(&str, &dyn Fn(&mut Group)); 9] = [
        ("register", &|g| drop(g.op(CPUI_BRANCHIND, None, &[register]))),
        ("register in a temporary", &|g| drop(g.op(CPUI_COPY, Some(T), &[register]).op(CPUI_BRANCHIND, None, &[T]))),
        ("load", &|g| drop(g.op(CPUI_LOAD, Some(T), &[c(3), c(0x40)]).op(CPUI_BRANCHIND, None, &[T]))),
        ("user operation", &|g| drop(g.op(CPUI_CALLOTHER, Some(T), &[c(1)]).op(CPUI_BRANCHIND, None, &[T]))),
        ("never written", &|g| drop(g.op(CPUI_BRANCHIND, None, &[T]))),
        ("half overwritten", &|g| {
            g.op(CPUI_COPY, Some(T), &[c(0x1234)]).op(CPUI_COPY, Some(('u', 0x102, 1)), &[('c', 0, 1)]);
            g.op(CPUI_BRANCHIND, None, &[LOW]);
        }),
        ("wider than its writer", &|g| {
            g.op(CPUI_COPY, Some(('u', 0x100, 2)), &[('c', 0x1234, 2)]).op(CPUI_BRANCHIND, None, &[T]);
        }),
        ("division by zero", &|g| {
            g.op(CPUI_INT_DIV, Some(T), &[c(8), c(0)]).op(CPUI_BRANCHIND, None, &[T]);
        }),
        ("a store in between", &|g| {
            g.op(CPUI_COPY, Some(T), &[c(8)]).op(CPUI_STORE, None, &[c(3), c(0), c(0)]).op(CPUI_BRANCHIND, None, &[T]);
        }),
    ];
    for (what, build) in cases {
        let mut g = Group::new(3, 3, false);
        build(&mut g);
        assert_eq!(g.finish(), None, "{what}");
    }
    // Neither a return through such a temporary nor an earlier jump is this branch.
    let mut g = Group::new(3, 3, false);
    assert_eq!(g.round(0x7b).op(CPUI_RETURN, None, &[LOW]).finish(), None);
    let mut g = Group::new(3, 3, false);
    g.round(0x7b).op(CPUI_BRANCHIND, None, &[LOW]).op(CPUI_COPY, Some(register), &[c(1)]);
    assert_eq!(g.finish(), None);
}
