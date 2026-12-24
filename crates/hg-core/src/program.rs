//! Where the running program is. Releases have the libraries it loads in the same folder.

use std::path::{Path, PathBuf};

/// The folder of the running program.
pub fn folder() -> Option<PathBuf> {
    folder_of(&std::env::current_exe().ok()?)
}

fn folder_of(program: &Path) -> Option<PathBuf> {
    // Homebrew and people with a `bin` folder link to the program. Links are rare on Windows,
    // and resolving gives a `\\?\` path there, which not every library loader understands.
    let program = if cfg!(windows) {
        program.to_path_buf()
    } else {
        std::fs::canonicalize(program).ok()?
    };
    program.parent().map(Path::to_path_buf)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_link_leads_to_the_folder_of_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let (program, bin) = (folder.join("hgem"), folder.join("bin"));
        std::fs::write(&program, "").unwrap();
        std::fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink(&program, bin.join("hgem")).unwrap();
        assert_eq!(folder_of(&program), Some(folder.clone()));
        assert_eq!(folder_of(&bin.join("hgem")), Some(folder));
    }
}
