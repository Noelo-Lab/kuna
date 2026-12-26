use crate::common;
use kuna_base::address::Address;
use kuna_console::{
    engine::bootstrap_from_raw,
    grammar::{parse_c, DataOrg},
};
use kuna_decomp::fspec::ParamActive;
use std::path::PathBuf;

#[test]
fn scalar_arguments_share_accumulator_halves_but_not_pointer_registers() {
    let image = common::scratch_file("carmel-abi", "bin");
    std::fs::write(&image, [0x00, 0xd8, 0x2b, 0x00, 0xec, 0x2b]).unwrap();
    let specs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../specs");
    let program = bootstrap_from_raw(
        image.to_str().unwrap(), "Carmel:LE:24:default", 0, &[0], None,
        &[specs.to_string_lossy().into_owned()],
    ).unwrap();
    let arch = program.arch();
    let (addr_size, word_size) = arch.data_org();
    assert_eq!((addr_size, word_size), (2, 2));
    let check = |decl: &str, slots: &[(&str, i32)]| {
        let mut pieces = Vec::new();
        parse_c(decl, arch.types(), DataOrg { addr_size, word_size }, &[], |proto, _| {
            arch.default_fp().unwrap().assign_parameter_storage(
                &proto, &mut pieces, false, arch.types(), arch.manage(),
            )
        }).unwrap();
        assert_eq!(pieces.len(), slots.len(), "{decl}");
        for (piece, &(name, size)) in pieces.iter().zip(slots) {
            let (space, offset) = if name == "stack" {
                ("stack", 6)
            } else {
                ("register", arch.translate().get_register_varnode(name.as_bytes()).unwrap().offset)
            };
            assert_eq!(piece.addr.get_space().unwrap().get_name(), space, "{decl}: {name}");
            assert_eq!(piece.addr.get_offset(), offset, "{decl}: {name}");
            assert_eq!(piece.type_.as_ref().unwrap().get_size(), size, "{decl}: {name}");
        }
    };
    // The first entry is the return value. A long skips a partially used
    // accumulator, leaving its upper half available for a later word.
    check("extern int mixed(int a, long b, int c, int d);", &[
        ("a0l", 2), ("a0l", 2), ("a1", 4), ("a0h", 2), ("a2l", 2),
    ]);
    check("extern long longs(long a, long b, long c, long d);", &[
        ("a0", 4), ("a0", 4), ("a1", 4), ("a2", 4), ("stack", 4),
    ]);
    check("extern int words(int a, int b, int c, int d, int e, int f, int g);", &[
        ("a0l", 2), ("a0l", 2), ("a0h", 2), ("a1l", 2), ("a1h", 2),
        ("a2l", 2), ("a2h", 2), ("stack", 2),
    ]);
    check("extern int *ptrs(int *a, int *b, int *c, int *d, int *e);", &[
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
    std::fs::remove_file(image).unwrap();
}
