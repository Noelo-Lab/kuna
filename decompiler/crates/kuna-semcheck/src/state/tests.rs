use super::*;

fn with_env(check: impl FnOnce(&mut Env)) {
    let image = br#"<binaryimage arch="x86:LE:64:default:gcc">
        <bytechunk space="ram" offset="0x1000" readonly="true">31c0c3</bytechunk>
        <bytechunk space="ram" offset="0x2000">0102030405060708</bytechunk>
        <symbol space="ram" offset="0x1000" name="f"/>
    </binaryimage>"#;
    let mut store = kuna_base::xml::DocumentStorage::new();
    let root = store.parse_document(image).unwrap().get_root().clone();
    let specs = vec![format!("{}/../../../specs", env!("CARGO_MANIFEST_DIR"))];
    let prog = kuna_console::engine::bootstrap_program(root, "x86:LE:64:default:gcc", &specs).unwrap();
    let mut env = Env::new(&prog, 0).unwrap();
    check(&mut env);
}

fn escaped(reach: &[(u64, u64)]) -> Escaped {
    Escaped { pointers: Vec::new(), reach: reach.to_vec() }
}

/// Ranges that start, end and stop one byte short of each edge of the page
/// at `base`, cover it whole, and span several pages.
fn reaches_around(base: u64) -> Vec<Vec<(u64, u64)>> {
    let b = base;
    let at = |d: i64| b.wrapping_add(d as u64);
    let mut sets = vec![
        vec![],
        vec![(at(0), at(0))],
        vec![(at(63), at(63))],
        vec![(at(-64), at(-1))],
        vec![(at(64), at(127))],
        vec![(at(-8), at(3))],
        vec![(at(60), at(70))],
        vec![(at(0), at(63))],
        vec![(at(-4096), at(4096))],
        vec![(at(2), at(5)), (at(9), at(9)), (at(20), at(40)), (at(62), at(200))],
    ];
    sets.retain(|s| s.iter().all(|r| r.0 <= r.1) && s.windows(2).all(|w| w[0].1 < w[1].0));
    sets
}

#[test]
fn a_page_mask_holds_the_bytes_an_escaped_pointer_reaches() {
    let top = u64::MAX - 63;
    for base in [0, 0x40, 0x7fff_ffff_ffff_ffc0, top] {
        let mut sets = reaches_around(base);
        if base == top {
            sets.push(vec![(u64::MAX - 5, u64::MAX)]);
        }
        for reach in sets {
            let e = escaped(&reach);
            let m = e.page_mask(base);
            for i in 0..64 {
                assert_eq!(m >> i & 1 == 1, e.reaches(base + i), "base {base:#x} byte {i} reach {reach:x?}");
            }
        }
    }
}

#[test]
fn a_page_decided_at_once_agrees_with_each_of_its_bytes() {
    with_env(|env| {
        let frame = env.sp0 & !63;
        let below = STACK_BELOW.min(env.sp0 / 2);
        let low = env.sp0.wrapping_sub(below) & !63;
        let high = env.sp0.wrapping_add(STACK_ABOVE) & !63;
        let bases = [
            frame, frame - 64, frame + 64, low, low.wrapping_sub(64), high, high.wrapping_sub(64), 0x1000, 0x1fc0, 0x2000,
            0x40_0000, 0, u64::MAX - 63,
        ];
        let ram = Rc::clone(&env.ram);
        let register = Rc::clone(&env.register);
        let stack = Rc::clone(&env.stack);
        let layouts: [(Vec<(u64, u64)>, Vec<(u64, u64)>); 3] = [
            (env.readonly.clone(), env.code_sections.clone()),
            (vec![(frame + 16, frame + 31)], vec![]),
            (vec![], vec![(frame - 64 + 40, frame + 100)]),
        ];
        let mut decided = 0;
        for (readonly, code) in layouts {
            env.readonly = readonly;
            env.code_sections = code;
            for base in bases {
                for reach in reaches_around(base) {
                    let e = escaped(&reach);
                    for space in [&ram, &register, &stack] {
                        let Some(mask) = env.callee_writable_page(&e, space, base) else { continue };
                        decided += 1;
                        for i in 0..64 {
                            assert_eq!(
                                mask >> i & 1 == 1,
                                env.callee_writable(&e, space, base + i),
                                "space {} base {base:#x} byte {i} reach {reach:x?} readonly {:x?} code {:x?}",
                                space.get_name(), env.readonly, env.code_sections,
                            );
                        }
                    }
                }
            }
        }
        assert!(decided > 200, "{decided}");
        env.readonly.clear();
        env.code_sections.clear();
        let e = escaped(&[(frame + 8, frame + 15)]);
        assert_eq!(env.callee_writable_page(&e, &ram, frame), Some(0xff00));
        assert_eq!(env.callee_writable_page(&e, &ram, 0x2000), None, "an image page outside the stack is asked byte by byte");
    });
}
