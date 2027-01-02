//! Address lookup only. Exception resumption and return recognition never
//! use this view of the metadata.
mod mode;
mod table;

use kuna_analysis::loader::kuna_exidx::{entry, prel31};
use object::elf;
use object::read::elf::FileHeader;
use object::Endianness;
use serde_json::{json, Value};
use std::io::Read;
use table::{Header, Layout};

const USAGE: &str = "usage: kuna arm-unwind <elf> <0xpc> [--json]";
const MAX_IMAGE: u64 = 256 << 20;

fn reference(word: u32, place: u64) -> Value {
    json!({
        "place": format!("{place:#x}"), "word": format!("{word:#010x}"),
        "delta": ((word << 1) as i32) >> 1, "target": format!("{:#x}",prel31(word, place)),
    })
}

fn compact(word: u32, doc: &mut Value) {
    let mut vsp = 0;
    let mut ops = Vec::new();
    let mut restores = Vec::new();
    let mut recipe = json!({"personality":0});
    let bytes = word.to_be_bytes();
    // The short format is in order of significance, in either file order.
    for (i, code) in bytes[1..].iter().copied().chain([0xb0]).enumerate() {
        let mut op = json!({"opcode": format!("{code:#04x}"), "vsp_before":vsp});
        match code {
            0..=0x3f => {
                vsp += 4 * (i32::from(code) + 1);
                op["kind"] = json!("advance");
            }
            0xa0..=0xaf => {
                let mut registers = Vec::new();
                for r in 4..=4 + (code & 7) {
                    registers.push(format!("r{r}"));
                }
                if code & 8 != 0 {
                    registers.push("lr".into());
                }
                for reg in &registers {
                    restores.push(json!({"register":reg, "offset":vsp, "width":4}));
                    vsp += 4;
                }
                op["kind"] = json!("pop");
                op["registers"] = json!(registers);
            }
            0xb0 => {
                ops.push(
                    json!({"kind":"finish","implicit":i == 3,"vsp_before":vsp,"pc_source":"lr"}),
                );
                recipe["vsp_delta"] = json!(vsp);
                doc["status"] = json!("compact");
                break;
            }
            _ => {
                op["kind"] = json!("unsupported");
                op["remaining"] = json!(kuna_console::disasm::hex(&bytes[1 + i..]));
                ops.push(op);
                doc["status"] = json!("partial");
                break;
            }
        }
        op["vsp_after"] = json!(vsp);
        ops.push(op);
    }
    recipe["operations"] = json!(ops);
    recipe["restores"] = json!(restores);
    doc["recipe"] = recipe;
}

fn lookup(data: &[u8], file: &Header, pc: u64, doc: &mut Value) -> Result<(), &'static str> {
    let mut layout = Layout::default();
    layout.collect(file, data, pc)?;
    let mode = layout.mode.unwrap_or("unknown");
    doc["mode"] = json!(mode);
    let Some((table, source)) = layout.table()? else {
        doc["status"] = json!("missing");
        return Ok(());
    };
    doc["table"] = json!({
        "source":source, "address":format!("{:#x}",table.address),
        "file_offset":table.file_offset, "size":table.size,
    });
    let little = file.endian().map_err(|_| "invalid byte order")? == Endianness::Little;
    let index = &data[table.file_offset as usize..(table.file_offset + table.size) as usize];
    let (entries, _) = index.as_chunks::<8>();
    let mut selected = None;
    let mut previous = None;
    let mut end = 1u64 << 32;
    // Check the whole ordering before trusting even an exact match.
    for (i, pair) in entries.iter().enumerate() {
        let pos = i as u64 * 8;
        let at = table.address + pos;
        let (tagged, descriptor) = entry(pair, at, little).ok_or("reserved start bit")?;
        let start = tagged & !1;
        if previous.is_some_and(|prior| prior >= start) {
            return Err("duplicate or unordered index");
        }
        previous = Some(start);
        if start <= pc {
            selected = Some((pos, tagged, descriptor, pair));
        } else {
            end = end.min(start);
        }
    }
    let Some((pos, tagged, word, pair)) = selected else {
        doc["status"] = json!("uncovered");
        return Ok(());
    };
    let start = tagged & !1;
    let at = table.address + pos;
    let second = at + 4;
    let read = if little {
        u32::from_le_bytes
    } else {
        u32::from_be_bytes
    };
    let first = read(pair[..4].try_into().unwrap());
    doc["record"] = json!({
        "file_offset": table.file_offset + pos, "bytes":kuna_console::disasm::hex(pair),
        "reference":reference(first,at), "descriptor":format!("{word:#010x}"),
        "descriptor_address":format!("{second:#x}"),
        "start":start, "start_hex":format!("{start:#x}"), "end":end,"end_hex":format!("{end:#x}"),
        "end_source": if end == 1<<32 {"address_space_limit"} else {"next_record"},
    });
    doc["relation"] = json!(if start == pc { "exact" } else { "earlier" });
    if tagged != start || !(start | pc).is_multiple_of(4) {
        doc["status"] = json!("unsupported");
        doc["reason"] = json!("Thumb or non-A32 address");
    } else if !matches!(mode, "a32" | "unknown") {
        doc["status"] = json!("unsupported");
        doc["reason"] = json!("unsupported instruction mode evidence");
    } else if layout.map(pc, 4, true).is_none() || table.covers(pc, 4) {
        doc["status"] = json!("outside_code");
    } else if word == 1 {
        doc["status"] = json!("cantunwind");
    } else if layout.map(start, 4, true).is_none() || table.covers(start, 4) {
        return Err("index start lacks executable backing");
    } else if word >> 24 == 0x80 {
        compact(word, doc);
    } else if word >> 31 != 0 {
        doc["status"] = json!("unsupported");
        doc["reason"] = json!("unsupported inline encoding");
    } else {
        let external = prel31(word, second);
        doc["external"] = reference(word, second);
        let offset = layout
            .map(external, 4, false)
            .filter(|_| external.is_multiple_of(4))
            .ok_or("unreadable external entry")?;
        let raw = &data[offset as usize..offset as usize + 4];
        let header = read(raw.try_into().unwrap());
        doc["external"]["file_offset"] = json!(offset);
        doc["external"]["bytes"] = json!(kuna_console::disasm::hex(raw));
        doc["status"] = json!("unsupported");
        if header >> 31 == 0 {
            doc["personality"] = reference(header, external);
            doc["reason"] = json!("generic personality");
        } else {
            doc["reason"] = json!("external compact record");
        }
    }
    Ok(())
}

