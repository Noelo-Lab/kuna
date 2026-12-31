//! (kuna) TriCore ELF selection. The `object` crate has no TriCore
//! architecture, so the machine number is read from the header, as the vendored
//! `tricore.opinion` does. The ISA is little-endian and 32-bit only; any other
//! class or byte order stays unsupported.
use object::{elf::EM_TRICORE, File, Object};

const LANGUAGE_ID: &str = "tricore:LE:32:default:default";

pub(crate) fn language_id(file: &File) -> Option<String> {
    let File::Elf32(elf) = file else {
        return None;
    };
    (elf.is_little_endian() && elf.elf_header().e_machine.get(elf.endian()) == EM_TRICORE)
        .then(|| LANGUAGE_ID.to_owned())
}

pub(crate) fn language_ids() -> [String; 1] {
    [LANGUAGE_ID.to_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF header with no sections or segments.
    fn header(class: u8, data: u8, machine: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; if class == 1 { 52 } else { 64 }];
        bytes[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', class, data, 1]);
        let half = |v: u16| if data == 1 { v.to_le_bytes() } else { v.to_be_bytes() };
        bytes[16..18].copy_from_slice(&half(2));
        bytes[18..20].copy_from_slice(&half(machine));
        let word = if data == 1 { 1u32.to_le_bytes() } else { 1u32.to_be_bytes() };
        bytes[20..24].copy_from_slice(&word);
        bytes
    }

    #[test]
    fn only_a_little_endian_elf32_of_machine_44_is_tricore() {
        for (class, data, machine, expected) in [
            (1, 1, EM_TRICORE, true),
            (1, 2, EM_TRICORE, false),
            (2, 1, EM_TRICORE, false),
            (1, 1, object::elf::EM_ARM, false),
            (1, 1, object::elf::EM_RCE, false),
        ] {
            let bytes = header(class, data, machine);
            let file = File::parse(bytes.as_slice()).unwrap();
            assert_eq!(language_id(&file).is_some(), expected, "class {class} data {data} machine {machine}");
        }
    }
}
