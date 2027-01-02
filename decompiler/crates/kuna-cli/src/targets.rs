//! List the processor choices for an Intel HEX file. Capacity only rules parts out.

use std::fmt::Write as _;

use kuna_console::kuna_avrhex::{Flash, TARGETS};
use serde_json::json;

const USAGE: &str = "usage: kuna targets <intel-hex-file> [--json]\n\
    List AVR --target choices. Capacity rules out smaller parts; it cannot identify a processor.\n\
    --json emits {format,start,start_hex,segments:[{start,start_hex,size}],targets:[{id,name,flash_bytes,fits}]}.\n\
    Addresses and sizes here are bytes. A missing start record gives null.";

pub fn run(args: &[String]) -> Result<i32, String> {
    let mut file = None;
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(crate::output::emit_with_status(&format!("{USAGE}\n"), 0)),
            "--json" => as_json = true,
            path if !path.starts_with('-') && file.is_none() => file = Some(path),
            _ => return Err(USAGE.into()),
        }
    }
    let flash = Flash::open(file.ok_or(USAGE)?)?;
    let text = if as_json {
        let segments: Vec<_> = flash.segments()
            .map(|(start, size)| json!({ "start": start, "start_hex": format!("0x{start:x}"), "size": size }))
            .collect();
        let targets = TARGETS.map(|t| json!({
            "id": t.id, "name": t.name, "flash_bytes": t.flash_bytes, "fits": flash.fits(&t),
        }));
        format!("{:#}\n", json!({
            "format": "Intel HEX", "start": flash.start, "start_hex": flash.start.map(|start| format!("0x{start:x}")),
            "segments": segments, "targets": targets,
        }))
    } else {
        let mut text = String::from("Intel HEX does not identify a processor. Choose the --target for the part you built for:\n");
        for target in &TARGETS {
            let why = if flash.fits(target) { "" } else { " [too small]" };
            let _ = writeln!(text, "  --target {:<25} {}{why}", target.id, target.name);
        }
        text
    };
    Ok(crate::output::emit_with_status(&text, 0))
}