fn inspect(path: &str, pc: u64) -> Result<Value, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_IMAGE + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_IMAGE {
        return Err("image exceeds 256 MiB".into());
    }
    let header = Header::parse(bytes.as_slice()).map_err(|e| e.to_string())?;
    let endian = header.endian().map_err(|e| e.to_string())?;
    if header.e_machine(endian) != elf::EM_ARM
        || !matches!(header.e_type(endian), elf::ET_EXEC | elf::ET_DYN)
    {
        return Err("expected a linked ELF32 ARM executable or shared object".into());
    }
    let mut doc = json!({"binary":path,"pc":pc,"pc_hex":format!("{pc:#x}"),
        "byte_order":if endian==Endianness::Little {"little"} else {"big"}});
    if let Err(reason) = lookup(&bytes, header, pc, &mut doc) {
        doc["status"] = json!("malformed");
        doc["reason"] = json!(reason);
    }
    Ok(doc)
}

/// The same lookup for a terminal: the covering record, then its recipe.
fn text(doc: &Value) -> String {
    let show = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    let mut out = format!("# pc {}: {}", show(&doc["pc_hex"]), show(&doc["status"]));
    if let Some(reason) = doc["reason"].as_str() {
        out.push_str(&format!(" ({reason})"));
    }
    if let Some(mode) = doc["mode"].as_str() {
        out.push_str(&format!(", mode {mode}"));
    }
    out.push('\n');
    let (table, record) = (&doc["table"], &doc["record"]);
    if table.is_object() {
        out.push_str(&format!(
            "table {}, {} bytes, from {}\n",
            show(&table["address"]), table["size"], show(&table["source"]),
        ));
    }
    if record.is_object() {
        out.push_str(&format!(
            "record {} covers {}..{}, descriptor {} ({} start)\n",
            show(&record["reference"]["place"]), show(&record["start_hex"]), show(&record["end_hex"]),
            show(&record["descriptor"]), show(&doc["relation"]),
        ));
    }
    for (name, field) in [("external entry", "external"), ("personality", "personality")] {
        if let Some(target) = doc[field]["target"].as_str() {
            out.push_str(&format!("{name} {target}\n"));
        }
    }
    for op in doc["recipe"]["operations"].as_array().into_iter().flatten() {
        let at = &op["vsp_before"];
        out.push_str(&match op["kind"].as_str() {
            Some("pop") => {
                let registers: Vec<_> = op["registers"].as_array().into_iter().flatten().map(show).collect();
                format!("  vsp+{at}: pop {}\n", registers.join(", "))
            }
            Some("advance") => format!("  vsp+{at}: advance to vsp+{}\n", op["vsp_after"]),
            Some("finish") => format!("  vsp+{at}: finish, pc from lr\n"),
            _ => format!("  vsp+{at}: unsupported, bytes left {}\n", show(&op["remaining"])),
        });
    }
    out
}

pub(crate) fn run(argv: &[String]) -> i32 {
    if argv.iter().any(|s| matches!(s.as_str(), "-h" | "--help")) {
        eprintln!(
            "{USAGE}\n--json emits {{binary,pc,pc_hex,status,byte_order,mode?,table?,record?,relation?,recipe?,reason?}}."
        );
        return 0;
    }
    let json = argv.iter().any(|s| s == "--json");
    let args: Vec<_> = argv.iter().filter(|s| *s != "--json").collect();
    if args.len() != 2 || args[0].starts_with('-') {
        eprintln!("{USAGE}");
        return 2;
    }
    let Ok(pc) = crate::disassemble::parse_addr(args[1])
        .and_then(|pc| u32::try_from(pc).map_err(|e| e.to_string()))
    else {
        eprintln!("expected a 32-bit hexadecimal PC");
        return 2;
    };
    match inspect(args[0], u64::from(pc)) {
        Ok(doc) if json => crate::output::emit_with_status(&(doc.to_string() + "\n"), 0),
        Ok(doc) => crate::output::emit_with_status(&text(&doc), 0),
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}
