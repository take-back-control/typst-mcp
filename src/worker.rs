//! The child side: one process, one document, then exit.
//!
//! Exiting after every job is the point. It resets two pieces of global state that
//! nothing else can reclaim:
//!
//! * Typst's `FileId` interner `Box::leak`s every distinct path and indexes it with a
//!   `NonZeroU16`, ending in `.expect("out of file ids")`. Never freed, capped at
//!   65 535, and with `panic = "abort"` that would take the whole server down.
//! * `comemo`'s memo cache is global and grows.
//!
//! It also makes the deadline real, because a process can be killed and a thread
//! cannot, and it contains a panic to one document.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use crate::bundle::{Bundle, BundleFile, FileContent};
use crate::compile::{CompileOptions, compile};
use crate::diagnostics;
use crate::fonts::FontLibrary;
use crate::job_io::{PDF_NAME, preview_filename};
use crate::protocol::{Job, JobFileKind, JobPreview, JobResult, read_frame, write_frame};
use crate::templates::{GENERATED_SCHEMA, TemplateError, check_schema};

/// Read one job, compile it, write one result. Returns the process exit code.
///
/// A failed *document* is a successful run: the result frame carries the diagnostics
/// and the exit code stays 0, so the parent can tell a broken document apart from a
/// broken worker.
pub fn run() -> i32 {
    let job: Job = match read_frame(io::stdin().lock()) {
        Ok(job) => job,
        Err(err) => {
            eprintln!("worker: could not read job: {err}");
            return 2;
        }
    };

    // Self-imposed before any real allocation, so a runaway document hits this rather
    // than the container's memory limit — which would take the server with it.
    apply_memory_limit(job.limits.memory_bytes);
    apply_cpu_limit(job.limits.cpu_seconds);
    limit_threads();

    let result = execute(&job);
    if let Err(err) = write_frame(io::stdout().lock(), &result) {
        eprintln!("worker: could not write result: {err}");
        return 3;
    }
    0
}

fn execute(job: &Job) -> JobResult {
    let mut files = Vec::with_capacity(job.files.len());
    for file in &job.files {
        match std::fs::read(&file.source) {
            Ok(bytes) => {
                let content = match file.kind {
                    JobFileKind::Text => match String::from_utf8(bytes) {
                        Ok(text) => FileContent::Text(text),
                        Err(err) => return internal(format!("staged text was not UTF-8: {err}")),
                    },
                    JobFileKind::Binary => FileContent::Binary(bytes),
                };
                files.push(BundleFile {
                    path: file.path.clone(),
                    content,
                });
            }
            Err(err) => {
                return internal(format!(
                    "could not read staged input {}: {err}",
                    file.source.display()
                ));
            }
        }
    }

    let inputs: BTreeMap<String, String> = job.inputs.clone();
    let bundle = match Bundle::new(&job.main, files, inputs, job.limits.max_bundle_bytes) {
        Ok(bundle) => bundle,
        Err(err) => {
            return internal(format!("parent supplied an invalid staged bundle: {err}"));
        }
    };

    let json = |name| {
        let (_, content) = bundle.files().find(|(path, _)| *path == name)?;
        serde_json::from_slice::<serde_json::Value>(content.as_bytes()).ok()
    };
    if let Some(schema) = json(GENERATED_SCHEMA) {
        match check_schema(&schema, json("data.json").as_ref()) {
            Ok(()) => {}
            Err(TemplateError::BadSchema { message, .. }) => {
                return JobResult::BadSchema { message };
            }
            Err(TemplateError::SchemaViolation(message)) => {
                return JobResult::SchemaViolation { message };
            }
            Err(err) => return internal(err.to_string()),
        }
    }

    let fonts = Arc::new(FontLibrary::new(&job.font_dirs));
    let options = CompileOptions {
        max_pages: job.limits.max_pages,
        preview_pages: job.limits.preview_pages.clone(),
        preview_scale: job.limits.preview_scale_millis as f32 / 1000.0,
        preview_max_px: job.limits.preview_max_px,
        today: None,
    };

    match compile(&bundle, fonts, &options) {
        Ok(out) => {
            if let Err(err) = std::fs::write(job.output_dir.join(PDF_NAME), &out.pdf) {
                return unwritten("PDF", &err);
            }
            let mut previews = Vec::with_capacity(out.previews.len());
            for preview in out.previews {
                if let Err(err) = std::fs::write(
                    job.output_dir.join(preview_filename(preview.page)),
                    &preview.png,
                ) {
                    return unwritten("preview", &err);
                }
                previews.push(JobPreview {
                    page: preview.page,
                    width: preview.width,
                    height: preview.height,
                });
            }
            JobResult::Ok {
                pages: out.pages,
                page_size: out.page_size,
                values: out.values,
                previews,
                diagnostics: diagnostics::cap(out.diagnostics),
            }
        }
        Err(err) => JobResult::Failed {
            message: err.to_string(),
            diagnostics: diagnostics::cap(err.diagnostics()),
        },
    }
}

