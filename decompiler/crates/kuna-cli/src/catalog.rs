//! Discover, render and validate the registered option catalog.
//!
//! The linked engine supplies static JSON by default; an explicit console
//! override keeps external queries. This module renders a table, indented JSON
//! or the generated Markdown manual. Validation compares the catalog with
//! [`kuna_decomp::options::KUNA_OPTION_NAMES`] to reject missing or stale rows.
//! `--engine <managed engine>|all` adds a managed engine's rows (for the JVM,
//! `docs/options-jvm.md`); the default query is the native catalog alone.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use kuna_console::kuna_buildstamp;
use kuna_decomp::kuna_phases::{emit_catalog_json, emit_catalog_json_one, emit_catalog_markdown};
use kuna_decomp::options::KUNA_OPTION_NAMES;

use crate::args::take_value;
use crate::jsonfmt::{dumps_indent2, extract_json_span, parse, Json};
use crate::managed::{catalog as managed, ENGINES};
use crate::paths;

/// Read the local static catalog unless the caller selected an external console.
fn run_catalog(option: Option<&str>, pinned_by: Option<&str>) -> Result<Json, String> {
    if pinned_by.is_some() {
        return run_external_catalog(option, pinned_by);
    }
    let out = match option {
        Some(option) => emit_catalog_json_one(option, None)
            .ok_or_else(|| format!("unknown option: {option:?}"))?,
        None => emit_catalog_json(|_| None),
    };
    parse(&out).ok_or_else(|| "could not parse `phase catalog` JSON".to_string())
}

/// Run `decomp_dbg phase catalog [<option>]` for an explicit console override.
fn run_external_catalog(option: Option<&str>, pinned_by: Option<&str>) -> Result<Json, String> {
    let engine = paths::decomp_dbg()?;
    let specs = paths::specs_dir();
    let cmd = match option {
        None => "phase catalog\nquit\n".to_string(),
        Some(o) => format!("phase catalog {o}\nquit\n"),
    };

    let output = engine
        .command()
        .arg("-s")
        .arg(&specs)
        .env("SLEIGHHOME", &specs)
        .env(
            kuna_buildstamp::PARENT_ENV,
            kuna_buildstamp::identity(kuna_buildstamp::ChildKind::Engine),
        )
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(mut sin) = child.stdin.take() {
                let _ = sin.write_all(cmd.as_bytes());
            }
            child.wait_with_output()
        })
        .map_err(|e| format!("failed to run decomp_dbg: {e}"))?;
    kuna_buildstamp::report(
        kuna_buildstamp::ChildKind::Engine,
        String::from_utf8_lossy(&output.stderr).into_owned(),
        "decomp_dbg",
        &engine.path,
        pinned_by,
    );

    let out = String::from_utf8_lossy(&output.stdout);
    if out.contains("Unknown settable option") {
        return Err(format!("unknown option: {:?}", option.unwrap_or("")));
    }
    let span = extract_json_span(&out).ok_or_else(|| {
        format!(
            "could not parse `phase catalog` output; decompiler said:\n{}",
            out.trim().chars().take(2000).collect::<String>()
        )
    })?;
    parse(span).ok_or_else(|| "could not parse `phase catalog` JSON".to_string())
}

/// Normalize to a `Vec` of object entries (the catalog is an array; a single
/// option comes back as one object).
fn entries(v: &Json) -> Vec<&Json> {
    match v {
        Json::Array(items) => items.iter().collect(),
        obj @ Json::Object(_) => vec![obj],
        _ => Vec::new(),
    }
}

