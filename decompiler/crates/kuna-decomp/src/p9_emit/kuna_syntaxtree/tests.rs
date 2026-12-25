use super::*;
use crate::prettyprint::{Emit, MarkupRef};
use crate::printc::{tokens, PrintC};
use crate::printlanguage::SyntaxHighlight as Pl;

/// Renders `body` as the plain-text C render of a function at `entry`, with
/// the syntax kept, and returns what was kept.
fn kept(entry: u64, body: impl FnOnce(&mut PrintC)) -> Document {
    keep(true);
    let mut print = PrintC::new();
    print.set_output_stream();
    begin(entry, true);
    body(&mut print);
    let text = print.emit_mut().output_str().to_string();
    finish_with(None, &text);
    keep(false);
    take().remove(&entry).expect("the render is kept")
}

fn statement(print: &mut PrintC, body: impl FnOnce(&mut PrintC)) {
    print.emit_mut().tag_line();
    let id = print.emit_mut().begin_statement(&MarkupRef::none());
    body(print);
    print.emit_mut().print(";", SyntaxHighlight::NoColor);
    print.emit_mut().end_statement(id);
}

fn var(name: &str) -> Atom {
    Atom::syntax(name, TagType::VarToken, Pl::var_color)
}

fn constant(text: &str) -> Atom {
    Atom::syntax(text, TagType::Syntax, Pl::const_color)
}

/// The text of each write, with the node it belongs to and the operator open
/// around it.
fn writes(doc: &Document) -> Vec<(&str, Option<u32>, Option<u32>)> {
    doc.events
        .iter()
        .filter_map(|event| match *event {
            Event::Write { start, end, node, within, .. } => {
                Some((&doc.text[start as usize..end as usize], node, within))
            }
            _ => None,
        })
        .collect()
}

fn operator(node: &Node) -> &'static str {
    match node.kind {
        NodeKind::Operator { print1, .. } => print1,
        NodeKind::Leaf { .. } => panic!("not an operator: {node:?}"),
    }
}

fn leaf(node: &Node) -> &str {
    match &node.kind {
        NodeKind::Leaf { text, .. } => text,
        NodeKind::Operator { .. } => panic!("not a leaf: {node:?}"),
    }
}

#[test]
fn the_stack_nesting_is_the_expression_tree() {
    let doc = kept(0x10, |print| {
        statement(print, |print| {
            print.push_op(&tokens::ASSIGNMENT, None);
            print.push_atom(&var("x"));
            print.push_op(&tokens::BINARY_PLUS, None);
            print.push_atom(&var("a"));
            print.push_atom(&constant("1"));
        });
    });
    assert_eq!(doc.text.trim(), "x = a + 1;");
    assert_eq!(doc.nodes.len(), 5);
    assert_eq!((operator(&doc.nodes[0]), doc.nodes[0].parent), ("=", None));
    assert_eq!((leaf(&doc.nodes[1]), doc.nodes[1].parent), ("x", Some(0)));
    assert_eq!((operator(&doc.nodes[2]), doc.nodes[2].parent), ("+", Some(0)));
    assert_eq!((leaf(&doc.nodes[3]), doc.nodes[3].parent), ("a", Some(2)));
    assert_eq!((leaf(&doc.nodes[4]), doc.nodes[4].parent), ("1", Some(2)));
    match &doc.nodes[4].kind {
        NodeKind::Leaf { highlight, tag, .. } => {
            assert_eq!((*highlight, *tag), (SyntaxHighlight::ConstColor, TagType::Syntax));
        }
        NodeKind::Operator { .. } => unreachable!(),
    }
    // Each token is written as its own node's, inside the operator it is an
    // operand of; the `;` is a direct write with no operator open.
    assert_eq!(
        writes(&doc),
        vec![
            ("x", Some(1), Some(0)),
            ("=", Some(0), Some(0)),
            ("a", Some(3), Some(2)),
            ("+", Some(2), Some(2)),
            ("1", Some(4), Some(2)),
            (";", None, None),
        ]
    );
    let groups: Vec<_> = doc
        .events
        .iter()
        .filter(|event| !matches!(event, Event::Write { .. }))
        .copied()
        .collect();
    assert_eq!(
        groups,
        vec![Event::Open { group: Group::Statement, op: None }, Event::Close { group: Group::Statement }]
    );
}

/// A field leaf states the offset given for it, and none where the printer
/// gave none: the token's own number is the field's `ident`.
#[test]
fn a_field_states_the_offset_the_printer_gave_for_it() {
    let doc = kept(0x28, |print| {
        statement(print, |print| {
            for stated in [Some(16), None] {
                print.push_op(&tokens::OBJECT_MEMBER, Some(7));
                print.push_atom(&var("v"));
                if let Some(offset) = stated {
                    member("last", 7, offset);
                }
                print.push_atom(&Atom::field("last".to_string(), TagType::FieldToken, Pl::no_color, 0, 3, 7));
            }
        });
    });
    let offsets: Vec<_> = doc
        .nodes
        .iter()
        .filter_map(|node| match node.kind {
            NodeKind::Leaf { tag: TagType::FieldToken, field_offset, .. } => Some(field_offset),
            _ => None,
        })
        .collect();
    assert_eq!(offsets, vec![Some(16), None]);
}

