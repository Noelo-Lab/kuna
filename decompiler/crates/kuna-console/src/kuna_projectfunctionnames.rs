//! Project C definitions use the existing global symbol spelling of their
//! callers, except a (kuna `pltlocal`) PLT stub bound to a definition of the
//! same name, which is defined under a C name of its own, built from
//! `<name>_plt`, while its callers still call the definition.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use kuna_decomp::{architecture::Architecture, funcdata::Funcdata};

pub(crate) fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(
            name,
            "asm"
                | "typeof"
                | "__asm__"
                | "__typeof__"
                | "auto"
                | "break"
                | "case"
                | "char"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "double"
                | "else"
                | "enum"
                | "extern"
                | "float"
                | "for"
                | "goto"
                | "if"
                | "inline"
                | "int"
                | "long"
                | "register"
                | "restrict"
                | "return"
                | "short"
                | "signed"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "typedef"
                | "union"
                | "unsigned"
                | "void"
                | "volatile"
                | "while"
                | "_Alignas"
                | "_Alignof"
                | "_Atomic"
                | "_Bool"
                | "_Complex"
                | "_Generic"
                | "_Imaginary"
                | "_Noreturn"
                | "_Static_assert"
                | "_Thread_local"
                | "bool"
                | "true"
                | "false"
        )
}

pub(crate) fn display(arch: &Architecture, fd: &Funcdata) -> Option<String> {
    named(arch, fd.get_address(), fd.get_display_name())
}

/// The C name a PLT stub takes when its definition is printed beside it with no
/// header to tell them apart ([`display`] without a project's type header): the
/// stub's own name from [`stub_name`], or `None` for any other function.
pub(crate) fn stub_display(arch: &Architecture, fd: &Funcdata) -> Option<String> {
    let name = fd.get_display_name();
    if arch.print().out_lang() != kuna_decomp::kuna_lang::OutLang::C || !identifier(name) {
        return None;
    }
    let place = plt_local_place(arch, fd.get_address(), name)?;
    Some(stub_name(arch, name, place))
}

fn named(arch: &Architecture, address: &kuna_base::address::Address, display: &str) -> Option<String> {
    let name = display_at(arch, address, display)?;
    Some(match plt_local_place(arch, address, &name) {
        Some(place) => stub_name(arch, &name, place),
        None => name,
    })
}

/// The place of the PLT stub at `address` among the stubs of its definition
/// ([`Stubs`]), or `None` when it is no stub the image binds to a function it
/// defines under the same `name`. The loader names such a
/// stub after the definition, so a project would define the name twice; a
/// definition printed under another name (an alias) is no clash, and its stub
/// keeps the name its callers print. The Thumb entry in front of an ARM stub
/// ([`thumb_entry_of`]) then clashes with the stub instead.
fn plt_local_place(
    arch: &Architecture,
    address: &kuna_base::address::Address,
    name: &str,
) -> Option<usize> {
    let stub = address.get_offset();
    let target = kuna_decomp::kuna_pltlocal::target_of(&arch.plt_local, stub)?;
    let space = address.get_space()?;
    let prints_name = |at: u64| {
        let at = kuna_base::address::Address::new(Rc::clone(space), at);
        arch.symboltab.function_display_name_across_scopes(&at).is_some_and(|display| display == name)
    };
    (prints_name(target) || thumb_entry_of(&arch.plt_local, stub, target).is_some_and(prints_name))
        .then(|| with_stubs(arch, |stubs| stubs.places.get(&stub).copied()))
        .flatten()
}

/// The ARM stub that `entry`, bound to `target` in `table`, is the four-byte
/// Thumb entry of: the stub right behind it with the same binding. No PLT stub
/// is as short as four bytes, so no other pair is that close.
fn thumb_entry_of(table: &[(u64, u64)], entry: u64, target: u64) -> Option<u64> {
    let stub = entry.checked_add(4)?;
    (kuna_decomp::kuna_pltlocal::target_of(table, stub) == Some(target)).then_some(stub)
}

/// The place of each stub of one image, computed in one pass over its table:
/// the number of stubs before it, in address order, bound to the same
/// definition.
struct Stubs {
    table: Rc<Vec<(u64, u64)>>,
    places: HashMap<u64, usize>,
}

