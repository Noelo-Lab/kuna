use super::*;

#[test]
fn apply_parses_the_three_values() {
    assert_eq!(OptionCompactC.apply("off").unwrap().0, CompactC::Off);
    assert_eq!(OptionCompactC.apply("comments").unwrap().0, CompactC::Comments);
    assert_eq!(OptionCompactC.apply("on").unwrap().0, CompactC::On);
    assert!(OptionCompactC.apply("true").is_err());
    assert_eq!(OptionCompactC::NAME, "compactc");
    assert!(!CompactC::default().drops_notes());
    assert!(CompactC::Comments.drops_notes() && !CompactC::Comments.bitcast_macro());
    assert!(CompactC::On.drops_notes() && CompactC::On.bitcast_macro());
}

#[test]
fn structuring_notes_are_left_out_and_engine_warnings_stay() {
    for text in [
        "WARNING: branchflip: flipped negated guard for linearity (positive condition, if/else arms swapped)",
        "WARNING: taildup: duplicated return-call tail to remove goto",
        "WARNING: returndup: duplicated 5 shared bare-epilogue return(s) for early-return recovery in f",
        "WARNING: crossjumprevert: duplicated cross-jump tail to remove goto",
        "WARNING: exitjoin: joined 2 loop exit return(s) in f",
        "WARNING: earlyreturn: hoisted 3 const-guard early-return(s) in f",
        "WARNING: switchreturn: hoisted 2 const-case return(s) in f",
        "WARNING: dedupitetail: merged 1 duplicated if/else tail(s) in f",
        "WARNING: iteregion: rewrote 1 if/else assignment diamond(s) to ?: ternary in f",
        "WARNING: ifelseflatten: dropped 2 else-arm(s) after a terminating if in f",
        "WARNING: iteboolean: re-rolled 1 0/1 select diamond(s) to a boolean assignment in f",
        "WARNING: paramcopyhoist: anchored 2 parameter copy-shadow(s) in the entry block of f",
    ] {
        assert!(is_restructure_note(text), "{text}");
    }
    for text in [
        "WARNING: Subroutine does not return",
        "WARNING: Treating indirect jump as call",
        "WARNING: tailcalljump: recovered tail call -> introduced call to 0x1640",
        "WARNING: int3pad: 4 int3 byte(s) of padding",
        "WARNING: outline: excised 2 block(s) at 0x10 into f_1() (1 argument(s), 0 result(s))",
        "WARNING: Read-only address (ram,0x100) is written",
        "WARNING: Could not recover jumptable at 0x10. Too many branches",
        "WARNING (jumptable): branchflip: flipped",
        "a user comment",
    ] {
        assert!(!is_restructure_note(text), "{text}");
    }
}

#[test]
fn the_macro_expands_to_the_union_and_refuses_a_comma() {
    assert!(BITCAST_DEFINE.contains("#define KUNA_BITCAST(F, T, x) (((union { F from; T to; }){ .from = (x) }).to)"));
    assert!(macro_argument("unsigned int"));
    assert!(!macro_argument("void (*)(int, int)"));
}

#[test]
fn each_catalog_symptom_is_one_phrase() {
    // `|` separates the phrases, so a phrase quoting a storage comment must not hold one.
    let row = crate::kuna_phases::lookup_settable(OptionCompactC::NAME).unwrap();
    for phrase in row.symptoms.split('|') {
        assert_eq!(phrase, phrase.trim(), "split symptom phrase {phrase:?}");
    }
}
