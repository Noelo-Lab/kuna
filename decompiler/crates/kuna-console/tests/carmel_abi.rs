use crate::common;
use kuna_base::address::Address;
use kuna_console::{
    engine::{bootstrap_from_raw, ConsoleProgram},
    grammar::{parse_c, parse_type, DataOrg},
};
use kuna_decomp::fspec::ParamActive;
use std::path::PathBuf;

const CALLBACK: &str = "typedef int (*callback)(int);";

fn load(target: &str) -> ConsoleProgram {
    let image = common::scratch_file("carmel-abi", "bin");
    std::fs::write(&image, [0x00, 0xd8, 0x2b, 0x00, 0xec, 0x2b]).unwrap();
    let specs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs");
    let program = bootstrap_from_raw(
        image.to_str().unwrap(), target, 0, &[0], None,
        &[specs.to_string_lossy().into_owned()],
    ).unwrap();
    std::fs::remove_file(image).unwrap();
    program
}

fn data_org(program: &ConsoleProgram) -> DataOrg {
    let (addr_size, word_size) = program.arch().data_org();
    DataOrg { addr_size, word_size }
}

/// Check the return value, then each argument, against its register and size.
/// "high:low" is a pair of accumulators, and "stack" the next free stack bytes.
fn check(program: &ConsoleProgram, decl: &str, slots: &[(&str, i32)]) {
    let arch = program.arch();
    let register = |name: &str| arch.get_register_varnode(name.as_bytes()).unwrap().offset;
    let mut pieces = Vec::new();
    parse_c(decl, arch.types(), data_org(program), &[], |proto, _| {
        arch.default_fp().unwrap().assign_parameter_storage(
            &proto, &mut pieces, false, arch.types(), arch.manage(),
        )
    }).unwrap();
    assert_eq!(pieces.len(), slots.len(), "{decl}");
    let mut stack = 6;
    for (piece, &(name, size)) in pieces.iter().zip(slots) {
        let space = piece.addr.get_space().unwrap();
        let offset = piece.addr.get_offset();
        if let Some((high, low)) = name.split_once(':') {
            assert_eq!(space.get_name(), "join", "{decl}: {name}");
            let join = space.find_join(offset).unwrap();
            let halves: Vec<_> = (0..join.num_pieces())
                .map(|i| (join.get_piece(i).offset, join.get_piece(i).size))
                .collect();
            assert_eq!(halves, [(register(high), 4), (register(low), 4)], "{decl}: {name}");
        } else if name == "stack" {
            assert_eq!((space.get_name(), offset), ("stack", stack), "{decl}");
            stack += size as u64;
        } else {
            assert_eq!((space.get_name(), offset), ("register", register(name)), "{decl}: {name}");
        }
        assert_eq!(piece.type_.as_ref().unwrap().get_size(), size, "{decl}: {name}");
    }
}

#[test]
fn scalar_arguments_share_accumulator_halves_but_not_pointer_registers() {
    let program = load("Carmel:LE:24:default");
    let arch = program.arch();
    assert_eq!(arch.data_org(), (2, 2));
    // The first entry is the return value. A long skips a partially used
    // accumulator, leaving its upper half available for a later word.
    check(&program, "extern int mixed(int a, long b, int c, int d);", &[
        ("a0l", 2), ("a0l", 2), ("a1", 4), ("a0h", 2), ("a2l", 2),
    ]);
    check(&program, "extern long longs(long a, long b, long c, long d);", &[
        ("a0", 4), ("a0", 4), ("a1", 4), ("a2", 4), ("stack", 4),
    ]);
    check(&program, "extern int words(int a, int b, int c, int d, int e, int f, int g);", &[
        ("a0l", 2), ("a0l", 2), ("a0h", 2), ("a1l", 2), ("a1h", 2),
        ("a2l", 2), ("a2h", 2), ("stack", 2),
    ]);
    check(&program, "extern int *ptrs(int *a, int *b, int *c, int *d, int *e);", &[
        ("r0", 2), ("r0", 2), ("r4", 2), ("r1", 2), ("r5", 2), ("stack", 2),
    ]);

    // A full-width value consumes both of its halves even without a declaration.
    let mut trials = ParamActive::new(false);
    for name in [b"a0", b"a1"] {
        let loc = arch.get_register_varnode(name).unwrap();
        trials.register_trial(&Address::new(loc.space.unwrap(), loc.offset), 4);
        trials.get_trial_mut(trials.get_num_trials() - 1).mark_active();
    }
    arch.default_fp().unwrap().derive_input_map(&mut trials, arch.manage()).unwrap();
    let used: Vec<_> = (0..trials.get_num_trials())
        .map(|i| trials.get_trial(i))
        .filter(|t| t.is_used())
        .map(|t| (t.get_address().get_offset(), t.get_size()))
        .collect();
    assert_eq!(used, [(0, 4), (8, 4)]);
}

#[test]
fn doubles_use_two_accumulators_and_leave_the_rest_to_later_arguments() {
    let program = load("Carmel:LE:24:default");
    check(&program, "extern double two(double a, double b, int c);", &[
        ("a1:a0", 8), ("a1:a0", 8), ("stack", 8), ("a2l", 2),
    ]);
    check(&program, "extern int after_word(int a, double b, long c, int d);", &[
        ("a0l", 2), ("a0l", 2), ("a2:a1", 8), ("stack", 4), ("a0h", 2),
    ]);
}

#[test]
fn callbacks_are_passed_as_longs_and_their_addresses_as_data_pointers() {
    let program = load("Carmel:LE:24:default");
    parse_c(CALLBACK, program.arch().types(), data_org(&program), &[], |_, _| Ok(())).unwrap();
    check(&program, "extern callback spill(callback a, callback b, callback c, callback d);", &[
        ("a0", 4), ("a0", 4), ("a1", 4), ("a2", 4), ("stack", 4),
    ]);
    check(
        &program,
        "extern callback *mixed(int a, callback f, long b, int c, callback *pp, callback g, int d);",
        &[
            ("r0", 2), ("a0l", 2), ("a1", 4), ("a2", 4), ("a0h", 2), ("r0", 2), ("stack", 4), ("stack", 2),
        ],
    );
    check(&program, "extern callback after_double(double a, int b, callback f, int c);", &[
        ("a0", 4), ("a1:a0", 8), ("a2l", 2), ("stack", 4), ("a2h", 2),
    ]);

    // An array of callbacks advances by two DATA words per element.
    for (decl, size, word_size) in [
        ("int (*f)(int)", 4, Some(3)),
        ("callback *p", 2, Some(2)),
        ("void *p", 2, Some(2)),
        ("callback table[2]", 8, None),
        ("struct slot { int tag; callback fn; int *data; } s", 8, None),
    ] {
        let (ty, _) = parse_type(decl, program.arch().types(), data_org(&program)).unwrap();
        assert_eq!((ty.get_size(), ty.get_word_size()), (size, word_size), "{decl}");
    }
}

/// The PC takes three bytes here, but avr-gcc stores a function pointer in two.
#[test]
fn a_wide_program_counter_does_not_widen_callbacks() {
    let program = load("avr8:LE:16:atmega256");
    assert_eq!(program.arch().types().get_code_pointer_org(), None);
    parse_c(CALLBACK, program.arch().types(), data_org(&program), &[], |_, _| Ok(())).unwrap();
    for decl in ["callback f", "callback *p", "void *p"] {
        let (ty, _) = parse_type(decl, program.arch().types(), data_org(&program)).unwrap();
        assert_eq!((ty.get_size(), ty.get_word_size()), (2, Some(1)), "{decl}");
    }
}
