//! Command-line SLEIGH compiler, compatible with Ghidra's `sleigh_opt` flags.
//!
//! Compiles one `.slaspec` or, with `-a`, a directory tree. An omitted output
//! path selects the input's sibling `.sla` file.
//!
//! [`main`] is the whole program, so the `slacomp` binary and `kuna`'s own
//! `slacomp` subcommand run the identical compiler.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use kuna_base::filemanage::FileManage;
use crate::incremental::Cache;
use crate::slgh_compile::SleighCompile;

const SLAEXT: &str = ".sla";
const SLASPECEXT: &str = ".slaspec";

fn usage() {
    eprintln!("USAGE: slacomp [options] inputfile [outputfile]");
    eprintln!("   -a              scan for all slaspec files recursively where inputfile is a directory");
    eprintln!("   --incremental DIR  with -a, reuse verified outputs using DIR for manifests");
    eprintln!("   --rebuild DIR      with -a, rebuild and refresh manifests in DIR");
    eprintln!("   -y              write .sla using XML debug format");
    eprintln!("   -u              print warnings for unnecessary pcode instructions");
    eprintln!("   -l              report pattern conflicts");
    eprintln!("   -n              print warnings for all NOP constructors");
    eprintln!("   -t              print warnings for dead temporaries");
    eprintln!("   -e              enforce use of 'local' keyword for temporaries");
    eprintln!("   -c              print warnings for all constructors with colliding operands");
    eprintln!("   -s              treat register names as case sensitive");
    eprintln!("   -DNAME=VALUE    defines a preprocessor macro NAME with value VALUE");
}

/// Compile one `.slaspec` to its sibling `.sla`, applying the parsed options
/// (mirrors the single-file branch of C++ `main`, slgh_compile.cc:4048-4090).
fn compile_one(
    slaspec: &str,
    sla_out: &str,
    opts: &CompileOptions,
    compiler: &mut SleighCompile,
) -> i32 {
    compiler.set_all_options(
        &opts.defines,
        opts.unnecessary_pcode_warning,
        opts.lenient_conflict,
        opts.all_collision_warning,
        opts.all_nop_warning,
        opts.dead_temp_warning,
        opts.enforce_local_keyword,
        opts.case_sensitive_register_names,
        opts.debug_output,
    );
    match compiler.run_compilation(slaspec, sla_out) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("Unrecoverable error: {}", e.explain());
            2
        }
    }
}

/// Parsed command-line options (the toggles from C++ `main`).
#[derive(Debug, Default)]
struct CompileOptions {
    defines: BTreeMap<Vec<u8>, Vec<u8>>,
    unnecessary_pcode_warning: bool,
    lenient_conflict: bool,
    all_collision_warning: bool,
    all_nop_warning: bool,
    dead_temp_warning: bool,
    enforce_local_keyword: bool,
    case_sensitive_register_names: bool,
    debug_output: bool,
}

fn with_extension(path: &str, extension: &str) -> Option<String> {
    if path.ends_with(extension) {
        Some(path.to_owned())
    } else if Path::new(path).file_name()?.as_encoded_bytes().contains(&b'.') {
        None
    } else {
        Some(format!("{path}{extension}"))
    }
}

