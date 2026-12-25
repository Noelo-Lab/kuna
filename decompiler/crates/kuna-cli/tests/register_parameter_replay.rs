//! A later same-width register local cannot replace the incoming parameter.
use crate::common;

use std::process::Command;

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "runs a Linux ELF fixture")]
fn independent_byte_hash_and_pointer_values_do_not_share_a_register_local() {
    let fixture = common::fixture("lifetimes_register_domains_x86_64");
    common::process::required_output(&mut Command::new(&fixture));
    let inferred = common::scratch_file("inferred-register-domains", "kuna");
    let declarations = std::fs::read_to_string(format!("{fixture}.kuna")).unwrap();
    std::fs::write(
        &inferred,
        declarations
            .lines()
            .filter(|line| !line.starts_with("prototype "))
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    for (declared, knowledge) in [
        (true, format!("@{fixture}.kuna")),
        (false, format!("@{}", inferred.display())),
    ] {
        for stack_views in ["off", "on"] {
            let output = common::process::required_output(
                Command::new(env!("CARGO_BIN_EXE_kuna"))
                    .args([
                        "decompile",
                        &fixture,
                        "value_domains",
                        "--json",
                        "--mode",
                        "reliable",
                        "--assert-strict",
                        "--option",
                        "stackviews",
                        stack_views,
                        "--option",
                        "structdefs",
                        "on",
                        "--assert",
                        &knowledge,
                        "--sleighpath",
                    ])
                    .arg(common::repo_root().join("specs")),
            );
            let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(document["functions"][0]["error"].is_null(), "{document}");
            let code = document["functions"][0]["code"].as_str().unwrap();
            let declaration = if code.contains("struct Node {") {
                ""
            } else {
                "typedef struct Node { struct Node *next, *previous; uint4 identity; uint1 padding[4]; } Node;"
            };
            let selected_declaration = if declared { "Node *" } else { "unsigned long" };
            let selected_check = if declared {
                "selected!=(choice ? &last : &first)"
            } else {
                "selected!=(uintptr_t)(choice ? &last : &first)"
            };
            let source = common::scratch_file("register-value-domains", "c");
            std::fs::write(
                &source,
                format!(
                    "#include <stdint.h>\n\
             typedef uint8_t uint1; typedef uint32_t uint4;\n\
             typedef uint64_t uint8; typedef int64_t int8; typedef int32_t int4;\n\
             {declaration}\nuint8 observed_hash;\n{code}\n\
             int main(void) {{\n\
               Node first={{0}}, last={{0}}; {selected_declaration} selected=0;\n\
               first.identity=0x12345678;\n\
               for (uint4 choice=0; choice<2; ++choice) {{\n\
                 if (value_domains(&first,&last,&selected,choice)!=&last ||\n\
                     {selected_check} ||\n\
                     observed_hash!=((86ULL*0x100000001b3ULL)^52ULL^18ULL))\n\
                   return 1;\n\
               }}\n\
               return 0;\n\
             }}\n"
                ),
            )
            .unwrap();
            for compiler in ["clang", "gcc"] {
                if common::process::optional_output(Command::new(compiler).arg("--version"))
                    .is_none()
                {
                    continue;
                }
                for level in ["-O0", "-O2"] {
                    let binary = source.with_extension(format!("{compiler}{}", &level[1..]));
                    common::process::required_output(
                        Command::new(compiler)
                            .args([
                                "-std=c11",
                                level,
                                "-fstrict-aliasing",
                                "-Werror=int-conversion",
                                "-Werror=incompatible-pointer-types",
                            ])
                            .arg(&source)
                            .arg("-o")
                            .arg(&binary),
                    );
                    common::process::required_output(&mut Command::new(binary));
                }
            }
        }
    }
}

#[test]
#[cfg_attr(not(target_os = "linux"), ignore = "runs a Linux ELF fixture")]
fn renaming_the_dispatch_key_keeps_the_incoming_property() {
    let fixture = common::fixture("lifetimes_x86_64");
    common::process::required_output(&mut Command::new(&fixture));
    for stack_views in ["off", "on"] {
        for assertions in [
            vec!["name register_parameter_reuse::property_00 cleared_property"],
            vec!["type register_parameter_reuse::property_00 unsigned int cleared_property"],
            vec![
                "name register_parameter_reuse::property incoming_property",
                "name register_parameter_reuse::property_00 cleared_property",
            ],
        ] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_kuna"));
            command.args([
                "decompile",
                &fixture,
                "register_parameter_reuse",
                "--json",
                "--mode",
                "reliable",
                "--assert-strict",
                "--option",
                "stackviews",
                stack_views,
                "--assert",
                &format!("@{fixture}.kuna"),
            ]);
            for assertion in &assertions {
                command.args(["--assert", assertion]);
            }
            let output = common::process::required_output(&mut command);
            let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let code = document["functions"][0]["code"].as_str().unwrap();
            let input = if assertions.len() == 2 {
                "incoming_property"
            } else {
                "property"
            };
            assert!(code.contains(&format!("if ({input} != 200)")), "{code}");
            assert!(code.contains(&format!("return {input};")), "{code}");
            assert!(
                code.lines().any(|line| {
                    line.contains("consume_key(") && line.contains("cleared_property")
                }),
                "{code}"
            );
            let source = common::scratch_file("parameter-register-reuse", "c");
            std::fs::write(
                &source,
                format!(
                    "#include <stdint.h>\ntypedef int32_t int4; typedef uint32_t uint4;\n\
             int4 consume_key(int4 key) {{ return key*2; }}\n{code}\n\
             int main(void) {{ return register_parameter_reuse(200)!=200 || \
             register_parameter_reuse(142)!=116 || register_parameter_reuse(31)!=31 || \
             register_parameter_reuse(-3)!=-3; }}\n"
                ),
            )
            .unwrap();
            for compiler in ["clang", "gcc"] {
                if common::process::optional_output(Command::new(compiler).arg("--version"))
                    .is_none()
                {
                    continue;
                }
                for level in ["-O0", "-O2"] {
                    let binary = source.with_extension(format!("{compiler}{}", &level[1..]));
                    common::process::required_output(
                        Command::new(compiler)
                            .args(["-std=c11", level, "-fstrict-aliasing"])
                            .arg(&source)
                            .arg("-o")
                            .arg(&binary),
                    );
                    common::process::required_output(&mut Command::new(binary));
                }
            }
        }
    }
}