impl Stubs {
    fn new(table: &Rc<Vec<(u64, u64)>>) -> Self {
        let mut ordered: Vec<(u64, u64)> = table.to_vec();
        ordered.sort_unstable();
        ordered.dedup_by_key(|&mut (stub, _)| stub);
        let mut counts: HashMap<u64, usize> = HashMap::new();
        let places = ordered
            .iter()
            .map(|&(stub, target)| {
                let count = counts.entry(target).or_default();
                *count += 1;
                (stub, *count - 1)
            })
            .collect();
        Stubs { table: Rc::clone(table), places }
    }
}

thread_local! {
    static STUBS: RefCell<Option<Stubs>> = const { RefCell::new(None) };
}

/// Runs `f` on the stubs of `arch`'s image, built on first use. The cache holds
/// the table it was built from, so another image's table never matches it.
fn with_stubs<T>(arch: &Architecture, f: impl FnOnce(&Stubs) -> T) -> T {
    STUBS.with(|cell| {
        let mut cell = cell.borrow_mut();
        if !cell.as_ref().is_some_and(|stubs| Rc::ptr_eq(&stubs.table, &arch.plt_local)) {
            *cell = Some(Stubs::new(&arch.plt_local));
        }
        f(cell.as_ref().expect("the stubs were just built"))
    })
}

/// The stub's own C name for its `place` among its definition's stubs:
/// `<name>_plt` (objdump's `<name>@plt`) for the first and `<name>_plt_<place>`
/// for a later one. A spelling a global symbol, a type or an enumerator already
/// holds takes `_x<n>` for the first `n` that is free. The forms never
/// coincide (`<name>_plt_x1` is the first stub's, `<name>_plt_1` the second's
/// and `<name>_plt_1_x1` its), so every stub's name is its own without
/// looking at the others. A call to the stub prints the name its call spec
/// looked up at the stub's own address, the loader's name, which
/// [`plt_local_place`] requires to be the definition's, so callers still call
/// the definition.
fn stub_name(arch: &Architecture, name: &str, place: usize) -> String {
    let db = &arch.symboltab;
    let symbol = |candidate: &str| db.get_global_scope().is_some_and(|global| !db.find_by_name(global, candidate).is_empty());
    let typed = |candidate: &str| arch.types().find_by_name(candidate).ok().flatten().is_some();
    let mut enumerators = None;
    let base = if place == 0 { format!("{name}_plt") } else { format!("{name}_plt_{place}") };
    let mut candidate = base.clone();
    let mut n = 1;
    while symbol(&candidate)
        || typed(&candidate)
        || (arch.types_impl().kuna_ever_enumerator(&candidate)
            && enumerators.get_or_insert_with(|| enumerators_of(arch)).contains(&candidate))
    {
        candidate = format!("{base}_x{n}");
        n += 1;
    }
    candidate
}

