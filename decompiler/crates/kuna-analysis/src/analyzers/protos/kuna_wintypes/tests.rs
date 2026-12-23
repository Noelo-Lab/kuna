use super::*;
use kuna_decomp::dtype::TypeFactoryImpl;

/// A type factory as wide as `ptr`.
fn factory(ptr: int4) -> TypeFactoryImpl {
    let types = TypeFactoryImpl::new();
    types.set_default_alignment_map();
    types.set_max_basetype_size(8);
    types.setup_sizes(Some(ptr), ptr, 4);
    types.set_core_type("char", 1, type_metatype::TYPE_INT, true).expect("char core type");
    types.set_core_type("wchar2", 2, type_metatype::TYPE_INT, true).expect("wide char core type");
    types.cache_core_types().expect("cache core types");
    types
}

fn sdk(types: &TypeFactoryImpl, machine: object::Architecture) -> Sdk<'_> {
    Sdk::for_machine(machine, types, 1).expect("a target the table lays out")
}

const X86: object::Architecture = object::Architecture::I386;
const X64: object::Architecture = object::Architecture::X86_64;

#[test]
fn both_files_are_sorted_and_every_line_parses() {
    for (table, function) in [(table::functions(), true), (table::types(), false)] {
        let mut last = "";
        let mut lines = 0;
        for (name, body) in table.lines() {
            assert!(last <= name, "{last} before {name}");
            last = name;
            lines += 1;
            assert!(u8::from_str_radix(&body[..1], 16).is_ok_and(|t| (1..16).contains(&t)), "{name}");
            if function {
                assert!(table::parse_signature(&body[1..]).is_some(), "{name}: {body}");
            } else {
                assert!(table::parse_definition(&body[1..]).is_some(), "{name}: {body}");
            }
        }
        assert!(lines > 4000, "{lines}");
    }
}

#[test]
fn a_name_is_found_by_itself_and_no_neighbour() {
    let functions = table::functions();
    for (name, _) in functions.lines() {
        let found = [1, 2, 4, 8].into_iter().any(|t| functions.find(name, t).is_some());
        assert!(found, "{name}");
    }
    for name in ["", "CreateFile", "CreateFileAA", "zzzz", "A"] {
        assert!(functions.find(name, table::X64).is_none(), "{name}");
    }
}

#[test]
fn a_prototype_carries_the_sdk_names_and_arity() {
    let types = factory(4);
    let mut sdk = sdk(&types, X86);
    let (open, cdecl) = sdk.declare("OpenProcess").unwrap();
    assert!(!cdecl);
    assert_eq!(open.outtype.unwrap().get_name(), "HANDLE");
    let names: Vec<_> = open.intypes.iter().map(|t| t.get_name().to_string()).collect();
    assert_eq!(names, ["DWORD", "BOOL", "DWORD"]);
    assert_eq!(open.kuna_library_names.unwrap().params, ["dwDesiredAccess", "bInheritHandle", "dwProcessId"]);
    let (print, cdecl) = sdk.declare("wsprintfA").unwrap();
    assert!(cdecl, "the caller pops wsprintf's arguments");
    assert_eq!(print.first_var_arg_slot, 2);
    assert!(sdk.declare("strlen").is_none(), "no C runtime name is tabled");
}

#[test]
fn a_record_has_the_layout_of_the_image() {
    for (machine, ptr, size, reserved) in [(X86, 4, 68, 4), (X64, 8, 104, 8)] {
        let types = factory(ptr);
        let mut sdk = sdk(&types, machine);
        let t = sdk.named("STARTUPINFOA").unwrap();
        assert_eq!(t.get_size(), size);
        assert!(t.kuna_is_sdk_record());
        let field = t.get_field(1).unwrap();
        assert_eq!((field.name.as_str(), field.offset), ("lpReserved", reserved));
    }
}

/// A structure C lets go unnamed puts its members in the record that holds it.
#[test]
fn the_members_of_an_unnamed_structure_are_the_records_own() {
    let types = factory(4);
    let mut sdk = sdk(&types, X86);
    let overlapped = sdk.named("OVERLAPPED").unwrap();
    let names: Vec<_> = (0..).map_while(|i| overlapped.get_field(i)).map(|f| f.name.clone()).collect();
    assert_eq!(names, ["Internal", "InternalHigh", "Offset", "OffsetHigh", "hEvent"]);
    let variant = sdk.named("VARIANT").unwrap();
    assert_eq!(variant.get_field(0).unwrap().name, "vt");
    assert_eq!(variant.get_size(), 16);
}

/// A 32-bit program reads a `LARGE_INTEGER` by its halves, a 64-bit one whole.
#[test]
fn a_large_integer_is_two_halves_where_the_registers_are() {
    let pointee = |machine, ptr| {
        let types = factory(ptr);
        let (pieces, _) = sdk(&types, machine).declare("QueryPerformanceCounter").unwrap();
        let to = pieces.intypes[0].get_ptr_to().unwrap();
        (to.get_name().to_string(), to.get_metatype(), to.get_size())
    };
    assert_eq!(pointee(X86, 4), ("LARGE_INTEGER".to_string(), type_metatype::TYPE_UNION, 8));
    assert_eq!(pointee(X64, 8), ("LONGLONG".to_string(), type_metatype::TYPE_INT, 8));
}