#[test]
fn a_parenthesized_operand_belongs_to_its_operator() {
    let doc = kept(0x20, |print| {
        statement(print, |print| {
            print.push_op(&tokens::MULTIPLY, None);
            print.push_op(&tokens::BINARY_PLUS, None);
            print.push_atom(&var("a"));
            print.push_atom(&var("b"));
            print.push_atom(&var("c"));
        });
    });
    assert_eq!(doc.text.trim(), "(a + b) * c;");
    assert_eq!(doc.nodes[1].parent, Some(0));
    let written = writes(&doc);
    assert_eq!(written[0], ("(", Some(1), Some(0)));
    assert_eq!(written[4], (")", Some(1), Some(1)));
    assert_eq!(written[5], ("*", Some(0), Some(0)));
}

#[test]
fn a_lone_leaf_is_a_root() {
    let doc = kept(0x30, |print| {
        statement(print, |print| {
            print.emit_mut().tag_op("return", SyntaxHighlight::KeywordColor, &MarkupRef::none());
            print.push_atom(&var("r"));
        });
    });
    assert_eq!(doc.text.trim(), "returnr;");
    assert_eq!(doc.nodes.len(), 1);
    assert_eq!(doc.nodes[0].parent, None);
    assert_eq!(writes(&doc), vec![("return", None, None), ("r", Some(0), None), (";", None, None)]);
}

#[test]
fn nothing_is_kept_unless_asked_or_for_another_back_end() {
    let mut print = PrintC::new();
    print.set_output_stream();
    begin(0x40, true);
    print.push_atom(&var("a"));
    finish_with(None, print.emit_mut().output_str());
    assert!(take().is_empty());

    keep(true);
    begin(0x50, false);
    assert!(!active());
    print.push_atom(&var("a"));
    finish_with(None, print.emit_mut().output_str());
    keep(false);
    assert!(take().is_empty());
}

#[test]
fn a_function_keeps_its_last_render_and_an_abandoned_one_is_dropped() {
    let first = kept(0x60, |print| statement(print, |print| print.push_atom(&var("a"))));
    assert_eq!(first.text.trim(), "a;");
    keep(true);
    let mut print = PrintC::new();
    print.set_output_stream();
    begin(0x60, true);
    print.push_atom(&var("b"));
    abandon();
    finish_with(None, print.emit_mut().output_str());
    keep(false);
    assert!(take().is_empty());
}

fn value(node: &Node) -> Option<Value> {
    match &node.kind {
        NodeKind::Leaf { value, .. } => *value,
        NodeKind::Operator { .. } => panic!("not a leaf: {node:?}"),
    }
}

#[test]
fn a_leaf_keeps_the_value_the_printer_states_for_it() {
    let op: IrKey = 7;
    let doc = kept(0x70, |print| {
        statement(print, |print| {
            print.push_op(&tokens::BINARY_PLUS, None);
            // A constant the printer formatted, which it read at a pointer type.
            super::constant("0x4000", op, 0x4000, 8, false);
            print.push_atom(&Atom::with_op("0x4000", TagType::Syntax, Pl::const_color, op));
            last_constant_is_pointer();
            // One name of several an enumeration constant is spelled with.
            opaque("FLAG_A", op);
            print.push_atom(&Atom::with_op("FLAG_A", TagType::VarToken, Pl::const_color, op));
        });
    });
    assert_eq!(doc.text.trim(), "0x4000 + FLAG_A;");
    assert_eq!(
        value(&doc.nodes[1]),
        Some(Value { size: 8, constant: Some(0x4000), pointer: true, float: false })
    );
    assert_eq!(value(&doc.nodes[2]), None);
}

#[test]
fn a_stated_constant_waits_for_the_leaf_that_prints_it() {
    let op: IrKey = 9;
    let doc = kept(0x80, |print| {
        statement(print, |print| {
            print.push_op(&tokens::BINARY_PLUS, None);
            super::constant("1.5", op, 1.5f64.to_bits(), 8, true);
            // Another leaf comes first: it does not take the value.
            print.push_atom(&var("x"));
            print.push_atom(&Atom::with_op("1.5", TagType::Syntax, Pl::const_color, op));
        });
    });
    assert_eq!(value(&doc.nodes[1]), None);
    assert_eq!(
        value(&doc.nodes[2]),
        Some(Value { size: 8, constant: Some(1.5f64.to_bits()), pointer: false, float: true })
    );
}
