use super::*;

/// Every (language:compiler, pspec path, cspec path, big endian, size) the repo's ldefs list.
fn pairs() -> Vec<(String, String, String, bool, u32)> {
    let mut out = Vec::new();
    for (path, bytes) in generated::FILES {
        if !path.ends_with(".ldefs") {
            continue;
        }
        let doc = xml_tree(bytes).expect("ldefs parses");
        for lang in doc.get_root().get_children() {
            if lang.get_name() != "language" {
                continue;
            }
            let id = attr(lang, "id").unwrap();
            let Some(pspec) = find_spec(generated::FILES, path, &attr(lang, "processorspec").unwrap()) else {
                continue;
            };
            let big = attr(lang, "endian").as_deref() == Some("big");
            let size: u32 = attr(lang, "size").unwrap().parse().unwrap();
            for comp in lang.get_children().iter().filter(|c| c.get_name() == "compiler") {
                let Some(cspec) = find_spec(generated::FILES, path, &attr(comp, "spec").unwrap()) else {
                    continue;
                };
                out.push((format!("{id}:{}", attr(comp, "id").unwrap()), pspec.clone(), cspec, big, size));
            }
        }
    }
    out
}

fn file(path: &str) -> &'static [u8] {
    generated::FILES.iter().find(|(p, _)| *p == path).map(|(_, b)| *b).unwrap_or_else(|| panic!("{path}"))
}

#[test]
fn every_repo_language_resolves_to_one_with_its_spec_files() {
    let pairs = pairs();
    assert!(pairs.len() > 200, "{} pairs", pairs.len());
    let specs_of = |id: &str| pairs.iter().find(|p| p.0 == id).map(|p| (p.1.clone(), p.2.clone()));
    let mut exact = 0;
    for (id, pspec, cspec, big, size) in &pairs {
        let got = resolve_in(generated::FILES, file(pspec), file(cspec), *big, *size)
            .unwrap_or_else(|| panic!("{id}: unresolved"));
        if &got == id {
            exact += 1;
            continue;
        }
        // A language whose spec files say the same is indistinguishable on the wire.
        let (got_pspec, got_cspec) = specs_of(&got).unwrap_or_else(|| panic!("{id} resolved as {got}"));
        let same = |a: &str, b: &str| {
            let (a, b) = (CspecFeatures::new(file(a)).unwrap(), CspecFeatures::new(file(b)).unwrap());
            a.default_proto == b.default_proto && a.features == b.features
        };
        assert!(got_pspec == *pspec && same(&got_cspec, cspec), "{id} resolved as {got}");
    }
    assert!(exact * 2 > pairs.len(), "{exact} of {} exact", pairs.len());
}

#[test]
fn common_targets_resolve_exactly() {
    let x86 = "x86/data/languages";
    for (pspec, cspec, size, want) in [
        ("x86.pspec", "x86win.cspec", 32, "x86:LE:32:default:windows"),
        ("x86.pspec", "x86gcc.cspec", 32, "x86:LE:32:default:gcc"),
        ("x86-64.pspec", "x86-64-win.cspec", 64, "x86:LE:64:default:windows"),
        ("x86-64.pspec", "x86-64-gcc.cspec", 64, "x86:LE:64:default:gcc"),
    ] {
        let got = resolve_in(generated::FILES, file(&format!("{x86}/{pspec}")), file(&format!("{x86}/{cspec}")), false, size);
        assert_eq!(got.as_deref(), Some(want));
    }
}

#[test]
fn reads_endianness_and_width_from_the_tspec() {
    let tspec = br#"<sleigh bigendian="true" uniqbase="0x10000000"><spaces defaultspace="ram"><space_unique name="unique" index="1" size="4" bigendian="true" delay="0" physical="true"/><space name="ram" index="2" size="4" bigendian="true" delay="1" physical="true"/></spaces></sleigh>"#;
    assert_eq!(tspec_shape(tspec), Some((true, 32)));
    assert_eq!(tspec_shape(b"<sleigh/>"), None);
}

#[test]
fn shared_spec_files_resolve_to_the_general_language() {
    let a64 = "AARCH64/data/languages";
    let got = resolve_in(generated::FILES, file(&format!("{a64}/AARCH64.pspec")), file(&format!("{a64}/AARCH64_golang.cspec")), false, 64);
    assert_eq!(got.as_deref(), Some("AARCH64:LE:64:v8A:golang"));
    let got = resolve_in(generated::FILES, file(&format!("{a64}/AARCH64.pspec")), file(&format!("{a64}/AARCH64_apple.cspec")), false, 64);
    assert_eq!(got.as_deref(), Some("AARCH64:LE:64:AppleSilicon:default"));
}

#[test]
fn a_compiler_spec_the_repo_lacks_keeps_only_the_language() {
    let cspec = br#"<compiler_spec><default_proto><prototype name="__swiftcall" extrapop="8" stackshift="8"><input/><output/></prototype></default_proto></compiler_spec>"#;
    let got = resolve_in(generated::FILES, file("x86/data/languages/x86-64.pspec"), cspec, false, 64);
    assert_eq!(got.as_deref(), Some("x86:LE:64:default:unknown"));
}

#[test]
fn an_unknown_processor_spec_names_no_language() {
    let pspec = br#"<processor_spec><programcounter register="nothing_like_it"/></processor_spec>"#;
    assert_eq!(resolve_in(generated::FILES, pspec, file("x86/data/languages/x86win.cspec"), false, 32), None);
}

/// The cspec and tspec Ghidra 12.1.2 sends for each language (its pspec is the
/// repo's file): Java re-encodes the compiler spec, so these are the documents
/// the resolver really reads.
#[test]
fn documents_ghidra_sends_resolve_to_their_language() {
    let wire = |name: &str| {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ghidra-wire");
        std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    for (id, pspec) in [
        ("x86:LE:32:default:windows", "x86/data/languages/x86.pspec"),
        ("x86:LE:32:default:gcc", "x86/data/languages/x86.pspec"),
        ("x86:LE:64:default:gcc", "x86/data/languages/x86-64.pspec"),
        ("ARM:LE:32:v8:default", "ARM/data/languages/ARMt.pspec"),
        ("ARM:LE:32:v8T:default", "ARM/data/languages/ARMtTHUMB.pspec"),
        ("AARCH64:LE:64:v8A:default", "AARCH64/data/languages/AARCH64.pspec"),
        ("MIPS:BE:32:default:default", "MIPS/data/languages/mips32.pspec"),
    ] {
        let base = id.replace(':', "_");
        let (cspec, tspec) = (wire(&format!("{base}.cspec.xml")), wire(&format!("{base}.tspec.xml")));
        assert_eq!(resolve(file(pspec), &cspec, &tspec).as_deref(), Some(id));
    }
}
