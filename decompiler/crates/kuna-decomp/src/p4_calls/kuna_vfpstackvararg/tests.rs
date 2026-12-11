use super::{conversions, Arg};

#[test]
fn a_format_gives_the_arguments_it_consumes() {
    assert_eq!(conversions(b"%d %d %lf\n"), Some(vec![Arg::Word, Arg::Word, Arg::Double]));
    assert_eq!(
        conversions(b"%-5.*Le %%s %lld %qu %hhx %s %m %p"),
        Some(vec![Arg::Word, Arg::Double, Arg::Long, Arg::Long, Arg::Word, Arg::Word, Arg::Word])
    );
    assert_eq!(conversions(b"%llx"), Some(vec![Arg::Long]));
    assert_eq!(conversions(b"%d %Ld %f"), Some(vec![Arg::Word, Arg::Long, Arg::Double]));
    assert_eq!(conversions(b"%lln %'Id"), Some(vec![Arg::Word, Arg::Word]));
    assert_eq!(conversions(b"%1$d"), None);
    assert_eq!(conversions(b"%y"), None);
    assert_eq!(conversions(b"%"), None);
}

#[test]
fn msvcrt_size_prefixes_read_their_width() {
    assert_eq!(conversions(b"%I64d|%d"), Some(vec![Arg::Long, Arg::Word]));
    assert_eq!(conversions(b"%10I64x %I32u %Iu %-I64u"), Some(vec![Arg::Long, Arg::Word, Arg::Word, Arg::Long]));
}
