use kuna_base::address::calc_mask;
use kuna_base::types::int4;

const MAX_SPANS: usize = 8;

type Span = (u64, u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ValueSet {
    size: int4,
    spans: Vec<Span>,
}

impl ValueSet {
    fn new(size: int4, mut spans: Vec<Span>) -> Self {
        spans.sort_unstable();
        let mut joined: Vec<Span> = Vec::with_capacity(spans.len());
        for (lo, hi) in spans {
            match joined.last_mut() {
                Some(last) if last.1.checked_add(1).is_none_or(|next| lo <= next) => {
                    last.1 = last.1.max(hi);
                }
                _ => joined.push((lo, hi)),
            }
        }
        if joined.len() > MAX_SPANS {
            let (lo, hi) = (joined[0].0, joined[joined.len() - 1].1);
            joined = vec![(lo, hi)];
        }
        ValueSet {
            size,
            spans: joined,
        }
    }

    pub(super) fn size(&self) -> int4 {
        self.size
    }

    fn top(&self) -> u64 {
        calc_mask(self.size)
    }

    pub(super) fn one(size: int4, value: u64) -> Self {
        let value = value & calc_mask(size);
        ValueSet::new(size, vec![(value, value)])
    }

    pub(super) fn from_bottom_to(size: int4, last: Option<u64>) -> Self {
        let span = last.map(|last| (0, last.min(calc_mask(size))));
        ValueSet::new(size, span.into_iter().collect())
    }

    pub(super) fn bounds(&self) -> Option<Span> {
        Some((self.spans.first()?.0, self.spans.last()?.1))
    }

    pub(super) fn meet(&self, other: &Self) -> Self {
        let common: Vec<Span> = self
            .spans
            .iter()
            .flat_map(|a| {
                other
                    .spans
                    .iter()
                    .map(move |b| (a.0.max(b.0), a.1.min(b.1)))
            })
            .filter(|(lo, hi)| lo <= hi)
            .collect();
        ValueSet::new(self.size, common)
    }

    pub(super) fn complement(&self) -> Self {
        let mut gaps = Vec::with_capacity(self.spans.len() + 1);
        let mut next = Some(0);
        for &(lo, hi) in &self.spans {
            if let Some(start) = next.filter(|&start| start < lo) {
                gaps.push((start, lo - 1));
            }
            next = hi.checked_add(1);
        }
        if let Some(start) = next.filter(|&start| start <= self.top()) {
            gaps.push((start, self.top()));
        }
        ValueSet::new(self.size, gaps)
    }

    fn split_at_sign(&self) -> impl Iterator<Item = Span> + '_ {
        let sign = 1u64 << (self.size * 8 - 1);
        self.spans.iter().flat_map(move |&(lo, hi)| {
            let positive = (lo < sign).then(|| (lo, hi.min(sign - 1)));
            let negative = (hi >= sign).then(|| (lo.max(sign), hi));
            positive.into_iter().chain(negative)
        })
    }

    pub(super) fn with_flipped_sign(&self) -> Self {
        let sign = 1u64 << (self.size * 8 - 1);
        ValueSet::new(
            self.size,
            self.split_at_sign()
                .map(|(lo, hi)| (lo ^ sign, hi ^ sign))
                .collect(),
        )
    }

    pub(super) fn zero_extended(&self, size: int4) -> Self {
        ValueSet::new(size, self.spans.clone())
    }

    pub(super) fn sign_extended(&self, size: int4) -> Self {
        let sign = 1u64 << (self.size * 8 - 1);
        let high = calc_mask(size) ^ self.top();
        let extend = |v: u64| if v & sign == 0 { v } else { v | high };
        ValueSet::new(
            size,
            self.split_at_sign()
                .map(|(lo, hi)| (extend(lo), extend(hi)))
                .collect(),
        )
    }

    pub(super) fn truncated(&self, size: int4) -> Option<Self> {
        let fits = self.spans.iter().all(|&(_, hi)| hi <= calc_mask(size));
        fits.then(|| ValueSet::new(size, self.spans.clone()))
    }

    pub(super) fn inverted(&self) -> Self {
        let top = self.top();
        ValueSet::new(
            self.size,
            self.spans
                .iter()
                .map(|&(lo, hi)| (top - hi, top - lo))
                .collect(),
        )
    }

    pub(super) fn plus(&self, amount: u64) -> Self {
        let top = self.top();
        let moved = self.spans.iter().flat_map(|&(lo, hi)| {
            let (from, to) = (lo.wrapping_add(amount) & top, hi.wrapping_add(amount) & top);
            let wraps = from > to;
            let first = (from, if wraps { top } else { to });
            std::iter::once(first).chain(wraps.then_some((0, to)))
        });
        ValueSet::new(self.size, moved.collect())
    }

    pub(super) fn mapped_in_order(&self, f: impl Fn(u64) -> u64) -> Self {
        ValueSet::new(
            self.size,
            self.spans.iter().map(|&(lo, hi)| (f(lo), f(hi))).collect(),
        )
    }

    #[cfg(test)]
    pub(super) fn contains(&self, value: u64) -> bool {
        self.spans
            .iter()
            .any(|&(lo, hi)| (lo..=hi).contains(&value))
    }
}
