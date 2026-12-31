//! (kuna) C for the check of the read ports of Carmel's DATA memory.
//!
//! More than two reads of one zone in an issue enter vector 2, the hardware error, and
//! damage operands of that issue. The lift stops there with `dataPortError(2)`. The C
//! enters the same vector with the `_trap` of `ccarm` ([`definition`]). But on the chip
//! the issue and the one behind it have already run on entry, and a handler that
//! returns leaves the damaged operands. A function that keeps a check says this
//! path is incomplete ([`note`]).
//!
//! A function of the program can have the name of either (the compiler adds an
//! underscore to `trap`). The compiler accepts a declaration of `_trap` like its own,
//! and a call without the definition in the same file is a trap for it. So
//! [`crate::kuna_unitcalls::header_block`] stops the build for a call of the program's
//! `_trap`, which [`calls_entry`] finds, and for its declaration beside a check.

use kuna_num::opcodes::OpCode;

use crate::architecture::Architecture;
use crate::funcdata::Funcdata;

/// The operation of the lift, and the function that the C calls.
pub(crate) const CHECK: &str = "dataPortError";
/// The function of `ccarm` that [`definition`] calls.
pub(crate) const ENTRY: &str = "_trap";
/// The start of the warning, which has a kind of its own.
pub(crate) const INCOMPLETE: &str = "Incomplete where dataPortError is reached";

/// The C of the entry for `ccarm`, if `name` is the check.
pub(crate) fn definition(name: &str) -> Option<String> {
    (name == CHECK).then(|| {
        "/* The entry of vector 2 only. The chip also damages operands of the issue that reads too much, and enters\n   \
         one issue later. If the handler returns, the C behind this call does not do what the program does. */\n\
         _inline void dataPortError(unsigned int vector)\n{\n  _trap(vector);\n}\n"
            .to_owned()
    })
}

/// The declaration for `ccarm` of an operation where no result is known. The lift passes
/// `loopStateError` a constant and `portTrapArmed` a word with the new bits. Neither has a
/// definition, so the program does not link until something stops there.
pub(crate) fn declaration(name: &str) -> Option<String> {
    let parameter = match name {
        "loopStateError" => "reason",
        "portTrapArmed" => "bits",
        _ => return None,
    };
    Some(format!("extern void {name}(unsigned int {parameter}); /* must stop */\n"))
}

/// Whether a call that prints as `name` would be a trap for the compiler of `arch`.
pub(crate) fn calls_entry(arch: &Architecture, name: &str) -> bool {
    name == ENTRY && crate::kuna_wordc::applies(arch)
}

/// The warning for a function that can still reach the check.
pub(crate) fn note(fd: &Funcdata, arch: &Architecture) -> Option<String> {
    // Another processor can have an operation of this name.
    if !crate::kuna_wordc::applies(arch) {
        return None;
    }
    let check = arch.userops.get_op_by_name(CHECK.as_bytes())?.get_index() as u64;
    fd.obank()
        .iter_code(OpCode::CPUI_CALLOTHER)
        .filter_map(|op| fd.vbank().get(fd.obank().get(op).filter(|op| !op.is_dead())?.get_in(0)?))
        .any(|index| index.get_offset() == check)
        .then(|| format!("WARNING: {INCOMPLETE}: the damaged operands and a return from vector 2 are not modelled"))
}

#[cfg(test)]
mod tests {
    use crate::kuna_unitcalls::header_block;

    #[test]
    fn only_ccarm_gets_the_entry_and_a_program_name_stops_it() {
        let call = ["void dataPortError(KUNA_ANY_ARGS);"];
        let free = header_block(call, |_| false, true);
        assert_eq!(free.matches("  _trap(vector);\n").count(), 1, "{free}");
        assert!(free.contains("#if !defined(dataPortError) && !defined(_CCARM)\nextern void dataPortError(KUNA_ANY_ARGS);"), "{free}");
        let taken = header_block(call, |name| name == "dataPortError", true);
        assert!(taken.contains("#error \"dataPortError is ") && !taken.contains("_trap"), "{taken}");
        let other = header_block(call, |_| false, false);
        assert!(!other.contains("_trap") && !other.contains("_CCARM"), "{other}");
        // The program declares `_trap`, or calls it, also without a check.
        let owned = |name: &str| name == "_trap";
        let host = header_block(call, owned, true);
        assert!(host.contains("#ifndef dataPortError\nextern void dataPortError(KUNA_ANY_ARGS);"), "{host}");
        let trap = "undefined2 _trap(KUNA_ANY_ARGS);";
        for text in [
            header_block(call, owned, true),
            header_block([call[0], trap], |_| false, true),
            header_block([trap], |_| false, true),
            header_block([trap], owned, true),
        ] {
            assert!(text.contains("#error \"_trap is ") && !text.contains("_trap(vector)"), "{text}");
        }
        assert!(!header_block([call[0], trap], owned, false).contains("#error"));
        assert!(!header_block(["bool SCARRY2(KUNA_ANY_ARGS);"], owned, true).contains("#error"));
        // These two stop where no result is known. They enter no vector.
        for (name, parameter) in [("loopStateError", "reason"), ("portTrapArmed", "bits")] {
            let call = format!("void {name}(KUNA_ANY_ARGS);");
            let stop = header_block([call.as_str()], |_| false, true);
            // The compiler rejects a call without a prototype.
            let prototype = format!("#ifdef _CCARM\nextern void {name}(unsigned int {parameter}); /* must stop */\n#endif\n");
            assert!(stop.contains(&prototype) && !stop.contains("_trap"), "{stop}");
            assert!(stop.contains(&format!("#if !defined({name}) && !defined(_CCARM)\nextern {call}")), "{stop}");
            let taken = header_block([call.as_str()], |n| n == name, true);
            assert!(taken.contains(&format!("#error \"{name} is ")), "{taken}");
            assert!(!header_block([call.as_str()], |_| false, false).contains("_CCARM"));
        }
    }
}
