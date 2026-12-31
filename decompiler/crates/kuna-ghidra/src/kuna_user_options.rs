//! (kuna, issue #2123) kuna options a Ghidra user sets.
//!
//! Ghidra's `setOptions` carries only upstream options, each by a wire element
//! id, and the stock Java side spawns this process with no argument. What the
//! process does inherit is Ghidra's environment, so [`OPTIONS_ENV`] names kuna
//! options as `NAME=VALUE` settings separated by `;`, with the names and values of
//! `kuna decompile --option NAME VALUE`. (No space: Ghidra's `launch.properties`
//! can keep the variable, and its launcher cuts a value at the first one.)
//! They land on every program after the ghidra-mode defaults, which they
//! override, and before the options Ghidra sends. A setting that is refused
//! changes nothing and says so at the top of every function.

use kuna_decomp::architecture::Architecture;
use kuna_decomp::kuna_phases::{lookup_settable, KunaPhase};

/// The variable: `KUNA_GHIDRA_OPTIONS="compactc=on;warnstyle=banner"`.
pub const OPTIONS_ENV: &str = "KUNA_GHIDRA_OPTIONS";

/// The most characters of a refusal that are printed.
const SHOWN: usize = 200;

/// The partition-phase options a decompile reads too, not only the load of a file.
const ACTS_AFTER_LOAD: &[&str] = &["libctypes", "noreturn_known", "sourcelang"];

/// Options of the later phases that act only on what the load of a file found:
/// its string, data and import sections, its format or its compiler's version.
const NEEDS_THE_FILE: &[&str] =
    &["callwide", "chkstkdarwin", "cstringconst", "floatglobals", "globalref", "importdata", "libcnames", "rustfmt"];

/// Options that carry what one function's decompile found to the next one's.
const NEEDS_EVERY_FUNCTION: &[&str] = &["callbacktype", "calleevote", "callerptr", "callrettype"];

/// The settings of one [`OPTIONS_ENV`] value, in the order given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserOptions(Vec<(String, String)>);

impl UserOptions {
    /// Split `text` into its settings; whether they are valid is
    /// [`Self::apply`]'s to say.
    pub fn parse(text: &str) -> UserOptions {
        // The variable cannot hold a NUL, so one can stand for `;;` meanwhile.
        UserOptions(
            text.replace(";;", "\0")
                .split(';')
                .map(str::trim)
                .filter(|setting| !setting.is_empty())
                .map(|setting| {
                    let (name, value) = setting.split_once('=').unwrap_or((setting, ""));
                    (name.trim().replace('\0', ";"), value.trim().replace('\0', ";"))
                })
                .collect(),
        )
    }

    /// Those of this process's environment.
    pub fn from_env() -> UserOptions {
        Self::parse(&std::env::var_os(OPTIONS_ENV).unwrap_or_default().to_string_lossy())
    }

    /// Set each option on `arch`, and return a line for each one refused.
    pub fn apply(&self, arch: &mut Architecture) -> Vec<String> {
        self.0
            .iter()
            .filter_map(|(name, value)| {
                let error = set(arch, name, value).err()?;
                Some(format!("{OPTIONS_ENV}: \"{}\" ignored: {}", shown(&format!("{name}={value}")), shown(&error)))
            })
            .collect()
    }
}

/// `text` as it can stand in one line of a C comment: without a comment
/// delimiter or a control character, and at most [`SHOWN`] characters of it.
fn shown(text: &str) -> String {
    let mut line = String::new();
    let mut last = ' ';
    for c in text.chars().take(SHOWN) {
        if matches!((last, c), ('*', '/') | ('/', '*')) {
            line.push(' ');
        }
        match c {
            '"' | '\'' | '\\' => line.push(c),
            _ => line.extend(c.escape_debug()),
        }
        last = c;
    }
    if text.chars().nth(SHOWN).is_some() {
        line.push_str("...");
    }
    line
}