/// Which engine's rows a catalog query covers. `Default` (no `--engine`, or
/// the legacy `cpp|rust`) is the native catalog exactly as it always was; a
/// managed engine's option name given to `--option` still finds its row
/// there. The others tag every row with `engine` (and `aliases`).
#[derive(Clone, Copy)]
enum Engine {
    Default,
    Native,
    Managed(&'static dyn kuna_managed::Engine),
    All,
}

impl Engine {
    fn parse(value: Option<&str>) -> Result<Engine, String> {
        match value {
            None | Some("cpp") | Some("rust") => Ok(Engine::Default),
            Some("native") => Ok(Engine::Native),
            Some("all") => Ok(Engine::All),
            Some(other) => ENGINES
                .iter()
                .find(|e| e.name() == other)
                .map(|e| Engine::Managed(*e))
                .ok_or_else(|| {
                    let names: Vec<&str> = std::iter::once("native")
                        .chain(ENGINES.iter().map(|e| e.name()))
                        .collect();
                    format!(
                        "unknown --engine {other:?} (expected {} or all)",
                        names.join(", ")
                    )
                }),
        }
    }
}

/// `row` with `aliases` (when absent) and `engine` appended.
fn tagged(row: &Json, engine: &str) -> Json {
    let mut row = row.clone();
    if let Json::Object(pairs) = &mut row {
        if !pairs.iter().any(|(k, _)| k == "aliases") {
            pairs.push(("aliases".into(), Json::Array(Vec::new())));
        }
        if !pairs.iter().any(|(k, _)| k == "engine") {
            pairs.push(("engine".into(), Json::Str(engine.into())));
        }
    }
    row
}

/// The rows a query selects, in catalog order: native rows, then managed engines' rows.
fn selected_rows(
    option: Option<&str>,
    pinned_by: Option<&str>,
    engine: Engine,
) -> Result<Vec<Json>, String> {
    let only = match (engine, option) {
        (Engine::Managed(e), _) => Some(e),
        (Engine::Default | Engine::All, Some(name))
            if emit_catalog_json_one(name, None).is_none() =>
        {
            ENGINES.iter().copied().find(|e| managed::knows(*e, name))
        }
        _ => None,
    };
    let mut rows = Vec::new();
    if only.is_none() {
        let v = run_catalog(option, pinned_by)?;
        for e in entries(&v) {
            rows.push(if matches!(engine, Engine::Default) {
                e.clone()
            } else {
                tagged(e, "native")
            });
        }
    }
    match only {
        Some(e) => {
            let found = managed::rows(e, option);
            if let (true, Some(name)) = (found.is_empty(), option) {
                return Err(format!("unknown option: {name:?}"));
            }
            rows.extend(found);
        }
        None if matches!(engine, Engine::All) && option.is_none() => {
            rows.extend(ENGINES.iter().flat_map(|e| managed::rows(*e, None)));
        }
        None => {}
    }
    Ok(rows)
}

fn member<'a>(row: &'a Json, key: &str) -> Option<&'a Json> {
    let Json::Object(pairs) = row else {
        return None;
    };
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn field<'a>(row: &'a Json, key: &str) -> Option<&'a str> {
    match member(row, key)? {
        Json::Str(text) => Some(text),
        _ => None,
    }
}

