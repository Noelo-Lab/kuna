use super::{only_types_are_renamed, serial_run, shard, PoolConfig, SynthPlan, SynthRequest};
use super::super::tests::{cfg, sample_result};

fn plan() -> SynthPlan {
    SynthPlan {
        first: Vec::new(),
        sweep: Vec::new(),
        stale: Vec::new(),
        table: Vec::new(),
        minted: Default::default(),
    }
}

fn request(size: u32) -> SynthRequest {
    let mut wire = b"\x01\0\0\0\x01\0\0\0x".to_vec();
    wire.extend(size.to_le_bytes());
    wire.extend(size.to_le_bytes());
    wire.extend([0; 16]);
    shard::decode_table(&wire).unwrap().pop().unwrap().1
}

#[test]
fn absent_answers_and_answer_count_are_part_of_the_key() {
    let plan = plan();
    assert!(plan.matches(&[], &[]));
    assert!(plan.matches(&[None], &[None]));
    assert!(!plan.matches(&[None], &[]));
    assert!(!plan.matches(&[], &[None]));
    assert!(!plan.matches(&[None], &[None, None]));
    assert!(!plan.matches(&[None, None], &[None]));
}

#[test]
fn held_names_must_match_and_cannot_become_minted_names() {
    let mut plan = plan();
    let names = vec![Some("held".into())];
    let key = plan.key(&names);
    assert_eq!(key, [Some(("held".into(), None))]);
    assert!(plan.matches(&names, &key));
    assert!(!plan.matches(&[Some("other".into())], &key));
    assert!(!plan.matches(&[None], &key));
    plan.minted.insert("held".into(), request(4));
    assert!(!plan.matches(&names, &key));
}

#[test]
fn an_unchanged_name_does_not_hide_a_changed_definition() {
    let mut plan = plan();
    plan.minted.insert("struct_0".into(), request(4));
    let names = vec![Some("struct_0".into())];
    let key = plan.key(&names);
    assert!(plan.matches(&names, &key));
    plan.minted.insert("struct_0".into(), request(8));
    assert!(!plan.matches(&names, &key));
    plan.minted.remove("struct_0");
    assert!(!plan.matches(&names, &key));
}

#[test]
fn borrowed_comparison_agrees_with_owned_key_equality() {
    let mut plan = plan();
    plan.minted.insert("struct_0".into(), request(4));
    plan.minted.insert("struct_1".into(), request(8));
    let choices = [
        None,
        Some("held".into()),
        Some("struct_0".into()),
        Some("struct_1".into()),
    ];
    for code in 0usize..1024 {
        let names: Vec<_> = (0..5)
            .map(|i| choices[(code >> (i * 2)) & 3].clone())
            .collect();
        let key = plan.key(&names);
        assert!(plan.matches(&names, &key));
        for index in 0..key.len() {
            for replacement in [
                None,
                Some(("held".into(), None)),
                Some(("struct_0".into(), Some(request(8)))),
            ] {
                let mut changed = key.clone();
                changed[index] = replacement;
                assert_eq!(plan.matches(&names, &changed), key == changed);
            }
        }
    }
}

/// A `struct_N` that is a symbol's name, not a type's, must not be rewritten
/// with the type: such a function is decompiled again instead.
#[test]
fn a_rename_covering_a_symbol_name_is_refused() {
    let map = [("struct_3".to_string(), "struct_0".to_string())];
    let mut r = sample_result();
    assert!(only_types_are_renamed(&r, &map));
    r.variables[0].name = "struct_3".into();
    assert!(!only_types_are_renamed(&r, &map));
    r.variables[0].name = "param_1".into();
    r.aliases.push("struct_3".into());
    assert!(!only_types_are_renamed(&r, &map));
    r.aliases.clear();
    r.name = "struct_3".into();
    assert!(!only_types_are_renamed(&r, &map));
}

/// (kuna `protoorder`) The names a pool replays are a serial run's, and on
/// `decompile-all` that run is the one without the callee-first order: the
/// report has to name it, not `--jobs 1`.
#[test]
fn the_report_names_the_serial_run_it_can_actually_replay() {
    assert_eq!(serial_run(&cfg(0, 0.0)), "--jobs 1");
    let callee_first = PoolConfig { serial_callee_first: true, ..cfg(0, 0.0) };
    assert_eq!(serial_run(&callee_first), "--jobs 1 --option protoorder off");
}

