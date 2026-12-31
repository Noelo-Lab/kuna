//! DATA as a program finds it: what the image loads there, then what the
//! startup code copies from CODE and clears.
//!
//! The locator describes that work in a table of four CODE words per entry:
//! the addressing mode (high byte) and action (low 16 bits), the DATA address,
//! the CODE address of the copy, and the size in DATA words. An action of zero
//! ends it. A copy packs three DATA words into two CODE words, low byte first,
//! so it is the byte stream of CODE from its first word, odd or even.

use kuna_base::error::KunaResult;

use super::{err, Block, Space};

const COPY: u32 = 1;
const CLEAR: u32 = 2;
/// DATA words the entries can write in total, sixteen times the space.
const MAX_WORK: u32 = 16 << 16;

/// What is known of one DATA word.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Word {
    /// Neither the image nor the startup code states it.
    Unknown,
    /// The startup code clears it.
    Cleared,
    /// Loaded, or copied by the startup code.
    Stated(u16),
}

impl Word {
    pub fn value(self) -> Option<u16> {
        match self {
            Self::Unknown => None,
            Self::Cleared => Some(0),
            Self::Stated(value) => Some(value),
        }
    }
}

/// Every DATA word as the image loads it.
pub fn loaded(blocks: &[Block]) -> Vec<Word> {
    let mut data = vec![Word::Unknown; Space::Data.words() as usize];
    for block in blocks.iter().filter(|block| block.space == Space::Data) {
        let Some(dest) = data.get_mut(block.address as usize..) else { continue };
        for (word, bytes) in dest.iter_mut().zip(block.bytes.chunks_exact(2)) {
            *word = Word::Stated(u16::from_le_bytes([bytes[0], bytes[1]]));
        }
    }
    data
}

/// Apply the startup table at CODE word `table` to `data`, in its order. An
/// error leaves `data` as it was. A word whose copy the image does not hold
/// becomes unknown, whatever was loaded there.
pub fn run(blocks: &[Block], mut table: u32, data: &mut Vec<Word>) -> KunaResult<()> {
    if data.len() != Space::Data.words() as usize || table >= Space::Code.words() {
        return Err(err(0, "startup table: invalid memory extent"));
    }
    let first = blocks.partition_point(|block| block.space < Space::Code);
    let code = &blocks[first..];
    let code = &code[..code.partition_point(|block| block.space == Space::Code)];
    let byte = |offset: u32| {
        let block = code[..code.partition_point(|block| block.address <= offset / 3)].last()?;
        block.bytes.get(offset.checked_sub(block.address.checked_mul(3)?)? as usize).copied()
    };
    let mut after = data.clone();
    let mut work = 0;
    loop {
        let mut entry = [0; 4];
        for (word, value) in (table..).zip(&mut entry) {
            let at = |n| if word < Space::Code.words() { byte(word * 3 + n) } else { None };
            let (Some(low), Some(middle), Some(high)) = (at(0), at(1), at(2)) else {
                return Err(err(0, format_args!("startup table: CODE word {word:#x} is not loaded")));
            };
            *value = u32::from_le_bytes([low, middle, high, 0]);
            // The last entry is one word.
            if word == table && *value & 0xffff == 0 {
                *data = after;
                return Ok(());
            }
        }
        let [head, target, source, size] = entry;
        let (mode, action) = (head >> 16, head & 0xffff);
        table += 4;
        // The startup code passes over any other action.
        if !matches!(action, COPY | CLEAR) {
            continue;
        }
        let words = Space::Data.words();
        if Space::from_mode(mode.into()) != Some(Space::Data) || target >= words || size > words - target {
            return Err(err(0, format_args!("startup table: {size:#x} words at {target:#x} are not in DATA")));
        }
        work += size;
        if work > MAX_WORK {
            return Err(err(0, "startup table: too many words"));
        }
        for (n, word) in (0..).zip(&mut after[target as usize..][..size as usize]) {
            *word = match action {
                CLEAR => Word::Cleared,
                _ => match (byte(source * 3 + 2 * n), byte(source * 3 + 2 * n + 1)) {
                    (Some(low), Some(high)) => Word::Stated(u16::from_le_bytes([low, high])),
                    _ => Word::Unknown,
                },
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(address: u32, words: &[u32]) -> Block {
        let bytes = words.iter().flat_map(|word| word.to_le_bytes()[..3].to_vec()).collect();
        Block { section: 1, space: Space::Code, address, bytes }
    }

    fn data(address: u32, words: &[u16]) -> Block {
        let bytes = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        Block { section: 2, space: Space::Data, address, bytes }
    }

    fn values(data: &[Word], start: usize, count: usize) -> Vec<Option<u16>> {
        data[start..start + count].iter().map(|word| word.value()).collect()
    }

    #[test]
    fn entries_copy_packed_words_and_clear_in_order() {
        // 1122 3344 5566 7788 from an even word, 99aa bbcc from an odd one.
        let blocks = [
            code(0x10, &[0x441122, 0x556633, 0x007788, 0xcc99aa, 0x0000bb]),
            code(0x40, &[
                0x020001, 0x20, 0x10, 4, 0x050002, 0x22, 0, 1, 0x020007, 0x30, 0, 9,
                0x020001, 0x30, 0x13, 2, 0x020000,
            ]),
            data(0x23, &[1, 2]),
        ];
        let mut after = loaded(&blocks);
        assert_eq!(values(&after, 0x22, 4), [None, Some(1), Some(2), None]);
        run(&blocks, 0x40, &mut after).unwrap();
        assert_eq!(values(&after, 0x1f, 7),
            [None, Some(0x1122), Some(0x3344), Some(0), Some(0x7788), Some(2), None]);
        assert_eq!(after[0x22], Word::Cleared);
        assert_eq!(values(&after, 0x30, 3), [Some(0x99aa), Some(0xbbcc), None]);
    }

    #[test]
    fn a_missing_copy_leaves_the_word_unknown() {
        let blocks = [code(0x10, &[0x441122]), code(0x40, &[0x020001, 0x20, 0x10, 3, 0]), data(0x20, &[7, 7, 7, 7])];
        let mut after = loaded(&blocks);
        run(&blocks, 0x40, &mut after).unwrap();
        // The second word has only its low byte.
        assert_eq!(values(&after, 0x20, 4), [Some(0x1122), None, None, Some(7)]);
    }

    #[test]
    fn a_damaged_table_changes_nothing() {
        let mut short = vec![Word::Stated(1)];
        assert!(run(&[code(0, &[0x020002, 0x20, 0, 1, 0])], 0, &mut short).is_err());
        assert_eq!(short, [Word::Stated(1)]);
        for (entry, why) in [
            (&[0x020002, 0x20, 0, 1][..], "not loaded"),
            (&[0x020002, 0x20, 0], "not loaded"),
            (&[0x020002, 0xffff, 0, 2, 0], "not in DATA"),
            (&[0x010002, 0x20, 0, 2, 0], "not in DATA"),
            (&[0x020002, 0x20, 0, 0xffffff, 0], "not in DATA"),
        ] {
            let blocks = [code(0x40, entry), data(0x20, &[7])];
            let mut after = loaded(&blocks);
            let error = run(&blocks, 0x40, &mut after).unwrap_err();
            assert!(error.explain().contains(why), "{entry:x?}: {}", error.explain());
            assert_eq!(after, loaded(&blocks));
        }
        let endless: Vec<u32> = [0x020002, 0, 0, 0xffff].repeat(20);
        let error = run(&[code(0, &endless)], 0, &mut loaded(&[])).unwrap_err();
        assert!(error.explain().contains("too many"));
    }
}