fn arr_field<'a>(row: &'a Json, key: &str) -> Vec<&'a str> {
    let Some(Json::Array(items)) = member(row, key) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            Json::Str(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn matches_search(row: &Json, query: &str) -> bool {
    ["option", "summary"]
        .iter()
        .filter_map(|key| field(row, key))
        .any(|value| value.to_lowercase().contains(query))
        || ["aliases", "symptoms"]
            .iter()
            .flat_map(|key| arr_field(row, key))
            .any(|value| value.to_lowercase().contains(query))
}

/// `--markdown`: the option catalog (`kuna docs options`), rendered in-process
/// straight from `SETTABLE_TABLE` (`kuna_phases::emit_catalog_markdown`) -- no
/// live values, byte-stable. The options-md workflow commits it to
/// `docs/options.md` after each push to main.
fn cmd_markdown(option: Option<&str>, engine: Engine) -> i32 {
    if let Some(o) = option {
        eprintln!("error: --markdown renders the whole catalog (got --option {o}); use --json/--option for one row");
        return 2;
    }
    match engine {
        Engine::Default | Engine::Native => {
            crate::output::emit_with_status(&emit_catalog_markdown(), 0)
        }
        Engine::Managed(e) => crate::output::emit_with_status(&managed::markdown(e), 0),
        Engine::All => {
            let others: String = ENGINES
                .iter()
                .map(|e| format!(" or --engine {0} (docs/options-{0}.md)", e.name()))
                .collect();
            eprintln!("error: --markdown renders one engine's catalog: --engine native (docs/options.md){others}");
            2
        }
    }
}

fn cmd_text(rows: &[Json], brief: bool) -> i32 {
    let mut text = String::new();
    for e in rows {
        let flag = if matches!(member(e, "destructive_as_default"), Some(Json::Bool(true))) {
            "  (opt-in: destructive as global default)"
        } else {
            ""
        };
        let values = format!("{{{}}}", arr_field(e, "values").join("|"));
        let _ = writeln!(
            text,
            "{:<20} {:<20} default={:<10} [{}/{}] tier={}{}",
            field(e, "option").unwrap_or(""),
            values,
            field(e, "default").unwrap_or(""),
            field(e, "phase").unwrap_or(""),
            field(e, "subphase").unwrap_or(""),
            field(e, "tier").unwrap_or("?"),
            flag,
        );
        if brief {
            continue;
        }
        let _ = writeln!(text, "    {}", field(e, "summary").unwrap_or(""));
        let _ = writeln!(text, "    when: {}", field(e, "use_when").unwrap_or(""));
        let src = field(e, "source_decompiler").unwrap_or("");
        let kind = field(e, "change_kind").unwrap_or("");
        if !src.is_empty() || !kind.is_empty() {
            let _ = writeln!(
                text,
                "    from: {} ({})",
                if src.is_empty() { "?" } else { src },
                if kind.is_empty() { "?" } else { kind }
            );
        }
        let insp = field(e, "inspiration").unwrap_or("");
        if !insp.is_empty() {
            let _ = writeln!(text, "    inspiration: {insp}");
        }
        let aliases = arr_field(e, "aliases");
        if !aliases.is_empty() {
            let _ = writeln!(text, "    aliases: {}", aliases.join(", "));
        }
    }
    crate::output::emit_with_status(&text, 0)
}

/// `--check`: verify the catalog documents exactly the registered kuna options.
///
/// Compare the selected catalog's option names with this build's registered set
/// (`KUNA_OPTION_NAMES`). A registered option with no row is undiscoverable;
/// a row matching no registered option is stale. An explicit console override
/// selects that binary's catalog; otherwise both sets come from this build.
fn cmd_check(pinned_by: Option<&str>) -> i32 {
    let v = match run_catalog(None, pinned_by) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let cat: BTreeSet<String> = entries(&v)
        .iter()
        .filter_map(|e| field(e, "option").map(|s| s.to_string()))
        .collect();
    let registered: BTreeSet<String> = KUNA_OPTION_NAMES.iter().map(|s| s.to_string()).collect();

    let mut problems: Vec<String> = Vec::new();
    for name in registered.difference(&cat) {
        problems.push(format!(
            "registered kuna option {name:?} has no catalog row (undiscoverable)"
        ));
    }
    for name in cat.difference(&registered) {
        problems.push(format!(
            "catalog row {name:?} matches no registered kuna option (stale)"
        ));
    }

    let mut managed_ok = String::new();
    for engine in ENGINES {
        let (found, ok) = managed::check(*engine);
        problems.extend(found);
        managed_ok.push_str(&ok);
    }

    if !problems.is_empty() {
        eprintln!("catalog DRIFT:");
        for p in &problems {
            eprintln!("  - {p}");
        }
        return 1;
    }
    crate::output::emit_with_status(
        &format!("catalog OK: documents exactly the registered kuna options\n{managed_ok}"),
        0,
    )
}

pub fn run(argv: &[String]) -> Result<i32, String> {
    let mut option: Option<String> = None;
    let mut tier: Option<String> = None;
    let mut search = None;
    let mut json = false;
    let mut markdown = false;
    let mut check = false;
    let mut engine: Option<String> = None;
    let mut decomp_dbg_flag = false;
    // --decomp-dbg / --sleighpath are accepted (Python had them); they map to the
    // env overrides paths.rs already honors, so just set them.
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--option" => option = Some(take_value(argv, &mut i, "--option")?),
            "--search" => search = Some(take_value(argv, &mut i, "--search")?.to_lowercase()),
            "--tier" => tier = Some(take_value(argv, &mut i, "--tier")?),
            "--json" => json = true,
            "--markdown" => markdown = true,
            "--check" => check = true,
            "--engine" => engine = Some(take_value(argv, &mut i, "--engine")?),
            "--decomp-dbg" => {
                std::env::set_var("KUNA_DECOMP_DBG", take_value(argv, &mut i, "--decomp-dbg")?);
                decomp_dbg_flag = true;
            }
            "--sleighpath" => {
                std::env::set_var("KUNA_SPECS", take_value(argv, &mut i, "--sleighpath")?);
            }
            "-h" | "--help" => {
                usage_catalog();
                return Ok(0);
            }
            s if s.starts_with("--") => {
                return Err(format!("unknown option {s}"));
            }
            other => {
                return Err(format!("unexpected argument {other:?}"));
            }
        }
        i += 1;
    }
    // argparse mutually-exclusive group: at most one of json/markdown/check.
    if (json as u8) + (markdown as u8) + (check as u8) > 1 {
        return Err("--json, --markdown, --check are mutually exclusive".into());
    }
    if search.is_some() && (markdown || check) {
        return Err("--search requires text or JSON output".into());
    }
    let selected = Engine::parse(engine.as_deref())?;
    if matches!(selected, Engine::Default) {
        crate::apply_engine(engine.as_deref());
    }
    let pinned_by = if decomp_dbg_flag {
        Some("--decomp-dbg")
    } else {
        paths::pinned_by("KUNA_DECOMP_DBG")
    };

    if check {
        return Ok(cmd_check(pinned_by));
    }
    if markdown {
        return Ok(cmd_markdown(option.as_deref(), selected));
    }
    let mut rows = match selected_rows(option.as_deref(), pinned_by, selected) {
        Ok(rows) => rows,
        Err(error) => {
            eprintln!("error: {error}");
            return Ok(1);
        }
    };
    if let Some(tier) = tier.as_deref() {
        rows.retain(|row| field(row, "tier") == Some(tier));
    }
    if let Some(query) = search.as_deref() {
        rows.retain(|row| matches_search(row, query));
    }
    Ok(if json {
        crate::output::emit_with_status(&format!("{}\n", dumps_indent2(&Json::Array(rows))), 0)
    } else {
        cmd_text(&rows, search.is_some())
    })
}

