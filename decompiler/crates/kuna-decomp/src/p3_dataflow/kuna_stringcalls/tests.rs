use super::*;
use crate::userop::BUILTIN_MEMSET16;

#[test]
fn the_values_parse_and_auto_follows_the_compiler_model() {
    let mode = |text: &str| parse_string_calls(text).unwrap().0;
    assert_eq!((mode("off"), mode("AUTO"), mode("on"), mode("")), (StringCalls::Off, StringCalls::Auto, StringCalls::On, StringCalls::On));
    assert!(parse_string_calls("frame").is_err());
    assert_eq!([StringCalls::Off, StringCalls::Auto, StringCalls::On].map(|m| m.fires(true)), [false, true, true]);
    assert_eq!([StringCalls::Off, StringCalls::Auto, StringCalls::On].map(|m| m.fires(false)), [false, false, true]);
}

#[test]
fn a_copy_is_strcpy_only_when_its_one_zero_character_is_the_last() {
    let narrow = |bytes: &[u8]| literal_copy(true, BUILTIN_STRNCPY, bytes);
    assert_eq!(narrow(b"NOTEPAD.EXE\0"), BUILTIN_STRCPY);
    assert_eq!(narrow(b"NOTEPAD.EXE"), BUILTIN_STRNCPY);
    assert_eq!(narrow(b"two\0words\0"), BUILTIN_STRNCPY);
    assert_eq!(narrow(b"padded\0\0"), BUILTIN_STRNCPY);
    assert_eq!(narrow(b"\0"), BUILTIN_STRNCPY);
    assert_eq!(literal_copy(false, BUILTIN_STRNCPY, b"text\0"), BUILTIN_STRNCPY);
}

#[test]
fn a_wide_character_is_zero_only_when_both_its_bytes_are() {
    let wide = |bytes: &[u8]| literal_copy(true, BUILTIN_WCSNCPY, bytes);
    assert_eq!(wide(b"a\0b\0\0\0"), BUILTIN_WCSCPY);
    assert_eq!(wide(b"a\0\0\0b\0\0\0"), BUILTIN_WCSNCPY);
    assert_eq!(wide(b"a\0b\0\0"), BUILTIN_WCSNCPY);
    assert_eq!(literal_copy(true, BUILTIN_MEMSET16, b"a\0\0\0"), BUILTIN_MEMSET16);
}
