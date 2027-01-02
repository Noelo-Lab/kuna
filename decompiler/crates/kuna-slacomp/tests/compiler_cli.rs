use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn write_spec(directory: &Path, name: &str) {
    fs::create_dir_all(directory).unwrap();
    fs::write(
        directory.join(name),
        include_str!("golden/snips/data_le_64.slaspec"),
    )
    .unwrap();
    fs::write(
        directory.join("data.sinc"),
        include_str!("golden/snips/data.sinc"),
    )
    .unwrap();
}

fn write_diagnostic_spec(directory: &Path, body: &str) {
    fs::write(
        directory.join("main.slaspec"),
        "define endian = little;\n\
         define alignment = 1;\n\
         define space ram type=ram_space size=4 default;\n\
         define space register type=register_space size=4;\n\
         define register offset=0 size=4 r0;\n\
         define token instr8(8) op=(0,7);\n\
         :before is op=2 { r0=0; }\n\
         @include \"fault.sinc\"\n\
         :bad value is value { build value; }\n\
         :tail is op=1 { r0=r0+1; }\n",
    )
    .unwrap();
    fs::write(
        directory.join("fault.sinc"),
        format!("# included constructor\n\nvalue: \"bad\" is op=0 {{ {body} export r0; }}\n"),
    )
    .unwrap();
}

fn compile(arguments: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slacomp"))
        .args(arguments)
        .output()
        .expect("run slacomp")
}

fn incremental(root: &Path, flags: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slacomp"));
    command
        .env_remove("KUNA_DUMP_XML")
        .args(["-a", "--incremental"])
        .arg(root.join("cache"))
        .args(flags)
        .arg(root.join("src"));
    command
}

fn compiled_roots(result: Output) -> usize {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .filter(|s| s.ends_with(".slaspec:"))
        .count()
}

#[test]
fn incremental_tracks_actual_includes_flags_and_images() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let src = root.join("src");
    write_spec(&src, "one.slaspec");
    write_spec(&src, "two.slaspec");
    write_spec(&src.join("independent"), "other.slaspec");
    let data = src.join("data.sinc");
    let body = src.join("body.sinc");
    let alt = src.join("alt.sinc");
    fs::rename(&data, &body).unwrap();
    fs::copy(&body, &alt).unwrap();
    fs::write(
        &data,
        "@ifdef ALT\n@include \"alt.sinc\"\n@else\n@include \"body.sinc\"\n@endif\n",
    )
    .unwrap();
    let build = |flags: &[&str]| compiled_roots(incremental(root, flags).output().unwrap());
    assert_eq!(build(&[]), 3);
    assert_eq!(build(&[]), 0);
    let root_spec = src.join("one.slaspec");
    let mut text = fs::read_to_string(&root_spec).unwrap();
    text.push_str("\n# root-only edit\n");
    fs::write(&root_spec, text).unwrap();
    assert_eq!(build(&[]), 1);
    let image = src.join("one.sla");
    let before = fs::read(&image).unwrap();
    let changed = fs::read_to_string(&body).unwrap().replace(":nop ", ":foo ");
    fs::write(&alt, &changed).unwrap();
    assert_eq!(build(&[]), 0);
    fs::write(&body, &changed).unwrap();
    assert_eq!(build(&[]), 2);
    let after = fs::read(&image).unwrap();
    assert_ne!(before, after);
    assert_eq!(compiled_roots(compile(&[Path::new("-a"), &src])), 3);
    assert_eq!(fs::read(&image).unwrap(), after);
    fs::remove_file(&image).unwrap();
    assert_eq!(build(&[]), 1);
    fs::write(&image, &before).unwrap();
    assert_eq!(build(&[]), 1);
    assert_eq!(fs::read(&image).unwrap(), after);
    assert_eq!(build(&["-DALT=1"]), 3);
    fs::remove_file(&body).unwrap();
    assert_eq!(build(&["-DALT=1"]), 0);
    fs::remove_file(&alt).unwrap();
    let previous = fs::read(&image).unwrap();
    assert!(!incremental(root, &["-DALT=1"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(fs::read(&image).unwrap(), previous);
    fs::write(&alt, include_str!("golden/snips/data.sinc")).unwrap();
    assert_eq!(build(&["-DALT=1"]), 2);
    assert_ne!(fs::read(&image).unwrap(), previous);
    assert_eq!(build(&["-DALT=1"]), 0);
}

#[test]
fn incremental_concurrent_builds_publish_once_and_recover_bad_metadata() {
    use std::process::Stdio;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_spec(&root.join("src"), "one.slaspec");
    let first = incremental(root, &[])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let other = incremental(root, &[]).output().unwrap();
    assert_eq!(
        compiled_roots(first.wait_with_output().unwrap()) + compiled_roots(other),
        1
    );
    for entry in fs::read_dir(root.join("cache")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() != "lock" {
            fs::write(entry.path(), "broken").unwrap();
        }
    }
    assert_eq!(compiled_roots(incremental(root, &[]).output().unwrap()), 1);
    assert_eq!(compiled_roots(incremental(root, &[]).output().unwrap()), 0);
    assert_eq!(
        compiled_roots(compile(&[
            Path::new("-a"),
            Path::new("--rebuild"),
            &root.join("cache"),
            &root.join("src"),
        ])),
        1
    );
}

fn assert_compiled(result: Output, output: &Path) {
    assert!(
        result.status.success(),
        "slacomp failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(fs::read(output).unwrap().starts_with(b"sla\x04"));
}

#[test]
fn omitted_input_extension_in_dotted_directory() {
    let scratch = tempfile::tempdir().unwrap();
    let directory = scratch.path().join("source.v1");
    write_spec(&directory, "data_le_64.slaspec");
    let result = compile(&[&directory.join("data_le_64")]);
    assert_compiled(result, &directory.join("data_le_64.sla"));
}

#[test]
fn omitted_output_extension_in_dotted_directory() {
    let scratch = tempfile::tempdir().unwrap();
    write_spec(scratch.path(), "data_le_64.slaspec");
    let directory = scratch.path().join("output.v1");
    fs::create_dir(&directory).unwrap();
    let result = compile(&[
        &scratch.path().join("data_le_64.slaspec"),
        &directory.join("compiled"),
    ]);
    assert_compiled(result, &directory.join("compiled.sla"));
}

#[test]
fn explicit_extensions_accept_dotted_names_and_dotfiles() {
    for (source, output) in [("data.v1.slaspec", "compiled.v1.sla"), (".slaspec", ".sla")] {
        let scratch = tempfile::tempdir().unwrap();
        write_spec(scratch.path(), source);
        let destination = scratch.path().join(output);
        let result = compile(&[&scratch.path().join(source), &destination]);
        assert_compiled(result, &destination);
    }
}

#[test]
fn unknown_filename_extensions_are_rejected() {
    let scratch = tempfile::tempdir().unwrap();
    write_spec(scratch.path(), "data_le_64.slaspec");
    for name in ["data.unknown", "data.", ".data", "data.slaspec.bak"] {
        let result = compile(&[&scratch.path().join(name)]);
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&result.stderr).contains("Unknown input file type:"));
    }
    for name in [
        "compiled.unknown",
        "compiled.",
        ".compiled",
        "compiled.sla.bak",
    ] {
        let destination = scratch.path().join(name);
        let result = compile(&[&scratch.path().join("data_le_64.slaspec"), &destination]);
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&result.stderr).contains("Unknown output file type:"));
        assert!(!destination.exists());
    }
}

