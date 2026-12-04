use super::*;

#[test]
fn a_printed_reference_adds_its_line_and_the_instruction_computing_it() {
    let refs = [(7, Some(0x156a)), (9, Some(0x1600)), (11, None)];
    let lines_of = |varref: u64| match varref {
        7 => Some(vec![5]),
        11 => Some(vec![12]),
        _ => None,
    };
    let mut line_numbers = BTreeSet::from([7, 8]);
    let mut addresses = BTreeSet::from([0x157c]);
    extend_evidence(&refs, lines_of, &mut line_numbers, &mut addresses);
    assert_eq!(line_numbers, BTreeSet::from([5, 7, 8, 12]));
    assert_eq!(addresses, BTreeSet::from([0x156a, 0x157c]));
}

#[test]
fn an_unprinted_reference_adds_nothing() {
    let refs = [(3, Some(0x1000))];
    let mut line_numbers = BTreeSet::new();
    let mut addresses = BTreeSet::new();
    extend_evidence(&refs, |_| Some(Vec::new()), &mut line_numbers, &mut addresses);
    extend_evidence(&refs, |_| None, &mut line_numbers, &mut addresses);
    assert!(line_numbers.is_empty() && addresses.is_empty());
}