#[test]
fn a_structure_rename_rebases_recorded_pointer_arguments() {
    use kuna_decomp::kuna_pointerargs::{Call, FieldSite, Name, Position, Record};
    let mut r = sample_result();
    r.code = Some("struct_3 *p; sink(&v1);".into());
    r.pointerargs = Some(Record {
        entry: ("ram".into(), 0x2000), parameters: vec![],
        calls: vec![Call {
            callee: ("ram".into(), 0x1000), index: 0,
            storage: (("register".into(), 0x38), 8), actual: "long *".into(),
            position: Position { line: 1, column: 17 }, expression: "&v1".into(),
            site: kuna_decomp::kuna_pointerargs::Site::AddressOf,
        }],
        names: vec![Name { text: "v1".into(), position: Position { line: 1, column: 18 }, storage: Some(0x5000), declaration: None }],
        fields: vec![FieldSite {
            record: "struct_3".into(),
            field: "field_0x18".into(),
            declaration: Some("void (*field_0x18)(struct_3 *)".into()),
            position: Position { line: 1, column: 18 },
            bare: false,
        }],
    });
    let own = [Some(("struct_3".into(), Some(request(4))))];
    let serial = [Some(("struct_100".into(), Some(request(4))))];
    let renamed = super::rename_result(&r, Some(&own), &serial, &[]).unwrap();
    assert_eq!(renamed.code.as_deref(), Some("struct_100 *p; sink(&v1);"));
    assert_eq!(renamed.viewed_records, ["struct_100"]);
    assert_eq!(renamed.pointerargs.as_ref().unwrap().calls[0].position.column, 19);
    assert_eq!(renamed.pointerargs.as_ref().unwrap().names[0].position.column, 20);
    let site = &renamed.pointerargs.as_ref().unwrap().fields[0];
    assert_eq!((site.record.as_str(), site.position.column), ("struct_100", 20));
    assert_eq!(site.declaration.as_deref(), Some("void (*field_0x18)(struct_100 *)"));
    let mut typed = r.clone();
    let record = typed.pointerargs.as_mut().unwrap();
    record.calls[0].actual = "struct_3 *".into();
    record.parameters = vec![Some(kuna_decomp::kuna_pointerargs::Parameter {
        storage: (("register".into(), 0x38), 8),
        spelling: "struct_3 *".into(),
        kind: kuna_decomp::kuna_pointerargs::Kind::Pointer,
    })];
    let renamed = super::rename_result(&typed, Some(&own), &serial, &[]).unwrap();
    let record = renamed.pointerargs.unwrap();
    assert_eq!(record.calls[0].actual, "struct_100 *");
    assert_eq!(record.parameters[0].as_ref().unwrap().spelling, "struct_100 *");
}

/// (`--tokens`) A renamed structure is renamed in the token map too, inside
/// the token that spells it, and the tokens after it on its line move with
/// the wider name, so a `--jobs` record keeps the map a serial run gives it.
#[test]
fn a_structure_rename_carries_the_token_map() {
    use kuna_console::inspect::{FuncDetail, GlobalRef};
    use kuna_decomp::kuna_srcmap::{verify, CodeToken};
    use kuna_decomp::prettyprint::{SyntaxHighlight as C, TokenKind as K};
    let token = |line, col, kind, color, text: &str, type_text: Option<&str>| CodeToken {
        line, col, len: text.encode_utf16().count(), kind, color, text: text.into(),
        address: None, callee: None, var: None, decl: None, type_text: type_text.map(Into::into),
    };
    let mut r = sample_result();
    r.code = Some("void f(struct_3 *a0) // é struct_3\n{\n  a0->x_é = (struct_3 *)0;\n}".into());
    let tokens = vec![
        token(1, 0, K::Type, C::TypeColor, "void", Some("void")),
        token(1, 5, K::FuncName, C::FuncnameColor, "f", None),
        token(1, 6, K::Syntax, C::NoColor, "(", None),
        token(1, 7, K::Type, C::TypeColor, "struct_3 *", Some("struct_3 *")),
        token(1, 17, K::Variable, C::ParamColor, "a0", Some("struct_3 *")),
        token(1, 19, K::Syntax, C::NoColor, ")", None),
        token(1, 21, K::Comment, C::CommentColor, "// é struct_3", None),
        token(2, 0, K::Syntax, C::NoColor, "{", None),
        token(3, 2, K::Variable, C::ParamColor, "a0", Some("struct_3 *")),
        token(3, 4, K::Op, C::NoColor, "->", None),
        token(3, 6, K::Field, C::NoColor, "x_é", Some("struct_3")),
        token(3, 10, K::Op, C::NoColor, "=", None),
        token(3, 12, K::Syntax, C::NoColor, "(", None),
        token(3, 13, K::Type, C::TypeColor, "struct_3 *", Some("struct_3 *")),
        token(3, 23, K::Syntax, C::NoColor, ")", None),
        token(3, 24, K::Value, C::ConstColor, "0", None),
        token(3, 25, K::Syntax, C::NoColor, ";", None),
        token(4, 0, K::Syntax, C::NoColor, "}", None),
    ];
    verify(&tokens, r.code.as_deref().unwrap()).unwrap();
    let globals = vec![GlobalRef { name: "g".into(), address: 0x4000, size: 8, type_name: "struct_3 *".into() }];
    r.detail = Some(Box::new(FuncDetail { token_globals: vec![None; tokens.len()], tokens, globals, ..Default::default() }));
    let own = [Some(("struct_3".into(), Some(request(4))))];
    let serial = [Some(("struct_100".into(), Some(request(4))))];
    let renamed = super::rename_result(&r, Some(&own), &serial, &[]).unwrap();
    let code = renamed.code.as_deref().unwrap();
    assert_eq!(code, "void f(struct_100 *a0) // é struct_100\n{\n  a0->x_é = (struct_100 *)0;\n}");
    let detail = renamed.detail.as_deref().unwrap();
    assert_eq!(detail.tokens_error, None);
    verify(&detail.tokens, code).unwrap();
    assert_eq!(detail.tokens.len(), 18);
    assert_eq!((detail.tokens[3].text.as_str(), detail.tokens[4].col), ("struct_100 *", 19));
    assert_eq!(detail.tokens[6].text, "// é struct_100");
    assert_eq!(detail.tokens[10].type_text.as_deref(), Some("struct_100"));
    assert_eq!(detail.globals[0].type_name, "struct_100 *");

    // A map that does not hold the renamed name is withdrawn, never shipped.
    let mut stale = r.clone();
    stale.detail.as_mut().unwrap().tokens.retain(|t| t.text != "struct_3 *" || t.line != 3);
    let renamed = super::rename_result(&stale, Some(&own), &serial, &[]).unwrap();
    let detail = renamed.detail.as_deref().unwrap();
    assert!(detail.tokens.is_empty(), "{:?}", detail.tokens);
    assert!(detail.tokens_error.as_deref().is_some_and(|e| e.contains("structure renaming")), "{:?}", detail.tokens_error);
}
