//! Read-only, bounded A32 effects. Unlike the optimizer's CalleeMemory,
//! keep evidence for open paths, including the PCs that prevented a bound.
mod image;
mod slot;
mod walk;

use crate::decompile_all::spec_roots;
use image::Image;
use kuna_console::engine::{ArmIsa, Bootstrap, ConsoleProgram};
use serde::Serialize;
use std::collections::BTreeMap;

const USAGE: &str = "usage: kuna arm-effects <elf> <function|0xentry> [--slot REGISTER] [--json]";
const ARGS: [&str; 5] = ["r0", "r1", "r2", "r3", "sp"];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
struct Origin {
    base: &'static str,
    offset: i64,
}

impl Origin {
    fn entry(base: &'static str) -> Self {
        Self { base, offset: 0 }
    }

    fn shift(self, delta: i64) -> Option<Self> {
        let offset = self.offset.checked_add(delta)?;
        (offset.unsigned_abs() <= 65536).then_some(Self { offset, ..self })
    }
}

type Bindings = BTreeMap<&'static str, Option<Origin>>;

#[derive(Clone, Serialize)]
struct Edge {
    site: u64,
    site_hex: String,
    kind: &'static str,
    target: u64,
    target_hex: String,
    arguments: Bindings,
    choices: Vec<bool>,
}

#[derive(Clone, Serialize)]
struct Access {
    site: u64,
    site_hex: String,
    width: u32,
    choices: Vec<bool>,
    region: &'static str,
    #[serde(flatten)]
    address: Origin,
    value: Option<Origin>,
    register: Option<&'static str>,
    chain: Vec<Edge>,
}

#[derive(Serialize)]
struct Issue {
    site: u64,
    site_hex: String,
    reason: &'static str,
    width: Option<u32>,
    chain: Vec<Edge>,
}

#[derive(Serialize)]
struct Path {
    entry: u64,
    entry_hex: String,
    chain: Vec<Edge>,
    steps: Vec<String>,
    choices: Vec<bool>,
    final_sp: Option<Origin>,
}

#[derive(Default, Serialize)]
struct Report {
    entry: u64,
    entry_hex: String,
    complete: bool,
    reads: Vec<Access>,
    writes: Option<Vec<Access>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    observed_writes: Vec<Access>,
    escapes: Vec<Access>,
    unresolved: Vec<Issue>,
    paths: Vec<Path>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slot: Option<slot::Slot>,
    assumptions: &'static [&'static str],
}

struct Walk<'a> {
    program: &'a ConsoleProgram,
    image: Image,
    registers: BTreeMap<u64, &'static str>,
    mode_switch: Option<u64>,
    memory: u64,
    report: Report,
    steps: usize,
    forks: usize,
    bodies: usize,
}

fn analyze(binary: &str, selector: &str, origin: Option<&'static str>) -> Result<Report, String> {
    // Validate before bootstrapping. Decode the same snapshot and skip
    // whole-image discovery, which cannot supply exact symbol extents.
    let bytes = std::fs::read(binary).map_err(|e| e.to_string())?;
    let (image, entry) = Image::read(&bytes, selector)?;
    let roots = spec_roots(None);
    let program = Bootstrap::new(roots.as_slice())
        .arm_isa(Some(ArmIsa::Arm))
        .object_bytes(binary, &bytes)
        .map_err(|e| e.to_string())?;
    drop(bytes);
    if !program.is_arm32() {
        return Err("expected an A32 program".into());
    }
    let arch = program.arch();
    let mut names = Vec::new();
    arch.translate().get_user_op_names(&mut names);
    let mode_switch = names
        .iter()
        .position(|name| name == "setISAMode")
        .map(|n| n as u64);
    let memory = arch
        .manage()
        .get_default_data_space()
        .ok_or("missing memory space")?
        .get_index() as u64;
    let mut registers = BTreeMap::new();
    for name in [
        "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp",
        "lr", "pc",
    ] {
        let storage = arch
            .get_register_varnode(name.as_bytes())
            .map_err(|e| e.to_string())?;
        if storage.size != 4 || registers.insert(storage.offset, name).is_some() {
            return Err("unsupported ARM register layout".into());
        }
    }
    let mut walk = Walk {
        program: &program,
        image,
        registers,
        mode_switch,
        memory,
        steps: 0,
        bodies: 0,
        forks: 0,
        report: Report {
            entry,
            entry_hex: format!("{entry:#x}"),
            slot: origin.map(slot::Slot::new),
            assumptions: &[
                "A32 code and fixed, nonwrapping addresses",
                "ordinary memory, private stack, no asynchronous changes",
                "normal ABI returns preserve SP and nonvolatile registers",
                "argument bases may alias",
            ],
            ..Report::default()
        },
    };
    let inputs = ARGS
        .into_iter()
        .map(|r| (r, Some(Origin::entry(r))))
        .collect();
    walk.visit(entry, &inputs, &[]);
    let mut result = walk.report;
    if let Some(slot) = &mut result.slot {
        slot.finish();
    }
    result.complete = result.unresolved.is_empty() && result.escapes.is_empty();
    if result.complete {
        result.writes = Some(std::mem::take(&mut result.observed_writes));
    }
    Ok(result)
}

pub(crate) fn run(argv: &[String]) -> i32 {
    if argv.iter().any(|s| matches!(s.as_str(), "-h" | "--help")) {
        eprintln!(
            "{USAGE}\n--json emits {{entry,entry_hex,complete,reads,writes,escapes,unresolved,paths,assumptions,slot?}}."
        );
        return 0;
    }
    let args: Vec<_> = argv.iter().filter(|s| *s != "--json").collect();
    let (args, origin) = match args.as_slice() {
        [a, b, flag, reg] if *flag == "--slot" => {
            let Some(origin) = [
                "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12",
                "lr",
            ]
            .into_iter()
            .find(|name| *name == reg.as_str()) else {
                eprintln!("error: --slot expects an incoming r0 through r12 or lr");
                return 2;
            };
            ([*a, *b], Some(origin))
        }
        [a, b] => ([*a, *b], None),
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    if args.iter().any(|s| s.starts_with('-')) {
        eprintln!("{USAGE}");
        return 2;
    }
    match analyze(args[0], args[1], origin) {
        Ok(report) => crate::output::emit_with_status(
            &(serde_json::to_string_pretty(&report).expect("serializable effects") + "\n"),
            0,
        ),
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}
