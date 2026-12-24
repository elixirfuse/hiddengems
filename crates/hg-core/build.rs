//! `refinery::embed_migrations!` reads `migrations` while the proc macro
//! expands, which Cargo does not track: without this, adding `V000N__*.sql` without
//! touching `store/migrations.rs` could be skipped by an incremental build. Watching the
//! directory re-runs this script (and so recompiles the crate) whenever a file in it is
//! added, removed or modified.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=build.rs");
}
