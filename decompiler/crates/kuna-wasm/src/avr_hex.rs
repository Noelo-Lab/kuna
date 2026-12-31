//! Intel HEX files of AVR flash. The format names no processor, so the caller
//! picks one of [`TARGETS`]. Its addresses count bytes of flash, where the
//! engine counts two-byte words: [`Flash::map`] is the one place that divides.
//! Bytes no record gives stay unmapped, and so does data memory, which a flash
//! file says nothing about.

use std::io::Read;
use std::sync::Arc;

use kuna_analysis::loader::ihex::{self, Record};
use kuna_base::error::KunaError;
use kuna_console::engine::{Bootstrap, ConsoleProgram, LoadEntry, LoadMap, LoadRegion};

use crate::json::{arr, Obj};

const WORD: u64 = 2;

/// A processor an AVR flash file can be read as.
#[derive(Debug)]
struct Target {
    /// What a request names it by: its language id, and `@KB` where parts of
    /// one language differ in flash.
    id: &'static str,
    /// The SLEIGH language id.
    language: &'static str,
    name: &'static str,
    /// The flash of the largest part, in bytes.
    flash_bytes: u64,
    /// How many bytes of flash `LPM` can address, which it does by byte.
    lpm_bytes: u64,
}

/// A part of the 16-bit language with `kb` of flash, a power of two from 8.
const fn classic(id: &'static str, name: &'static str, kb: u64) -> Target {
    Target {
        id,
        language: "avr8:LE:16:default",
        name,
        flash_bytes: kb * 1024,
        lpm_bytes: if kb < 64 { kb * 1024 } else { 64 * 1024 },
    }
}

const TARGETS: [Target; 7] = [
    classic("avr8:LE:16:default", "AVR with 8 KB of flash (ATtiny85, ATmega8)", 8),
    classic("avr8:LE:16:default@16", "AVR with 16 KB of flash (ATmega168, ATmega164P)", 16),
    classic("avr8:LE:16:default@32", "AVR with 32 KB of flash (ATmega328P, ATmega32U4)", 32),
    classic("avr8:LE:16:default@64", "AVR with 64 KB of flash (ATmega644P, AT90USB646)", 64),
    classic("avr8:LE:16:default@128", "AVR with 128 KB of flash (ATmega1284P, ATmega128)", 128),
    Target {
        id: "avr8:LE:16:atmega256",
        language: "avr8:LE:16:atmega256",
        name: "AVR with 256 KB of flash (ATmega2560, ATmega2561)",
        flash_bytes: 256 * 1024,
        lpm_bytes: 256 * 1024,
    },
    Target {
        id: "avr8:LE:24:xmega",
        language: "avr8:LE:24:xmega",
        name: "AVR XMEGA (ATxmega128A1, ATxmega256A3)",
        flash_bytes: (384 + 8) * 1024,
        lpm_bytes: (384 + 8) * 1024,
    },
];

/// The flash of an Intel HEX file as the memories of the processor asked for.
pub struct Image {
    target: &'static Target,
    map: LoadMap,
}

impl Image {
    /// The program, named `label`, before any of its code is decoded.
    pub fn load(&self, label: &str, spec_roots: &[String]) -> Result<ConsoleProgram, KunaError> {
        let prog = Bootstrap::new(spec_roots).target(self.target.language).memory_map(label, &self.map)?;
        // The generic XMEGA limit includes a separate boot section, not a PC width.
        let words = self.target.flash_bytes / WORD;
        if words.is_power_of_two() {
            prog.arch().with_context_db_mut(|db| db.set_variable_default(b"flashMask", (words - 1) as u32))?;
        }
        Ok(prog)
    }
}

/// Whether `path` is an Intel HEX file, by its first characters past any white
/// space. A file that cannot be read is not: its loader says why.
fn is_hex(path: &str) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut head = [0; 64];
    loop {
        match file.read(&mut head) {
            Ok(n) if n > 0 => {
                let text = head[..n].trim_ascii_start();
                if !text.is_empty() {
                    return ihex::recognizes(text);
                }
            }
            _ => return false,
        }
    }
}

