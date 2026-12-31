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

/// The variable: `KUNA_GHIDRA_OPTIONS="compactc=on;warnstyle=banner"`.
pub const OPTIONS_ENV: &str = "KUNA_GHIDRA_OPTIONS";

/// Options that cannot be turned on here, with the reason.
const REFUSED: [(&str, &str); 1] =
    [("stackstruct", "Ghidra cannot read back a function whose local has a synthesized structure type")];

/// The settings of one [`OPTIONS_ENV`] value, in the order given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserOptions(Vec<(String, String)>);

impl UserOptions {
    /// Split `text` into its settings; whether they are valid is
    /// [`Self::apply`]'s to say.
    pub fn parse(text: &str) -> UserOptions {
        UserOptions(
            text.split(';')
                .map(str::trim)
                .filter(|setting| !setting.is_empty())
                .map(|setting| {
                    let (name, value) = setting.split_once('=').unwrap_or((setting, ""));
                    (name.trim().to_string(), value.trim().to_string())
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
                Some(format!("{OPTIONS_ENV}: \"{name}={value}\" ignored: {error}"))
            })
            .collect()
    }
}

fn set(arch: &mut Architecture, name: &str, value: &str) -> Result<(), String> {
    if !kuna_decomp::options::KUNA_OPTION_NAMES.contains(&name) {
        let upstream = kuna_decomp::options::UPSTREAM_OPTION_ELEMENTS.iter().any(|e| e.get_name() == name);
        return Err(if name.contains(char::is_whitespace) {
            "write each setting as NAME=VALUE, with ; between settings".to_string()
        } else if upstream {
            "one of the options Ghidra sends; set it in Ghidra's Decompiler options".to_string()
        } else {
            "no such kuna option".to_string()
        });
    }
    if value.is_empty() {
        return Err("no value given".to_string());
    }
    if let Some((_, reason)) = REFUSED.iter().find(|(refused, _)| *refused == name && value != "off") {
        return Err(reason.to_string());
    }
    arch.set_kuna_option(name, value).map(|_| ()).map_err(|e| e.explain().to_string())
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
    }
}
