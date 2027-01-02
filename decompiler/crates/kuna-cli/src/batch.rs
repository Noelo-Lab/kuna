//! Ordered JSON answers, keeping at most one rendered query in memory.

use crate::output;
use kuna_console::engine::ConsoleProgram;
use kuna_sleigh::kuna_contextscope::DecodeContextScope;

/// A shared image with request-local decoder state. Save the loader's window
/// too: a read through it can see padding beyond the last mapped byte.
pub(crate) struct Query<'a> {
    pub(crate) program: &'a ConsoleProgram,
    _context: DecodeContextScope<'a>,
    window: Option<u64>,
}

impl<'a> Query<'a> {
    pub(crate) fn new(program: &'a ConsoleProgram) -> Result<Self, String> {
        let translate = program.arch().translate();
        let window = translate.loader_rc().borrow().read_window();
        let context = translate
            .decode_context_scope()
            .ok_or("batch queries require scoped decode context")?;
        Ok(Self {
            program,
            _context: context,
            window,
        })
    }
}

impl std::borrow::Borrow<ConsoleProgram> for Query<'_> {
    fn borrow(&self) -> &ConsoleProgram {
        self.program
    }
}

impl Drop for Query<'_> {
    fn drop(&mut self) {
        if let Some(saved) = self.window {
            self.program
                .arch()
                .translate()
                .loader_rc()
                .borrow()
                .restore_read_window(saved);
        }
    }
}

/// The same document and optional error a single query would emit. A failed
/// lift can have both, whereas a failed lookup has no document.
pub(crate) type Answer = Result<(String, Option<String>), String>;

pub(crate) fn emit<S: AsRef<str>>(requests: impl Iterator<Item = (S, Answer)>) -> i32 {
    let mut status = 0;
    let written = output::emit_streamed(|out| write_results(out, requests, &mut status));

    match written {
        Ok(()) => status,
        Err(e) => output::status_after(e, status),
    }
}

fn write_results<S: AsRef<str>>(
    out: &mut dyn std::io::Write,
    requests: impl Iterator<Item = (S, Answer)>,
    status: &mut i32,
) -> std::io::Result<()> {
    let mut written = out.write_all(b"{\"results\":[");
    for (index, (request, answer)) in requests.enumerate() {
        let (document, error) = match answer {
            Ok(output) => output,
            Err(error) => ("null".into(), Some(error)),
        };
        if let Some(message) = &error {
            eprintln!("error: {message}");
            *status = 1;
        }
        // Finish computing the verdict even after a broken pipe.
        written = written.and_then(|()| {
            let separator = if index == 0 { "" } else { "," };
            write!(
                out,
                "{separator}\n{{\"index\":{index},\"request\":{},\"status\":{},\"error\":{},\"result\":{}}}",
                serde_json::to_string(request.as_ref())?,
                i32::from(error.is_some()),
                serde_json::to_string(&error)?,
                document.trim_end(),
            )?;
            out.flush()
        });
    }
    written?;
    out.write_all(b"\n]}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::{self, Write};

    #[test]
    fn writes_each_answer_before_requesting_the_next() {
        struct Sink<'a>(&'a Cell<bool>);
        impl Write for Sink<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0.set(true);
                Ok(())
            }
        }
        let flushed = Cell::new(false);
        let mut sink = Sink(&flushed);
        let mut status = 0;
        let requests = (0..2).map(|i| {
            if i == 1 {
                assert!(flushed.get());
            }
            ("entry", Ok(("{}".into(), None)))
        });
        write_results(&mut sink, requests, &mut status).unwrap();
        assert_eq!(status, 0);
    }
}
