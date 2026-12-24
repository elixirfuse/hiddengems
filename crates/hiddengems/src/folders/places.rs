//! Folders to offer someone who has not chosen any.

use std::path::PathBuf;

/// A folder most people have. Whether it can be read shows only when it is read.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub kind: PlaceKind,
    pub path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlaceKind {
    Documents,
    Desktop,
    Downloads,
}

/// Documents, Desktop and Downloads, as far as this computer has them. The system says where
/// they are: on Windows they can be inside OneDrive, on Linux they can have any name.
///
/// Reads none of them, so no system asks for a permission yet. Pictures is not among them:
/// nothing here can find a photo by what it shows.
pub fn suggested_folders() -> Vec<Place> {
    let Some(user) = directories::UserDirs::new() else {
        return Vec::new();
    };
    let mut places: Vec<Place> = Vec::new();
    for (kind, path) in [
        (PlaceKind::Documents, user.document_dir()),
        (PlaceKind::Desktop, user.desktop_dir()),
        (PlaceKind::Downloads, user.download_dir()),
    ] {
        // On Linux a folder that was given up points at the home folder.
        let Some(path) = path.filter(|path| *path != user.home_dir() && path.is_dir()) else {
            continue;
        };
        if places.iter().all(|place| place.path != path) {
            places.push(Place {
                kind,
                path: path.to_owned(),
            });
        }
    }
    places
}
