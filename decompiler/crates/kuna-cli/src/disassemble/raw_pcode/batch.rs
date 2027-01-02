//! One invocation owns the image views. Each walk gets its own decode context.
use super::*;
use std::cell::OnceCell;

#[derive(Default)]
struct Walk {
    entry: String,
    count: Option<usize>,
    bytes: Option<u64>,
    by_address: bool,
    noreturn: BTreeMap<u64, u64>,
}

fn parse_walk(argv: &[String]) -> Result<Walk, String> {
    let entry = argv
        .first()
        .filter(|arg| !arg.starts_with("--"))
        .ok_or("missing --walk entry")?;
    let mut walk = Walk {
        entry: entry.clone(),
        ..Walk::default()
    };
    let mut i = 1;
    while i < argv.len() {
        let flag = argv[i].as_str();
        match flag {
            "--count" => {
                walk.count = Some(parse_positive(&take(argv, &mut i, flag)?, flag)? as usize)
            }
            "--bytes" => walk.bytes = Some(parse_positive(&take(argv, &mut i, flag)?, flag)?),
            "--addr" => walk.by_address = true,
            "--noreturn" => take_contract(argv, &mut i, &mut walk.noreturn)?,
            _ => return Err(format!("unexpected --walk argument {flag:?}")),
        }
        i += 1;
    }
    Ok(walk)
}

pub(super) fn run(shared: &[String], walks: &[String]) -> Result<i32, String> {
    let mut args = parse_options(shared, "raw-pcode", true)?;
    if args.view.is_some() || !args.follow || !args.json {
        return Err("--batch requires raw-pcode --follow --json without --as".into());
    }
    if walks.first().is_none_or(|arg| arg != "--walk") {
        return Err("--batch requires --walk <entry>".into());
    }
    let requests = walks[1..]
        .split(|arg| arg == "--walk")
        .map(parse_walk)
        .collect::<Result<Vec<_>, _>>()?;
    if args.raw_base.is_some() {
        for request in &requests {
            require_raw_operand(&request.entry)?;
        }
    }
    let options =
        match mode_options_for_binary(args.mode.as_deref(), &args.binary, args.options.clone()) {
            Ok(options) => options,
            Err(message) => {
                eprintln!("error: {message}");
                return Ok(1);
            }
        };
    // A bounded single query tries a cheaper view before falling back to
    // full discovery. Cache each policy lazily, including a shared load error.
    let (window, full) = (OnceCell::new(), OnceCell::new());
    let program = |args: &DisArgs, bounded| {
        let cell = if bounded { &window } else { &full };
        cell.get_or_init(|| {
            let mut prog = load_view(args, &options, bounded)?;
            kuna_decomp::kuna_mipsunaligned::paint(prog.arch_mut());
            Ok(prog)
        })
        .as_ref()
        .map_err(String::clone)
        .and_then(crate::batch::Query::new)
    };
    let query = |args: &DisArgs| -> crate::batch::Answer {
        let bounded = flow::bounded(args);
        let (view, region) = resolve_from(args, ViewRequest::Code, bounded, |windowed| {
            program(args, windowed)
        })?;
        let out = with_region(view.program, args, region, flow::walk)?;
        for note in out.notes {
            eprintln!("note: {note}");
        }
        Ok((out.text, out.error))
    };
    Ok(crate::batch::emit(requests.into_iter().map(|walk| {
        args.spec.clone_from(&walk.entry);
        args.by_address = walk.by_address;
        args.count = walk.count;
        args.bytes = walk.bytes;
        args.noreturn = walk.noreturn;
        (walk.entry, query(&args))
    })))
}
