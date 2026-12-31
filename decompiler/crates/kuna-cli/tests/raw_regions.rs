use crate::common;

#[test]
fn raw_regions_keep_code_banks_and_data_separate() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("primary");
    let bank = dir.path().join("second:bank");
    let data = dir.path().join("ram");
    std::fs::write(&image, [0x08, 0x95]).unwrap(); // ret
    std::fs::write(&bank, [0x80, 0x91, 0x81, 0x01, 0x08, 0x95]).unwrap(); // lds r24, 0x181; ret
    std::fs::write(&data, [0x55, 0x66]).unwrap();
    let run = |entry: &str, extra: &str, json: bool| {
        let code = format!("code:0x40:rx:{}", bank.display());
        let other = format!("{extra}:{}", data.display());
        let mut args = vec![
            "decompile", image.to_str().unwrap(), entry, "--addr", "--raw-image",
            "--target", "avr8:LE:16:default:gcc", "--base", "0x10",
            "--raw-region", &code, "--raw-region", &other,
            "--assert", "data [mem,0x181] unsigned char sample_read",
        ];
        if json { args.push("--json"); }
        common::run_kuna(&args)
    };
    for json in [false, true] {
        let (out, err, rc) = run("0x40", "mem:0x181:rw", json);
        assert_eq!(rc, 0, "{out} {err}");
        assert!(out.contains("sample_read"), "{out}");
    }
    for (entry, extra, reason) in [
        ("0x40", "code:0x10:r", "overlap"),
        ("0x40", "mem:0x181:rx", "executable region"),
        ("0x40", "missing:1:r", "not a separate memory space"),
        ("0x40", "mem:0xffff:rw", "outside"),
        ("0x181", "mem:0x181:r", "outside every executable region"),
    ] {
        let (out, err, rc) = run(entry, extra, false);
        assert_ne!(rc, 0, "{extra}: {out}");
        assert!(err.contains(reason), "{extra}: {err}");
    }
}

#[test]
fn reads_report_the_backing_bank_and_file_offset_even_below_the_primary() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("primary");
    let bank = dir.path().join("bank");
    let data = dir.path().join("data");
    std::fs::write(&image, [0x08, 0x95]).unwrap();
    std::fs::write(&bank, [0, 0, 0x08, 0x95]).unwrap();
    std::fs::write(&data, [0x77, 0x77]).unwrap();
    for (base, entry) in [("10", "0x11"), ("80", "0x81")] {
        let code = format!("code:{base}:rx:{}", bank.display());
        let mem = format!("mem:{entry}:rw:{}", data.display());
        let run = |command: &str| {
            let (out, err, rc) = common::run_kuna(&[
                command, image.to_str().unwrap(), entry, "--raw-image", "--target", "avr8:LE:16:default:gcc",
                "--base", "40", "--raw-region", &code, "--raw-region", &mem, "--bytes", "2", "--json",
            ]);
            assert_eq!(rc, 0, "{command}: {out} {err}");
            serde_json::from_str::<serde_json::Value>(&out).unwrap()
        };
        let read = run("read");
        assert_eq!(read["source_file"], bank.to_str().unwrap());
        assert_eq!(read["provenance"][0]["file_offset"], 2);
        assert_eq!(read["hex"], "0895");
        for command in ["disassemble", "raw-pcode"] {
            let doc = run(command);
            assert_eq!(doc["instructions"][0]["bytes"], "0895", "{doc}");
        }
    }
}
