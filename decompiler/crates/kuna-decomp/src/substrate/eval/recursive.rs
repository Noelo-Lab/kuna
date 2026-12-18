//! Generic internal-call execution for the concrete evaluator.
//!
//! Instead of hardcoding a helper address and its XOR semantics, this policy
//! lifts each direct internal callee once and runs it with the control-flow
//! interpreter on a clone of the caller's state ([`super::ConcreteEval::run_callee`]).
//! Leaf decoding helpers (counted loops, unrolled bodies) therefore execute
//! generically. Targets that cannot be lifted (PLT/libc/malloc) are recorded
//! as unresolved and the call is left unmodeled (Unknown, never guessed).

use std::collections::BTreeMap;

use kuna_base::error::KunaResult;

use crate::decompile_drive::build_and_follow_flow;
use crate::funcdata::Funcdata;
use crate::infra::architecture::Architecture;

use super::{CallPolicy, ConcreteEval};

pub struct RecursiveCallPolicy<'a> {
    arch: &'a mut Architecture,
    cache: BTreeMap<u64, Funcdata>,
    pub max_callee_steps: u64,
    pub unresolved: Vec<u64>,
    pub lifted: usize,
}

impl<'a> RecursiveCallPolicy<'a> {
    pub fn new(arch: &'a mut Architecture) -> Self {
        RecursiveCallPolicy {
            arch,
            cache: BTreeMap::new(),
            max_callee_steps: 5_000_000,
            unresolved: Vec::new(),
            lifted: 0,
        }
    }
}

impl CallPolicy for RecursiveCallPolicy<'_> {
    fn handle(
        &mut self,
        ev: &mut ConcreteEval<'_>,
        target: u64,
        _args: &[u64],
    ) -> KunaResult<bool> {
        if !self.cache.contains_key(&target) {
            let addr = ev.code_address(target);
            match build_and_follow_flow(self.arch, "eval_callee", addr, 0) {
                Ok(fd) => {
                    self.cache.insert(target, fd);
                    self.lifted += 1;
                }
                Err(_) => {
                    self.unresolved.push(target);
                    return Ok(false);
                }
            }
        }
        let Some(callee) = self.cache.get(&target) else {
            self.unresolved.push(target);
            return Ok(false);
        };
        ev.run_callee(callee, self.max_callee_steps)?;
        Ok(true)
    }
}
