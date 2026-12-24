//! Which files in a folder are someone's documents.

use std::fs::Metadata;
use std::path::{Path, PathBuf};

use walkdir::{DirEntry, WalkDir};

use super::ignored::Ignored;

/// What people mean by "my documents". [`Engine::ingest`](crate::Engine::ingest) also takes
/// source code and data files such as `.json`; those would bury the documents of a whole folder.
const DOCUMENTS: [&str; 33] = [
    "pdf", "docx", "pptx", "xlsx", "odt", "odp", "ods", "rtf", "epub", "txt", "text", "md",
    "markdown", "mkd", "rst", "adoc", "tex", "html", "htm", "xhtml", "csv", "tsv", "eml", "ics",
    "srt", "vtt", "svg", "png", "jpg", "jpeg", "gif", "webp", "bmp",
];
/// Read when someone picks a folder directly, not while watching in the background where
/// arbitrary app `.xml` files or downloaded `.zip` archives would add noise.
const ON_REQUEST_ONLY: [&str; 2] = ["xml", "zip"];
/// The parsers read a whole file into memory.
pub const MAX_DOCUMENT_BYTES: u64 = 200 * 1024 * 1024;

/// Folders that hold other people's files.
const SKIPPED_NAMES: [&str; 2] = ["node_modules", "__pycache__"];
/// Folders that macOS shows as one file, by their extension.
const PACKAGES: [&str; 12] = [
    "app",
    "bundle",
    "framework",
    "photoslibrary",
    "musiclibrary",
    "tvlibrary",
    "imovielibrary",
    "fcpbundle",
    "logicx",
    "band",
    "xcodeproj",
    "xcworkspace",
];
/// A file or folder that marks its folder as made by a tool: a repository, a Python
/// environment, a build cache. Names like `build` prove nothing, a folder about building a
/// house can have them.
const TOOL_MARKS: [&str; 3] = [".git", "pyvenv.cfg", "CACHEDIR.TAG"];
/// In the home folder these belong to programs. Elsewhere they are ordinary names.
const HOME_ONLY: [&str; 3] = ["Library", "Applications", "AppData"];

/// Why a folder is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// Someone just added exactly this one.
    OnRequest,
    /// It is kept up to date, with nobody watching. This also leaves out repositories,
    /// program folders, files that would have to be downloaded first, and other drives
    /// mounted inside: when one is disconnected, its files would look deleted.
    Watched,
}

/// One thing met on the way through a folder.
#[derive(Debug)]
pub enum Seen {
    Document(PathBuf, Metadata),
    /// A file in another format.
    Other,
    TooLarge(PathBuf),
    /// It is stored online only, and reading it would download it.
    OnlineOnly(PathBuf),
    /// A file or folder the system does not let this program read, or a failing disk.
    Unreadable(PathBuf, std::io::Error),
}

/// Whether the name says that this is a document.
pub fn is_document(path: &Path) -> bool {
    has_extension(path, &DOCUMENTS)
}

fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| list.contains(&ext.to_ascii_lowercase().as_str()))
}

/// The rules for one run.
pub struct Rules {
    reading: Reading,
    /// Our own database would report itself as a change, again and again.
    own: PathBuf,
    home: Option<PathBuf>,
    ignored: Ignored,
}

impl Rules {
    pub fn new(reading: Reading, own: &Path) -> Self {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        Self {
            reading,
            own: real(own),
            home: directories::UserDirs::new().map(|user| real(user.home_dir())),
            ignored: Ignored::none(),
        }
    }

    /// Also passes over what someone chose to ignore. [`Engine::rules`](crate::Engine::rules)
    /// gives rules that do.
    pub(crate) fn without(self, ignored: Ignored) -> Self {
        Self { ignored, ..self }
    }

