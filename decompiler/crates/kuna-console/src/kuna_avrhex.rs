//! Intel HEX files of AVR flash. The format names no processor, so the caller
//! picks one of [`TARGETS`]. Its addresses count bytes of flash, where the
//! engine counts two-byte words: the load map is the one place that divides.
//! Bytes no record gives stay unmapped, and so does data memory, which a flash
//! file says nothing about.

use std::io::Read;
use std::sync::Arc;

use kuna_analysis::loader::ihex::{self, Record};
use kuna_base::error::KunaError;

use crate::engine::{Bootstrap, ConsoleProgram, LanguageSource, LoadEntry, LoadMap, LoadRegion};

/// AVR instruction addresses count pairs of bytes.
pub const WORD: u64 = 2;

/// A processor an AVR flash file can be read as.
#[derive(Debug)]
pub struct Target {
    /// What a request names it by: its language id, and `@KB` where parts of
    /// one language differ in flash.
    pub id: &'static str,
    /// The SLEIGH language id.
    language: &'static str,
    /// Menu label with examples of compatible parts.
    pub name: &'static str,
    /// The flash of the largest part, in bytes.
    pub flash_bytes: u64,
    /// How many bytes of flash `LPM` can address, which it does by byte.
    pub lpm_bytes: u64,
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

/// Choices offered by both front ends.
pub const TARGETS: [Target; 7] = [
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
    /// Interpret the file with the selected device, not a size guessed from its last record.
    pub fn parse(bytes: &[u8], requested: &str) -> Result<Self, String> {
        let target = target(requested)?;
        Ok(Self { target, map: Flash::parse(bytes)?.map(target)? })
    }

    /// The program and byte-addressed flash views, built from the same records.
    pub fn into_map(self) -> LoadMap {
        self.map
    }

    /// The program, named `label`, before any of its code is decoded.
    pub fn load<L: LanguageSource + ?Sized>(&self, label: &str, boot: Bootstrap<'_, L>) -> Result<ConsoleProgram, KunaError> {
        let mut prog = boot.target(self.target.language).memory_map(label, &self.map)?;
        prog.intel_hex = true;
        prog.record_image_entry(self.map.entries[0].address * WORD);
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

/// The browser takes an explicit processor only for a HEX file. Native object
/// files have their own `--target` override.
pub fn read(path: &str, requested: Option<&str>) -> Result<Option<Image>, String> {
    if !is_hex(path) {
        return match requested {
            Some(id) => Err(format!("--target {id}: only an Intel HEX file takes a target")),
            None => Ok(None),
        };
    }
    Image::parse(&contents(path)?, requested.unwrap_or("")).map(Some)
}

fn target(id: &str) -> Result<&'static Target, String> {
    let known = || TARGETS.map(|t| t.id).join(", ");
    if id.is_empty() {
        return Err(format!("an Intel HEX file does not name its processor: pass --target (one of: {})", known()));
    }
    TARGETS.iter().find(|t| t.id == id)
        .ok_or_else(|| format!("--target {id}: not supported for Intel HEX (expected one of: {})", known()))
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
pub struct Flash {
    /// By address, with no two touching, each from the start of a word.
    segments: Vec<Segment>,
    /// Explicit entry byte, if the file declares one.
    pub start: Option<u64>,
    /// Byte addresses used to seed function discovery.
    entries: Vec<u64>,
}

impl Flash {
    /// Validate the file before asking the user to choose a processor.
    pub fn open(path: &str) -> Result<Self, String> {
        if !is_hex(path) {
            return Err("`targets`: only an Intel HEX file takes a target".to_string());
        }
        let flash = Self::parse(&contents(path)?)?;
        let most = TARGETS.iter().map(|t| t.flash_bytes).max().unwrap_or(0);
        if flash.end() > most {
            return Err(format!(
                "the Intel HEX file reaches flash byte 0x{:x}, but no supported AVR has more than {} KB of flash: is it for another processor?",
                flash.end() - 1,
                most / 1024
            ));
        }
        Ok(flash)
    }

    /// The address and length in bytes of each run of flash.
    pub fn segments(&self) -> impl Iterator<Item = (u64, usize)> + '_ {
        self.segments.iter().map(|s| (s.start, s.bytes.len()))
    }

    /// Whether every byte fits, not evidence of which processor made the file.
    pub fn fits(&self, target: &Target) -> bool {
        self.end() <= target.flash_bytes
    }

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
        if !self.fits(target) {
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
