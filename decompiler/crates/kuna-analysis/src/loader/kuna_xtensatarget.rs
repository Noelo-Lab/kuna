//! (kuna) Xtensa ELF selection for linked images, executable or shared. Both
//! byte orders are 32-bit only. A relocatable object stays unsupported: kuna
//! applies no Xtensa relocations, so its calls and literals would name wrong
//! addresses.
use object::{elf, File, Object, ObjectKind};

pub(crate) fn language_id(file: &File) -> Option<String> {
    let File::Elf32(image) = file else {
        return None;
    };
    (image.elf_header().e_machine.get(image.endian()) == elf::EM_XTENSA
        && matches!(file.kind(), ObjectKind::Executable | ObjectKind::Dynamic))
        .then(|| id(image.is_little_endian()))
}

fn id(little: bool) -> String {
    format!("Xtensa:{}:32:default:default", if little { "LE" } else { "BE" })
}

pub(crate) fn language_ids() -> [String; 2] {
    [id(true), id(false)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF header with no sections or segments.
    fn header(class: u8, data: u8, kind: u16, machine: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; if class == 1 { 52 } else { 64 }];
        bytes[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', class, data, 1]);
        let half = |v: u16| if data == 1 { v.to_le_bytes() } else { v.to_be_bytes() };
        bytes[16..18].copy_from_slice(&half(kind));
        bytes[18..20].copy_from_slice(&half(machine));
        let word = if data == 1 { 1u32.to_le_bytes() } else { 1u32.to_be_bytes() };
        bytes[20..24].copy_from_slice(&word);
        bytes
    }

    #[test]
    fn a_linked_elf32_of_machine_94_takes_its_byte_order() {
        for (class, data, kind, machine, expected) in [
            (1, 1, elf::ET_EXEC, elf::EM_XTENSA, Some("Xtensa:LE:32:default:default")),
            (1, 2, elf::ET_EXEC, elf::EM_XTENSA, Some("Xtensa:BE:32:default:default")),
            (1, 1, elf::ET_DYN, elf::EM_XTENSA, Some("Xtensa:LE:32:default:default")),
            (1, 2, elf::ET_DYN, elf::EM_XTENSA, Some("Xtensa:BE:32:default:default")),
            (1, 1, elf::ET_NONE, elf::EM_XTENSA, None),
            (1, 1, elf::ET_REL, elf::EM_XTENSA, None),
            (1, 1, elf::ET_CORE, elf::EM_XTENSA, None),
            (1, 1, 0xfe00, elf::EM_XTENSA, None),
            (2, 1, elf::ET_EXEC, elf::EM_XTENSA, None),
            (1, 1, elf::ET_EXEC, elf::EM_ARM, None),
        ] {
            let bytes = header(class, data, kind, machine);
            let file = File::parse(bytes.as_slice()).unwrap();
            assert_eq!(language_id(&file).as_deref(), expected, "class {class} data {data} type {kind} machine {machine}");
        }
    }
}
