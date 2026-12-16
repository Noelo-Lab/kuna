//! (kuna) Deciding a function as the first decompile after the load would.
//!
//! A loaded program keeps what its decompiles learn, for the decompiles after
//! them. A callee's recovery states its prototype for the callers decompiled
//! after it (`protoorder`, `passthrough`, `callrettype`, `narrowret`); a
//! whole-binary run fills its ledgers (`calleevote`, `callbacktype`,
//! `structmerge flow`, `narrowargs callers`, `voidret`, `gottailcall`); the
//! per-image caches keep what a callee's body was found to do; the float scan
//! keeps its answer; the drives publish their warnings; and `structsynth` mints
//! its `struct_N` names program-wide. So one function decided twice in one
//! process can be answered two ways, depending on what was decided between the
//! two: a function that passes its argument to a callee untouched takes the
//! callee's parameter type once a decompile has stated the callee's prototype,
//! and an integer before.
//!
//! A host that keeps the program loaded and answers one request at a time wants
//! each answer to depend only on the binary and the request.
//! [`Architecture::kuna_forget_decompiles`] puts back what
//! [`Architecture::kuna_before_decompiles`] took, so the next decompile decides
//! its function as the first one after the load would. The synthesized
//! structures live in the type factory: [`forget_minted`] destroys the ones
//! minted since the load, and [`hide_minted`] keeps them defined but out of the
//! ledger's sight, for a host that decides several functions one after another
//! and keeps what each one minted.
//!
//! What a program was told stays. A directive the load applies (`--assert`: a
//! prototype, a type, a function, bytes, a global) lives in the symbol table,
//! the type factory or the image, which neither call touches, and a
//! function-scoped one (a comment, a variable's name or type) is seeded again
//! at each decompile of its function. Only a comment stated straight into the
//! comment database after the snapshot is forgotten with it, so a host that
//! states one takes the snapshot again.
//!
//! [`forget_minted`]: crate::kuna_structsynth::shard::forget_minted
//! [`hide_minted`]: crate::kuna_structsynth::ledger::hide_minted

use std::rc::Rc;

use crate::architecture::{Architecture, CommentDatabase};

/// What [`Architecture::kuna_forget_decompiles`] puts back that a load may
/// state: the comments, and the float scan's answer. Every other table it
/// forgets is empty until a decompile fills it.
#[derive(Clone)]
pub struct KunaBeforeDecompiles {
    commentdb: CommentDatabase,
    float_globals: Option<Rc<crate::kuna_floatglobals::FloatGlobals>>,
}

impl Architecture {
    /// The program as it stands, for [`Self::kuna_forget_decompiles`]. Taken
    /// right after the load, it is the state the first decompile starts from.
    pub fn kuna_before_decompiles(&self) -> KunaBeforeDecompiles {
        KunaBeforeDecompiles {
            commentdb: self.commentdb.clone(),
            float_globals: self.kuna_float_globals.clone(),
        }
    }

