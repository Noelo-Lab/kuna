use kuna_base::error::{KunaError, KunaResult};

use crate::funcdata::Funcdata;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpaquePredicateMode {
    Off,
    Auto,
    On,
}

impl OpaquePredicateMode {
    pub fn parse(value: &str) -> KunaResult<(OpaquePredicateMode, &'static str)> {
        match value {
            "off" => Ok((
                OpaquePredicateMode::Off,
                "Constant-comparison folding turned off",
            )),
            "auto" => Ok((
                OpaquePredicateMode::Auto,
                "Constant-comparison folding set to auto",
            )),
            "" | "on" => Ok((
                OpaquePredicateMode::On,
                "Constant-comparison folding turned on",
            )),
            other => Err(KunaError::parse(format!(
                "Unknown opaquepredicate value: {other} (expected off, auto or on)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            OpaquePredicateMode::Off => "off",
            OpaquePredicateMode::Auto => "auto",
            OpaquePredicateMode::On => "on",
        }
    }

    pub(super) fn acts_in(self, data: &Funcdata) -> bool {
        let deobfuscates =
            data.get_arch().deobfuscate_mba || data.kuna_body().policy.fold_opaque_predicates;
        let wanted = match self {
            OpaquePredicateMode::Off => false,
            OpaquePredicateMode::Auto => deobfuscates,
            OpaquePredicateMode::On => true,
        };
        wanted && !(deobfuscates && crate::kuna_mba::switch_awaits_labels(data))
    }
}