#[test]
fn extra_filenames_are_rejected_before_compilation() {
    let scratch = tempfile::tempdir().unwrap();
    write_spec(scratch.path(), "data_le_64.slaspec");
    let destination = scratch.path().join("compiled.sla");
    let result = compile(&[
        &scratch.path().join("data_le_64.slaspec"),
        &destination,
        &scratch.path().join("extra.sla"),
    ]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("Too many parameters"));
    assert!(!destination.exists());
}

#[test]
fn consistency_warning_uses_included_constructor_location() {
    let scratch = tempfile::tempdir().unwrap();
    write_diagnostic_spec(scratch.path(), "local tmp:4=1; r0=2;");
    let destination = scratch.path().join("compiled.sla");
    let result = compile(&[
        Path::new("-t"),
        &scratch.path().join("main.slaspec"),
        &destination,
    ]);
    assert_eq!(
        std::str::from_utf8(&result.stderr).unwrap(),
        "WARN  fault.sinc:3: Temporary is written but not read\n"
    );
    assert_compiled(result, &destination);
}

#[test]
fn consistency_error_uses_included_constructor_location() {
    let scratch = tempfile::tempdir().unwrap();
    write_diagnostic_spec(scratch.path(), "local tmp:4; r0=tmp;");
    let destination = scratch.path().join("compiled.sla");
    let result = compile(&[&scratch.path().join("main.slaspec"), &destination]);
    assert_eq!(result.status.code(), Some(2));
    assert_eq!(
        std::str::from_utf8(&result.stderr).unwrap(),
        "main.slaspec:11 - ERROR fault.sinc:3: Temporary is read but not written\n\
         No output produced\n"
    );
    assert!(!destination.exists());
}

#[test]
fn a_temporary_must_be_written_before_its_only_read() {
    for body in [
        "local tmp:4; r0=tmp; tmp=1;",
        "local tmp:4; tmp=tmp+1;",
    ] {
        let scratch = tempfile::tempdir().unwrap();
        write_diagnostic_spec(scratch.path(), body);
        let destination = scratch.path().join("compiled.sla");
        let result = compile(&[&scratch.path().join("main.slaspec"), &destination]);
        assert_eq!(result.status.code(), Some(2), "{body}");
        assert_eq!(
            std::str::from_utf8(&result.stderr).unwrap(),
            "Unrecoverable error: Read of temporary before write\n",
            "{body}"
        );
        assert!(!destination.exists());
    }

    let scratch = tempfile::tempdir().unwrap();
    write_diagnostic_spec(scratch.path(), "local tmp:4=1; r0=tmp;");
    let destination = scratch.path().join("compiled.sla");
    assert_compiled(
        compile(&[&scratch.path().join("main.slaspec"), &destination]),
        &destination,
    );
}

#[test]
fn xml_output_matches_pinned_ghidra_in_single_and_recursive_modes() {
    for recursive in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let directory = scratch.path().join("nested");
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("xml_ops.slaspec"),
            include_str!("golden/snips/xml_ops.slaspec"),
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_slacomp"));
        command.arg("-y");
        if recursive {
            command.arg("-a").arg(scratch.path());
        } else {
            command.arg(directory.join("xml_ops.slaspec"));
        }
        let result = command.output().expect("run slacomp -y");
        assert!(
            result.status.success(),
            "slacomp -y failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let produced = fs::read_to_string(directory.join("xml_ops.sla"))
            .expect("slacomp -y must write UTF-8 XML");
        assert_eq!(produced, include_str!("golden/xml_ops.xml"));
    }
}