    /// Walks `path`, a file or a folder, which is always entered whatever it is called.
    /// Follows no links inside it.
    pub fn walk(&self, path: &Path, mut visit: impl FnMut(Seen)) {
        let meta = match std::fs::metadata(path) {
            Ok(meta) => meta,
            Err(error) => return visit(Seen::Unreadable(path.to_owned(), error)),
        };
        if meta.is_file() {
            return visit(self.file(path.to_owned(), meta));
        }
        let is_link = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink());
        let root = if is_link {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
        } else {
            path.to_owned()
        };
        for entry in self.entries(&root) {
            match entry {
                Ok(entry) if entry.file_type().is_file() => {
                    let path = entry.into_path();
                    match std::fs::symlink_metadata(&path) {
                        Ok(meta) => visit(self.file(path, meta)),
                        Err(error) => visit(Seen::Unreadable(path, error)),
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    let at = error.path().unwrap_or(&root).to_owned();
                    visit(Seen::Unreadable(at, error.into()));
                }
            }
        }
    }

    /// Everything at and below `root` that is let in. `root` itself always is.
    pub(crate) fn entries(
        &self,
        root: &Path,
    ) -> impl Iterator<Item = Result<DirEntry, walkdir::Error>> + use<'_> {
        self.entries_with_depth(root, None)
    }

    /// Everything at and below `root` up to `max_depth` (`None` = unlimited) that is let in.
    /// `root` itself always is.
    pub(crate) fn entries_with_depth(
        &self,
        root: &Path,
        max_depth: Option<usize>,
    ) -> impl Iterator<Item = Result<DirEntry, walkdir::Error>> + use<'_> {
        // Ignored paths are real ones, and `root` can be relative or lead through a link.
        let real = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
        let given = root.to_owned();
        let mut walker = WalkDir::new(root).same_file_system(self.reading == Reading::Watched);
        if let Some(depth) = max_depth {
            walker = walker.max_depth(depth);
        }
        walker.into_iter().filter_entry(move |entry| {
            entry.depth() == 0 || (self.lets_in(entry) && !self.ignores(entry, &given, &real))
        })
    }

    fn ignores(&self, entry: &DirEntry, root: &Path, real_root: &Path) -> bool {
        if self.ignored.is_empty() {
            return false;
        }
        let inside = entry.path().strip_prefix(root).unwrap_or(entry.path());
        self.ignored
            .names(&real_root.join(inside), entry.file_type().is_dir())
    }

    /// Whether a walk from `root` would reach `path`. For a path that comes from an event.
    pub fn reaches(&self, root: &Path, path: &Path) -> bool {
        let Ok(inside) = path.strip_prefix(root) else {
            return false;
        };
        if !self.ignored.is_empty() && self.ignored.hides(root, path, path.is_dir()) {
            return false;
        }
        let mut at = root.to_owned();
        let mut parts = inside.components().peekable();
        while let Some(part) = parts.next() {
            at.push(part);
            if is_hidden_name(&part.as_os_str().to_string_lossy()) || is_marked_hidden(&at) {
                return false;
            }
            // The last part can be a file, or gone.
            if (parts.peek().is_some() || at.is_dir()) && !self.enters(&at) {
                return false;
            }
        }
        same_drive(root, path)
    }

    fn lets_in(&self, entry: &DirEntry) -> bool {
        if is_hidden_name(&entry.file_name().to_string_lossy()) {
            return false;
        }
        let watched = self.reading == Reading::Watched;
        if watched && is_marked_hidden(entry.path()) {
            return false;
        }
        if !entry.file_type().is_dir() {
            return true;
        }
        let kept_online = watched
            && std::fs::symlink_metadata(entry.path()).is_ok_and(|meta| is_online_only(&meta));
        !kept_online && self.enters(entry.path())
    }

    fn enters(&self, folder: &Path) -> bool {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        let package = Path::new(&*name).extension().is_some_and(|ext| {
            PACKAGES
                .iter()
                .any(|package| ext.eq_ignore_ascii_case(package))
        });
        if package || SKIPPED_NAMES.contains(&&*name) {
            return false;
        }
        if self.reading == Reading::OnRequest {
            return true;
        }
        let in_home = folder
            .parent()
            .is_some_and(|parent| Some(parent) == self.home.as_deref());
        folder != self.own
            && !(in_home && HOME_ONLY.contains(&&*name))
            && !TOOL_MARKS.iter().any(|mark| folder.join(mark).exists())
    }

    fn file(&self, path: PathBuf, meta: Metadata) -> Seen {
        let accepted = is_document(&path)
            || (self.reading == Reading::OnRequest && has_extension(&path, &ON_REQUEST_ONLY));
        if !accepted {
            Seen::Other
        } else if meta.len() > MAX_DOCUMENT_BYTES {
            Seen::TooLarge(path)
        } else if self.reading == Reading::Watched && is_online_only(&meta) {
            Seen::OnlineOnly(path)
        } else {
            Seen::Document(path, meta)
        }
    }
}

