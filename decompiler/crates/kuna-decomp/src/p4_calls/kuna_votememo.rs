//! (kuna) The value walks the call votes repeat, remembered for one pass of
//! `build_localtypes`.
//!
//! Every vote `build_localtypes` folds reads the function through `&Funcdata`,
//! and the loop itself writes only a varnode's temporary type and its stop-up
//! flag, which no walk reads.  So inside that loop the data-flow graph and the
//! local scope are fixed, and a walk asked again for the same varnode returns
//! what it returned the first time: [`crate::kuna_protoorder::value_family`],
//! [`crate::kuna_protoorder::addresses_a_frame_object`], the frame regions the
//! aggregate test lays out and that test's answer.  At `-O0` one stack
//! variable's phi web is the family of every call it is passed to, and a
//! statement about a call's result asks for the same family three times.  The
//! memo is installed by [`begin`] and is gone when the loop ends, so a walk
//! outside it computes afresh.

use std::cell::RefCell;
use std::rc::Rc;

use crate::context::VarnodeId;
use crate::funcdata::Funcdata;
use crate::kuna_fasthash::FxHashMap;

/// A frame address the function takes, and where the region it opens ends.
pub(crate) type Regions = Rc<[(i64, Option<i64>)]>;

#[derive(Default)]
struct Memo {
    owner: usize,
    family: FxHashMap<VarnodeId, Rc<[VarnodeId]>>,
    frame: FxHashMap<VarnodeId, bool>,
    aggregate: FxHashMap<(VarnodeId, bool), bool>,
    regions: Option<Regions>,
}

thread_local! {
    static MEMO: RefCell<Option<Memo>> = const { RefCell::new(None) };
}

/// The memo of one pass over `data`, in place until it is dropped; the memo it
/// replaced, if any, is back in place then, also when the pass unwinds.
pub(crate) struct Pass(Option<Memo>);

impl Drop for Pass {
    fn drop(&mut self) {
        MEMO.with(|m| *m.borrow_mut() = self.0.take());
    }
}

/// Install an empty memo for `data`.
pub(crate) fn begin(data: &Funcdata) -> Pass {
    let owner = data as *const Funcdata as usize;
    Pass(MEMO.with(|m| m.borrow_mut().replace(Memo { owner, ..Memo::default() })))
}

fn with_memo<R>(data: &Funcdata, f: impl FnOnce(&mut Memo) -> R) -> Option<R> {
    let owner = data as *const Funcdata as usize;
    MEMO.with(|m| m.borrow_mut().as_mut().filter(|m| m.owner == owner).map(f))
}

/// `compute()`, or what it returned the last time it was asked for `vn`.
pub(crate) fn family(data: &Funcdata, vn: VarnodeId, compute: impl FnOnce() -> Vec<VarnodeId>) -> Vec<VarnodeId> {
    if let Some(Some(hit)) = with_memo(data, |m| m.family.get(&vn).cloned()) {
        return hit.to_vec();
    }
    let out = compute();
    with_memo(data, |m| m.family.insert(vn, Rc::from(out.as_slice())));
    out
}

/// `compute()`, or what it returned the last time it was asked for `vn`.
pub(crate) fn frame_object(data: &Funcdata, vn: VarnodeId, compute: impl FnOnce() -> bool) -> bool {
    if let Some(Some(hit)) = with_memo(data, |m| m.frame.get(&vn).copied()) {
        return hit;
    }
    let out = compute();
    with_memo(data, |m| m.frame.insert(vn, out));
    out
}

/// `compute()`, or what it returned the last time it was asked for `vn` and `word_ok`.
pub(crate) fn aggregate(data: &Funcdata, vn: VarnodeId, word_ok: bool, compute: impl FnOnce() -> bool) -> bool {
    if let Some(Some(hit)) = with_memo(data, |m| m.aggregate.get(&(vn, word_ok)).copied()) {
        return hit;
    }
    let out = compute();
    with_memo(data, |m| m.aggregate.insert((vn, word_ok), out));
    out
}

/// `compute()`, or what it returned the first time in this pass.
pub(crate) fn regions(data: &Funcdata, compute: impl FnOnce() -> Vec<(i64, Option<i64>)>) -> Regions {
    if let Some(Some(hit)) = with_memo(data, |m| m.regions.clone()) {
        return hit;
    }
    let out: Regions = Rc::from(compute());
    with_memo(data, |m| m.regions = Some(Rc::clone(&out)));
    out
}
