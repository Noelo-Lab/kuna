//! Compare Kuna-decompiled C from local executables.

use kuna_console::engine::{ConsoleProgram, EntryProvenance, EntrySelector, FunctionEntry};
use kuna_console::project::{decompile_targets_with, DecompileOptions};
use serde::Serialize;
use similar::TextDiff;

use super::{corpus_io, parse_address};

const MAX_CODE_LINES: usize = 1000;

struct Args<'a> {
    binary: &'a str,
    address: Option<&'a str>,
    name: Option<&'a str>,
    reference: &'a str,
    reference_address: u64,
    json: bool,
}

pub(super) fn cmd_compare(argv: &[String]) -> i32 {
    let args = match parse(argv) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("kuna bsim compare: {err}");
            return 2;
        }
    };
    match compare(&args) {
        Ok(out) => crate::output::emit_with_status(&out, 0),
        Err(err) => {
            eprintln!("kuna bsim compare: {}", super::TerminalText(&err));
            1
        }
    }
}

fn parse(argv: &[String]) -> Result<Args<'_>, String> {
    let (mut binary, mut address, mut name, mut reference, mut entry) =
        (None, None, None, None, None);
    let mut json = false;
    let mut iter = argv.iter().map(String::as_str);
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().ok_or_else(|| format!("{flag} requires a value"));
        match flag {
            "--address" => address = Some(value()?),
            "--name" => name = Some(value()?),
            "--reference" if reference.is_none() => reference = Some(value()?),
            "--reference-address" if entry.is_none() => {
                entry = Some(parse_address(value()?)?);
            }
            "--json" => json = true,
            s if !s.starts_with('-') && binary.is_none() => binary = Some(s),
            _ => return Err(format!("unexpected argument {flag:?}")),
        }
    }
    if address.is_some() == name.is_some() {
        return Err("choose one source function with --address or --name".into());
    }
    let (Some(reference), Some(reference_address)) = (reference, entry) else {
        return Err("provide --reference and --reference-address to select the reference entry".into());
    };
    Ok(Args {
        binary: binary.ok_or_else(|| "a source binary is required".to_owned())?,
        address,
        name,
        reference,
        reference_address,
        json,
    })
}

#[derive(Serialize)]
struct Code {
    text: Option<String>,
    complete: bool,
    error: Option<String>,
}

impl Code {
    fn from_decompilation(text: Option<String>, error: Option<String>) -> Self {
        if error.is_some() {
            return Self { text: None, complete: false, error };
        }
        let Some(mut text) = text.filter(|text| !text.trim().is_empty()) else {
            return Self {
                text: None,
                complete: false,
                error: Some("decompilation did not return code".into()),
            };
        };
        let error = text.match_indices('\n').nth(MAX_CODE_LINES - 1)
            .map(|(i, _)| i + 1)
            .filter(|&end| end < text.len())
            .map(|end| {
                text.truncate(end);
                format!("decompiled code exceeds {MAX_CODE_LINES} lines")
            });
        Self { text: Some(text), complete: error.is_none(), error }
    }

    fn complete_text(&self) -> Option<&str> {
        self.text.as_deref().filter(|text| self.complete && !text.trim().is_empty())
    }
}

fn code_diff(source: &Code, reference: &Code) -> Option<String> {
    Some(TextDiff::from_lines(source.complete_text()?, reference.complete_text()?)
        .unified_diff().header("source", "reference").to_string())
}

#[derive(Serialize)]
struct Function {
    name: String,
    address: String,
    code: Code,
}

#[derive(Serialize)]
struct Reference {
    binary: String,
    executable_md5: Option<String>,
    identity_verified: bool,
    #[serde(flatten)]
    function: Function,
}