fn set(arch: &mut Architecture, name: &str, value: &str) -> Result<(), String> {
    if !kuna_decomp::options::KUNA_OPTION_NAMES.contains(&name) {
        let upstream = kuna_decomp::options::UPSTREAM_OPTION_ELEMENTS.iter().any(|e| e.get_name() == name);
        return Err(if upstream {
            "one of the options Ghidra sends; set it in Ghidra's Decompiler options"
        } else if value.is_empty() {
            "write each setting as NAME=VALUE, with ; between settings and ;; for a ; in a value"
        } else {
            "no such kuna option"
        }
        .to_string());
    }
    if value.is_empty() {
        return Err("no value given".to_string());
    }
    if let Some(reason) = no_effect(name, value) {
        return Err(format!("it has no effect in Ghidra, {reason}"));
    }
    arch.set_kuna_option(name, value).map(|_| ()).map_err(|e| e.explain().to_string())
}

/// Why `name` cannot act in this process.
fn no_effect(name: &str, value: &str) -> Option<&'static str> {
    let partition = lookup_settable(name).is_some_and(|option| option.phase == KunaPhase::P1);
    if (partition && !ACTS_AFTER_LOAD.contains(&name)) || NEEDS_THE_FILE.contains(&name) {
        return Some("which loads the program itself: kuna never reads the file");
    }
    if NEEDS_EVERY_FUNCTION.contains(&name) {
        return Some("which asks for one function at a time: it needs a whole-program run");
    }
    (name == "outlang" && !matches!(value, "c" | "c-language")).then_some("whose Decompiler window reads only C")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_split_on_semicolons_and_the_name_ends_at_the_first_equals_sign() {
        let pairs = |text: &str| UserOptions::parse(text).0;
        let pair = |name: &str, value: &str| (name.to_string(), value.to_string());
        assert_eq!(pairs(""), []);
        assert_eq!(pairs(" ; "), []);
        assert_eq!(pairs("compactc=on"), [pair("compactc", "on")]);
        assert_eq!(
            pairs(" compactc=on ;warnstyle = banner; stackguard;a=b=c;compactc on;"),
            [pair("compactc", "on"), pair("warnstyle", "banner"), pair("stackguard", ""), pair("a", "b=c"), pair("compactc on", "")]
        );
        assert_eq!(
            pairs("outline=f:0x10-0x20;;g:0x30-0x40;compactc=on;;"),
            [pair("outline", "f:0x10-0x20;g:0x30-0x40"), pair("compactc", "on;")]
        );
    }

    #[test]
    fn refused_text_stays_inside_its_comment_and_on_its_line() {
        for (text, printed) in [
            ("bad=*/ evil() /*", "bad=* / evil() / *"),
            ("a=/*/", "a=/ * /"),
            ("**/", "** /"),
            ("a\nb\r\tc\u{1b}[0m", "a\\nb\\r\\tc\\u{1b}[0m"),
            ("\"it's\" \\", "\"it's\" \\"),
        ] {
            assert_eq!(shown(text), printed);
        }
        assert_eq!(shown(&"x".repeat(SHOWN)), "x".repeat(SHOWN));
        assert_eq!(shown(&"x".repeat(100_000)), "x".repeat(SHOWN) + "...");
    }

    #[test]
    fn an_option_that_cannot_act_here_is_named() {
        let listed = [ACTS_AFTER_LOAD, NEEDS_THE_FILE, NEEDS_EVERY_FUNCTION].concat();
        for name in &listed {
            let phase = lookup_settable(name).unwrap_or_else(|| panic!("{name} is not an option")).phase;
            assert_eq!(phase == KunaPhase::P1, ACTS_AFTER_LOAD.contains(name), "{name}");
        }
        for name in ["dwarf", "strings", "noreturn_disc", "wintypes", "cstringconst", "protoorder", "noreturn_known", "libctypes", "compactc"] {
            let acts = ["protoorder", "noreturn_known", "libctypes", "compactc"].contains(&name);
            assert_eq!(no_effect(name, "off").is_none(), acts, "{name}");
        }
        assert!(no_effect("outlang", "rust").is_some() && no_effect("outlang", "c").is_none());
    }
}
