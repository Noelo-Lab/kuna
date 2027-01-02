//! Tests for the uses of a result.

use kuna_base::error::{KunaError, KunaResult};
use kuna_base::space::AddrSpace;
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
        Err(KunaError::data_unavail("none"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

const A0: Place = (4, 0, 4);
const A1: Place = (4, 8, 4);

fn passed(callee: Key, at: Place) -> Sinks {
    Sinks::from([Sink::Argument(callee, at)])
}

fn architecture() -> Architecture {
    Architecture::new("test:LE:32", Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())))
}

fn register(offset: uintb) -> Address {
    let flags = kuna_base::space::addrspace_flags::hasphysical;
    let space = AddrSpace::new(spacetype::IPTR_PROCESSOR, "register", false, 4, 1, 4, flags, 1, 1);
    Address::new(std::rc::Rc::new(space), offset)
}

fn read(callee: Key, site: uintb, at: &Address, sinks: Sinks) -> Read {
    Read { callee, site: Some(site), addr: at.clone(), size: 4, second: None, sinks }
}

/// Two calls of one function, and what the first and the second leave behind them.
/// Returns the calls whose result is found unused.
fn sites_unused(reads: Vec<Read>) -> (Architecture, Vec<uintb>) {
    let (own, f, g) = ((3, 0x10), (3, 0x20), (3, 0x30));
    let mut arch = architecture();
    for function in [own, f, g] {
        arch.kuna_voidret.returns.insert(function, Returns::Void);
        arch.kuna_liveresults.parameters.insert(function, Vec::new());
    }
    arch.kuna_liveresults.callees.insert(own, BTreeSet::from([f, g]));
    arch.kuna_liveresults.results.insert(own, reads);
    unused(&mut arch);
    let sites = arch.kuna_liveresults.unused.get(&own).map_or(Vec::new(), |u| u.sites.keys().map(|k| k.0).collect());
    (arch, sites)
}

/// Each call of the same function stands for itself: the result of one can be used, go
/// somewhere unknown or be in another register, and only the one that is proved unused
/// is taken out.
#[test]
fn a_result_is_unused_for_its_own_call_and_register() {
    let (f, g) = ((3, 0x20), (3, 0x30));
    let (a0, a1) = (register(0), register(8));
    for other in [Sink::Used, Sink::Unknown, Sink::Argument((3, 0x99), A0)] {
        let reads = vec![read(f, 1, &a0, passed(g, A0)), read(f, 2, &a1, Sinks::from([other.clone()]))];
        let (arch, sites) = sites_unused(reads);
        assert_eq!(sites, [1], "{other:?}");
        let unused = &arch.kuna_liveresults.unused[&(3, 0x10)];
        assert_eq!(unused.sites[&(1, f)], (a0.clone(), 4), "{other:?}");
        // The other call still asks for a result.
        assert!(!arch.kuna_voidret.withdrawn.contains(&f), "{other:?}");
        // One unknown way is enough.
        let mixed = Sinks::from([Sink::Argument(g, A0), other.clone()]);
        assert!(sites_unused(vec![read(f, 1, &a0, mixed)]).1.is_empty(), "{other:?}");
    }
    // A read that names no call can be of either.
    let unnamed = Read { site: None, ..read(f, 0, &a0, Sinks::from([Sink::Unknown])) };
    assert!(sites_unused(vec![read(f, 1, &a0, passed(g, A0)), unnamed]).1.is_empty());
}

/// A result found unused comes back when a function that is called there takes another
/// parameter, since the 0 can be in it. This ends.
#[test]
fn a_new_parameter_brings_the_result_back() {
    let (own, f, g) = ((3, 0x10), (3, 0x20), (3, 0x30));
    let (mut arch, sites) = sites_unused(vec![read(f, 1, &register(0), passed(g, A0))]);
    assert_eq!(sites, [1]);
    assert!(unused(&mut arch).0.is_empty());
    let mut redos = 1;
    for i in 0..10 {
        let at = (4, 0x100 + i, 1);
        arch.kuna_liveresults.parameters.get_mut(&g).unwrap().push((at, Sinks::from([Sink::Used])));
        let (redo, outdated) = unused(&mut arch);
        if !redo.is_empty() {
            assert_eq!(redo, outdated);
            assert!(!arch.kuna_liveresults.unused.contains_key(&own));
            redos += 1 + unused(&mut arch).0.len();
        }
    }
    assert_eq!(redos, 2 * MAX_ATTEMPTS);
    // Nothing stays out once it is given up.
    assert!(!arch.kuna_liveresults.unused.contains_key(&own));
}

