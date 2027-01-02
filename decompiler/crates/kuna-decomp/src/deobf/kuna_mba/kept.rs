use kuna_base::address::Address;
use kuna_base::error::KunaResult;

use crate::architecture::{ArchWarning, Architecture};
use crate::decompile_drive::print_c;
use crate::funcdata::Funcdata;
use crate::kuna_structsynth::shard::{discard_since, MintMark};

const MAX_REWRITES_DOUBTED: u32 = 64;
const MAX_OPERATIONS_DOUBTED: usize = 8_000;
const COLUMNS_PER_LINE: usize = 120;

type Printed = (usize, usize, usize);

pub(super) fn printed_length(text: &str) -> Printed {
    let widths = || text.lines().map(|line| line.trim().len());
    (
        text.matches("goto ").count(),
        widths()
            .map(|width| width.div_ceil(COLUMNS_PER_LINE).max(1))
            .sum(),
        widths().sum(),
    )
}

pub(crate) struct Before {
    entry: Address,
    minted: MintMark,
    comments: Vec<ArchWarning>,
}

impl Before {
    pub(crate) fn take(arch: &Architecture, entry: &Address) -> Self {
        Self {
            entry: entry.clone(),
            minted: MintMark::take(arch),
            comments: arch.commentdb.comments_of(entry),
        }
    }

    /// Destroy the structures minted since ([`discard_since`]).
    pub(crate) fn discard_minted(&self, arch: &Architecture) -> bool {
        discard_since(arch, &self.minted)
    }

    pub(crate) fn restore_comments(&self, arch: &mut Architecture) {
        arch.commentdb
            .replace_comments_of(&self.entry, self.comments.clone());
    }
}

fn length(arch: &mut Architecture, fd: &Funcdata) -> Option<Printed> {
    let print = std::panic::AssertUnwindSafe(|| print_c(arch, fd));
    std::panic::catch_unwind(print)
        .ok()
        .map(|text| printed_length(&text))
}

fn switches(fd: &Funcdata) -> (Vec<(i32, bool)>, usize) {
    let mut tables: Vec<(i32, bool)> = (0..fd.num_jump_tables())
        .map(|i| fd.get_jump_table(i))
        .map(|table| (table.num_entries(), table.is_labelled()))
        .collect();
    tables.sort_unstable();
    let specs = fd.call_specs().iter();
    let unrecovered = specs.filter(|call| call.is_bad_jump_table()).count();
    (tables, unrecovered)
}

fn may_print_longer(arch: &Architecture, fd: &Funcdata) -> bool {
    arch.kuna_drive_publishes()
        && !arch.kuna_mba_withdrawn
        && (1..=MAX_REWRITES_DOUBTED).contains(&fd.kuna_mba_rewrites)
        && fd.obank().num_alive() <= MAX_OPERATIONS_DOUBTED
        && !fd.kuna_body().policy.residue_rules
}

pub(super) fn with_mba_withdrawn<T>(
    arch: &mut Architecture,
    drive: impl FnOnce(&mut Architecture) -> KunaResult<T>,
) -> Option<T> {
    let deadline = arch.kuna_fn_deadline;
    arch.kuna_mba_withdrawn = true;
    let driven = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drive(arch)));
    arch.kuna_mba_withdrawn = false;
    arch.kuna_fn_deadline = deadline;
    driven.ok()?.ok()
}

#[inline(never)]
pub(crate) fn unless_it_prints_longer(
    arch: &mut Architecture,
    rewritten: Funcdata,
    before: &Before,
    mut drive_again: impl FnMut(&mut Architecture) -> KunaResult<Funcdata>,
) -> KunaResult<Funcdata> {
    if !may_print_longer(arch, &rewritten) {
        return Ok(rewritten);
    }
    let Some(with) = length(arch, &rewritten) else {
        return Ok(rewritten);
    };
    let mut drive_plain = |arch: &mut Architecture| {
        before.restore_comments(arch);
        with_mba_withdrawn(arch, &mut drive_again)
    };
    let between = Before::take(arch, &before.entry);
    let shorter = drive_plain(arch)
        .filter(|plain| switches(plain) == switches(&rewritten))
        .filter(|plain| length(arch, plain).is_some_and(|without| without < with));
    let Some(plain) = shorter else {
        discard_since(arch, &between.minted);
        between.restore_comments(arch);
        return Ok(rewritten);
    };
    if discard_since(arch, &before.minted) {
        return Ok(drive_plain(arch).unwrap_or(plain));
    }
    Ok(plain)
}
