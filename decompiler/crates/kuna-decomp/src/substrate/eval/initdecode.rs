//! Reusable `.init_array` decode service shared by `kuna decode-init` and the
//! gated engine commit (`constdecode`).
//!
//! It lifts each entry with the raw flow builder and runs the
//! architecture-neutral byte evaluator (generic recursive calls + control flow
//! + cspec stack seed), producing the Static-only RAM patch map the load-image
//! normalization consumes. String *identification* is deliberately not here:
//! the analysis tier's require-NUL matcher decides what is text over the
//! normalized image, so this service stays a pure value (byte) provider.

use std::collections::BTreeMap;

use kuna_base::error::KunaResult;
use kuna_base::address::Address;

use crate::decompile_drive::build_and_follow_flow_with_override_and_protos;
use crate::infra::architecture::Architecture;

use super::{ConcreteEval, EvalConfig, RecursiveCallPolicy, StackSeed, STACK_BASE, STACK_SIZE};

#[derive(Clone, Debug, Default)]
pub struct DecodedTarget {
    pub entry: u64,
    pub index: Option<usize>,
    /// Every RAM write with its raw value, including unproven residuals. Kept
    /// for offline audit; never fed to an authoritative overlay directly.
    pub patches: BTreeMap<u64, u8>,
    /// The subset of [`Self::patches`] whose bytes are fully `Static`: the
    /// only bytes the engine may install into the load image.
    pub proven_patches: BTreeMap<u64, u8>,
    /// RAM writes present in [`Self::patches`] but absent from
    /// [`Self::proven_patches`], i.e. axiom/dynamic-grounded residuals.
    pub unproven_patches: usize,
    pub ops: u64,
    pub calls: u64,
    pub lifted: usize,
    pub unresolved: Vec<u64>,
    pub unsupported: usize,
    pub error: Option<String>,
}

/// Decode one entry address. `max_steps` bounds control-flow/callee iteration.
pub fn decode_address(
    arch: &mut Architecture,
    entry: u64,
    index: Option<usize>,
    zero_unknown_inputs: bool,
    max_steps: u64,
) -> KunaResult<DecodedTarget> {
    let addr = Address::new(
        arch
            .manage()
            .get_default_code_space()
            .cloned()
            .or_else(|| arch.manage().get_space_by_name("code").cloned())
            .or_else(|| arch.manage().get_space_by_name("ram").cloned())
            .expect("decode_address: no code/ram space"),
        entry,
    );
    let fd = build_and_follow_flow_with_override_and_protos(
        arch, "init", addr, 0, &[], &[],
    )?;
    let cfg = EvalConfig { zero_unknown_inputs };
    let mut ev = ConcreteEval::new(&fd, cfg);
    if let Some((sp_space, sp_off, sp_size)) = arch.stack_pointer_location() {
        ev.seed_stack(StackSeed {
            sp_loc: (sp_space, sp_off),
            sp_size,
            base: STACK_BASE,
            size: STACK_SIZE,
        })?;
    }
    let mut policy = RecursiveCallPolicy::new(arch);
    policy.max_callee_steps = max_steps;
    ev.run_control_flow(&mut policy, max_steps.saturating_mul(10))?;

    let patches = ev.ram_patches()?;
    let proven_patches = ev.proven_ram_patches()?;
    let unproven_patches = patches.len().saturating_sub(proven_patches.len());
    let stats = ev.stats.clone();
    Ok(DecodedTarget {
        entry,
        index,
        patches,
        proven_patches,
        unproven_patches,
        ops: stats.ops_executed,
        calls: stats.calls,
        lifted: policy.lifted,
        unresolved: policy.unresolved.clone(),
        unsupported: stats.unsupported.len(),
        error: None,
    })
}

/// Decode many init entries, skipping per-entry lift/eval failures (the caller
/// decides whether a failure is fatal). Returns one result per requested entry.
pub fn decode_entries(
    arch: &mut Architecture,
    entries: &[(usize, u64)],
    zero_unknown_inputs: bool,
    max_steps: u64,
) -> Vec<DecodedTarget> {
    entries
        .iter()
        .map(|(i, addr)| {
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                decode_address(arch, *addr, Some(*i), zero_unknown_inputs, max_steps)
            }));
            match caught {
                Ok(Ok(t)) => t,
                Ok(Err(e)) => DecodedTarget {
                    entry: *addr,
                    index: Some(*i),
                    unsupported: 1,
                    error: Some(e.to_string()),
                    ..DecodedTarget::default()
                },
                Err(_) => DecodedTarget {
                    entry: *addr,
                    index: Some(*i),
                    unsupported: 1,
                    error: Some("panic during eval".into()),
                    ..DecodedTarget::default()
                },
            }
        })
        .collect()
}
