//! Tests for the ledger of guard bytes.

use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;

use super::*;

struct NoImage;
impl LoadImage for NoImage {
    fn get_file_name(&self) -> &str {
        "none"
    }
    fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
        Err(kuna_base::error::KunaError::data_unavail("none"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

/// A function is named once to set the byte above its result, and the caller once to
/// read it. A byte that is lost stays lost, so this ends, also for one that returns the
/// result of its own call.
#[test]
fn a_result_byte_is_asked_for_once_and_lost_once() {
    let mut arch = Architecture::new("test:LE:32", Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())));
    let (callee, caller) = ((1, 0x10), (1, 0x20));
    let ledger = &mut arch.kuna_callguards;
    ledger.given.insert(callee, Default::default());
    ledger.callers.insert(callee, BTreeSet::from([caller]));
    let mut wanted = Results::default();
    wanted[0] = true;
    ledger.taken.insert(caller, BTreeMap::from([(callee, Results::default())]));
    ledger.wanted.insert(callee, wanted);
    ledger.changed.insert(callee);
    assert_eq!(due(&mut arch), BTreeSet::from([callee]));
    for (sets, named) in [(true, true), (true, false), (false, true), (true, false), (false, false)] {
        let ledger = &mut arch.kuna_callguards;
        if ledger.gives(callee)[0] && !sets {
            ledger.lost.insert(callee, wanted);
        }
        ledger.given.insert(callee, (wanted, if sets { wanted } else { Results::default() }));
        ledger.changed.insert(callee);
        assert_eq!(due(&mut arch), if named { BTreeSet::from([caller]) } else { BTreeSet::new() }, "{sets}");
    }
}

/// A caller is named once for each change of what its callee reads, whether its
/// redo is kept or not, and a function that calls itself is a caller too.
#[test]
fn a_caller_is_named_once_for_each_change() {
    let mut arch = Architecture::new("test:LE:32", Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())));
    let (callee, caller, other) = ((1, 0x10), (1, 0x20), (1, 0x30));
    let state = |arch: &mut Architecture, guards: Guards| {
        arch.kuna_callguards.needs.insert(callee, guards);
        arch.kuna_callguards.changed.insert(callee);
    };
    for own in [callee, caller] {
        arch.kuna_callguards.set.insert(own, BTreeMap::from([(callee, [false; 3])]));
        arch.kuna_callguards.callers.entry(callee).or_default().insert(own);
    }
    arch.kuna_callguards.set.insert(other, BTreeMap::new());
    assert!(due(&mut arch).is_empty());
    for guards in [[false, true, false], [true, true, false]] {
        state(&mut arch, guards);
        assert_eq!(due(&mut arch), BTreeSet::from([callee, caller]));
        state(&mut arch, guards);
        assert!(due(&mut arch).is_empty(), "named again without a change");
    }
}
