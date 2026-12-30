//! Unit tests for the `msvcrt.dll`-line `FILE`.

use super::super::tests::ENV_LOCK;
use super::super::{LIBC_EXT_NAMED, LIBC_NAMED};
use super::*;
use kuna_decomp::dtype::TypeFactoryImpl;
use kuna_decomp::kuna_libctypes::{set_libctypes_env_layout, LibcTypesLayout, LIBCTYPES_ENV};

/// A type factory with `ptr`-byte pointers.
fn factory(ptr: int4) -> TypeFactoryImpl {
    let types = TypeFactoryImpl::new();
    types.set_default_alignment_map();
    types.set_max_basetype_size(8);
    types.setup_sizes(Some(ptr), ptr, 4);
    types.set_core_type("char", 1, type_metatype::TYPE_INT, true).expect("char core type");
    types.cache_core_types().expect("cache core types");
    types
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Each restated row is the named table's row with `void *` for `FILE *`, so
/// the two declarations of one function cannot drift apart.
#[test]
fn the_stream_only_rows_restate_the_named_rows() {
    let same = |pe: &Ty, named: &Ty| match (pe, named) {
        (Ty::VoidPtr, Ty::NamedPtr("FILE")) => true,
        (Ty::NamedPtr(_), _) | (_, Ty::NamedPtr(_)) => false,
        _ => std::mem::discriminant(pe) == std::mem::discriminant(named),
    };
    for (name, sig) in STREAM_ONLY {
        let (_, named) = LIBC_NAMED.iter().chain(LIBC_EXT_NAMED).find(|(n, _)| n == name).expect("a named row");
        assert_eq!(sig.params.len(), named.params.len(), "{name}: arity");
        assert_eq!(sig.vararg, named.vararg, "{name}: varargs");
        assert!(same(&sig.ret, &named.ret), "{name}: return");
        for (p, n) in sig.params.iter().zip(named.params) {
            assert!(same(p, n), "{name}: parameter");
        }
        assert!(
            LIBC.iter().chain(kuna_libcsigs::LIBC_EXT).chain(kuna_crtsigs::CRT).all(|(n, _)| n != name),
            "{name}: a width-stable row already exists, so the restatement is dead"
        );
    }
}

/// Every stream slot is a `void *` of the signature it is read from: a slot
/// that is not would silently drop the whole prototype.
#[test]
fn every_stream_slot_is_a_void_pointer() {
    for (name, slots) in STREAM_SLOTS {
        let sig = shipped(name).unwrap_or_else(|| panic!("{name}: no shipped signature"));
        for &s in slots.iter() {
            let ty = if s < 0 { Some(sig.ret) } else { sig.params.get(s as usize).copied() };
            assert!(matches!(ty, Some(Ty::VoidPtr)), "{name}: slot {s}");
        }
    }
    assert!(
        STREAM_SLOTS.iter().all(|(n, _)| *n != "__acrt_iob_func"),
        "the Universal CRT's accessor stays unnamed"
    );
}

/// `struct _iobuf` is 32 bytes on x86 and 48 on x64, and the member rows fill
/// exactly that width.
#[test]
fn the_record_is_the_runtimes_width() {
    assert_eq!(file_width(4), (32, 4));
    assert_eq!(file_width(8), (48, 8));
    for (rows, size, ptr) in [(IOBUF_32, 32, 4), (IOBUF_64, 48, 8)] {
        let last = rows.last().expect("members");
        assert_eq!(last.off + ptr, size, "`_tmpfname` ends the record");
        assert_eq!(rows.len(), 8);
    }
    let names = |rows: &[GlibcField]| rows.iter().map(|f| f.name).collect::<Vec<_>>();
    assert_eq!(names(IOBUF_32), names(IOBUF_64));
}

/// Under `glibc` the record carries its members, under `opaque` it is a sized
/// shell, and a `FILE` of another width (glibc's 216 bytes) declines.
#[test]
fn the_record_follows_the_option() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    set_libctypes_env_layout(LibcTypesLayout::Glibc);
    let x64 = factory(8);
    let file = file_type(&x64, 1).expect("FILE");
    assert_eq!(file.get_size(), 48);
    assert!(!file.is_incomplete(), "`glibc`: the published members");
    let flag = (0..8).filter_map(|i| file.get_field(i)).find(|f| f.offset == 0x18);
    assert_eq!(flag.map(|f| f.name.as_str()), Some("_flag"));
    assert!(Rc::ptr_eq(&file, &file_type(&x64, 1).expect("again")), "interned once");

    let x86 = factory(4);
    assert_eq!(file_type(&x86, 1).expect("FILE").get_size(), 32);

    set_libctypes_env_layout(LibcTypesLayout::Opaque);
    let shell = file_type(&factory(8), 1).expect("FILE");
    assert_eq!(shell.get_size(), 48);
    assert!(shell.is_incomplete(), "`opaque`: no members");

    let held = factory(8);
    super::super::named_aggregate("FILE", &held, 1, Layout::Opaque).expect("glibc's FILE");
    assert!(file_type(&held, 1).is_err(), "another width under the name declines");
    std::env::remove_var(LIBCTYPES_ENV);
}

