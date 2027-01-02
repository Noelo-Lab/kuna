//! (kuna) Which memory a datum is in, on a target that has several.
//!
//! A Harvard target numbers each of its memories from zero, so an offset alone
//! names no datum: the 8051 has an `INTMEM:0x30` and an `EXTMEM:0x30`. A
//! generated `dat_<hex>` name is in the default data space, and one in any other
//! memory carries the space, `dat_INTMEM_30`. A target with one memory never
//! gets the longer form.

use std::rc::Rc;

use kuna_base::space::{spacetype, AddrSpace, AddrSpaceManager};

/// A memory apart from the one code is in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DataSpace {
    pub name: String,
    /// Bytes per address of the space.
    pub unit: u32,
}

impl DataSpace {
    /// `space` as a memory apart from the default code space, `None` for that
    /// one and for a space that is no memory.
    pub fn of(manage: &AddrSpaceManager, space: &AddrSpace) -> Option<DataSpace> {
        is_separate(manage, space)
            .then(|| DataSpace { name: space.get_name().to_string(), unit: space.get_word_size() })
    }

    /// Where byte `offset` is, as a `data` directive spells it: `EXTMEM:0x200`.
    pub fn place(&self, offset: u64) -> String {
        format!("{}:{:#x}", self.name, offset / u64::from(self.unit.max(1)))
    }
}

/// Is `space` a memory of the target: neither its registers, nor an overlay, nor
/// a space the engine made?
pub fn is_memory(space: &AddrSpace) -> bool {
    space.get_type() == spacetype::IPTR_PROCESSOR
        && space.get_delay() > 0
        && space.get_name() != "register"
        && !space.is_other_space()
        && !space.is_overlay()
}

fn is_space(a: Option<&Rc<AddrSpace>>, b: &AddrSpace) -> bool {
    a.is_some_and(|a| a.get_index() == b.get_index())
}

/// Is `space` a memory other than the default code space?
pub fn is_separate(manage: &AddrSpaceManager, space: &AddrSpace) -> bool {
    is_memory(space) && !is_space(manage.get_default_code_space(), space)
}

/// The memories apart from the default code space, in space order.
pub fn separate(manage: &AddrSpaceManager) -> impl Iterator<Item = &Rc<AddrSpace>> {
    (0..manage.num_spaces()).filter_map(|i| manage.get_space(i)).filter(|space| is_separate(manage, space))
}

/// The space a generated name in `space` must carry, spelled for C: `None` in
/// the default data space, and in a space that is no memory.
pub fn qualifier(manage: &AddrSpaceManager, space: &AddrSpace) -> Option<String> {
    (is_memory(space) && !is_space(manage.get_default_data_space(), space)).then(|| {
        space.get_name().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
    })
}

/// The memory a generated name with this [`qualifier`] is in.
pub fn qualified<'a>(manage: &'a AddrSpaceManager, name: Option<&str>) -> Option<&'a Rc<AddrSpace>> {
    let Some(name) = name else { return manage.get_default_data_space() };
    (0..manage.num_spaces())
        .filter_map(|i| manage.get_space(i))
        .find(|space| qualifier(manage, space).as_deref() == Some(name))
}

/// The byte `offset` of `space` as a generated data name spells it: the address in the
/// units of the space, as listings and comments print it. A byte inside a word adds its
/// place (`51_byte1`).
pub fn spell(space: &AddrSpace, offset: u64) -> String {
    let unit = u64::from(space.get_word_size().max(1));
    match offset % unit {
        0 => format!("{:x}", offset / unit),
        byte => format!("{:x}_byte{byte}", offset / unit),
    }
}

/// The place a generated data name states.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Named {
    /// The [`qualifier`] of its memory, if the name has one.
    pub space: Option<String>,
    /// The address in the units of that memory.
    pub address: u64,
    /// The byte inside that unit.
    pub byte: u64,
}

impl Named {
    /// The memory and the byte offset in it.
    pub fn resolve<'a>(&self, manage: &'a AddrSpaceManager) -> Option<(&'a Rc<AddrSpace>, u64)> {
        let space = qualified(manage, self.space.as_deref())?;
        let unit = u64::from(space.get_word_size().max(1));
        let offset = self.address.checked_mul(unit)?.checked_add(self.byte)?;
        (self.byte < unit).then_some((space, offset))
    }
}

/// Reads a generated data name: `dat_30` and `dat_INTMEM_30` are at address 0x30.
pub fn parse(name: &str) -> Option<Named> {
    let rest = name.strip_prefix("dat_")?;
    let (rest, byte) = match rest.rsplit_once("_byte") {
        Some((rest, byte)) => (rest, byte.parse().ok().filter(|&byte| byte > 0)?),
        None => (rest, 0),
    };
    let (space, digits) = match rest.rsplit_once('_') {
        Some((space, digits)) if !space.is_empty() => (Some(space), digits),
        Some(_) => return None,
        None => (None, rest),
    };
    let hex = !digits.is_empty() && digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let address = u64::from_str_radix(digits, 16).ok().filter(|_| hex)?;
    Some(Named { space: space.map(str::to_string), address, byte })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_keep_their_space() {
        let named = |space: Option<&str>, address, byte| Some(Named { space: space.map(str::to_string), address, byte });
        assert_eq!(parse("dat_30"), named(None, 0x30, 0));
        assert_eq!(parse("dat_INTMEM_30"), named(Some("INTMEM"), 0x30, 0));
        assert_eq!(parse("dat_a_b_ff"), named(Some("a_b"), 0xff, 0));
        assert_eq!(parse("dat_51_byte1"), named(None, 0x51, 1));
        for other in ["dat_", "dat__30", "dat_foo", "dat_INTMEM_", "dat_12x3", "dat_3F", "data_30", "dat_51_byte0", "dat_51_byte"] {
            assert_eq!(parse(other), None, "{other}");
        }
    }

    #[test]
    fn a_place_counts_the_addresses_of_its_space() {
        let words = DataSpace { name: "DATA".into(), unit: 2 };
        assert_eq!(words.place(0x8c), "DATA:0x46");
    }
}
