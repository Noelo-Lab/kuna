use super::converts_nothing;

#[test]
fn a_format_of_text_and_escaped_percents_takes_no_argument() {
    for format in [b"Wrong!".as_slice(), b"100%% done", b"%%%%"] {
        assert!(converts_nothing(format), "{format:?}");
    }
}

#[test]
fn a_conversion_or_a_dangling_percent_is_not_plain() {
    for format in [b"%d".as_slice(), b"%%%s", b"tail %", b"%-5"] {
        assert!(!converts_nothing(format), "{format:?}");
    }
}
