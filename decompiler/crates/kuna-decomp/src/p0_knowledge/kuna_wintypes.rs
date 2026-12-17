//! (kuna `wintypes`) Gate for the Windows API table: the prototypes, typedef
//! names and records of the Windows SDK, applied to a PE image's imports.
//!
//! The table and the pass that reads it are
//! `kuna_analysis::protos::kuna_wintypes`. The types it names are built while
//! the image loads, upstream of every `option` command, so the setting travels
//! as a load-time option ([`crate::kuna_loadoptions`]) and, between the `kuna`
//! command and its console, as [`WINTYPES_ENV`]. `Architecture::analysis_wintypes`
//! is its catalog-visible twin. With `off` the pass does not run and no type of
//! the table exists.

use kuna_base::error::{KunaError, KunaResult};

/// `off` (or `0`, `false`) leaves the Windows API table unread.
pub const WINTYPES_ENV: &str = "KUNA_WINTYPES";

/// Is the Windows API table in force for the load on this thread?
pub fn wintypes_enabled() -> bool {
    crate::kuna_loadoptions::scoped(|o| o.wintypes).unwrap_or_else(crate::kuna_loadoptions::env::wintypes)
}

/// Write the setting where a later `load file` in this process reads it.
pub fn set_wintypes_env(on: bool) {
    std::env::set_var(WINTYPES_ENV, if on { "sdk" } else { "off" });
}

/// Parse `option wintypes off|sdk`.
pub fn parse(value: &str) -> KunaResult<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "sdk" | "on" | "1" | "true" => Ok(true),
        "off" | "0" | "false" => Ok(false),
        other => Err(KunaError::lowlevel(format!("wintypes: expected `off` or `sdk`, got `{other}`"))),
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
        for (value, want) in [("off", false), ("0", false), ("false", false), ("sdk", true), ("on", true), ("future", true)] {
            std::env::set_var(WINTYPES_ENV, value);
            assert_eq!(wintypes_enabled(), want, "{value}");
        }
        for on in [true, false] {
            set_wintypes_env(on);
            assert_eq!(wintypes_enabled(), on);
        }
        match saved {
            Some(v) => std::env::set_var(WINTYPES_ENV, v),
            None => std::env::remove_var(WINTYPES_ENV),
        }
        assert!(parse("mingw").is_err());
        assert_eq!(parse(" SDK ").unwrap(), true);
    }
}