/// The same parameters, but one now goes somewhere else: the result comes back, also
/// where the change is behind another function.
#[test]
fn a_new_use_of_the_same_parameter_brings_the_result_back() {
    let (own, f, g, h) = ((3, 0x10), (3, 0x20), (3, 0x30), (3, 0x40));
    for sink in [Sink::Used, Sink::Unknown] {
        let mut arch = sites_unused(vec![read(f, 1, &register(0), Sinks::from([Sink::Returned]))]).0;
        let ledger = &mut arch.kuna_liveresults;
        ledger.unused.clear();
        ledger.results.insert(own, vec![read(f, 1, &register(0), passed(g, A0))]);
        ledger.parameters.insert(g, vec![(A0, passed(h, A0))]);
        ledger.parameters.insert(h, vec![(A0, passed(g, A0))]);
        assert_eq!(unused(&mut arch).0, BTreeSet::from([own]));
        arch.kuna_liveresults.parameters.insert(h, vec![(A0, Sinks::from([sink]))]);
        assert_eq!(unused(&mut arch).1, BTreeSet::from([own]));
        assert!(unused(&mut arch).0.is_empty());
    }
}

/// A value passed around in a cycle has no use until one function of the cycle
/// has one, and a parameter in another register does not count.
#[test]
fn a_cycle_of_arguments_has_no_use_of_its_own() {
    let (f, g, h) = ((3, 0x10), (3, 0x20), (3, 0x30));
    let mut ledger = Ledger::default();
    ledger.parameters.insert(f, vec![(A0, passed(g, A0))]);
    ledger.parameters.insert(g, vec![(A0, passed(f, A0)), (A1, Sinks::from([Sink::Used]))]);
    assert!(!ledger.used(h, &passed(f, A0)));
    assert!(ledger.used(h, &passed(g, A1)));
    ledger.parameters.insert(g, vec![(A0, Sinks::from([Sink::Argument(f, A0), Sink::Used]))]);
    assert!(ledger.used(h, &passed(f, A0)));
}

/// A value that nothing uses is only known to be so if every function it reaches was
/// decompiled.
#[test]
fn an_unknown_function_may_use_what_it_is_passed() {
    let (f, g) = ((3, 0x10), (3, 0x20));
    let mut ledger = Ledger::default();
    ledger.parameters.insert(f, vec![(A0, passed(g, A0))]);
    let mut returns = BTreeMap::from([(f, Returns::Void)]);
    assert!(!ledger.known(f, &passed(f, A0), &returns) && !ledger.known(f, &Sinks::from([Sink::Used]), &returns));
    ledger.parameters.insert(g, vec![(A0, passed(f, A0))]);
    assert!(ledger.known(f, &passed(f, A0), &returns) && !ledger.used(f, &passed(f, A0)));
    // Returned by a `void` function, the value goes nowhere.
    let returned = Sinks::from([Sink::Returned]);
    assert!(ledger.known(f, &returned, &returns));
    returns.insert(f, Returns::Other);
    assert!(!ledger.known(f, &returned, &returns));
}

/// A returned value counts once its function is demanded, and a function that was
/// not decompiled decides nothing.
#[test]
fn a_returned_value_is_used_where_the_function_is_demanded() {
    let (f, unknown) = ((3, 0x10), (3, 0x20));
    let mut ledger = Ledger::default();
    let returned = Sinks::from([Sink::Returned]);
    assert!(!ledger.used(f, &returned) && !ledger.used(f, &passed(unknown, A0)));
    ledger.demanded.insert(f, None);
    assert!(ledger.used(f, &returned));
}

