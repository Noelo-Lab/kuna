//! `structmerge flow`: one record for the parameters a pointer reaches through a
//! call. `job_run` hands one `struct job *` to `job_name` and `job_due`, each of
//! which reads a part of it the other does not. In `structnest_x86_64` a member
//! of one such record is handed to the reader of another, and in
//! `structctor_x86_64` a constructor returns one.
use crate::common;

fn decompile_all(mode: Option<&str>) -> String {
    decompile_fixture("structflow_x86_64", mode)
}

fn decompile_fixture(name: &str, mode: Option<&str>) -> String {
    let bin = common::fixture(name);
    let mut args = vec!["decompile-all", bin.as_str(), "--option", "structdefs", "on"];
    if let Some(m) = mode {
        args.extend(["--option", "structmerge", m]);
    }
    let (out, err, code) = common::run_kuna(&args);
    assert_eq!(code, 0, "decompile-all failed: {err}");
    out
}

/// The record type named in `fname`'s first parameter, e.g. `struct_2`.
fn param_record(out: &str, fname: &str) -> String {
    let head = format!(" {fname}(");
    let line = out
        .lines()
        .find(|l| l.contains(&head) && !l.starts_with("//") && !l.starts_with(char::is_whitespace))
        .unwrap_or_else(|| panic!("no signature for {fname}:\n{out}"));
    let arg = &line[line.find(&head).unwrap() + head.len()..];
    arg.split(" *").next().unwrap().to_string()
}

