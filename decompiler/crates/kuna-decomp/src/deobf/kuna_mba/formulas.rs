use super::expr::BinOp;

const OPS: [BinOp; 3] = [BinOp::And, BinOp::Or, BinOp::Xor];
const UNKNOWN: u32 = u32::MAX;

pub(super) struct Formulas {
    sizes: Vec<u32>,
    steps: Vec<Option<(BinOp, u16, u16)>>,
}

fn column(members: usize, i: usize) -> u16 {
    (0..1u16 << members)
        .filter(|row| row >> i & 1 == 1)
        .fold(0, |table, row| table | 1 << row)
}

fn every_row(members: usize) -> u16 {
    ((1u32 << (1 << members)) - 1) as u16
}

pub(super) fn literal(members: usize, table: u16) -> Option<(usize, bool)> {
    (0..members).find_map(|i| {
        let plain = column(members, i);
        if table == plain {
            Some((i, false))
        } else if table == !plain & every_row(members) {
            Some((i, true))
        } else {
            None
        }
    })
}

impl Formulas {
    pub(super) fn of(members: usize, literal_sizes: &[u32]) -> Self {
        let every = every_row(members);
        let tables = usize::from(every) + 1;
        let mut out = Self {
            sizes: vec![UNKNOWN; tables],
            steps: vec![None; tables],
        };
        let mut by_size: Vec<Vec<u16>> = Vec::new();
        let mut found = 0;
        for size in 1.. {
            let mut here: Vec<u16> = Vec::new();
            let mut reach = |table: u16, step: Option<(BinOp, u16, u16)>| {
                if out.sizes[usize::from(table)] == UNKNOWN {
                    out.sizes[usize::from(table)] = size;
                    out.steps[usize::from(table)] = step;
                    here.push(table);
                }
            };
            for i in 0..members {
                let plain = column(members, i);
                if literal_sizes[2 * i] == size {
                    reach(plain, None);
                }
                if literal_sizes[2 * i + 1] == size {
                    reach(!plain & every, None);
                }
            }
            if size == 1 {
                reach(0, None);
                reach(every, None);
            }
            let below = |s: u32| by_size.get(s as usize - 1).map_or(&[][..], Vec::as_slice);
            for left in 1..size.saturating_sub(1) {
                let right = size - 1 - left;
                if left > right {
                    break;
                }
                for &a in below(left) {
                    for &b in below(right) {
                        for op in OPS {
                            let table = op.apply(a.into(), b.into()) as u16;
                            reach(table, Some((op, a, b)));
                        }
                    }
                }
            }
            if size > 1 {
                for &a in below(size - 1) {
                    reach(!a & every, None);
                }
            }
            found += here.len();
            by_size.push(here);
            if found == tables {
                return out;
            }
        }
        out
    }

    pub(super) fn size(&self, table: u16) -> u32 {
        self.sizes[usize::from(table)]
    }

    pub(super) fn step(&self, table: u16) -> Option<(BinOp, u16, u16)> {
        self.steps[usize::from(table)]
    }
}
