use super::*;
use slotmap::SlotMap;

fn sum(width: i32, terms: &[(VarnodeId, u64)], k: u64) -> Affine {
    Affine { terms: terms.to_vec(), k, width }.settle()
}

#[test]
fn sums_wrap_at_their_width_and_drop_the_terms_that_cancel() {
    let mut ids: SlotMap<VarnodeId, ()> = SlotMap::with_key();
    let (a, b) = (ids.insert(()), ids.insert(()));
    let p = sum(4, &[(a, 1), (b, u64::MAX)], 5);
    assert_eq!(p.terms, vec![(a, 1), (b, 0xffff_ffff)]);
    assert!(p.opposite(0, 1));
    assert_eq!(p.clone().and(&sum(4, &[(b, 1)], u64::MAX)), Some(sum(4, &[(a, 1)], 4)));
    assert_eq!(p.clone().less(&p), Some(sum(4, &[], 0)));
    assert_eq!(p.and(&sum(8, &[(b, 1)], 0)), None);
}

#[test]
fn a_pair_of_characters_is_classed_as_unsigned() {
    assert_eq!(class(0x4141), EQUAL);
    assert_eq!(class(0x0041), LOWER);
    assert_eq!(class(0x7f80), LOWER);
    assert_eq!(class(0xff00), HIGHER);
}

#[test]
fn the_actions_keep_their_group_when_cloned() {
    let a = ActionStrLoop::new("returnsplit");
    assert_eq!(a.get_name(), "strloop");
    assert!(a.clone_filtered(&ActionGroupList::new()).is_none());
    assert!(a.clone_filtered(&ActionGroupList::from_names(["returnsplit"])).is_some());
    let b = crate::kuna_strmerge::ActionStrMerge::new("returnsplit");
    assert_eq!(b.get_name(), "strmerge");
    assert!(b.clone_filtered(&ActionGroupList::new()).is_none());
}
