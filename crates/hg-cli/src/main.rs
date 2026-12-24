//! `hgem`: command-line front end for hiddengems.
//!
//! Thin on purpose: argument parsing, tracing and dispatch live in the library
//! (`hg_cli::run`), so integration tests exercise the exact code path the binary runs
//! (IDX-8).

fn main() {
    // Nothing leaves this computer unasked, but Microsoft's builds of ONNX Runtime from 1.29 on
    // report to it, and the switch in their interface still lets a first event through.
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("ORT_DISABLE_TELEMETRY", "1") };
    let code = hg_cli::run();
    std::process::exit(code);
}