/// The slots point at the record and the rest of the signature is the shipped one.
#[test]
fn a_stream_prototype_points_its_slots_at_the_record() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    set_libctypes_env_layout(LibcTypesLayout::Opaque);
    let types = factory(4);
    let file = file_type(&types, 1).expect("FILE");
    let pointee = |t: &Rc<Datatype>| t.get_ptr_to().map(|p| p.get_name().to_string());
    let fprintf = stream_prototype("fprintf", &file, &types, 1).expect("fprintf");
    assert_eq!(pointee(&fprintf.intypes[0]).as_deref(), Some("FILE"));
    assert_eq!(fprintf.intypes.len(), 2, "the format stays the second slot");
    let iob = stream_prototype("__iob_func", &file, &types, 1).expect("__iob_func");
    assert_eq!(iob.outtype.as_ref().and_then(pointee).as_deref(), Some("FILE"));
    let freopen = stream_prototype("freopen", &file, &types, 1).expect("freopen");
    assert_eq!(freopen.outtype.as_ref().and_then(pointee).as_deref(), Some("FILE"));
    assert_eq!(pointee(&freopen.intypes[2]).as_deref(), Some("FILE"));
    let ftell = stream_prototype("ftell", &file, &types, 1).expect("ftell");
    assert_eq!(ftell.outtype.map(|ty| ty.get_size()), Some(4), "a Windows long has 4 bytes");
    assert!(stream_prototype("strlen", &file, &types, 1).is_none(), "not a stream function");
    std::env::remove_var(LIBCTYPES_ENV);
}

/// The runtime is read from the import table: `msvcrt.dll` streams name the
/// record, the Universal CRT's do not.
#[test]
fn only_an_msvcrt_line_runtime_names_the_record() {
    assert!(legacy_dll(b"MSVCRT.dll") && legacy_dll(b"msvcr100.dll"));
    assert!(!legacy_dll(b"msvcp140.dll") && !legacy_dll(b"ucrtbase.dll"));
    assert!(universal_dll(b"api-ms-win-crt-stdio-l1-1-0.dll") && universal_dll(b"ucrtbased.dll"));
    for exe in ["fileptr_i386.exe", "fileptr_x86_64.exe"] {
        let names = stream_imports(&fixture_bytes(exe)).unwrap_or_else(|| panic!("{exe}"));
        assert!(names.contains(b"__iob_func".as_slice()), "{exe}");
    }
    assert!(stream_imports(&fixture_bytes("fileptr_ucrt_x86_64.exe")).is_none());
}

/// An image's debug info names `struct _iobuf`, not the typedef: a held record
/// of the runtime's width is the one the streams point at, and one of another
/// width (the Universal CRT's single pointer) declines.
#[test]
fn a_held_iobuf_of_the_width_is_adopted() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    set_libctypes_env_layout(LibcTypesLayout::Glibc);
    let types = factory(8);
    let shell = types.get_type_struct("_iobuf").expect("shell");
    let held = types
        .set_fields_struct_raw(&shell, Vec::new(), Vec::new(), 48, 8, flags::type_incomplete)
        .expect("held");
    assert!(Rc::ptr_eq(&file_type(&types, 1).expect("FILE"), &held));
    assert!(types.find_by_name("FILE").expect("lookup").is_none(), "no second record beside it");

    let other = factory(8);
    let shell = other.get_type_struct("_iobuf").expect("shell");
    other
        .set_fields_struct_raw(&shell, Vec::new(), Vec::new(), 8, 8, flags::type_incomplete)
        .expect("held");
    assert!(file_type(&other, 1).is_err());
    std::env::remove_var(LIBCTYPES_ENV);
}