/// Run the compiler over `argv` (`argv[0]` is the program name).
pub fn main(argv: Vec<String>) -> ExitCode {
    if argv.len() < 2 {
        usage();
        return ExitCode::from(2);
    }

    let mut opts = CompileOptions {
        lenient_conflict: true, // C++ default
        ..Default::default()
    };
    let mut compile_all = false;
    let mut cache_dir = None;

    // Parse leading `-` options (slgh_compile.cc:3970-4009).
    let mut i = 1usize;
    while i < argv.len() {
        let arg = &argv[i];
        if !arg.starts_with('-') {
            break;
        }
        if matches!(arg.as_str(), "--incremental" | "--rebuild") {
            let Some(dir) = argv.get(i + 1) else {
                usage();
                return ExitCode::from(1);
            };
            cache_dir = Some((dir, arg == "--rebuild"));
            i += 2;
            continue;
        }
        let flag = arg.as_bytes().get(1).copied().unwrap_or(b'\0');
        match flag {
            b'a' => compile_all = true,
            b'D' => {
                let preproc = &arg[2..];
                match preproc.find('=') {
                    Some(pos) => {
                        let name = preproc.as_bytes()[..pos].to_vec();
                        let value = preproc.as_bytes()[pos + 1..].to_vec();
                        opts.defines.insert(name, value);
                    }
                    None => {
                        eprintln!("Bad sleigh option: {arg}");
                        return ExitCode::from(1);
                    }
                }
            }
            b'u' => opts.unnecessary_pcode_warning = true,
            b'l' => opts.lenient_conflict = false,
            b'c' => opts.all_collision_warning = true,
            b'n' => opts.all_nop_warning = true,
            b't' => opts.dead_temp_warning = true,
            b'e' => opts.enforce_local_keyword = true,
            b's' => opts.case_sensitive_register_names = true,
            b'y' => opts.debug_output = true,
            _ => {
                eprintln!("Unknown option: {arg}");
                return ExitCode::from(1);
            }
        }
        i += 1;
    }

    let mut retval = 0i32;
    if cache_dir.is_some() && !compile_all {
        eprintln!("Incremental builds require -a");
        return ExitCode::from(1);
    }

    if compile_all {
        // Recurse a directory for *.slaspec (slgh_compile.cc:4011-4045).
        if i < argv.len() - 1 {
            eprintln!("Too many parameters");
            return ExitCode::from(1);
        }
        let dir = if i != argv.len() { argv[i].clone() } else { ".".to_string() };
        let mut slaspecs: Vec<String> = Vec::new();
        let mut cache = match cache_dir {
            Some((path, force)) => match Cache::open(path, &format!("{opts:?}"), force) {
                Ok(cache) => Some(cache),
                Err(e) => {
                    eprintln!("Cannot open SLEIGH cache {path}: {e}");
                    return ExitCode::from(2);
                }
            },
            None => None,
        };
        find_sla_specs(&mut slaspecs, &dir, SLASPECEXT);
        println!("Compiling {} slaspec files in {}", slaspecs.len(), dir);
        for spec in &slaspecs {
            let sla = format!("{}{}", &spec[..spec.len() - SLASPECEXT.len()], SLAEXT);
            let compile = |out: &str, compiler: &mut SleighCompile| {
                println!("Compiling {spec}:");
                compile_one(spec, out, &opts, compiler)
            };
            let res = if let Some(cache) = &mut cache {
                cache.compile(spec, &sla, compile).unwrap_or_else(|e| {
                    eprintln!("Cannot build {spec}: {e}");
                    2
                })
            } else {
                compile(&sla, &mut SleighCompile::new())
            };
            if res != 0 {
                retval = res;
            }
        }
    } else {
        // Single-file mode (slgh_compile.cc:4047-4090).
        if i >= argv.len() {
            usage();
            return ExitCode::from(2);
        }
        if i + 2 < argv.len() {
            eprintln!("Too many parameters");
            return ExitCode::from(1);
        }
        let filein = &argv[i];
        let Some(slaspec) = with_extension(filein, SLASPECEXT) else {
            eprintln!("Unknown input file type: {filein}");
            return ExitCode::from(1);
        };
        // Output: explicit arg, else sibling .sla.
        let sla_out = if i + 1 < argv.len() {
            let out = &argv[i + 1];
            let Some(path) = with_extension(out, SLAEXT) else {
                eprintln!("Unknown output file type: {out}");
                return ExitCode::from(1);
            };
            path
        } else {
            format!("{}{}", &slaspec[..slaspec.len() - SLASPECEXT.len()], SLAEXT)
        };
        retval = compile_one(&slaspec, &sla_out, &opts, &mut SleighCompile::new());
    }

    ExitCode::from(retval as u8)
}

/// Recursively collect every `*.slaspec` under `dir` (`findSlaSpecs`,
/// slgh_compile.cc:3876-3888).
fn find_sla_specs(res: &mut Vec<String>, dir: &str, suffix: &str) {
    FileManage::match_list_dir(res, suffix, true, dir, false);
    let mut dirs: Vec<String> = Vec::new();
    FileManage::directory_list(&mut dirs, dir, false);
    for nextdir in &dirs {
        find_sla_specs(res, nextdir, suffix);
    }
}
