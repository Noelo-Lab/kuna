use super::*;
use crate::dtype::{flags, TypeBitField, TypeField};
use crate::printc::render_type_definitions;

fn named(size: i32, m: type_metatype, nm: &str) -> Rc<Datatype> {
    let mut t = Datatype::new_with_align(size, -1, m);
    t.name = nm.to_string();
    t.display_name = nm.to_string();
    t.id = Datatype::hash_name(nm);
    Rc::new(t)
}

fn ptr_to(ptrto: Rc<Datatype>) -> Rc<Datatype> {
    let mut p = Datatype::new_with_align(8, -1, type_metatype::TYPE_PTR);
    p.kind = DatatypeKind::Pointer { ptrto, spaceid: None, truncate: None, wordsize: 1 };
    Rc::new(p)
}

fn struct_of(nm: &str, size: i32, fields: &[(i32, &str, Rc<Datatype>)]) -> Rc<Datatype> {
    let mut s = Datatype::new_with_align(size, -1, type_metatype::TYPE_STRUCT);
    s.name = nm.to_string();
    s.display_name = nm.to_string();
    s.id = Datatype::hash_name(nm);
    s.kind = DatatypeKind::Struct {
        field: fields
            .iter()
            .enumerate()
            .map(|(i, (off, fnm, ft))| TypeField::new(i as i32, *off, *fnm, Rc::clone(ft)))
            .collect(),
        bitfield: vec![],
    };
    Rc::new(s)
}

fn make_enum(nm: &str, size: i32, m: type_metatype, entries: &[(u64, &str)]) -> Rc<Datatype> {
    let mut dt = Datatype::new_with_align(size, size, m);
    dt.name = nm.to_string();
    dt.display_name = nm.to_string();
    dt.id = Datatype::hash_name(nm);
    dt.flags |= flags::enumtype;
    dt.kind = DatatypeKind::Enum { namemap: entries.iter().map(|(v, n)| (*v, (*n).to_string())).collect() };
    Rc::new(dt)
}

fn typedef_of(base: &Rc<Datatype>, nm: &str) -> Rc<Datatype> {
    let mut t = (**base).clone();
    t.name = nm.to_string();
    t.display_name = nm.to_string();
    t.id = Datatype::hash_name(nm);
    t.typedef_imm = Some(Rc::clone(base));
    Rc::new(t)
}

#[test]
fn each_definition_is_the_headers_text_for_that_type() {
    let i4 = named(4, type_metatype::TYPE_INT, "int4");
    let ch = named(1, type_metatype::TYPE_INT, "char");
    let point = struct_of("point.t", 16, &[(0, "x", Rc::clone(&i4)), (8, "name", ptr_to(Rc::clone(&ch)))]);
    let colors = make_enum("colors", 4, type_metatype::TYPE_INT, &[(0, "RED"), (0xffff_ffff, "NONE")]);
    let text = typedef_of(&ptr_to(Rc::clone(&ch)), "text");
    let order = vec![Rc::clone(&i4), Rc::clone(&point), Rc::clone(&colors), Rc::clone(&text)];
    let records = records_of(&order, RealTypeCtx::OFF);
    let header = render_type_definitions(&order, RealTypeCtx::OFF);

    // Core types get no record; the rest come in the header's order, each
    // under its sanitized name, and the header holds each definition.
    let names: Vec<_> = records.iter().map(|r| (r.name.as_str(), r.kind)).collect();
    assert_eq!(
        names,
        vec![
            ("point_t", TypeKind::Struct),
            ("colors", TypeKind::Enum),
            ("text", TypeKind::Typedef(Class::Pointer))
        ]
    );
    for record in &records {
        assert!(header.contains(&record.definition), "{header}\nlacks\n{}", record.definition);
    }

    let point = &records[0];
    assert_eq!((point.id, point.size), (Datatype::hash_name("point.t"), 16));
    assert_eq!(
        point.fields,
        vec![
            FieldRecord { name: "x".into(), offset: 0, size: 4, type_text: "int4".into() },
            FieldRecord { name: "name".into(), offset: 8, size: 8, type_text: "char *".into() },
        ]
    );
    assert!(point.values.is_empty());

    // A signed enumeration's values are sign-extended from its size.
    assert_eq!(
        records[1].values,
        vec![ValueRecord { name: "RED".into(), value: 0 }, ValueRecord { name: "NONE".into(), value: -1 }]
    );
    assert_eq!(records[2].definition, "typedef char *text;\n");
}

#[test]
fn a_type_the_header_leaves_out_has_no_record() {
    let i4 = named(4, type_metatype::TYPE_INT, "int4");
    let solid = struct_of("solid", 4, &[(0, "a", Rc::clone(&i4))]);
    // A typedef of a structure's own tag name is its forward declaration.
    let same = typedef_of(&solid, "solid");
    let opaque = {
        let mut s = Datatype::new_with_align(1, -1, type_metatype::TYPE_STRUCT);
        s.name = "mystery".to_string();
        s.display_name = "mystery".to_string();
        s.id = Datatype::hash_name("mystery");
        s.flags |= flags::type_incomplete;
        s.kind = DatatypeKind::Struct { field: vec![], bitfield: vec![] };
        Rc::new(s)
    };
    let unsigned = make_enum("flags_t", 4, type_metatype::TYPE_UINT, &[(0x80, "HI")]);
    let again = make_enum("flags_t", 4, type_metatype::TYPE_UINT, &[(0x1, "LO")]);
    let records = records_of(&[solid, same, opaque, unsigned, again], RealTypeCtx::OFF);
    let names: Vec<_> = records.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["solid", "flags_t"]);
    assert_eq!(records[1].values, vec![ValueRecord { name: "HI".into(), value: 0x80 }]);
}

#[test]
fn a_structures_bit_fields_are_counted_and_are_no_fields() {
    let i4 = named(4, type_metatype::TYPE_INT, "int4");
    let mut bits = (*struct_of("bits", 4, &[])).clone();
    bits.kind =
        DatatypeKind::Struct { field: vec![], bitfield: vec![TypeBitField::new(0, 3, false, "lo", i4)] };
    let records = records_of(&[Rc::new(bits)], RealTypeCtx::OFF);
    assert_eq!((records[0].bit_fields, records[0].fields.len()), (1, 0));
}
