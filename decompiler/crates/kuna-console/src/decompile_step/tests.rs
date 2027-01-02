use std::cell::RefCell;
use std::path::Path;

use kuna_base::error::KunaError;
use kuna_decomp::kuna_body::{BodyFacts, RecoveredBody};
use kuna_sleigh::kuna_pcodeoverlay::PcodeOverlay;

use super::*;

const ADDRESS_MAIN_READS: u64 = 0x400915;

#[test]
fn a_rewritten_body_that_fails_in_a_later_round_is_withdrawn() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let fixture = root.join("decompiler/crates/kuna-analysis/tests/fixtures/fauxware");
    let specs = root.join("specs").to_str().unwrap().to_owned();
    let mut prog =
        crate::engine::bootstrap_from_image(fixture.to_str().unwrap(), "", &[specs]).unwrap();
    prog.arch_mut().set_kuna_option("lazyfuncs", "on").unwrap();
    prog.commit_pending_analysis().unwrap();
    let entry = prog.lookup_symbol("main").unwrap();
    let at = entry.get_offset();
    let size = prog.declared_extent(at);
    let arch = prog.arch_mut();
    let body = RecoveredBody {
        by: kuna_decomp::kuna_deflatten::NAME,
        overlay: Rc::new(PcodeOverlay::new(0)),
        facts: BodyFacts::default(),
        strings: Vec::new(),
        header: Vec::new(),
        detail: Box::new(()),
    };
    arch.deobf_bodies.insert(at, Rc::new(body));
    arch.lazy_entry_starts = Rc::new(vec![ADDRESS_MAIN_READS]);

    let rounds = RefCell::new(Vec::new());
    let step = decompile_in_rounds(arch, &entry, None, &|arch, _| {
        let body = arch.deobf_bodies.remove(&at);
        let seed = DecompileSeed::plain(&[], &[]);
        let mut step = decompile_one_prefollowed_once(
            arch,
            "main",
            entry.clone(),
            size,
            &seed,
            &[],
            None,
            &|_, _| None,
        );
        let rewritten = body.is_some();
        if rewritten && !rounds.borrow().is_empty() {
            step.result = Err(KunaError::lowlevel("the rewritten body does not decompile"));
        }
        if let Some(body) = body {
            arch.deobf_bodies.insert(at, body);
        }
        rounds.borrow_mut().push(rewritten);
        step
    });

    assert_eq!(rounds.into_inner(), [true, true, false]);
    assert!(step.result.is_ok());
    let why = arch.deobf_withdrawn.get(&at).map(String::as_str);
    assert_eq!(why, Some("the rewritten body does not decompile"));
}