fn internal(message: String) -> JobResult {
    eprintln!("worker: {message}");
    JobResult::Internal
}

fn unwritten(what: &str, error: &std::io::Error) -> JobResult {
    let result = internal(format!("could not write staged {what}: {error}"));
    if error.kind() == std::io::ErrorKind::StorageFull {
        return JobResult::StorageFull;
    }
    result
}

/// Cap the worker's address space.
///
/// Best-effort: a platform that refuses the call still gets the deadline and the
/// container limit, so a failure here is worth a line on stderr and nothing more.
fn apply_memory_limit(bytes: u64) {
    if bytes == 0 {
        return;
    }
    if let Err(err) = rlimit::setrlimit(rlimit::Resource::AS, bytes, bytes) {
        eprintln!("worker: could not set RLIMIT_AS to {bytes}: {err}");
    }
}

/// End a worker whose parent was killed before it could enforce the deadline.
fn apply_cpu_limit(seconds: u64) {
    if let Err(err) = rlimit::setrlimit(rlimit::Resource::CPU, seconds, seconds) {
        eprintln!("worker: could not set RLIMIT_CPU to {seconds}: {err}");
    }
}

/// The CPU time a worker may use within a wall-clock `deadline`: every thread busy
/// throughout, plus one, so that a live parent always enforces the deadline first.
pub fn cpu_seconds(deadline: Duration) -> u64 {
    deadline
        .as_secs()
        .saturating_add(1)
        .saturating_mul(WORKER_THREADS as u64 + 1)
}

/// Typst lays out and exports in parallel on rayon's global pool, which defaults to
/// one thread per visible core. Each thread reserves its own stack and its own malloc
/// arena, and both count against `RLIMIT_AS`, so on a 24-core host a 512 MiB worker
/// died before compiling anything while a 4-core pod passed. Fix the pool size so the
/// memory ceiling means the same on every host.
const WORKER_THREADS: usize = 2;

fn limit_threads() {
    if let Err(err) = rayon::ThreadPoolBuilder::new()
        .num_threads(WORKER_THREADS)
        .build_global()
    {
        eprintln!("worker: could not size the thread pool: {err}");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::bundle::BundleFile;
    use crate::job_io::PreparedJob;
    use crate::protocol::JobLimits;

    #[test]
    fn a_missing_staged_file_is_an_internal_worker_failure() {
        let root = tempfile::tempdir().expect("root");
        let bundle = Bundle::new(
            "main.typ",
            vec![BundleFile::text("main.typ", "= Hello")],
            BTreeMap::new(),
            1024,
        )
        .expect("bundle");
        let prepared =
            PreparedJob::stage(root.path(), &bundle, vec![], JobLimits::default()).expect("stage");
        std::fs::remove_file(&prepared.job().files[0].source).expect("remove staged input");

        assert_eq!(execute(prepared.job()), JobResult::Internal);
    }
}