fn usage_catalog() {
    eprintln!(
        "usage: kuna catalog [--json|--markdown|--check] [--option NAME] [--search TEXT] \\\n\
         \x20                   [--tier transform|analysis|core] [--decomp-dbg P] \\\n\
         \x20                   [--sleighpath D] [--engine native|jvm|all]\n\
         \n\
         List the settable phase-model assertions -- the decisions `--option NAME VALUE`\n\
         flips on every decompiling surface.  Each row carries its phase, tier, values,\n\
         default, the symptoms it addresses and when to flip it.\n\
         By default the catalog comes from this binary, without a console or specs.\n\
         --decomp-dbg P or a non-empty KUNA_DECOMP_DBG selects an external console\n\
         instead (the flag wins); a missing selected console is an error.\n\
         --sleighpath and --engine remain accepted but do not select that route.\n\
         --markdown always renders this binary's catalog.\n\
         \n\
         --json is the machine-readable form an agent selects options from: an\n\
         ARRAY, one object per option, [{{option,values,default,phase,subphase,tier,\n\
         summary,use_when,symptoms,..}}] (one element with --option NAME).  It and\n\
         `kuna docs --json` are the two array-rooted documents; every other --json\n\
         is an object.\n\
         --markdown renders the option catalog (tier-grouped, symptom-indexed).\n\
         --check cross-checks the selected catalog against this binary's registered\n\
         option names and exits nonzero on drift; this is the CI gate.\n\
         --search TEXT matches option names, aliases, summaries and symptoms (case-insensitive).\n\
         Text results show one line per option. Add --json for full rows.\n\
         --option NAME reports one row; --tier keeps one tier, in the table and\n\
         in --json.\n\
         \n\
         --engine jvm lists the JVM engine's options (class files, jars), --engine all\n\
         both, each row tagged `engine` and `aliases`; --markdown --engine jvm\n\
         regenerates docs/options-jvm.md. Without --engine the catalog is the native\n\
         one (cpp|rust are accepted as before); --option still finds a JVM name.\n\
         \n\
         Upstream OptionDatabase names (maxinstruction, errortoomanyinstructions, ..)\n\
         are reachable through --option but are NOT catalog rows, so they do not\n\
         appear here.  Mode presets are `kuna modes`."
    );
}