fn contents(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("could not read {path}: {e}"))
}

/// The Intel HEX file at `path` as the target `requested`, or None for any
/// other file.
pub fn read(path: &str, requested: Option<&str>) -> Result<Option<Image>, String> {
    let Some(target) = target(is_hex(path), requested)? else { return Ok(None) };
    Ok(Some(Image { target, map: Flash::parse(&contents(path)?)?.map(target)? }))
}

/// The target `requested` for a file; an error for a file that needs one and
/// has none, and for one that takes none.
fn target(hex: bool, requested: Option<&str>) -> Result<Option<&'static Target>, String> {
    let known = || TARGETS.map(|t| t.id).join(", ");
    match (hex, requested) {
        (false, None) => Ok(None),
        (false, Some(id)) => Err(format!("--target {id}: only an Intel HEX file takes a target")),
        (true, None) => Err(format!("an Intel HEX file does not name its processor: pass --target (one of: {})", known())),
        (true, Some(id)) => TARGETS
            .iter()
            .find(|t| t.id == id)
            .map(Some)
            .ok_or_else(|| format!("--target {id}: not supported for Intel HEX (expected one of: {})", known())),
    }
}

/// Consecutive bytes of flash and the byte address of the first.
#[derive(Debug, PartialEq, Eq)]
struct Segment {
    start: u64,
    bytes: Vec<u8>,
}

impl Segment {
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

/// What a HEX file says of the flash, in byte addresses, once it is known to
/// make sense for some AVR.
#[derive(Debug)]
struct Flash {
    /// By address, with no two touching, each from the start of a word.
    segments: Vec<Segment>,
    start: Option<u64>,
    /// See [`entries`].
    entries: Vec<u64>,
}

impl Flash {
    fn parse(hex: &[u8]) -> Result<Flash, String> {
        let mut records: Vec<(usize, Segment)> = Vec::new();
        let mut start = None;
        ihex::read(hex, |line, record| {
            match record {
                Record::Data { bytes: [], .. } | Record::AddressBase(_) | Record::End => {}
                Record::Data { address, bytes } => match records.last_mut() {
                    Some((_, last)) if last.end() == u64::from(address) => last.bytes.extend_from_slice(bytes),
                    _ => records.push((line, Segment { start: address.into(), bytes: bytes.to_vec() })),
                },
                Record::StartSegment { cs, ip } => start = Some((u64::from(cs) << 4) + u64::from(ip)),
                Record::StartLinear(address) => start = Some(address.into()),
            }
            Ok(())
        })
        .map_err(|e: KunaError| e.explain().to_string())?;
        records.sort_by_key(|(_, segment)| segment.start);

        let mut segments: Vec<Segment> = Vec::new();
        for (line, segment) in records {
            match segments.last_mut() {
                Some(last) if segment.start < last.end() => {
                    return Err(format!(
                        "Intel HEX line {line}: flash byte 0x{:x} is given twice",
                        segment.start
                    ));
                }
                Some(last) if segment.start == last.end() => last.bytes.extend(segment.bytes),
                _ => segments.push(segment),
            }
        }
        if segments.is_empty() {
            return Err("the Intel HEX file holds no data".to_string());
        }
        if let Some(odd) = segments.iter().find(|s| s.start % WORD != 0) {
            return Err(format!(
                "the Intel HEX file leaves out flash byte 0x{:x}, the first half of the word its data at 0x{:x} starts in",
                odd.start - 1,
                odd.start
            ));
        }
        let entries = entries(&segments, start)?;
        Ok(Flash { segments, start, entries })
    }

    fn end(&self) -> u64 {
        self.segments.last().map_or(0, Segment::end)
    }