#[test]
fn a_record_that_points_at_itself_points_at_the_whole_of_it() {
    let types = factory(8);
    let mut sdk = sdk(&types, X64);
    let t = sdk.named("IP_ADAPTER_INFO").unwrap();
    let next = t.get_field(0).unwrap().field_type.get_ptr_to().unwrap();
    assert_eq!((next.get_name(), next.get_size()), ("IP_ADAPTER_INFO", 704));
}

#[test]
fn a_record_the_image_defines_is_used_in_its_place() {
    let types = factory(4);
    let mut sdk = sdk(&types, X86);
    let byte = types.get_base(1, type_metatype::TYPE_UNKNOWN).unwrap();
    let held = |name: &str, size: int4| {
        let shell = types.get_type_struct(name).unwrap();
        let all = types.get_type_array(size, Rc::clone(&byte)).unwrap();
        types.set_fields_struct_raw(&shell, vec![TypeField::new(0, 0, "own", all)], Vec::new(), size, 4, 0).unwrap()
    };
    let tag = held("_OSVERSIONINFOA", 148);
    assert!(Rc::ptr_eq(&sdk.named("OSVERSIONINFOA").unwrap(), &tag));
    held("FILETIME", 12);
    assert!(sdk.named("FILETIME").is_err(), "another type has the name");
    let (pieces, _) = sdk.declare("GetSystemTimeAsFileTime").unwrap();
    assert_eq!(pieces.intypes[0].get_ptr_to().unwrap().get_metatype(), type_metatype::TYPE_VOID);
    assert_eq!(sdk.named("WIN32_FIND_DATAA").unwrap().get_size(), 320, "its three times are bytes there");
}

#[test]
fn every_type_builds_for_every_target() {
    for (machine, ptr) in [(X86, 4), (X64, 8), (object::Architecture::Aarch64, 8), (object::Architecture::Arm, 4)] {
        let types = factory(ptr);
        let mut sdk = sdk(&types, machine);
        for (name, body) in table::types().lines() {
            if u8::from_str_radix(&body[..1], 16).unwrap() & sdk.target == 0 {
                continue;
            }
            let built = sdk.named(name).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            if let Some(Definition::Record { size, .. }) = table::parse_definition(&body[1..]) {
                assert_eq!(built.get_size(), size, "{name}");
                assert!(!built.is_incomplete(), "{name}");
            }
        }
    }
}

#[test]
fn every_function_builds_for_every_target() {
    for (machine, ptr) in [(X86, 4), (X64, 8), (object::Architecture::Aarch64, 8)] {
        let types = factory(ptr);
        let mut sdk = sdk(&types, machine);
        for (name, body) in table::functions().lines() {
            if u8::from_str_radix(&body[..1], 16).unwrap() & sdk.target != 0 {
                assert!(sdk.declare(name).is_some(), "{name}");
            }
        }
    }
}

/// Where the hand-written table and this one hold the same export, they agree
/// about how many arguments it takes and whether it returns anything.
#[test]
fn the_hand_written_table_agrees() {
    let types = factory(4);
    let mut sdk = sdk(&types, X86);
    for (name, sig) in super::super::kuna_win32sigs::WIN32 {
        if *name == "_CxxThrowException" {
            continue;
        }
        let (pieces, _) = sdk.declare(name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(pieces.intypes.len(), sig.params.len(), "{name}");
        let void = pieces.outtype.unwrap().get_metatype() == type_metatype::TYPE_VOID;
        assert_eq!(void, matches!(sig.ret, super::super::Ty::Void), "{name}");
    }
}

#[test]
fn only_a_system_library_is_covered() {
    for dll in ["KERNEL32.dll", "user32.DLL", "WS2_32.dll", "winspool.drv", "api-ms-win-core-file-l1-1-0.dll", "ntdll.dll"] {
        assert!(table::covers(dll), "{dll}");
    }
    for dll in ["msvcrt.dll", "api-ms-win-crt-heap-l1-1-0.dll", "cygwin1.dll", "libwinpthread-1.dll", "MFC42.DLL", ""] {
        assert!(!table::covers(dll), "{dll}");
    }
}

/// `GetProcAddress` resolves an API's name only in a library that exports it:
/// the libraries the metadata names, the ones they forward to, and none the
/// table does not cover.
#[test]
fn a_function_is_exported_by_the_libraries_the_metadata_names() {
    for (name, dll, answer) in [
        ("GetTickCount", "kernel32", Some(true)),
        ("GetTickCount", "KERNEL32.DLL", Some(true)),
        ("GetTickCount", "kernelbase.dll", Some(true)),
        ("GetTickCount", "api-ms-win-core-sysinfo-l1-1-0.dll", Some(true)),
        ("GetTickCount", "user32.dll", Some(false)),
        ("GetTickCount", "plugin.dll", None),
        ("GetTickCount", "", None),
        ("EnumProcesses", "psapi.dll", Some(true)),
        ("EnumProcesses", "kernel32.dll", Some(false)),
        ("NtQueryInformationProcess", "ntdll.dll", Some(true)),
        ("connect", "ws2_32.dll", Some(true)),
        ("connect", "WSOCK32.DLL", Some(true)),
        ("connect", "user32.dll", Some(false)),
    ] {
        assert_eq!(exports(name, dll), answer, "{name} in {dll}");
    }
}
