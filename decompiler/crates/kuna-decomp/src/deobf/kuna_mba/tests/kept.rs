use kuna_base::address::Address;
use kuna_base::error::{KunaError, KunaResult};
use kuna_sleigh::globalcontext::ContextInternal;
use kuna_sleigh::loadimage::LoadImage;
use kuna_sleigh::sleigh::Sleigh;

use super::super::kept::{printed_length, with_mba_withdrawn};
use crate::architecture::Architecture;

struct NoImage;

impl LoadImage for NoImage {
    fn get_file_name(&self) -> &str {
        "unit"
    }

    fn load_fill(&mut self, _: &mut [u8], _: &Address) -> KunaResult<()> {
        Err(KunaError::data_unavail("unit"))
    }

    fn get_arch_type(&self) -> Vec<u8> {
        Vec::new()
    }

    fn adjust_vma(&mut self, _: i64) {}
}

fn architecture() -> Architecture {
    let translate = Sleigh::new(Box::new(NoImage), Box::new(ContextInternal::new()));
    Architecture::new("x86:LE:64:default", translate)
}

#[test]
fn mba_comes_back_after_a_plain_run_that_panics_or_fails() {
    let mut arch = architecture();
    let deadline = arch.kuna_fn_deadline;
    let panicked = with_mba_withdrawn(&mut arch, |arch| -> KunaResult<()> {
        assert!(arch.kuna_mba_withdrawn);
        arch.kuna_fn_deadline = Some(std::time::Instant::now());
        std::panic::resume_unwind(Box::new("stopped"))
    });
    assert_eq!(panicked, None);
    assert!(!arch.kuna_mba_withdrawn);
    assert_eq!(arch.kuna_fn_deadline, deadline);

    let failed = with_mba_withdrawn(&mut arch, |_| -> KunaResult<()> {
        Err(KunaError::lowlevel("no code"))
    });
    assert_eq!(failed, None);
    assert!(!arch.kuna_mba_withdrawn);

    let finished = with_mba_withdrawn(&mut arch, |arch| Ok(arch.kuna_mba_withdrawn));
    assert_eq!(finished, Some(true));
    assert!(!arch.kuna_mba_withdrawn);
}

#[test]
fn fewer_lines_print_shorter_and_then_fewer_characters() {
    let two_long_lines = "  return (a | b) - (a & b);\n}\n";
    let two_lines = "return a ^ b;\n}\n";
    let three_lines = "v1 = a;\nreturn v1;\n}\n";
    assert_eq!(printed_length(two_lines), (0, 2, 14));
    assert!(printed_length(two_lines) < printed_length(two_long_lines));
    assert!(printed_length(two_long_lines) < printed_length(three_lines));
    let full_line = "x".repeat(120);
    let overlong_line = "x".repeat(361);
    assert_eq!(printed_length(&full_line), (0, 1, 120));
    assert_eq!(printed_length(&overlong_line), (0, 4, 361));
    assert!(printed_length(three_lines) < printed_length(&overlong_line));
}

#[test]
fn a_print_with_more_gotos_is_longer_however_few_its_lines() {
    let structured = "if (a) {\n  f();\n}\nreturn a;\n";
    let jumping = "if (!a) goto label_1;\nf();\nlabel_1: return a;\n";
    assert!(printed_length(structured) < printed_length(jumping));
}

#[test]
fn indentation_does_not_count() {
    assert_eq!(printed_length("  x;\n"), printed_length("x;\n"));
}
