use super::*;

fn bodies(text: &str) -> Vec<(usize, Body)> {
    let mut known = BTreeMap::new();
    header_bodies("t.h", text, &mut known, &mut Macros::default())
        .into_iter()
        .map(|(c, b)| (c.line, b))
        .collect()
}

fn typedef(decl: &str) -> Body {
    Body::Typedef { decl: decl.into() }
}

fn prototype(func: &str, decl: &str) -> Body {
    Body::Prototype { func: func.into(), decl: decl.into() }
}

#[test]
fn declarations_keep_their_line_and_kind() {
    let got = bodies(
        "/* handle */\ntypedef void CURL;\n\nCURL *curl_easy_init(void);\n\
         int curl_easy_setopt(CURL *h,\n    int opt, ...);\nextern int errno;\n\
         struct pt { int x; int y; };\nstruct opaque;\n",
    );
    assert_eq!(
        got,
        vec![
            (2, typedef("typedef void CURL")),
            (4, prototype("curl_easy_init", "CURL *curl_easy_init(void)")),
            (5, prototype("curl_easy_setopt", "int curl_easy_setopt(CURL *h, int opt, ...)")),
            (8, typedef("struct pt{int x;int y;}")),
            (9, typedef("struct opaque")),
        ]
    );
}

#[test]
fn a_tag_is_stated_whatever_variables_the_declaration_adds() {
    let got = bodies(
        "union cell;\nenum mode;\nstruct s { int a; } first, *rest;\nstruct t { int b; } t0 = { 1 };\n\
         struct s second;\nstruct s *third;\nstruct { int c; } anonymous;\nstruct s fourth = { 1, 2 };\n\
         static const struct w { int c; } dflt = { 3 };\nstruct x { int d; } y, (*fp)(void);\n\
         enum e : unsigned char { A, B } current;\nunsigned int (*handler)(int);\n",
    );
    assert_eq!(
        got,
        vec![
            (1, typedef("union cell")),
            (2, typedef("enum mode")),
            (3, typedef("struct s{int a;}")),
            (4, typedef("struct t{int b;}")),
            (9, typedef("struct w{int c;}")),
            (10, typedef("struct x{int d;}")),
            (11, typedef("enum e:unsigned char{A, B}")),
        ]
    );
}

#[test]
fn bodies_linkage_blocks_and_decorations_are_dropped_but_layout() {
    let got = bodies(
        "#ifdef __cplusplus\nextern \"C\" {\n#endif\n\
         static inline int twice(int v) { if (v) { return v * 2; } return 0; }\n\
         extern __attribute__((nonnull(1))) char *dup(const char *__restrict s) __asm__(\"dup2\");\n\
         int run(char *const argv[], __builtin_va_list ap);\n\
         struct __attribute__((packed)) hdr { char tag; int len; };\n\
         #ifdef __cplusplus\n}\n#endif\n",
    );
    assert_eq!(
        got,
        vec![
            (4, prototype("twice", "int twice(int v)")),
            (5, prototype("dup", "char *dup(const char *s)")),
            (6, prototype("run", "int run(char *const argv[], void *ap)")),
            (7, typedef("struct __attribute__((packed))hdr{char tag;int len;}")),
        ]
    );
}

#[test]
fn line_markers_reanchor_the_position() {
    let chunks = split_declarations(
        "t.h",
        "# 1 \"t.h\"\n# 40 \"/inc/dep.h\" 1 3 4\ntypedef int dep_t;\n# 7 \"t.h\" 2\nstruct s {\n# 9 \"t.h\"\n int a; };\n",
    );
    let at: Vec<(&str, usize)> = chunks.iter().map(|c| (c.file.as_str(), c.line)).collect();
    assert_eq!(at, vec![("/inc/dep.h", 40), ("t.h", 7)]);
    assert_eq!(chunks[1].text, "struct s { int a; }");
}

#[test]
fn constant_expressions_fold_to_values() {
    let got = bodies(
        "typedef enum { A, B = (1 << 4) | 3, C, D = B + 0x10, E = -(2), F = sizeof(int), G } e_t;\n\
         struct buf { char data[4 * 8]; char raw[16]; };\n",
    );
    assert_eq!(
        got,
        vec![
            (1, typedef("typedef enum{A, B = 19, C, D = 35, E = -2, F = sizeof(int), G}e_t")),
            (2, typedef("struct buf{char data[32];char raw[16];}")),
        ]
    );
}

#[test]
fn variables_and_function_pointers_state_nothing() {
    assert!(bodies("int counter = 3;\nvoid (*hook)(int);\nextern const char version[];\n").is_empty());
}

