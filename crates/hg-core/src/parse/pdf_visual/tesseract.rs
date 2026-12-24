//! The real [`OcrEngine`]: the `tesseract` CLI in a subprocess (IDX-11, feature `ocr`).
//!
//! A process wrapper instead of the `leptess`/`tesseract-sys` C bindings, on purpose:
//! bindings link the native tesseract libraries at build time, which would make the
//! `ocr` feature fail to build wherever those libs are absent. The CLI keeps `ocr`
//! dependency-free at build time, and a missing engine is a message in the log, never an
//! error.
//!
//! The rendered PNG goes in through `stdin`, so that no picture of a page is ever written to
//! disk, and text is read back from `stdout`:
//!
//! ```text
//! tesseract stdin stdout -l <language>
//! ```
//!
//! `discover` finds the binary via `HG_TESSERACT_BIN`, then `tesseract` on the `PATH`
//! (probed with `--version`); `None` when neither works.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::error::{Error, Result};

/// The env var pinning the tesseract binary (tests / non-PATH installs).
pub const ENV_TESSERACT_BIN: &str = "HG_TESSERACT_BIN";

/// The OCR engine name recorded in skip messages.
pub const ENGINE_NAME: &str = "tesseract";

/// Bound on one tesseract invocation (per page). A wedged engine is killed at the
/// deadline and reported as a per-page OCR failure instead of hanging the ingest
/// (concurrency follow-up).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Poll interval while waiting for the OCR child to exit.
const CHILD_POLL: Duration = Duration::from_millis(10);

/// An [`super::OcrEngine`] around a `tesseract` binary.
pub struct TesseractCliOcr {
    binary: PathBuf,
    timeout: Duration,
}