/// Also the files Office keeps beside a document while it is open.
fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("~$")
}

#[cfg(unix)]
fn same_drive(one: &Path, other: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(one), std::fs::metadata(other)) {
        (Ok(one), Ok(other)) => one.dev() == other.dev(),
        _ => true,
    }
}

/// Few people mount a drive in a folder there.
#[cfg(not(unix))]
fn same_drive(_one: &Path, _other: &Path) -> bool {
    true
}

/// Windows hides files with a flag, not by their name.
#[cfg(windows)]
fn is_marked_hidden(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_attributes() & HIDDEN != 0)
}

#[cfg(not(windows))]
fn is_marked_hidden(_path: &Path) -> bool {
    false
}

/// iCloud Drive and other file providers: the entry is there, its content is not.
#[cfg(target_os = "macos")]
pub(crate) fn is_online_only(meta: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    meta.st_flags() & SF_DATALESS != 0
}

/// OneDrive and other cloud files.
#[cfg(windows)]
pub(crate) fn is_online_only(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    meta.file_attributes() & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn is_online_only(_meta: &Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn documents(rules: &Rules, root: &Path) -> Vec<String> {
        let mut found = Vec::new();
        rules.walk(root, |seen| {
            if let Seen::Document(path, _) = seen {
                assert!(rules.reaches(root, &path), "{path:?}");
                let inside = path.strip_prefix(root).unwrap().to_string_lossy();
                found.push(inside.replace('\\', "/"));
            }
        });
        found.sort();
        found
    }

    #[test]
    fn a_watched_home_folder_gives_only_documents_of_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        for file in [
            "lease.PDF",
            "photo.png",
            "diagram.svg",
            "clip.mp4",
            "calendar.ics",
            "backup.zip",
            "~$lease.docx",
            ".notes/hidden.md",
            "Documents/Library/shelf.txt",
            "Documents/build/house.md",
            "Documents/Trip.app/readme.txt",
            "Documents/node_modules/a/readme.md",
            "code/.git/HEAD",
            "code/readme.md",
            "env/pyvenv.cfg",
            "env/license.txt",
            "Library/log.txt",
            "Applications/readme.txt",
            "gems/export.txt",
        ] {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let rules = |reading| Rules {
            reading,
            own: home.join("gems"),
            home: Some(home.clone()),
            ignored: Ignored::none(),
        };
        let watched = rules(Reading::Watched);
        assert_eq!(
            documents(&watched, &home),
            [
                "Documents/Library/shelf.txt",
                "Documents/build/house.md",
                "calendar.ics",
                "diagram.svg",
                "lease.PDF",
                "photo.png",
            ]
        );
        for file in ["code/readme.md", "Library/log.txt", ".notes/hidden.md"] {
            assert!(!watched.reaches(&home, &home.join(file)), "{file}");
        }
        assert!(!is_document(&home.join("backup.zip")));
        assert!(!is_document(&home.join("clip.mp4")));
        // Whoever picks a repository wants what is in it.
        assert_eq!(documents(&watched, &home.join("code")), ["readme.md"]);
        assert_eq!(documents(&rules(Reading::OnRequest), &home).len(), 12);
    }
}
