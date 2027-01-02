//! Per-root manifests for incremental directory builds. Missing or invalid
//! metadata is a miss. A failed compilation never replaces the previous image.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::SleighCompile;

type Hash = [u8; 32];

fn digest(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

// The compiler can also be the entire kuna executable with embedded specs.
fn file_digest(path: &Path) -> io::Result<Hash> {
    let mut file = File::open(path)?;
    let mut buffer = [0; 32 * 1024];
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buffer[..n]);
    }
}

#[derive(Default)]
pub(crate) struct Inputs(Vec<(String, Hash)>);

impl Inputs {
    pub(crate) fn record(&mut self, path: &str, bytes: &[u8]) {
        self.0.push((path.to_owned(), digest(bytes)));
    }

    // The fingerprint covers the complete ordered list, including repeated
    // reads. Paths cannot contain NUL. The root is always the first input.
    fn fingerprint(&self, compiler: Hash, output: Hash) -> Hash {
        let mut hash = Sha256::new();
        hash.update(compiler);
        hash.update(output);
        for (path, content) in &self.0 {
            hash.update(path);
            hash.update([0]);
            hash.update(content);
        }
        hash.finalize().into()
    }
}

pub(crate) struct Cache {
    dir: PathBuf,
    _lock: File,
    compiler: Hash,
    force: bool,
    checked: BTreeMap<String, Hash>,
}

impl Cache {
    pub(crate) fn open(path: &str, options: &str, force: bool) -> io::Result<Self> {
        let dir = PathBuf::from(path);
        fs::create_dir_all(&dir)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))?;
        lock.lock()?;
        let mut hash = Sha256::new();
        hash.update(file_digest(&std::env::current_exe()?)?);
        hash.update(options);
        Ok(Self {
            dir,
            _lock: lock,
            compiler: hash.finalize().into(),
            // XML dumps are an observable side effect even on unchanged inputs.
            force: force || std::env::var_os("KUNA_DUMP_XML").is_some(),
            checked: BTreeMap::new(),
        })
    }

    fn current(&mut self, manifest: &Path, spec: &str, output: &Path) -> Option<()> {
        let data = fs::read(manifest).ok()?;
        let (expected, paths) = data.split_at_checked(32)?;
        let paths = std::str::from_utf8(paths).ok()?.strip_suffix('\0')?;
        if paths.split('\0').next()? != spec {
            return None;
        }
        let mut inputs = Inputs::default();
        for path in paths.split('\0') {
            let content = match self.checked.get(path) {
                Some(&hash) => hash,
                None => {
                    if !Path::new(path).is_file() {
                        return None;
                    }
                    let hash = file_digest(Path::new(path)).ok()?;
                    self.checked.insert(path.to_owned(), hash);
                    hash
                }
            };
            inputs.0.push((path.to_owned(), content));
        }
        let actual = inputs.fingerprint(self.compiler, file_digest(output).ok()?);
        (expected == actual).then_some(())
    }

    pub(crate) fn compile(
        &mut self,
        spec: &str,
        output: &str,
        build: impl FnOnce(&str, &mut SleighCompile) -> i32,
    ) -> io::Result<i32> {
        let key: String = digest(spec.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let manifest = self.dir.join(key);
        let output = Path::new(output);
        if output.is_symlink() {
            return Err(io::Error::other(
                "refusing to replace a shared .sla symlink",
            ));
        }
        if !self.force && output.is_file() && self.current(&manifest, spec, output).is_some() {
            return Ok(0);
        }

        // Stage each file on its destination filesystem. A crash between
        // renames leaves an old fingerprint that still checks the image bytes.
        let stage = tempfile::tempdir_in(output.parent().unwrap())?;
        let image = stage.path().join("compiled.tmp");
        let mut compiler = SleighCompile::new();
        compiler.inputs = Some(Inputs::default());
        let status = build(
            image
                .to_str()
                .ok_or_else(|| io::Error::other("invalid output path"))?,
            &mut compiler,
        );
        if status != 0 {
            return Ok(status);
        }
        let inputs = compiler.inputs.take().unwrap();
        let mut data = inputs
            .fingerprint(self.compiler, file_digest(&image)?)
            .to_vec();
        for (path, _) in inputs.0 {
            data.extend_from_slice(path.as_bytes());
            data.push(0);
        }
        let metadata = tempfile::tempdir_in(&self.dir)?;
        let record = metadata.path().join("manifest");
        fs::write(&record, data)?;
        fs::rename(image, output)?;
        fs::rename(record, manifest)?;
        Ok(0)
    }
}
