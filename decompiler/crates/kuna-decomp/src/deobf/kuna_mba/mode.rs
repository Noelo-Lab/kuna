use kuna_base::error::{KunaError, KunaResult};

use super::NAME;
use crate::architecture::Architecture;
use crate::kuna_deobf::Selection;
use crate::kuna_devirtualize;

/// When the `mba` technique runs: the value of `option mba` (`--mba` is `on`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MbaMode {
    Off,
    Auto,
    On,
}

impl MbaMode {
    pub fn parse(value: &str) -> KunaResult<MbaMode> {
        match value {
            "off" => Ok(MbaMode::Off),
            "auto" => Ok(MbaMode::Auto),
            "" | "on" => Ok(MbaMode::On),
            other => Err(KunaError::parse(format!("Unknown mba value: {other} (expected auto, on or off)"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MbaMode::Off => "off",
            MbaMode::Auto => "auto",
            MbaMode::On => "on",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            MbaMode::Off => "Mixed boolean-arithmetic simplification turned off",
            MbaMode::Auto => "Mixed boolean-arithmetic simplification set to auto (where deobfuscate names mba or devirtualize)",
            MbaMode::On => "Mixed boolean-arithmetic simplification turned on",
        }
    }

    /// `auto` waits for the user to name `mba` or `devirtualize`: a virtual machine
    /// that detection found does not turn it on.
    pub(crate) fn runs(self, selection: &Selection) -> bool {
        match self {
            MbaMode::Off => false,
            MbaMode::Auto => [NAME, kuna_devirtualize::NAME].iter().any(|name| selection.names(name)),
            MbaMode::On => true,
        }
    }
}

impl Architecture {
    /// Is mixed boolean-arithmetic simplified in the functions decompiled now?
    pub(crate) fn simplifies_mba(&self) -> bool {
        !self.kuna_mba_withdrawn && self.mba.runs(&self.deobfuscate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_technique_runs_only_where_it_is_asked_for() {
        for (list, by_default) in
            [("auto", false), ("off", false), ("mba", true), ("devirtualize", true), ("devirtualize,mba", true)]
        {
            let selection = Selection::parse(list).unwrap();
            assert_eq!(MbaMode::Auto.runs(&selection), by_default, "{list}");
            assert!(MbaMode::On.runs(&selection), "{list}");
            assert!(!MbaMode::Off.runs(&selection), "{list}");
        }
    }

    #[test]
    fn every_value_reads_back_and_others_are_refused() {
        for mode in [MbaMode::Off, MbaMode::Auto, MbaMode::On] {
            assert_eq!(MbaMode::parse(mode.as_str()).unwrap(), mode);
        }
        assert!(MbaMode::parse("devirtualize").is_err());
    }
}