    /// The flash as `target`'s memories hold it: the code space by word, and
    /// `codebyte`, through which `LPM` reads the same flash, by byte.
    fn map(self, target: &Target) -> Result<LoadMap, String> {
        if self.end() > target.flash_bytes {
            return Err(format!(
                "the Intel HEX file reaches flash byte 0x{:x}, past the 0x{:x} bytes of {}",
                self.end() - 1,
                target.flash_bytes,
                target.id
            ));
        }
        let mut map = LoadMap::new();
        for entry in self.entries {
            map = map.entry(LoadEntry::new(entry / WORD));
        }
        for Segment { start, bytes } in self.segments {
            let bytes: Arc<[u8]> = bytes.into();
            if start < target.lpm_bytes {
                let reach = bytes.len().min((target.lpm_bytes - start) as usize);
                let seen = if reach == bytes.len() { Arc::clone(&bytes) } else { bytes[..reach].into() };
                map = map.data_region("codebyte", LoadRegion::bytes(start, seen));
            }
            map = map.region(LoadRegion::bytes(start / WORD, bytes).executable(true));
        }
        Ok(map)
    }
}

/// The byte addresses code starts at: the file's `start` address, and the
/// reset vector at 0. A file with neither starts at its first whole word, as
/// one that holds only a boot loader does.
fn entries(segments: &[Segment], start: Option<u64>) -> Result<Vec<u64>, String> {
    let holds_word = |at: u64| segments.iter().any(|s| s.start <= at && at + WORD <= s.end());
    let mut entries = Vec::new();
    if let Some(start) = start {
        if start % WORD != 0 || !holds_word(start) {
            return Err(format!(
                "the Intel HEX file starts at flash byte 0x{start:x}, {}",
                if start % WORD != 0 { "which is inside an instruction word" } else { "but does not hold the word there" }
            ));
        }
        entries.push(start);
    }
    if holds_word(0) && start != Some(0) {
        entries.push(0);
    }
    if entries.is_empty() {
        let whole = segments.iter().find(|s| s.bytes.len() as u64 >= WORD);
        entries.push(whole.ok_or("the Intel HEX file holds no whole instruction word")?.start);
    }
    Ok(entries)
}

/// The `targets` document for the file at `path`: `{format, start, segments:[{start, size}],
/// targets:[{id, name, flash_bytes, fits}]}`. Addresses here are the file's,
/// in bytes; `start` is null when it has no start record. `fits` is whether
/// the target's flash holds all of the file. A file none can hold, or that
/// [`Flash::parse`] refuses, is an error, so that a choice here always loads.
pub fn targets_json(path: &str) -> Result<String, String> {
    if !is_hex(path) {
        return Err("`targets`: only an Intel HEX file takes a target".to_string());
    }
    let flash = Flash::parse(&contents(path)?)?;
    let most = TARGETS.iter().map(|t| t.flash_bytes).max().unwrap_or(0);
    if flash.end() > most {
        return Err(format!(
            "the Intel HEX file reaches flash byte 0x{:x}, but no supported AVR has more than {} KB of flash: is it for another processor?",
            flash.end() - 1,
            most / 1024
        ));
    }
    let segments = arr(flash.segments.iter().map(|s| Obj::new().num("start", s.start).num("size", s.bytes.len()).end()));
    let targets = arr(TARGETS.iter().map(|t| {
        Obj::new()
            .str("id", t.id)
            .str("name", t.name)
            .num("flash_bytes", t.flash_bytes)
            .bool("fits", flash.end() <= t.flash_bytes)
            .end()
    }));
    Ok(Obj::new()
        .str("format", "Intel HEX")
        .opt_num("start", flash.start)
        .raw("segments", &segments)
        .raw("targets", &targets)
        .end())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use kuna_console::engine::RegionBytes;
    use serde_json::{json, Value};

    use super::*;
    use crate::{run_request, Request};

    const SPECS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../specs");
    const SMALL: &str = "avr8:LE:16:default";
    const KB32: &str = "avr8:LE:16:default@32";
    const KB128: &str = "avr8:LE:16:default@128";
    const LARGE: &str = "avr8:LE:16:atmega256";

    fn record(kind: u8, address: u16, data: &[u8]) -> String {
        let mut bytes = vec![data.len() as u8, (address >> 8) as u8, address as u8, kind];
        bytes.extend(data);
        bytes.push(bytes.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)).wrapping_neg());
        format!(":{}\n", kuna_console::disasm::hex(&bytes).to_uppercase())
    }

    fn file(records: &[(u8, u16, &[u8])]) -> Vec<u8> {
        let mut out: String = records.iter().map(|(kind, address, data)| record(*kind, *address, data)).collect();
        out.push_str(&record(1, 0, &[]));
        out.into_bytes()
    }

    fn map(hex: &[u8], id: &str) -> Result<LoadMap, String> {
        Flash::parse(hex)?.map(target(true, Some(id))?.unwrap())
    }

    /// Each region's address, in its space's units, and bytes.
    fn placed(regions: &[LoadRegion]) -> Vec<(u64, Vec<u8>)> {
        regions
            .iter()
            .map(|r| match &r.bytes {
                RegionBytes::Bytes(bytes) => (r.address, bytes.to_vec()),
                other => panic!("made up memory: {other:?}"),
            })
            .collect()
    }

    fn entries(map: &LoadMap) -> Vec<u64> {
        map.entries.iter().map(|e| e.address).collect()
    }

    #[test]
    fn odd_length_records_join_into_words_whatever_their_order() {
        let hex = file(&[(0, 0x203, &[4, 5, 6]), (0, 0x300, &[9]), (0, 0x200, &[1, 2, 3]), (3, 0, &[0, 0, 2, 0])]);
        let map = map(&hex, SMALL).unwrap();
        assert_eq!(placed(&map.regions), [(0x100, vec![1, 2, 3, 4, 5, 6]), (0x180, vec![9])]);
        assert_eq!(placed(&map.data_regions["codebyte"]), [(0x200, vec![1, 2, 3, 4, 5, 6]), (0x300, vec![9])]);
        assert_eq!(map.data_regions.len(), 1, "data memory is not in the file");
        assert_eq!(entries(&map), [0x100]);
    }

    #[test]
    fn extended_addresses_reach_the_flash_past_128_kb() {
        for hex in [
            file(&[(4, 0, &[0, 2]), (0, 0x100, &[8, 0x95]), (5, 0, &[0, 2, 1, 0])]),
            file(&[(2, 0, &[0x20, 0]), (0, 0x100, &[8, 0x95]), (3, 0, &[0x20, 0, 1, 0])]),
        ] {
            let large = map(&hex, LARGE).unwrap();
            assert_eq!((placed(&large.regions), entries(&large)), (vec![(0x10080, vec![8, 0x95])], vec![0x10080]));
            assert_eq!(placed(&large.data_regions["codebyte"]), [(0x20100, vec![8, 0x95])]);
            let error = map(&hex, KB128).unwrap_err();
            assert!(error.contains("reaches flash byte 0x20101, past the 0x20000 bytes"), "{error}");
            let doc = Input::new(&hex).run(None, "targets", &[], &[]).unwrap();
            assert_eq!((&doc["start"], &doc["segments"]), (&json!(0x20100), &json!([{"start": 0x20100, "size": 2}])));
            let fits: Vec<_> = doc["targets"].as_array().unwrap().iter().filter(|t| t["fits"] == true).map(|t| &t["id"]).collect();
            assert_eq!(fits, [LARGE, "avr8:LE:24:xmega"]);
        }
    }

    #[test]
    fn lpm_reaches_only_the_flash_its_pointer_can_name() {
        let hex = file(&[(0, 0xfffe, &[1, 2]), (4, 0, &[0, 1]), (0, 0, &[3, 4])]);
        let map = map(&hex, KB128).unwrap();
        assert_eq!(placed(&map.regions), [(0x7fff, vec![1, 2, 3, 4])]);
        assert_eq!(placed(&map.data_regions["codebyte"]), [(0xfffe, vec![1, 2])]);
    }

    #[test]
    fn code_starts_at_the_start_record_the_reset_vector_or_the_first_byte() {
        let boot: (u8, u16, &[u8]) = (0, 0x7e00, &[0, 0]);
        let app: (u8, u16, &[u8]) = (0, 0, &[0, 0]);
        let start: (u8, u16, &[u8]) = (3, 0, &[0, 0, 0x7e, 0]);
        for (records, want) in [
            (&[app, boot, start][..], &[0x3f00, 0][..]),
            (&[app, boot], &[0]),
            (&[boot, start], &[0x3f00]),
            (&[boot], &[0x3f00]),
            (&[(0, 0, &[1]), boot], &[0x3f00]),
        ] {
            assert_eq!(entries(&map(&file(records), KB32).unwrap()), want);
        }
    }

    #[test]
    fn a_file_that_does_not_describe_flash_says_why() {
        let word: (u8, u16, &[u8]) = (0, 0x10, &[1, 2]);
        for (hex, why) in [
            (file(&[word, (0, 0x11, &[9])]), "line 2: flash byte 0x11 is given twice"),
            (file(&[(0, 0x11, &[1])]), "leaves out flash byte 0x10"),
            (file(&[word, (3, 0, &[0, 0, 0, 0x20])]), "starts at flash byte 0x20, but does not hold the word there"),
            (file(&[word, (0, 0x12, &[3]), (5, 0, &[0, 0, 0, 0x12])]), "starts at flash byte 0x12, but does not hold the word there"),
            (file(&[(0, 0, &[1])]), "holds no whole instruction word"),
            (file(&[word, (3, 0, &[0, 0, 0, 0x10]), (5, 0, &[0, 0, 0, 0x10])]), "line 3: duplicate start address record"),
            (file(&[word, (3, 0, &[0, 0, 0, 0x11])]), "0x11, which is inside an instruction word"),
            (file(&[]), "holds no data"),
            (b":0100000001FF\n:00000001FF\n".to_vec(), "line 1: checksum mismatch"),
            (b":00000001FF\n:00000001FF\n".to_vec(), "line 2: record after EOF"),
        ] {
            let error = Input::new(&hex).run(None, "targets", &[], &[]).unwrap_err();
            assert!(error.contains(why), "{error:?} does not say {why:?}");
            assert_eq!(map(&hex, SMALL).unwrap_err(), error, "the same before and after a choice");
        }
        let past = Input::new(&file(&[(4, 0, &[0, 0x10]), (0, 0, &[1, 2])])).run(None, "targets", &[], &[]).unwrap_err();
        assert!(past.contains("reaches flash byte 0x100001, but no supported AVR has more than 392 KB"), "{past}");
    }

    struct Input(tempfile::NamedTempFile);

    impl Input {
        fn new(bytes: &[u8]) -> Self {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(bytes).unwrap();
            Input(file)
        }

        fn run(&self, target: Option<&str>, cmd: &str, args: &[&str], asserts: &[&str]) -> Result<Value, String> {
            let strings = |list: &[&str]| -> Vec<String> { list.iter().map(|s| s.to_string()).collect() };
            run_request(&Request {
                binary: self.0.path().to_str().unwrap(),
                spec_root: SPECS,
                cmd,
                args: &strings(args),
                mode: None,
                language: None,
                target,
                asserts: &strings(asserts),
            })
            .map(|json| serde_json::from_str(&json).unwrap())
        }
    }

    /// At flash byte `0x200`, `CALL 0x106 ; LDS r24,0x200 ; RET ; NOP`, then
    /// `STS 0x201,r24 ; RET`, in records of odd length.
    fn calls(base: &[(u8, u16, &[u8])], call: [u8; 4]) -> Vec<u8> {
        let mut code = call.to_vec();
        code.extend([0x80, 0x91, 0x00, 0x02, 0x08, 0x95, 0, 0, 0x80, 0x93, 0x01, 0x02, 0x08, 0x95]);
        let mut records = base.to_vec();
        records.extend([(0, 0x200, &code[..5]), (0, 0x205, &code[5..12]), (0, 0x20c, &code[12..])]);
        file(&records)
    }

    #[test]
    fn a_call_goes_from_word_to_word_and_data_references_name_mem() {
        let hex = Input::new(&calls(&[], [0x0e, 0x94, 0x06, 0x01]));
        let ok = |cmd: &str, args: &[&str]| hex.run(Some(SMALL), cmd, args, &[]).unwrap_or_else(|e| panic!("{cmd}: {e}"));
        let list = ok("list", &[]);
        assert_eq!(list["target"]["code_unit_bytes"], 2);
        assert_eq!(list["target"]["type_bytes"], json!({"int": 2, "long": 4, "pointer": 2}));
        let functions: Vec<_> = list["functions"].as_array().unwrap().iter().map(|f| &f["address_hex"]).collect();
        assert_eq!(functions, ["0x100", "0x106"]);
        let entry = &ok("inspect", &["0x100"])["function"]["instructions"][0];
        assert_eq!((&entry["text"], &entry["targets_hex"]), (&json!("call 0x20c"), &json!(["0x106"])));
        let project = ok("project", &["calls"]);
        let asm = project["files"]["calls.asm"].as_str().unwrap();
        assert!(asm.lines().any(|l| l.contains("00000100:") && l.ends_with("0x20c  ; to word 0x106")), "{asm}");
        assert!(asm.lines().any(|l| l.contains("00000102:") && l.ends_with("0x200")), "a data address is not a word of code: {asm}");
        let xrefs = ok("xrefs", &["0x100"]);
        assert_eq!((&xrefs["callees"][0]["address_hex"], &xrefs["callees"][0]["at_hex"]), (&json!("0x106"), &json!("0x100")));
        let load = &xrefs["data_refs"][0];
        assert_eq!((&load["space"], &load["address_hex"], &load["kind"]), (&json!("mem"), &json!("0x200"), &json!("read")));
        let uses = ok("uses", &["mem:0x201", "1"]);
        assert_eq!((&uses["uses"][0]["at_hex"], &uses["uses"][0]["kind"]), (&json!("0x106"), &json!("write")));
        // The file holds flash byte 0x200, by either name, and nothing of data memory.
        for (place, bytes) in [("0x100", "0e94"), ("codebyte:0x200", "0e94"), ("mem:0x200", ""), ("0x200", "")] {
            for cmd in ["read", "data"] {
                assert_eq!(ok(cmd, &[place, "2"])["bytes"], bytes, "{cmd} {place}");
            }
        }
        let named = hex.run(Some(SMALL), "inspect", &["0x100"], &["data [mem,0x200] unsigned char counter"]).unwrap();
        assert_eq!(named["assertions"][0]["status"], "applied");
        let code = named["function"]["code"].as_str().unwrap();
        assert!(code.contains("counter"), "an unmapped byte is read, not folded: {code}");
        assert_eq!(named["function"]["globals"][0]["space"], "mem");
    }

    /// The code and `codebyte` views share the file's bytes: a patch that only
    /// one of them would show is refused.
    #[test]
    fn a_patch_never_leaves_the_two_views_of_flash_apart() {
        let hex = Input::new(&calls(&[], [0x0e, 0x94, 0x06, 0x01]));
        for place in ["0x100", "codebyte:0x200"] {
            let doc = hex.run(Some(SMALL), "read", &[place, "2"], &["bytes 0x100 0000"]).unwrap();
            assert_eq!((&doc["bytes"], &doc["assertions"][0]["status"]), (&json!("0e94"), &json!("rejected")), "{doc}");
        }
    }

    /// `RJMP .+4` over two words, whose operand the decoder prints in bytes.
    #[test]
    fn a_relative_jump_goes_to_a_word() {
        let hex = Input::new(&file(&[(0, 0x200, &[0x02, 0xc0, 0, 0, 0, 0, 0x08, 0x95])]));
        let doc = hex.run(Some(SMALL), "inspect", &["0x100"], &[]).unwrap();
        let jump = &doc["function"]["instructions"][0];
        assert_eq!((&jump["text"], &jump["targets_hex"]), (&json!("rjmp 0x206"), &json!(["0x103"])));
    }

    /// `RJMP` to the odd last byte of the flash: half a word is data, not an
    /// instruction whose missing half reads as zero.
    #[test]
    fn half_a_word_is_never_decoded() {
        let hex = Input::new(&file(&[(0, 0x200, &[0x00, 0xc0, 0x00])]));
        let list = hex.run(Some(SMALL), "list", &[], &[]).unwrap();
        let functions: Vec<_> = list["functions"].as_array().unwrap().iter().map(|f| &f["address_hex"]).collect();
        assert_eq!(functions, ["0x100"]);
        assert_eq!(hex.run(Some(SMALL), "read", &["codebyte:0x202", "2"], &[]).unwrap()["bytes"], "00");
        let doc = hex.run(Some(SMALL), "inspect", &["0x100"], &[]).unwrap();
        let rows = doc["function"]["instructions"].as_array().unwrap();
        assert!(rows.iter().all(|r| r["address_hex"] == "0x100" || r["text"].as_str().unwrap().starts_with(".byte")), "{doc}");
    }

    #[test]
    fn a_hex_file_is_known_by_its_first_mark_past_any_white_space() {
        let records = file(&[(0, 0, &[0x08, 0x95])]);
        for (lead, is) in [("", true), (" \t\r\n\x0c", true), (&*" ".repeat(300), true), ("\x0b", false), ("x", false)] {
            let hex = Input::new(&[lead.as_bytes(), &records].concat());
            assert_eq!(hex.run(None, "targets", &[], &[]).is_ok(), is, "{lead:?}");
        }
    }

    /// `JMP 0x100` at the reset vector, a gap, then the code of [`calls`].
    #[test]
    fn code_only_the_reset_vector_jumps_to_has_its_own_references() {
        let hex = Input::new(&calls(&[(0, 0, &[0x0c, 0x94, 0x00, 0x01])], [0x0e, 0x94, 0x06, 0x01]));
        let doc = hex.run(Some(SMALL), "xrefs", &["0x100"], &[]).unwrap();
        assert_eq!((&doc["callers"][0]["from_hex"], &doc["callers"][0]["kind"]), (&json!("0x0"), &json!("jump")));
        assert_eq!(doc["callees"][0]["address_hex"], "0x106", "{doc}");
        assert_eq!((&doc["data_refs"][0]["space"], &doc["data_refs"][0]["at_hex"]), (&json!("mem"), &json!("0x102")));
    }

    #[test]
    fn calls_past_128_kb_stay_there() {
        let hex = Input::new(&calls(&[(4, 0, &[0, 2])], [0x0f, 0x94, 0x06, 0x01]));
        let xrefs = hex.run(Some(LARGE), "xrefs", &["0x10100"], &[]).unwrap();
        assert_eq!(xrefs["callees"][0]["address_hex"], "0x10106");
    }

    /// The table's flash fits each target's code space, and `codebyte` what LPM reaches.
    #[test]
    fn every_target_loads() {
        for t in &TARGETS {
            let hex = Input::new(&file(&[(0, 0, &[0x08, 0x95])]));
            let list = hex.run(Some(t.id), "list", &[], &[]).unwrap_or_else(|e| panic!("{}: {e}", t.id));
            let units = &list["target"]["space_unit_bytes"];
            assert_eq!((&units["code"], &units["codebyte"], &units["mem"]), (&json!(2), &json!(1), &json!(1)), "{}", t.id);
            let last = format!("0x{:x}", t.flash_bytes / WORD - 1);
            let error = hex.run(Some(t.id), "inspect", &[&last], &[]).unwrap_err();
            assert!(error.contains("not mapped"), "{}: {error}", t.id);
            for (place, ok) in [(t.lpm_bytes - 1, true), (t.lpm_bytes, t.lpm_bytes != 64 * 1024)] {
                assert_eq!(hex.run(Some(t.id), "read", &[&format!("codebyte:0x{place:x}"), "1"], &[]).is_ok(), ok, "{}", t.id);
            }
        }
    }

    /// `RCALL .+4 ; RJMP .-2 ; NOP ; RET` at word 0x3800, in the last 4 Ki
    /// words of 32 KB.
    #[test]
    fn a_relative_branch_past_8_kb_stays_there() {
        let hex = Input::new(&file(&[(0, 0x7000, &[0x02, 0xd0, 0xff, 0xcf, 0, 0, 0x08, 0x95])]));
        let ok = |cmd: &str, args: &[&str]| hex.run(Some(KB32), cmd, args, &[]).unwrap_or_else(|e| panic!("{cmd}: {e}"));
        let list = ok("list", &[]);
        let functions: Vec<_> = list["functions"].as_array().unwrap().iter().map(|f| &f["address_hex"]).collect();
        assert_eq!(functions, ["0x3800", "0x3803"], "discovery follows the call");
        let doc = ok("inspect", &["0x3800"]);
        let rows = doc["function"]["instructions"].as_array().unwrap();
        assert_eq!((&rows[0]["targets_hex"], &rows[1]["targets_hex"]), (&json!(["0x3803"]), &json!(["0x3801"])));
        let code = doc["function"]["code"].as_str().unwrap();
        assert!(code.contains("sub_3803(") && code.contains("while"), "{code}");
        assert!(hex.run(Some(SMALL), "list", &[], &[]).unwrap_err().contains("past the 0x2000 bytes"));
    }

    /// RJMP and BRBS with displacement -2 at word 0 reach the last word.
    #[test]
    fn branches_wrap_at_the_selected_flash_size() {
        for branch in [[0xfe, 0xcf], [0xf0, 0xf3]] {
            let hex = Input::new(&file(&[(0, 0, &branch)]));
            for (id, last) in [
                (SMALL, "0xfff"), ("avr8:LE:16:default@16", "0x1fff"), (KB32, "0x3fff"),
                ("avr8:LE:16:default@64", "0x7fff"), (KB128, "0xffff"), (LARGE, "0x1ffff"),
            ] {
                let doc = hex.run(Some(id), "inspect", &["0x0"], &[]).unwrap();
                assert_eq!(doc["function"]["instructions"][0]["targets_hex"], json!([last]), "{branch:x?} on {id}");
            }
        }
    }

    #[test]
    fn a_target_is_asked_for_exactly_where_the_file_names_none() {
        let hex = Input::new(&file(&[(0, 0, &[0x08, 0x95])]));
        let none = hex.run(None, "list", &[], &[]).unwrap_err();
        assert!(none.contains("does not name its processor") && none.contains(LARGE), "{none}");
        let other = hex.run(Some("x86:LE:64:default"), "list", &[], &[]).unwrap_err();
        assert!(other.contains("not supported for Intel HEX"), "{other}");
        assert_eq!(hex.run(None, "targets", &[], &[]).unwrap()["targets"].as_array().unwrap().len(), TARGETS.len());
        let elf = Input::new(b"\x7fELF");
        for (target, cmd) in [(Some(SMALL), "list"), (None, "targets")] {
            let error = elf.run(target, cmd, &[], &[]).unwrap_err();
            assert!(error.contains("only an Intel HEX file takes a target"), "{error}");
        }
    }
}