#[test]
fn constants_take_the_value_c_gives_them() {
    let got = bodies(
        "enum f { A = 0xFFFFFFFFu + 1, B = 1 << 31, C = ~0U, D = ~0u >> 1, E = 1ULL << 36,\n\
         F = 0b101, G = E2, H = (unsigned)-1, I = (char)1, J = ~0UL, K = 1ULL << 63, L = 1UL << 4 };\n\
         enum g { E2 = 7 };\nstruct s { char a[E2]; char b[0b100]; };\n",
    );
    assert_eq!(
        got,
        vec![
            (
                1,
                typedef(
                    "enum f{A = 0, B = -2147483648, C = 4294967295, D = 2147483647, E = 68719476736, \
                     F = 5, G = E2, H = 4294967295, I = (char)1, J = ~0UL, K = 1ULL<<63, L = 16}"
                )
            ),
            (3, typedef("enum g{E2 = 7}")),
            (4, typedef("struct s{char a[7];char b[4];}")),
        ]
    );
}

#[test]
fn a_body_is_found_after_a_record_in_the_same_declaration() {
    let got = bodies(
        "struct s __attribute__((packed)) { int a; } make(void) __attribute__((cold)) { return s; }\n\
         struct __attribute__((packed)) t { char c; } __attribute__((aligned(2)));\n",
    );
    assert_eq!(
        got,
        vec![
            (1, prototype("make", "struct s __attribute__((packed)){int a;}make(void)")),
            (2, typedef("struct __attribute__((packed))t{char c;}__attribute__((aligned(2)))")),
        ]
    );
}

#[test]
fn only_the_layout_entries_of_a_decoration_are_kept() {
    let got = bodies(
        "struct a { int x __attribute__((deprecated, __aligned__(8), unused, packed)); };
         struct __declspec(align(16)) b { char c; } __declspec(dllimport);
         struct c { char t; _Alignas(16) int v; } first;
         struct d { int y __attribute__((unused)); };
",
    );
    assert_eq!(
        got,
        vec![
            (1, typedef("struct a{int x __attribute__((__aligned__(8), packed));}")),
            (2, typedef("struct __attribute__((aligned(16)))b{char c;}")),
            (3, typedef("struct c{char t;_Alignas(16)int v;}")),
            (4, typedef("struct d{int y;}")),
        ]
    );
}

#[test]
fn a_record_keeps_only_its_own_decorations() {
    let got = bodies(
        "_Alignas(16) struct s { int a; } v;\nstruct t { int b; } _Alignas(16) w;\n\
         __declspec(align(32)) struct u { int c; };\nstruct x { int d __attribute__((aligned((1 << (4))))); };\n\
         static __attribute__((aligned(64))) struct y { int e; } z;\n",
    );
    assert_eq!(
        got,
        vec![
            (1, typedef("struct s{int a;}")),
            (2, typedef("struct t{int b;}")),
            (3, typedef("struct __attribute__((aligned(32)))u{int c;}")),
            (4, typedef("struct x{int d __attribute__((aligned(16)));}")),
            (5, typedef("struct y{int e;}")),
        ]
    );
}

#[test]
fn a_linkage_block_after_a_long_gap_is_still_transparent() {
    let gap = "\n".repeat(300);
    let got = bodies(&format!("extern{gap}\"C\" {{\ntypedef int id_t;\n}}\n"));
    assert_eq!(got, vec![(302, typedef("typedef int id_t"))]);
}

#[test]
fn constants_compilers_disagree_on_are_not_folded() {
    let got = bodies(
        "enum h { A = 0xFFFFFFFFFFFFFFFFLL >> 32, B = (-2147483647 - 1) % -1, C = 7 % -2 };\n",
    );
    assert_eq!(
        got,
        vec![(1, typedef("enum h{A = 0xFFFFFFFFFFFFFFFFLL>>32, B = (-2147483647-1)%-1, C = 1}"))]
    );
}

#[test]
fn a_line_marker_at_the_top_of_the_range_does_not_overflow() {
    let chunks = split_declarations("t.h", "# 18446744073709551615 \"x.h\"\ntypedef int a;\ntypedef int b;\n");
    assert_eq!(chunks.len(), 2);
}

#[test]
fn flexible_array_members_survive_header_split() {
    let got = bodies("struct MyThing { char data[]; };\ntypedef struct { int len; char data[]; } Packet;\n");
    assert_eq!(
        got,
        vec![
            (1, typedef("struct MyThing{char data[];}")),
            (2, typedef("typedef struct{int len;char data[];}Packet")),
        ]
    );
}

fn packed(pack: &str, decl: &str) -> Body {
    typedef(&format!("_Pragma(\"pack({pack})\") {decl}"))
}

fn open_pack(packs: &str, reason: &str, decl: &str) -> Body {
    typedef(&format!("_Pragma(\"pack({packs}) {reason}\") {decl}"))
}