/// What is neither used nor proved unused stays a result in TASKING C, and is asked for once.
#[test]
fn a_result_that_may_be_used_is_asked_for_in_the_end() {
    let (f, g) = ((3, 0x20), (3, 0x30));
    let a0 = register(0);
    let reads = || vec![
        read(f, 1, &a0, Sinks::from([Sink::Unknown])),
        read(g, 2, &a0, passed(f, A0)),
    ];
    let (mut arch, sites) = sites_unused(reads());
    assert_eq!(sites, [2]);
    assert!(unsettled(&mut arch).is_empty(), "portable C");
    arch.tasking_c = true;
    assert_eq!(unsettled(&mut arch), BTreeSet::from([f]));
    assert!(arch.kuna_liveresults.demanded(f) && !arch.kuna_liveresults.demanded(g));
    assert!(unsettled(&mut arch).is_empty());
}

/// A caller that uses the second register as well asks once more, in either order.
#[test]
fn a_second_register_is_asked_for_once() {
    let (own, f) = ((3, 0x10), (3, 0x20));
    let first = read(f, 1, &register(0), Sinks::from([Sink::Used]));
    let second = Read { site: None, second: Some((register(8), 4)), ..first.clone() };
    for reads in [vec![first.clone()], vec![first.clone(), second.clone()], vec![second.clone(), first.clone()]] {
        let mut arch = architecture();
        arch.kuna_voidret.returns.insert(f, Returns::Void);
        for (round, reads) in [reads.clone(), vec![first.clone(), second.clone()], reads.clone()].into_iter().enumerate() {
            let before = arch.kuna_liveresults.second(f).cloned();
            arch.kuna_liveresults.results.insert(own, reads);
            arch.kuna_liveresults.changed = true;
            let named = due(&mut arch).contains(&f);
            assert_eq!(named, round == 0 || before != arch.kuna_liveresults.second(f).cloned());
        }
        assert_eq!(arch.kuna_liveresults.second(f).map(|(at, size)| (at.get_offset(), *size)), Some((8, 4)));
    }
}

/// `n` functions that each return the result of the next one, in a circle. One reader
/// uses the first. Where no redo ever succeeds, their number stays within one for each
/// function and one for each call. Where one succeeds once the next function is
/// demanded, all of them return.
#[test]
fn a_circle_of_results_converges_or_ends() {
    for succeeds in [false, true] {
        circle(succeeds);
    }
}

fn circle(succeeds: bool) {
    let mut arch = architecture();
    let at = register(0);
    let n = 40;
    let function = |i: u64| (3, 0x100 + i % n);
    let returned = Sinks::from([Sink::Returned]);
    for i in 0..n {
        arch.kuna_voidret.returns.insert(function(i), Returns::Void);
    }
    let reader = (3, 0x10);
    arch.kuna_liveresults.results.insert(reader, vec![read(function(0), 0x10, &at, Sinks::from([Sink::Used]))]);
    arch.kuna_liveresults.changed = true;
    let mut redos = 0;
    let mut rounds = 0;
    loop {
        let redo = due(&mut arch);
        if redo.is_empty() {
            break;
        }
        rounds += 1;
        redos += redo.len() as u64;
        assert!(redos <= 2 * n && rounds <= 2 * n, "{redos} redos in {rounds} rounds");
        // Each redo says again which result it would return.
        for own in redo {
            let next = function(own.1 - 0x100 + 1);
            if succeeds && arch.kuna_liveresults.demanded(next) {
                arch.kuna_voidret.returns.insert(own, Returns::Other);
            }
            arch.kuna_liveresults.results.insert(own, vec![read(next, 0x20, &at, returned.clone())]);
            arch.kuna_liveresults.changed = true;
        }
    }
    assert!((0..n).all(|i| arch.kuna_liveresults.demanded(function(i))));
    let left = (0..n).filter(|i| arch.kuna_voidret.returns[&function(*i)] == Returns::Void).count();
    assert_eq!(left as u64, if succeeds { 0 } else { n });
}