    /// Forget what the decompiles since `before` was taken left for the
    /// decompiles after them, so the next one decides its function as the
    /// first decompile after `before` would: the statements a callee's
    /// recovery made for its callers, the whole-binary run's ledgers, the
    /// per-image caches, the float scan's answer and the warnings the drives
    /// published. A cache is read again on its next use. The comments are the
    /// snapshot's: a comment directive's comment is seeded again when its
    /// function is decompiled, and a warning is published again by the drive
    /// that finds it, so neither stays from an earlier decompile. The
    /// `elemptr` ledger is a batch's own, started again by every batch
    /// ([`crate::kuna_elemptr::start`]), and the synthesized structures are the
    /// type factory's ([`crate::kuna_structsynth::shard::forget_minted`]).
    pub fn kuna_forget_decompiles(&mut self, before: &KunaBeforeDecompiles) {
        // What each callee stated for the callers decompiled after it.
        self.kuna_protoorder_types.clear();
        self.kuna_returned_outputs.clear();
        self.kuna_callret_types.clear();
        self.kuna_narrowret.clear();
        self.kuna_callret_refused.clear();
        self.kuna_custom_reg_reads.clear();
        self.kuna_custom_reg_calls.clear();
        // The whole-binary run's records.
        self.kuna_calleevote = Default::default();
        self.kuna_callbacktype = Default::default();
        self.kuna_structflow = Default::default();
        self.kuna_callerargs = Default::default();
        self.kuna_voidret = Default::default();
        self.kuna_gottailcall = Default::default();
        // The per-image caches.
        self.kuna_callee_write_cache.clear();
        self.kuna_callkeep = Default::default();
        self.kuna_wide = Default::default();
        self.kuna_callee_dead_cache.clear();
        self.kuna_callee_memory_cache.clear();
        self.kuna_swift_self_first_cache.clear();
        self.kuna_callee_forward_cache.clear();
        self.kuna_callee_reginputs.borrow_mut().clear();
        *self.kuna_callee_purge.borrow_mut() = Default::default();
        // What the load may state.
        self.kuna_float_globals = before.float_globals.clone();
        self.commentdb = before.commentdb.clone();
    }
}

#[cfg(test)]
mod tests {
    use kuna_base::address::Address;
    use kuna_base::error::{KunaError, KunaResult};
    use kuna_sleigh::globalcontext::ContextInternal;
    use kuna_sleigh::loadimage::LoadImage;
    use kuna_sleigh::sleigh::Sleigh;

    use super::*;

    struct NoImage;

    impl LoadImage for NoImage {
        fn get_file_name(&self) -> &str {
            "none"
        }
        fn load_fill(&mut self, _ptr: &mut [u8], _addr: &Address) -> KunaResult<()> {
            Err(KunaError::data_unavail("none"))
        }
        fn get_arch_type(&self) -> Vec<u8> {
            Vec::new()
        }
        fn adjust_vma(&mut self, _adjust: i64) {}
    }

    /// What a decompile leaves is forgotten, and what the program held before
    /// it is kept: a comment stated before `before` was taken stays, and the
    /// ones added after it go -- a drive's warnings, and a comment directive's
    /// comment, which its function's next decompile seeds again -- and so do a
    /// refused statement, a probe's cached answer and the float scan's answer.
    #[test]
    fn forgetting_keeps_what_the_load_stated_and_drops_what_decompiles_left() {
        let mut arch = Architecture::new(
            "test:LE:32",
            Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new())),
        );
        let at = Address::default();
        // A comment directive's comment has the printer's instruction comment
        // type, which is what the printer shows at an instruction by default.
        let printed = crate::printlanguage::comment_type::USER2 | crate::printlanguage::comment_type::WARNING;
        arch.commentdb.add_comment(crate::comment::comment_type::USER2, &at, &at, "stated by the load");
        let before = arch.kuna_before_decompiles();

        let warning = crate::architecture::comment_type::warning;
        arch.commentdb.add_comment(warning, &at, &at, "published by a drive");
        arch.commentdb.add_comment(printed, &at, &at, "seeded by a comment directive");
        arch.kuna_callret_refused.insert(((0, 0x10), (0, 0x20)));
        arch.kuna_swift_self_first_cache.insert((0, 0x10), true);
        arch.kuna_custom_reg_reads.insert(0x10, 1);
        arch.kuna_callee_reginputs.borrow_mut().insert(0x10, Some(1));
        arch.kuna_float_globals = Some(Rc::new(Default::default()));

        arch.kuna_forget_decompiles(&before);
        let comments: Vec<&str> = arch.commentdb.comments().iter().map(|c| c.text.as_str()).collect();
        assert_eq!(comments, ["stated by the load"]);
        assert!(arch.kuna_callret_refused.is_empty());
        assert!(arch.kuna_swift_self_first_cache.is_empty());
        assert!(arch.kuna_custom_reg_reads.is_empty());
        assert!(arch.kuna_callee_reginputs.borrow().is_empty());
        assert!(arch.kuna_float_globals.is_none());
    }
}