/// The member lines of the definition of `name` in the first preamble naming it.
fn members(out: &str, name: &str) -> Vec<String> {
    let open = format!("struct {name} {{");
    let body = &out[out.find(&open).unwrap_or_else(|| panic!("no definition of {name}:\n{out}")) + open.len()..];
    body[..body.find("};").unwrap()].lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

#[test]
fn off_gives_each_reader_its_own_record() {
    let out = decompile_all(Some("off"));
    assert_ne!(param_record(&out, "job_name"), param_record(&out, "job_due"), "{out}");
    assert_eq!(decompile_all(None), out, "the default is off");
}

#[test]
fn flow_gives_the_readers_of_one_object_one_record() {
    let out = decompile_all(Some("flow"));
    let name = param_record(&out, "job_name");
    assert_eq!(name, param_record(&out, "job_due"), "{out}");
    let fields = members(&out, &name);
    for want in ["char *field_0x0;", "long field_0x8;", "long field_0x18;"] {
        assert!(fields.iter().any(|f| f == want), "{name} lacks {want}: {fields:?}");
    }
    // `job_due` now reads the name as the `char *` `job_name` proved it is.
    assert!(out.contains("a0->field_0x0[1] * a0->field_0x18"), "{out}");
}

#[test]
fn off_types_no_member_with_a_merged_record() {
    let out = decompile_fixture("structnest_x86_64", Some("off"));
    assert_ne!(param_record(&out, "job_owner"), param_record(&out, "job_due"), "{out}");
    assert_ne!(param_record(&out, "parent_key"), param_record(&out, "node_key"), "{out}");
    assert_eq!(decompile_fixture("structnest_x86_64", None), out, "the default is off");
}

/// `job_owner` passes the job's member at 0x18 to `owner_name`, and
/// `parent_key` passes the node's member at 0x18 to `node_key`: under `flow`
/// the first is a pointer to the owner's merged record and the second a
/// pointer to the node's own, and every reader takes its object's record.
#[test]
fn flow_types_a_member_with_the_record_its_pointee_merged_into() {
    let out = decompile_fixture("structnest_x86_64", Some("flow"));
    let owner = param_record(&out, "owner_name");
    assert_eq!(owner, param_record(&out, "owner_uid"), "{out}");
    let job = param_record(&out, "job_owner");
    assert_eq!(job, param_record(&out, "job_due"), "{out}");
    let own = format!("{owner} *field_0x18;");
    assert!(members(&out, &job).contains(&own), "{job} lacks {own}:\n{out}");
    let node = param_record(&out, "node_key");
    assert_eq!(node, param_record(&out, "parent_key"), "{out}");
    let parent = format!("{node} *field_0x18;");
    assert!(members(&out, &node).contains(&parent), "{node} lacks {parent}:\n{out}");
}

/// The return type of `fname`, e.g. `struct_2 *`.
fn return_type(out: &str, fname: &str) -> String {
    let head = format!("{fname}(");
    let line = out
        .lines()
        .find(|l| l.contains(&head) && !l.starts_with("//") && !l.starts_with(char::is_whitespace))
        .unwrap_or_else(|| panic!("no signature for {fname}:\n{out}"));
    line[..line.find(&head).unwrap()].trim().to_string()
}

#[test]
fn off_gives_the_caller_of_a_constructor_no_record() {
    let out = decompile_fixture("structctor_x86_64", Some("off"));
    assert!(out.contains("*(long *)(v1 + 0x18) = a0[2];"), "{out}");
    assert_ne!(return_type(&out, "job_new"), format!("{} *", param_record(&out, "job_due")), "{out}");
    assert_eq!(decompile_fixture("structctor_x86_64", None), out, "the default is off");
}

/// `job_new` returns the job it allocated or NULL, `job_open` hands it on, and
/// `job_wait` writes the member at 0x18 of it and passes it to `job_due`:
/// under `flow` all four name one record, which holds that member too.
#[test]
fn flow_types_a_returned_record_and_what_its_callers_read_of_it() {
    let out = decompile_fixture("structctor_x86_64", Some("flow"));
    let job = param_record(&out, "job_due");
    for f in ["job_new", "job_open"] {
        assert_eq!(return_type(&out, f), format!("{job} *"), "{f}:\n{out}");
    }
    let fields = members(&out, &job);
    for want in ["char *field_0x0;", "int field_0xc;", "long field_0x10;", "long field_0x18;"] {
        assert!(fields.iter().any(|f| f == want), "{job} lacks {want}: {fields:?}");
    }
    assert!(out.contains("v1->field_0x18 = a0[2];") && out.contains("job_due(v1)"), "{out}");
}

/// An error code beside the record, the address of a member, and a tagged
/// block two callers read as two records: none of them is a returned record.
#[test]
fn flow_leaves_other_returned_pointers_alone() {
    let (off, flow) =
        (decompile_fixture("structctor_x86_64", Some("off")), decompile_fixture("structctor_x86_64", Some("flow")));
    for f in ["job_code", "job_inner", "box_new"] {
        let ret = return_type(&flow, f);
        assert!(!ret.contains("struct_"), "{f} returns {ret}:\n{flow}");
        assert_eq!(ret, return_type(&off, f));
    }
}

/// C scales `f(..)[2]` by what `f` returns. `node_new` takes a record of 8
/// bytes although its callers read two records of the result, so the two that
/// index it as an `int *` have to be printed again; so have the callers of
/// `rec_ensure`, whose return follows `rec_new`'s.
#[test]
fn flow_reprints_every_caller_of_a_function_whose_return_it_changes() {
    let off = decompile_fixture("structstale_x86_64", Some("off"));
    assert_eq!(return_type(&off, "node_new"), "unsigned int *", "{off}");
    assert!(off.contains("return &node_new(a0 + 0x10,3)[2];"), "{off}");
    assert!(off.contains("return &rec_ensure(&v1,a0)[2];"), "{off}");

    let flow = decompile_fixture("structstale_x86_64", Some("flow"));
    for f in ["node_new", "rec_new", "rec_ensure"] {
        assert!(return_type(&flow, f).starts_with("struct_"), "{f}:\n{flow}");
    }
    assert!(flow.contains("return &node_new(a0 + 0x10,3)[1];"), "{flow}");
    assert!(flow.contains("return ((int *)node_new(0x40,9))[a0 & 7];"), "{flow}");
    assert!(flow.contains("return &rec_ensure(&v1,a0)->field_0x8;"), "{flow}");
    assert!(flow.contains("return ((unsigned int *)rec_ensure(&v1,a0))["), "{flow}");
}

/// `slab_new` has thirty callers of a hundred lines, more than the sweep may
/// print again, and each returns what follows the 16 bytes `slab_new` returns:
/// it keeps that record rather than leave some of them behind.
#[test]
fn flow_changes_no_return_whose_callers_it_cannot_all_reprint() {
    let (off, flow) =
        (decompile_fixture("structbudget_x86_64", Some("off")), decompile_fixture("structbudget_x86_64", Some("flow")));
    assert_eq!(return_type(&flow, "slab_new"), return_type(&off, "slab_new"), "{flow}");
    let payloads = |out: &str| {
        out.lines().filter(|l| l.trim().starts_with("return &slab_new(") && l.ends_with(")[1];")).count()
    };
    assert_eq!((payloads(&off), payloads(&flow)), (30, 30), "{flow}");
}