/// The enumerators of every enumeration the type factory holds. The header
/// declares them in the type block, in C's ordinary-identifier namespace beside
/// the functions, and neither the type lookup nor the symbol table sees them.
/// It orders every type held, so [`stub_name`] asks it only about a name some
/// enumeration has had.
fn enumerators_of(arch: &Architecture) -> HashSet<String> {
    arch.types_impl()
        .dependent_order()
        .iter()
        .filter_map(|ty| match &ty.kind {
            kuna_decomp::dtype::DatatypeKind::Enum { namemap } => Some(namemap.values().cloned()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn display_at(
    arch: &Architecture,
    address: &kuna_base::address::Address,
    original: &str,
) -> Option<String> {
    if arch.print().out_lang() != kuna_decomp::kuna_lang::OutLang::C || !identifier(original) {
        return None;
    }
    let db = &arch.symboltab;
    let global = db.get_global_scope()?;
    let symbol = db.find_function(global, address)?;
    let name = db.symbol(symbol).get_display_name();
    identifier(name).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use kuna_base::address::Address;

    use super::identifier;

    #[test]
    fn stubs_of_one_definition_are_placed_by_address() {
        let table = Rc::new(vec![(0x1070, 0x2000), (0x1040, 0x2000), (0x1050, 0x3000), (0x1060, 0x2000)]);
        let stubs = super::Stubs::new(&table);
        let mut places: Vec<_> = stubs.places.into_iter().collect();
        places.sort_unstable();
        assert_eq!(places, [(0x1040, 0), (0x1050, 0), (0x1060, 1), (0x1070, 2)]);
    }

    #[test]
    fn a_thumb_entry_is_four_bytes_in_front_of_its_stub() {
        let table = [(0x1bc, 0x1e4), (0x1c0, 0x1e4), (0x1cc, 0x1f0), (0x1d0, 0x200), (0x1e0, 0x1e4)];
        let stub = |entry, target| super::thumb_entry_of(&table, entry, target);
        assert_eq!(stub(0x1bc, 0x1e4), Some(0x1c0));
        assert_eq!(stub(0x1c0, 0x1e4), None);
        assert_eq!(stub(0x1cc, 0x1f0), None);
    }

    #[test]
    fn project_naming_gives_each_stub_of_a_definition_a_name_of_its_own() {
        let mut program = boolless();
        let space = Rc::clone(program.arch().manage().get_default_code_space().unwrap());
        let at = |offset| Address::new(Rc::clone(&space), offset);
        for (offset, name) in [(0x6000, "bump"), (0x7000, "other"), (0x1040, "bump"), (0x1050, "other"), (0x1060, "bump")] {
            program.declare_function(at(offset), Some(name), 4, crate::engine::NameSource::Declared).unwrap();
        }
        program.arch_mut().plt_local = Rc::new(vec![(0x1040, 0x6000), (0x1050, 0x7000), (0x1060, 0x6000)]);
        let named = |offset, name| super::named(program.arch(), &at(offset), name);
        assert_eq!(named(0x1060, "bump").as_deref(), Some("bump_plt_1"));
        assert_eq!(named(0x1040, "bump").as_deref(), Some("bump_plt"));
        assert_eq!(named(0x1050, "other").as_deref(), Some("other_plt"));
        assert_eq!(named(0x6000, "bump").as_deref(), Some("bump"));
    }

    #[test]
    fn a_stub_name_skips_a_symbol_a_type_and_an_enumerator() {
        let mut program = boolless();
        let space = Rc::clone(program.arch().manage().get_default_code_space().unwrap());
        program.declare_function(Address::new(space, 0x6000), Some("bump_plt"), 4, crate::engine::NameSource::Declared).unwrap();
        for decl in ["typedef int bump_plt_1", "typedef enum { bump_plt_2 = 1 } stub_mode_t"] {
            let typedef = crate::assertions::Body::Typedef { decl: decl.into() };
            crate::assertions::apply_one_program_scoped(&mut program, 0, &typedef).unwrap();
        }
        assert!(program.arch().types().find_by_name("bump_plt_1").unwrap().is_some());
        let names: Vec<_> = [2, 0, 1].map(|place| super::stub_name(program.arch(), "bump", place)).into();
        assert_eq!(names, ["bump_plt_2_x1", "bump_plt_x1", "bump_plt_1_x1"]);
        let distinct: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(distinct.len(), 3);
    }

    fn boolless() -> crate::engine::ConsoleProgram {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        crate::engine::bootstrap_from_file(
            root.join("tests/datatests/boolless.xml").to_str().unwrap(),
            "",
            &[root.join("specs").to_string_lossy().into_owned()],
        )
        .unwrap()
    }

    #[test]
    fn only_unqualified_c_identifiers_are_candidates() {
        for name in ["helper_linkage", "_worker", "sample2"] {
            assert!(identifier(name));
        }
        for name in [
            "",
            "2sample",
            "ns::sample",
            "operator+",
            "for",
            "_Atomic",
            "helper.0",
            "asm",
            "typeof",
            "__asm__",
            "__typeof__",
        ] {
            assert!(!identifier(name));
        }
    }
    #[test]
    fn exact_global_lookup_respects_renames_and_declines_namespace_owners() {
        use kuna_base::address::Address;
        use std::rc::Rc;
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut program = crate::engine::bootstrap_from_file(
            root.join("tests/datatests/boolless.xml").to_str().unwrap(),
            "",
            &[root.join("specs").to_string_lossy().into_owned()],
        )
        .unwrap();
        let space = Rc::clone(program.arch().manage().get_default_code_space().unwrap());
        let entry = Address::new(Rc::clone(&space), 0x6000);
        program
            .declare_function(entry.clone(), Some("helper_linkage"), 4, crate::engine::NameSource::Declared)
            .unwrap();
        assert_eq!(
            super::display_at(program.arch(), &entry, "helper").as_deref(),
            Some("helper_linkage")
        );
        program
            .declare_function(entry.clone(), Some("caller_named"), 4, crate::engine::NameSource::Declared)
            .unwrap();
        assert_eq!(
            super::display_at(program.arch(), &entry, "helper").as_deref(),
            Some("caller_named")
        );
        let method = Address::new(space, 0x7000);
        program
            .declare_function(method.clone(), Some("ns::method"), 4, crate::engine::NameSource::Declared)
            .unwrap();
        assert_eq!(super::display_at(program.arch(), &method, "method"), None);
        assert_eq!(
            super::display_at(program.arch(), &entry, "ns::helper"),
            None
        );
    }
}

/// Address-only reports of conflicting C ownership; aliases and storage are not guessed.
pub(crate) fn conflicts(
    results: &[crate::project::FuncResult],
    typedefs: &std::collections::BTreeSet<String>,
) -> Vec<String> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut owners: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
    for r in results
        .iter()
        .filter(|r| r.error.is_none() && r.proto.is_some())
    {
        if let Some(name) = r.emitted_c_name.as_deref() {
            owners.entry(name).or_default().insert(r.byte_address);
        }
    }
    let globals: BTreeSet<&str> = results
        .iter()
        .flat_map(|r| r.globals.iter())
        .map(|g| g.name.as_str())
        .collect();
    let mut errors = Vec::new();
    for (name, entries) in owners {
        let first = entries.iter().next().unwrap();
        if entries.len() > 1 {
            errors.push(format!(
                "C function name has multiple owning entries, including 0x{first:x}"
            ));
        }
        if globals.contains(name) || typedefs.contains(name) {
            errors.push(format!(
                "C function name at 0x{first:x} conflicts with a data or type declaration"
            ));
        }
    }
    errors
}

pub(crate) fn reserve(arch: &Architecture, fd: &mut Funcdata) -> kuna_base::error::KunaResult<()> {
    use std::collections::{BTreeMap, BTreeSet};
    let Some(global) = arch.symboltab.get_global_scope() else {
        return Ok(());
    };
    let Some(local) = fd.get_scope_local() else {
        return Ok(());
    };
    let symbols = local.database().scope_symbol_storage(local.scope_id());
    let mut used: BTreeSet<_> = symbols.iter().map(|(_, _, _, name)| name.clone()).collect();
    if arch.print().out_lang() != kuna_decomp::kuna_lang::OutLang::C {
        return Ok(());
    }
    used.extend(
        fd.high_bank()
            .iter()
            .filter_map(|(_, h)| h.kuna_name().map(str::to_string)),
    );
    let mut replacements = BTreeMap::new();
    let mut seen = Vec::new();
    let mut plan = Vec::new();
    for (id, _, _, name) in symbols {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if !identifier(&name)
            || arch
                .symboltab
                .query_function_by_name(global, &name)
                .is_none()
        {
            continue;
        }
        let replacement = if let Some(name) = replacements.get(&name) {
            String::clone(name)
        } else {
            let mut number = 0;
            let replacement = loop {
                let candidate = if number == 0 {
                    format!("{name}_local")
                } else {
                    format!("{name}_local{number}")
                };
                number += 1;
                if !used.contains(&candidate)
                    && arch.symboltab.query_by_name(global, &candidate).is_empty()
                {
                    break candidate;
                }
            };
            used.insert(replacement.clone());
            replacements.insert(name.clone(), replacement.clone());
            replacement
        };
        let symbol = local.database().symbol(id);
        let parameter = if symbol.get_category() == 0 {
            let index = i32::from(symbol.get_category_index());
            fd.get_func_proto().get_param(index).map(|p| {
                (
                    index,
                    kuna_decomp::fspec::ParameterPieces {
                        addr: p.get_address(),
                        type_: p.get_type().cloned(),
                        flags: p.get_flags(),
                    },
                )
            })
        } else {
            None
        };
        plan.push((id, replacement, parameter));
    }
    let high_names: Vec<_> = fd
        .high_bank()
        .iter()
        .filter_map(|(id, high)| {
            let replacement = replacements.get(high.kuna_name()?)?;
            let instances: Vec<_> = (0..high.num_instances())
                .filter_map(|i| fd.vbank().get(high.get_instance(i)))
                .collect();
            if instances.iter().any(|v| v.is_persist())
                || !instances
                    .iter()
                    .any(|v| !v.is_constant() && !v.is_annotation())
            {
                return None;
            }
            Some((id, replacement.clone()))
        })
        .collect();
    for (id, name) in high_names {
        fd.high_bank_mut().get_mut(id).unwrap().set_kuna_name(name);
    }
    for (id, name, parameter) in plan {
        fd.get_scope_local_mut().unwrap().rename_symbol(id, &name)?;
        if let Some((index, piece)) = parameter {
            fd.get_func_proto_mut().set_param(index, &name, &piece);
        }
    }
    Ok(())
}