/// `viastk` at 0x10010 calls `plain` at 0x10000 through a pointer it keeps on its
/// stack, so the analysis restarts once the callee is known. Its parameter is
/// declared by size alone: the restart takes back a type inference gave it, and
/// keeps one the user states.
#[test]
fn a_restart_keeps_the_type_given_to_a_parameter_of_stated_size() {
    let mut image = vec![0x48, 0x89, 0xf8, 0xc3]; // mov rax,rdi; ret
    image.resize(16, 0x90);
    image.extend([0x48, 0x83, 0xec, 0x18]); // sub rsp,24
    image.extend([0x48, 0x8d, 0x05, 0xe5, 0xff, 0xff, 0xff]); // lea rax,[plain]
    image.extend([0x48, 0x89, 0x44, 0x24, 0x08]); // mov [rsp+8],rax
    image.extend([0xff, 0x54, 0x24, 0x08]); // call [rsp+8]
    image.extend([0x48, 0x83, 0xc4, 0x18, 0xc3]); // add rsp,24; ret
    let binary = common::scratch_file("size-only-parameter", "bin");
    std::fs::write(&binary, image).unwrap();
    let head = [
        "decompile",
        binary.to_str().unwrap(),
        "0x10010",
        "--raw-image",
        "--base",
        "0x10000",
        "--target",
        "x86:LE:64:default:gcc",
        "--assert-strict",
        "--assert",
        "function 0x10000=plain",
        "--assert",
        "function 0x10010=viastk",
        "--assert",
        "typedef struct s { int a; int b; int c; int d; long e; } s;",
        "--assert",
        "prototype viastk long viastk(xunknown8 x,int k)",
        "--assert",
        "prototype plain long plain(s *p,int k)",
    ];
    let stated = ["--assert", "type x unsigned char *"];
    for (given, header) in [
        (&stated[..0], "long viastk(s *x,int k)"),
        (&stated[..], "long viastk(unsigned char *x,int k)"),
    ] {
        let (code, report, status) = common::run_kuna(&[&head[..], given].concat());
        assert!(
            status == 0 && code.contains(header),
            "expected `{header}`:\n{code}\n{report}"
        );
    }
}