impl TesseractCliOcr {
    /// Uses the binary at `path` as-is (no probe), with [`DEFAULT_TIMEOUT`].
    pub fn new(binary: PathBuf) -> Self {
        Self {
            binary,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Overrides the per-invocation child deadline (tests inject a tiny one). (not in
    /// spec 20)
    pub fn with_timeout(binary: PathBuf, timeout: Duration) -> Self {
        Self { binary, timeout }
    }

    /// Finds a usable tesseract binary: `HG_TESSERACT_BIN` first, then `tesseract` on
    /// the `PATH`. The probe runs `--version` once.
    pub fn discover_with(
        env: &dyn Fn(&str) -> Option<String>,
        which: &dyn Fn(&str) -> Option<PathBuf>,
    ) -> Option<Self> {
        if let Some(path) = env(ENV_TESSERACT_BIN) {
            let binary = PathBuf::from(path);
            if binary.is_file() {
                return Some(Self::new(binary));
            }
            tracing::warn!(
                target: "pdf_visual",
                "{ENV_TESSERACT_BIN}={} is not a file; falling back to the PATH probe",
                binary.display()
            );
        }
        let binary = which(ENGINE_NAME)?;
        if !runs(&binary) {
            tracing::info!(
                target: "pdf_visual",
                "`{}` exists but does not run; scans are not read as text",
                binary.display()
            );
            return None;
        }
        Some(Self::new(binary))
    }

    /// The real discovery: process env + a `PATH` walk (no OS-only APIs).
    pub fn discover() -> Option<Self> {
        let env =
            |key: &str| std::env::var_os(key).map(|value| value.to_string_lossy().into_owned());
        Self::discover_with(&env, &|name| find_on_path(name))
    }
}

/// One `--version` probe: exit success means the binary works.
fn runs(binary: &std::path::Path) -> bool {
    Command::new(binary)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// A minimal `PATH` walk (`PATH` is the documented cross-platform lookup; there is no
/// OS-specific API in hg-core).
fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    let suffix = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::split_paths(&paths)
        .map(|dir| dir.join(&suffix))
        .find(|candidate| candidate.is_file())
}

impl super::OcrEngine for TesseractCliOcr {
    fn recognize(&self, png: &[u8], language: &str) -> Result<String> {
        let mut command = Command::new(&self.binary);
        command
            .args(["stdin", "stdout"])
            .args(["-l", language])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = run_with_deadline(command, png, self.timeout)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ocr_failed(format!(
                "exit {}: {}",
                output.status,
                stderr.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// Spawns `command`, sends it `input` and waits up to `timeout`, killing the child on
/// expiry. The pipes run on helper threads, so a chatty child cannot deadlock the poll
/// loop; on the deadline the child is killed (which closes the pipes and releases the
/// helpers) and the wait reports a timeout failure, never a hang.
fn run_with_deadline(
    mut command: Command,
    input: &[u8],
    timeout: Duration,
) -> Result<std::process::Output> {
    let mut child = command
        .spawn()
        .map_err(|error| ocr_failed(format!("spawn: {error}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ocr_failed("stdin pipe is closed".into()))?;
    let input = input.to_vec();
    // Not joined, and a failure is no error: a child that stops reading says why by itself.
    std::thread::spawn(move || {
        let _ = std::io::Write::write_all(&mut stdin, &input);
    });
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ocr_failed("stdout pipe is closed".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| ocr_failed("stderr pipe is closed".into()))?;
    let stdout_reader = read_to_end(stdout);
    let stderr_reader = read_to_end(stderr);

    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() >= deadline => break None,
            Ok(None) => std::thread::sleep(CHILD_POLL),
            Err(error) => return Err(ocr_failed(format!("wait: {error}"))),
        }
    };
    let Some(status) = status else {
        // Deadline first, then reap, so no zombie is left behind.
        let _ = child.kill();
        let _ = child.wait();
        return Err(ocr_failed(format!(
            "did not finish within {}s; killed",
            timeout.as_secs()
        )));
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Drains one child pipe to EOF on a helper thread, so a verbose child cannot fill its
/// pipe buffer and deadlock the poll loop.
fn read_to_end<P: std::io::Read + Send + 'static>(pipe: P) -> std::thread::JoinHandle<Vec<u8>> {
    let mut pipe = pipe;
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = pipe.read_to_end(&mut buffer);
        buffer
    })
}

fn ocr_failed(message: String) -> Error {
    crate::error::Error::Provider(crate::error::ProviderError::new(ENGINE_NAME, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::parse::OcrEngine as _;

    fn empty_env(_: &str) -> Option<String> {
        None
    }
    fn nothing_on_path(_: &str) -> Option<PathBuf> {
        None
    }

    #[test]
    fn discovery_prefers_the_env_binary_when_it_is_a_file() {
        let file = std::env::temp_dir().join("hg-tesseract-probe-does-not-exist");
        std::fs::write(&file, b"").unwrap();
        let env = |key: &str| (key == ENV_TESSERACT_BIN).then(|| file.display().to_string());
        let found = TesseractCliOcr::discover_with(&env, &nothing_on_path).unwrap();
        assert_eq!(found.binary, file);
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn a_missing_env_binary_falls_through_to_the_path_probe() {
        let env = |key: &str| (key == ENV_TESSERACT_BIN).then(|| "/no/such/binary".to_owned());
        let probed =
            |name: &str| (name == ENGINE_NAME).then(|| PathBuf::from("/no/such/tesseract"));
        assert!(TesseractCliOcr::discover_with(&env, &probed).is_none());
    }

    #[test]
    fn discovery_is_none_without_any_engine() {
        assert!(
            TesseractCliOcr::discover_with(&empty_env, &nothing_on_path).is_none(),
            "no env var and nothing on the PATH -> no OCR engine"
        );
    }

    /// Writes an executable shell script and returns its path (a fake OCR "engine":
    /// the recognize path runs it exactly like tesseract, injected sleeper included).
    #[cfg(unix)]
    fn script_engine(body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script = tempfile::Builder::new()
            .prefix("hg-ocr-fake-")
            .suffix(".sh")
            .tempfile()
            .unwrap();
        std::fs::write(script.path(), format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(script.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        // The tempfile guard would delete the script on drop; keep it and let the
        // tests clean up explicitly.
        let engine = script.path().to_path_buf();
        script.into_temp_path().keep().unwrap();
        engine
    }

    #[cfg(unix)]
    #[test]
    fn a_wedged_engine_is_killed_at_the_deadline_and_reported_per_page() {
        let engine = script_engine("sleep 30");
        let ocr = TesseractCliOcr::with_timeout(engine.clone(), Duration::from_millis(200));
        let started = std::time::Instant::now();
        let error = ocr.recognize(b"png-bytes", "eng").unwrap_err();
        assert!(error.to_string().contains("did not finish"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the deadline killed the child after {started:?}"
        );
        std::fs::remove_file(&engine).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_fast_engine_returns_its_text_within_the_deadline() {
        let engine = script_engine("echo harness-page-text");
        let ocr = TesseractCliOcr::with_timeout(engine.clone(), Duration::from_secs(5));
        let text = ocr.recognize(b"png-bytes", "eng").unwrap();
        assert_eq!(text.trim(), "harness-page-text");
        std::fs::remove_file(&engine).ok();
    }

    /// More than a pipe holds, both ways: a child that is not read while it is fed would hang.
    #[cfg(unix)]
    #[test]
    fn the_page_reaches_the_engine_without_a_file() {
        let engine = script_engine("[ \"$1 $2\" = 'stdin stdout' ] && exec cat");
        let ocr = TesseractCliOcr::with_timeout(engine.clone(), Duration::from_secs(30));
        let page = "page ".repeat(200_000);
        let text = ocr.recognize(page.as_bytes(), "eng").unwrap();
        assert!(text == page, "{} of {} bytes", text.len(), page.len());
        std::fs::remove_file(&engine).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_engine_reports_the_childs_stderr() {
        let engine = script_engine("echo boom >&2; exit 3");
        let ocr = TesseractCliOcr::with_timeout(engine.clone(), Duration::from_secs(5));
        let error = ocr.recognize(b"png-bytes", "eng").unwrap_err();
        assert!(error.to_string().contains("boom"), "{error}");
        std::fs::remove_file(&engine).ok();
    }
}