fn compare(args: &Args<'_>) -> Result<String, String> {
    let reference = resolve_reference(args)?;
    let source = {
        let mut prog = corpus_io::load_corpus_program(args.binary)?;
        let entry = corpus_io::select_entry(&prog, args.address, args.name)?;
        decompile_entry(&mut prog, entry)
    };
    let reference_code = &reference.function.code;
    let diff = code_diff(&source.code, reference_code);
    if args.json {
        #[derive(Serialize)]
        struct Comparison<'a> {
            binary: &'a str,
            source: Function,
            #[serde(rename = "match")]
            matched: Option<serde_json::Value>,
            reference: Reference,
            diff: Option<String>,
        }
        let mut out = serde_json::to_string_pretty(&Comparison {
            binary: args.binary, source, matched: None, reference, diff,
        }).map_err(|err| err.to_string())?;
        out.push('\n');
        return Ok(out);
    }
    let evidence = match diff {
        Some(diff) if diff.is_empty() => "Decompiled C is textually identical.\n".to_owned(),
        Some(diff) => diff,
        None => format!(
            "C diff unavailable: {}\n\n--- Source C ---\n{}\n--- Reference C ---\n{}\n",
            source.code.error.as_deref().or(reference_code.error.as_deref()).unwrap_or("incomplete code"),
            source.code.text.as_deref().unwrap_or("(no code returned)"),
            reference_code.text.as_deref().unwrap_or("(no code returned)"),
        ),
    };
    Ok(format!("{} @ {} vs {} @ {} [{}]\n{evidence}",
        super::TerminalText(&source.name), source.address,
        super::TerminalText(&reference.function.name), reference.function.address,
        super::TerminalText(&reference.binary)))
}

fn resolve_reference(args: &Args<'_>) -> Result<Reference, String> {
    let mut prog = corpus_io::load_corpus_program(args.reference)?;
    let entry = prog.resolve_entry(&EntrySelector::Numeric(args.reference_address))
        .map_err(|err| format!("reference: {err}"))?;
    Ok(Reference {
        binary: args.reference.into(),
        executable_md5: None,
        identity_verified: false,
        function: decompile_entry(&mut prog, entry),
    })
}

fn decompile_entry(prog: &mut ConsoleProgram, entry: FunctionEntry) -> Function {
    let external = entry.provenance == EntryProvenance::UndefinedExternal
        && !prog.entry_bytes_mapped(&entry.addr);
    let options = DecompileOptions { single_target: true, ..DecompileOptions::default() };
    let result = decompile_targets_with(prog, vec![entry], &options)
        .pop().expect("one decompile target returns one result");
    let code = if external && result.error.is_none() {
        Code {
            text: result.code,
            complete: false,
            error: Some("external symbol has no local function body".into()),
        }
    } else {
        Code::from_decompilation(result.code, result.error)
    };
    Function {
        name: result.name,
        address: format!("{:#x}", result.address),
        code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_requires_one_reference_selector_and_a_binary() {
        fn args(tail: &[&str]) -> Vec<String> {
            ["source", "--name", "main"].into_iter().chain(tail.iter().copied())
                .map(str::to_owned).collect()
        }

        let argv = args(&["--reference", "ref", "--reference-address", "0x16"]);
        let offline = parse(&argv).unwrap();
        assert_eq!(offline.reference, "ref");
        assert_eq!(offline.reference_address, 0x16);
        for bad in [
            &["--reference", "ref"][..],
            &["--reference-address", "16"],
            &["--reference", "ref", "--reference-address", "16", "--reference-address", "17"],
            &["--reference", "ref", "--reference-address", "badhex"],
        ] {
            assert!(parse(&args(bad)).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn unavailable_code_is_incomplete_and_has_no_diff() {
        let reference = Code { text: Some("int ref(void) {}\n".into()), complete: true, error: None };
        let source = Code::from_decompilation(None, Some("decompilation failed".into()));
        assert_eq!(code_diff(&source, &reference), None);
        assert_eq!(json!(source), json!({
            "text": null, "complete": false, "error": "decompilation failed"
        }));

        let empty = Code::from_decompilation(Some(" \n".into()), None);
        assert_eq!(code_diff(&empty, &reference), None);
        assert_eq!(json!(empty), json!({
            "text": null, "complete": false, "error": "decompilation did not return code"
        }));
    }

    #[test]
    fn complete_code_at_line_limit_can_be_compared_but_truncated_code_cannot() {
        let text = "line\n".repeat(MAX_CODE_LINES);
        let over_limit = format!("{text}tail");
        let source = Code::from_decompilation(Some(text), None);
        let truncated = Code::from_decompilation(Some(over_limit), None);
        assert_eq!(code_diff(&source, &source).as_deref(), Some(""));
        assert_eq!(code_diff(&truncated, &source), None);
        assert_eq!(code_diff(&source, &truncated), None);
        assert_eq!(truncated.text, source.text);
    }
}
