use std::ops::Range;

use crate::kuna_switchextent::ExtentTables;

const MIN_ROWS: usize = 2;

const MAX_FOLDED_BIAS: usize = 256;

pub(crate) struct Speculation<'a, F, S> {
    pub entry: u64,
    pub table: u64,
    pub stride: u64,
    pub extent: &'a ExtentTables,
    pub owner: F,
    pub same_section: S,
}

impl<F: Fn(u64) -> Option<u64>, S: Fn(u64, u64) -> bool> Speculation<'_, F, S> {
    pub(crate) fn leading_cases(&self, rows: impl IntoIterator<Item = Option<u64>>) -> Option<usize> {
        self.cases_from(0, rows)
    }

    pub(crate) fn cases_past_bias(&self, rows: &[Option<u64>]) -> Option<Range<usize>> {
        let calls_functions = rows.first().copied().flatten().is_some_and(|row| (self.owner)(row) == Some(row));
        if calls_functions {
            return None;
        }
        let first = rows.iter().take(MAX_FOLDED_BIAS).position(|row| row.is_some_and(|row| self.is_case(row)))?;
        let another_table = (1..=first).any(|row| self.extent.tables.binary_search(&self.slot(row)).is_ok());
        if another_table {
            return None;
        }
        let count = self.cases_from(first, rows[first..].iter().copied())?;
        Some(first..first + count)
    }

    pub(crate) fn rows_before_split_instruction(&self, rows: &[u64]) -> Option<usize> {
        rows.iter().position(|&row| self.splits_instruction(row)).filter(|&kept| kept >= MIN_ROWS)
    }

    fn cases_from(&self, first: usize, rows: impl IntoIterator<Item = Option<u64>>) -> Option<usize> {
        let mut lowest_case_after_table = u64::MAX;
        let kept = rows
            .into_iter()
            .enumerate()
            .take_while(|&(at, row)| {
                if !(self.same_section)(self.slot(first), self.slot(first + at)) {
                    return false;
                }
                let Some(row) = row.filter(|&row| self.is_case(row)) else { return false };
                if row > self.table {
                    lowest_case_after_table = lowest_case_after_table.min(row);
                }
                self.slot(first + at + 1) <= lowest_case_after_table
            })
            .count();
        (kept >= MIN_ROWS).then_some(kept)
    }

    fn slot(&self, row: usize) -> u64 {
        self.table.wrapping_add(self.stride.wrapping_mul(row as u64))
    }

    fn is_case(&self, target: u64) -> bool {
        target != self.entry && (self.owner)(target) == Some(self.entry) && !self.splits_instruction(target)
    }

    fn splits_instruction(&self, target: u64) -> bool {
        let decoded = self.entry..self.extent.decoded_to;
        !decoded.contains(&self.table)
            && decoded.contains(&target)
            && self.extent.starts.binary_search(&target).is_err()
    }
}

#[cfg(test)]
mod tests;
