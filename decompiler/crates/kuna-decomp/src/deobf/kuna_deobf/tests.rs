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
        Err(KunaError::data_unavail("no image"))
    }
    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }
    fn adjust_vma(&mut self, _adjust: i64) {}
}

#[test]
fn only_the_rewritten_body_of_a_flattened_function_is_withdrawn() {
    let sleigh = Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new()));
    let mut arch = Architecture::new("test:LE:32", sleigh);
    let entry = Address::default();
    let at = entry.get_offset();
    for (by, expected) in [("devirtualize", false), ("deflatten", true)] {
        let body = RecoveredBody { by, ..RecoveredBody::with_policy(Default::default()) };
        arch.deobf_bodies.insert(at, Rc::new(body));
        assert_eq!(withdraw(&mut arch, &entry, "too long"), expected);
        assert_eq!(arch.deobf_bodies.contains_key(&at), !expected);
        let why = arch.deobf_withdrawn.get(&at).map(String::as_str);
        assert_eq!(why, expected.then_some("too long"));
    }
    assert!(!withdraw(&mut arch, &entry, "again"));
}

#[test]
fn auto_engages_every_technique_on_detection() {
    let sel = Selection::parse("auto").unwrap();
    assert_eq!(sel, Selection::Auto);
    for d in DEOBFUSCATORS {
        assert_eq!(sel.engage(d.name()), Some(Engage::Detect));
    }
    assert_eq!(sel.value(), "auto");
}

#[test]
fn off_engages_none() {
    let sel = Selection::parse("off").unwrap();
    for d in DEOBFUSCATORS {
        assert_eq!(sel.engage(d.name()), None);
    }
    assert_eq!(sel.value(), "off");
}

#[test]
fn a_named_technique_is_forced_and_the_rest_are_off() {
    let sel = Selection::parse("devirtualize").unwrap();
    assert_eq!(sel.engage("devirtualize"), Some(Engage::Force));
    assert_eq!(sel.engage("another"), None);
    assert_eq!(sel.value(), "devirtualize");
    assert_eq!(Selection::parse(" devirtualize , devirtualize ").unwrap(), sel);
}

#[test]
fn every_registered_technique_is_a_value_and_names_are_distinct() {
    let names: Vec<&str> = DEOBFUSCATORS.iter().map(|d| d.name()).collect();
    let all = Selection::parse(&names.join(",")).unwrap();
    assert_eq!(all, Selection::Only(names.clone()));
    for (i, n) in names.iter().enumerate() {
        assert!(!matches!(*n, "auto" | "off") && !n.contains(','), "{n}");
        assert!(!names[..i].contains(n), "{n} is registered twice");
    }
}

#[test]
fn only_a_techniques_own_header_lines_of_the_function_are_dropped() {
    use kuna_base::space::{addrspace_flags, spacetype, AddrSpace};
    let ram = Rc::new(AddrSpace::new(spacetype::IPTR_PROCESSOR, "ram", false, 4, 1, 7, addrspace_flags::hasphysical, 1, 1));
    let (entry, other) = (Address::new(Rc::clone(&ram), 0x1000), Address::new(ram, 0x2000));
    let mut comments = CommentDatabase::new();
    let user = crate::comment::comment_type::USER2;
    for (kind, at, text) in [
        (comment_type::warningheader, &entry, "WARNING: devirtualize: VM-protected function recovered"),
        (comment_type::warningheader, &entry, "WARNING: Function flows into unmapped memory"),
        (user, &entry, "WARNING: devirtualize: a note of the user"),
        (comment_type::warningheader, &other, "WARNING: devirtualize: incomplete"),
    ] {
        comments.add_comment(kind, at, at, text);
    }
    drop_reports(&mut comments, &entry);
    let left: Vec<&str> = comments.comments().iter().map(|c| c.text.as_str()).collect();
    assert_eq!(left, ["WARNING: Function flows into unmapped memory", "WARNING: devirtualize: a note of the user", "WARNING: devirtualize: incomplete"]);
}

#[test]
fn an_unknown_technique_is_refused_with_the_known_ones() {
    for bad in ["on", "devirtualize,unpack", "", "devirtualize,", "auto,devirtualize", "Devirtualize"] {
        let err = Selection::parse(bad).unwrap_err();
        assert!(err.explain().contains("devirtualize"), "{bad:?}: {}", err.explain());
    }
}