#[test]
fn a_record_is_stated_under_the_pragma_pack_in_effect() {
    let got = bodies(
        "#pragma pack(push, 1)\nstruct a { char c; int i; };\n#pragma pack(push, 4)\n#pragma pack(pop)\n\
         typedef struct { char c; int i; } b_t;\n#pragma pack(pop)\nstruct c { char c; int i; };\n\
         #  pragma   pack ( 2 )\nstruct d;\nint f(struct a *p);\n#pragma pack()\n\
         _Pragma(\"pack(push, 8)\") struct e { char c; double d; };\n_Pragma(\"pack(pop)\")\nstruct g { char c; };\n\
         #pragma pack(push, r, 2)\n#pragma pack(1)\n#pragma pack(pop, r)\nstruct h { char c; int i; };\n",
    );
    assert_eq!(
        got,
        vec![
            (2, packed("1", "struct a{char c;int i;}")),
            (5, packed("1", "typedef struct{char c;int i;}b_t")),
            (7, typedef("struct c{char c;int i;}")),
            (9, typedef("struct d")),
            (10, prototype("f", "int f(struct a *p)")),
            (12, packed("8", "struct e{char c;double d;}")),
            (13, typedef("struct g{char c;}")),
            (18, typedef("struct h{char c;int i;}")),
        ]
    );
}

#[test]
fn a_pragma_pack_gcc_and_clang_ignore_changes_nothing() {
    let got = bodies(
        "#pragma pack(3)\nstruct a { char c; int i; };\n#pragma pack(pop)\nstruct b { char c; int i; };\n\
         #pragma pack(show)\n#pragma pack(2)\n#pragma pack(push, 3)\nstruct c { char c; int i; };\n",
    );
    assert_eq!(
        got,
        vec![
            (2, typedef("struct a{char c;int i;}")),
            (4, typedef("struct b{char c;int i;}")),
            (8, packed("2", "struct c{char c;int i;}")),
        ]
    );
}

#[test]
fn a_record_where_gcc_and_clang_read_the_pack_differently_is_refused() {
    // GCC ignores `pop, 4` and keeps 2 over [0, 1]; Clang pops to 1 over [0],
    // then sets 4. Both reset to none, and the next pop splits them again.
    // The last pragma read differently is the one named.
    let got = bodies(
        "#pragma pack(push, 1)\n#pragma pack(push, 2)\n#pragma pack(pop, 4)\nstruct a { char c; int i; };\n\
         #pragma pack()\nstruct b { char c; int i; };\n#pragma pack(pop)\nstruct c { char c; int i; };\n\
         typedef int word;\n#pragma pack(push, 2)\n#pragma pack(pop, nosuch)\nstruct d { char c; int i; };\n",
    );
    let split = "GCC and Clang read #pragma pack(pop, 4) differently";
    assert_eq!(
        got,
        vec![
            (4, open_pack("2|4", split, "struct a{char c;int i;}")),
            (6, typedef("struct b{char c;int i;}")),
            (8, open_pack("0|1", split, "struct c{char c;int i;}")),
            (9, typedef("typedef int word")),
            (12, open_pack("1|2", "GCC and Clang read #pragma pack(pop, nosuch) differently", "struct d{char c;int i;}")),
        ]
    );
}

#[test]
fn a_name_and_a_value_gcc_or_clang_alone_reads_leave_the_pack_open() {
    // GCC takes `push, 2, nm` as `push, nm, 2` and ignores `pop, nm2, 2`;
    // Clang ignores the first and pops to nm2 before setting 2.
    let got = bodies(
        "#pragma pack(push, 2, nm)\nstruct a { char c; int i; };\n#pragma pack(pop)\nstruct b { char c; int i; };\n\
         #pragma pack(push, nm2, 1)\n#pragma pack(pop, nm2, 2)\nstruct c { char c; int i; };\n#pragma pack()\n\
         struct d { char c; int i; };\n",
    );
    let first = "GCC and Clang read #pragma pack(push, 2, nm) differently";
    let second = "GCC and Clang read #pragma pack(pop, nm2, 2) differently";
    assert_eq!(
        got,
        vec![
            (2, open_pack("0|2", first, "struct a{char c;int i;}")),
            (4, typedef("struct b{char c;int i;}")),
            (7, open_pack("1|2", second, "struct c{char c;int i;}")),
            (9, typedef("struct d{char c;int i;}")),
        ]
    );
}

