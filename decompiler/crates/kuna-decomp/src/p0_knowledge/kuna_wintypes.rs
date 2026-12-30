//! (kuna `wintypes`) Gate for the Windows API table: the prototypes, typedef
//! names and records of the Windows SDK, applied to a PE image's imports.
//!
//! The table and the pass that reads it are
//! `kuna_analysis::protos::kuna_wintypes`. The types it names are built while
//! the image loads, upstream of every `option` command, so the setting travels
//! as a load-time option ([`crate::kuna_loadoptions`]) and, between the `kuna`
//! command and its console, as [`WINTYPES_ENV`]. `Architecture::analysis_wintypes`
//! is its catalog-visible twin. With `off` the pass does not run and no type of
//! the table exists. `sdk` keeps the numbers the printer names under the
//! default, `constants`.

use kuna_base::error::{KunaError, KunaResult};

/// `off` (or `0`, `false`) leaves the Windows API table unread, and `sdk`
/// keeps the numbers.
pub const WINTYPES_ENV: &str = "KUNA_WINTYPES";

/// The setting for the load on this thread.
pub fn wintypes_mode() -> Mode {
    crate::kuna_loadoptions::scoped(|o| o.wintypes).unwrap_or_else(crate::kuna_loadoptions::env::wintypes)
}

/// Is the Windows API table in force for the load on this thread?
pub fn wintypes_enabled() -> bool {
    wintypes_mode() != Mode::Off
}

/// Write the setting where a later `load file` in this process reads it.
pub fn set_wintypes_env(mode: Mode) {
    std::env::set_var(WINTYPES_ENV, mode.as_str());
}

/// `option wintypes`: whether the table is read, and whether the printer names
/// the constants of the slots it ties to a set of values
/// ([`crate::kuna_winconstants`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    Sdk,
    Constants,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Sdk => "sdk",
            Mode::Constants => "constants",
        }
    }
}

/// Parse `option wintypes off|sdk|constants`.
pub fn parse(value: &str) -> KunaResult<Mode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "constants" | "on" | "1" | "true" => Ok(Mode::Constants),
        "sdk" => Ok(Mode::Sdk),
        "off" | "0" | "false" => Ok(Mode::Off),
        other => Err(KunaError::lowlevel(format!("wintypes: expected `off`, `sdk` or `constants`, got `{other}`"))),
    }
}

/// The setting an environment value states: anything but `off` or `sdk` is the
/// default.
pub fn from_env_value(value: &str) -> Mode {
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "false" => Mode::Off,
        "sdk" => Mode::Sdk,
        _ => Mode::Constants,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_turns_it_off_and_nothing_else_does() {
        let saved = std::env::var_os(WINTYPES_ENV);
        std::env::remove_var(WINTYPES_ENV);
        assert!(wintypes_enabled(), "unset is the default");
        assert_eq!(wintypes_mode(), Mode::Constants);
        for (value, want) in [("off", false), ("0", false), ("false", false), ("sdk", true), ("on", true), ("future", true)] {
            std::env::set_var(WINTYPES_ENV, value);
            assert_eq!(wintypes_enabled(), want, "{value}");
        }
        for mode in [Mode::Constants, Mode::Sdk, Mode::Off] {
            set_wintypes_env(mode);
            assert_eq!(wintypes_mode(), mode);
        }
        match saved {
            Some(v) => std::env::set_var(WINTYPES_ENV, v),
            None => std::env::remove_var(WINTYPES_ENV),
        }
        assert!(parse("mingw").is_err());
        assert_eq!(parse(" SDK ").unwrap(), Mode::Sdk);
        assert_eq!(parse("constants").unwrap(), Mode::Constants);
        assert_eq!(parse("on").unwrap(), Mode::Constants);
    }
}
