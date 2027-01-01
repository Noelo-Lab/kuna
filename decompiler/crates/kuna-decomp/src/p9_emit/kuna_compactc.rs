//! (kuna) `compactc`: C text without the notes a reader of the program does
//! not need, for a consumer that pays for every token (an LLM agent).
//!
//! `off`, the default, changes nothing. `comments` leaves out the storage
//! comment of each local declaration (`int v2; // r12d`) and the note a
//! P8 structuring rewrite leaves on the line it reshaped (`// branch-flip`, the
//! prototype's `// early-return x2`), under either `warnstyle`. Those notes say
//! how the same program was printed, not what it does; the engine's warnings
//! (`// no-return`, `// jump-as-call`, `// tail-call`, a full `warn:` text) say
//! something about the program and stay. A note left out is not recorded in the
//! JSON `warnings` either, which lists the warnings the code carries.
//!
//! `on` does the same and also spells a bit reinterpretation as
//! `KUNA_BITCAST(F, T, x)`, the value whose bytes are those of `x` converted to
//! `F`, read as a `T`. A project export's header defines the macro as the
//! union compound literal the default prints,
//! `((union { F from; T to; }){ .from = (x) }).to`, so the export compiles
//! exactly as before. A single-function render prints the name with no
//! definition. A type whose spelling holds a comma cannot be a macro argument
//! and keeps the union.

use kuna_base::error::{KunaError, KunaResult};

use crate::printc::warning_slug;

/// `compactc off|comments|on`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OptionCompactC;

/// What `compactc` leaves out of the C text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompactC {
    #[default]
    Off,
    Comments,
    On,
}

impl CompactC {
    /// Storage comments and structuring notes are left out.
    pub fn drops_notes(self) -> bool {
        self != CompactC::Off
    }

    /// A bit reinterpretation prints as [`BITCAST`].
    pub fn bitcast_macro(self) -> bool {
        self == CompactC::On
    }
}

impl OptionCompactC {
    /// The option name.
    pub const NAME: &'static str = "compactc";

    /// Parse + validate the value; the caller performs the printer write
    /// (`PrintCOptions::compact_c`).
    pub fn apply(&self, p1: &str) -> KunaResult<(CompactC, String)> {
        let (mode, msg) = match p1 {
            "off" => (CompactC::Off, "Compact C output turned off"),
            "comments" => (CompactC::Comments, "Compact C output turned on for comments"),
            "on" => (CompactC::On, "Compact C output turned on"),
            other => {
                return Err(KunaError::parse(format!(
                    "Unknown compactc value: {other} (expected off|comments|on)"
                )))
            }
        };
        Ok((mode, msg.to_string()))
    }
}

/// The slugs of the notes P8 structuring passes leave, less any ` xN` count:
/// `branchflip`, `taildup` and `returndup`, `crossjumprevert`, `exitjoin`,
/// `earlyreturn`, `switchreturn`, `dedupitetail`, `iteregion`, `ifelseflatten`.
pub const RESTRUCTURE_SLUGS: [&str; 9] = [
    "branch-flip",
    "return-dupe",
    "crossjump-dupe",
    "exit-joined",
    "early-return",
    "switch-return",
    "ite-dedupe",
    "ternary",
    "else-flattened",
];

/// The passes whose note has no slug and prints as a full `warn:` text.
const RESTRUCTURE_PASSES: [&str; 2] = ["iteboolean: ", "paramcopyhoist: "];

/// Is the stored warning `text` a structuring note `compactc` leaves out?
pub fn is_restructure_note(text: &str) -> bool {
    if text.strip_prefix("WARNING: ").is_some_and(|body| RESTRUCTURE_PASSES.iter().any(|pass| body.starts_with(pass))) {
        return true;
    }
    let slug = warning_slug(text);
    let base = match slug.rsplit_once(" x") {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => slug.as_str(),
    };
    RESTRUCTURE_SLUGS.contains(&base)
}

/// The macro name a bit reinterpretation prints as under `compactc on`.
pub const BITCAST: &str = "KUNA_BITCAST";

/// The definition a project header carries under `compactc on`.
pub const BITCAST_DEFINE: &str = "#ifndef KUNA_BITCAST\n\
     #define KUNA_BITCAST(F, T, x) (((union { F from; T to; }){ .from = (x) }).to)\n\
     #endif\n";

/// Can `spelling` be one argument of [`BITCAST`]? A comma would split it.
pub fn macro_argument(spelling: &str) -> bool {
    !spelling.contains(',')
}

#[cfg(test)]
#[path = "kuna_compactc/tests.rs"]
mod tests;