#[test]
fn a_macro_in_a_pragma_pack_leaves_the_pack_open_since_only_clang_expands_it() {
    let got = bodies(
        "#define PACKVAL 1\n#pragma pack(push, PACKVAL)\nstruct a { char c; int i; };\n#pragma pack(pop)\n\
         struct b { char c; int i; };\n#define PK 0x2\n#pragma pack(PK)\nstruct c { char c; int i; };\n\
         #pragma pack()\n#define LBL foo\n#pragma pack(push, LBL, 4)\nstruct d { char c; int i; };\n\
         #pragma pack(pop, LBL)\nstruct e { char c; int i; };\n#undef PK\n#pragma pack(PK)\n\
         struct f { char c; int i; };\n#define TWO \\\n  2\n#pragma pack(TWO)\nstruct g { char c; int i; };\n",
    );
    let macro_in = |args: &str| format!("Clang expands the macro in #pragma pack({args}) and GCC does not");
    assert_eq!(
        got,
        vec![
            (3, open_pack("0|1", &macro_in("push, PACKVAL"), "struct a{char c;int i;}")),
            (5, typedef("struct b{char c;int i;}")),
            (8, open_pack("0|2", &macro_in("PK"), "struct c{char c;int i;}")),
            (12, packed("4", "struct d{char c;int i;}")),
            (14, typedef("struct e{char c;int i;}")),
            (17, typedef("struct f{char c;int i;}")),
            (21, open_pack("0|2", &macro_in("TWO"), "struct g{char c;int i;}")),
        ]
    );
    // A macro the loader has no replacement for stands for every pack.
    let got = bodies(
        "#ifdef _WIN32\n#define PV 8\n#endif\n#pragma pack(push, PV)\nstruct a { char c; int i; };\n\
         #define F(x) x\n#pragma pack()\n#pragma pack(F(1))\nstruct b { char c; };\n",
    );
    assert_eq!(
        got,
        vec![
            (5, open_pack("0|1|2|4|8|16", &macro_in("push, PV"), "struct a{char c;int i;}")),
            (9, open_pack("0|1|2|4|8|16", &macro_in("F(1)"), "struct b{char c;}")),
        ]
    );
}

#[test]
fn a_pragma_pack_continued_over_lines_is_followed() {
    let got = bodies(
        "#pragma pack(push, \\\n  1)\nstruct a { char c; int i; };\n#pragma \\\npack(pop)\nstruct b { char c; int i; };\n\
         #pragma pack(010)\nstruct c { char c; double d; };\n",
    );
    assert_eq!(
        got,
        vec![
            (3, packed("1", "struct a{char c;int i;}")),
            (6, typedef("struct b{char c;int i;}")),
            (8, packed("8", "struct c{char c;double d;}")),
        ]
    );
}

#[test]
fn a_pragma_pack_under_an_if_leaves_the_pack_open_but_an_include_guard_does_not() {
    let got = bodies(
        "#ifndef T_H\n#define T_H\n#pragma pack(push, 1)\nstruct a { char c; int i; };\n#pragma pack(pop)\n\
         #ifdef _WIN32\n#pragma pack(push, 8)\n#endif\nstruct b { char c; int i; };\n\
         #ifdef _WIN32\n#pragma pack(pop)\n#endif\nstruct c { char c; int i; };\n\
         #if !defined(U_H)\nint x;\n#define U_H\n#pragma pack(2)\n#endif\nstruct d { char c; int i; };\n#endif\n",
    );
    let open = "#pragma pack(push, 8) is under an #if, which a header read without its preprocessor does not evaluate";
    let guard = "#pragma pack(2) is under an #if, which a header read without its preprocessor does not evaluate";
    assert_eq!(
        got,
        vec![
            (4, packed("1", "struct a{char c;int i;}")),
            (9, open_pack("0|8", open, "struct b{char c;int i;}")),
            (13, typedef("struct c{char c;int i;}")),
            (19, open_pack("0|2", guard, "struct d{char c;int i;}")),
        ]
    );
}

#[test]
fn a_pragma_pack_inside_a_record_stays_for_the_grammar_to_refuse() {
    let got = bodies("struct s {\n#pragma pack(push, 1)\n char c; int i;\n#pragma pack(pop)\n};\nstruct t { char c; int i; };\n");
    assert_eq!(got.len(), 2);
    let Body::Typedef { decl } = &got[0].1 else { panic!("{got:?}") };
    assert!(decl.contains("_Pragma"), "{decl}");
    assert_eq!(got[1], (6, typedef("struct t{char c;int i;}")));
}

#[test]
fn attributes_that_change_a_size_stay_for_the_grammar_to_refuse() {
    let got = bodies(
        "typedef int v4si __attribute__((vector_size(16)));\n\
         typedef unsigned int UDItype __attribute__ ((__mode__ (__DI__)));\n\
         struct __attribute__((ms_struct, unused)) m { char c; };\n",
    );
    assert_eq!(
        got,
        vec![
            (1, typedef("typedef int v4si __attribute__((vector_size(16)))")),
            (2, typedef("typedef unsigned int UDItype __attribute__((__mode__(__DI__)))")),
            (3, typedef("struct __attribute__((ms_struct))m{char c;}")),
        ]
    );
}
