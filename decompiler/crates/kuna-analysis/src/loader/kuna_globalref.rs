//! (kuna `globalref`) The address ranges a program's own data objects live in.
//!
//! The printer names a pointer-typed constant `&dat_<addr>` only when the
//! address lands in one of these ranges, so this is the loader's answer to
//! "could a global variable sit here": an allocated section of initialized,
//! read-only or zero-filled data. Code, TLS templates (their addresses are
//! offsets, not run-time locations), and the tables the toolchain and the
//! run-time loader own (`.got`, `.eh_frame`, `.dynamic`, import pointer slots,
//! unwind data) are not, even when their section kind says data.

use object::SectionKind;

/// Does a section of this name and kind hold objects the program's own code
/// names by address?
pub fn holds_program_objects(name: &str, kind: SectionKind) -> bool {
    let data = matches!(
        kind,
        SectionKind::Data
            | SectionKind::ReadOnlyData
            | SectionKind::ReadOnlyDataWithRel
            | SectionKind::ReadOnlyString
            | SectionKind::UninitializedData
            | SectionKind::Common
    );
    data && !is_runtime_table(name)
}

/// The data-kind sections that belong to the toolchain or the run-time loader.
fn is_runtime_table(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        ".got", ".plt", ".eh_frame", ".gcc_except_table", ".interp", ".dynamic", ".tm_clone_table",
        ".idata", ".edata", ".pdata", ".xdata", ".reloc", ".tls", "__got", "__la_symbol_ptr",
        "__nl_symbol_ptr", "__eh_frame", "__unwind_info", "__compact_unwind", "__auth_got",
        "__thread_",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// (`views`) The executable sections of an ELF image whose build attributes
/// allow only Thumb code (an M-profile microcontroller): firmware linker
/// scripts place `.rodata` inside the flash `.text` output section, so a data
/// pointer into one reaches a constant object, and every code pointer there is
/// odd. Empty for any other image.
pub fn flash_object_ranges(
    file: &object::File<'_>,
    sections: impl IntoIterator<Item = (u64, u64, u32)>,
) -> Vec<(u64, u64)> {
    use kuna_sleigh::loadimage::section_flags;
    if !crate::loader::kuna_armfloatabi::thumb_only(file) {
        return Vec::new();
    }
    merged_ranges(
        sections
            .into_iter()
            .filter(|&(_, _, flags)| flags & section_flags::CODE != 0 && flags & section_flags::UNALLOC == 0)
            .map(|(vma, size, _)| (vma, size)),
    )
}

/// `(vma, size)` rows as sorted, merged, inclusive `[start, stop]` ranges.
pub fn merged_ranges(rows: impl IntoIterator<Item = (u64, u64)>) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = rows
        .into_iter()
        .filter(|&(vma, size)| size != 0 && vma != 0)
        .filter_map(|(vma, size)| vma.checked_add(size - 1).map(|stop| (vma, stop)))
        .collect();
    out.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(out.len());
    for (lo, hi) in out {
        match merged.last_mut() {
            Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (`views`) Only an M-profile image's executable sections are flash that
    /// holds constant objects: an A-profile ARM image and an x86-64 one have none.
    #[test]
    fn only_a_thumb_only_image_has_flash_objects() {
        let flash = |name: &str| {
            let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            let bytes = std::fs::read(&path).expect("fixture");
            let image = crate::loadimage_object::ObjectLoadImage::from_bytes(name, &bytes).expect("load");
            image.flash_object_ranges().to_vec()
        };
        assert_eq!(flash("globalref_flash_armv7m"), vec![(0x10024, 0x10147)]);
        assert!(flash("a32tablefp_arm_le32").is_empty());
        assert!(flash("globalref_views_x86_64").is_empty());
    }

    #[test]
    fn program_data_sections_hold_objects() {
        assert!(holds_program_objects(".data", SectionKind::Data));
        assert!(holds_program_objects(".bss", SectionKind::UninitializedData));
        assert!(holds_program_objects(".rodata", SectionKind::ReadOnlyData));
        assert!(holds_program_objects(".data.rel.ro", SectionKind::Data));
        assert!(holds_program_objects(".rdata", SectionKind::ReadOnlyData));
        assert!(holds_program_objects("__cstring", SectionKind::ReadOnlyString));
    }

    #[test]
    fn code_tls_and_runtime_tables_do_not() {
        assert!(!holds_program_objects(".text", SectionKind::Text));
        assert!(!holds_program_objects(".tdata", SectionKind::Tls));
        assert!(!holds_program_objects(".tbss", SectionKind::UninitializedTls));
        assert!(!holds_program_objects(".got", SectionKind::Data));
        assert!(!holds_program_objects(".got.plt", SectionKind::Data));
        assert!(!holds_program_objects(".eh_frame", SectionKind::ReadOnlyData));
        assert!(!holds_program_objects(".eh_frame_hdr", SectionKind::ReadOnlyData));
        assert!(!holds_program_objects(".interp", SectionKind::ReadOnlyData));
        assert!(!holds_program_objects(".dynsym", SectionKind::Metadata));
        assert!(!holds_program_objects(".comment", SectionKind::OtherString));
        assert!(!holds_program_objects("__la_symbol_ptr", SectionKind::Data));
    }

    #[test]
    fn ranges_sort_merge_and_drop_empty_or_unmapped_rows() {
        let rows = [(0x5000, 0x10), (0x4000, 0x1000), (0x9000, 0), (0, 0x40), (0x7000, 8)];
        assert_eq!(merged_ranges(rows), vec![(0x4000, 0x500f), (0x7000, 0x7007)]);
    }
}
