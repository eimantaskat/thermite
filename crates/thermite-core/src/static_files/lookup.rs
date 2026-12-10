use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

// Windows also reads a backslash as a separator, so it splits a segment there as Python's normpath does
const SEPARATORS: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };

// `None` for a path climbing out of the directory or naming no plain file, which is a 404
pub(crate) fn relative_path<'path>(
    segments: impl IntoIterator<Item = &'path str>,
) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    let mut depth = 0_usize;
    for segment in segments {
        for piece in segment.split(SEPARATORS) {
            match piece {
                "" | "." => {}
                ".." => {
                    depth = depth.checked_sub(1)?;
                    path.pop();
                }
                piece if is_plain_name(piece) => {
                    depth += 1;
                    path.push(piece);
                }
                _ => return None,
            }
        }
    }
    Some(path)
}

// a segment of a URL path the mount reads as one plain name, neither split nor refused
pub(crate) fn is_file_name(segment: &str) -> bool {
    !segment.contains(SEPARATORS) && is_plain_name(segment)
}

// on Windows, a colon names a drive or a data stream, and trailing dots and spaces are dropped
fn is_plain_name(piece: &str) -> bool {
    !piece.contains('\0')
        && !(cfg!(windows) && (piece.contains(':') || piece.ends_with(['.', ' '])))
}

// a name starting with a dot, such as `.env` or `.git`, but for `.well-known` at the top (RFC 8615)
fn is_hidden(relative: &Path) -> bool {
    relative.components().enumerate().any(|(i, component)| {
        let name = component.as_os_str().as_encoded_bytes();
        name.starts_with(b".") && !(i == 0 && name == b".well-known")
    })
}

// any name of a target outside the directory below where it parts from the directory's own path, where `.well-known` is no exception
fn has_hidden_name_apart_from(target: &Path, root: &Path) -> bool {
    let shared = target
        .components()
        .zip(root.components())
        .take_while(|(target, root)| target == root)
        .count();
    target.components().skip(shared).any(|component| {
        matches!(component, Component::Normal(name) if name.as_encoded_bytes().starts_with(b"."))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Symlinks {
    Inside,
    Followed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HiddenFiles {
    Refused,
    Served,
}

impl Symlinks {
    pub(super) fn from_follow(follow_symlink: bool) -> Self {
        if follow_symlink {
            Self::Followed
        } else {
            Self::Inside
        }
    }
}

impl HiddenFiles {
    pub(super) fn from_serve(serve_hidden_files: bool) -> Self {
        if serve_hidden_files {
            Self::Served
        } else {
            Self::Refused
        }
    }

    fn refuse(self, path: &Path) -> bool {
        self == Self::Refused && is_hidden(path)
    }
}

// what a lookup found: the real path that was checked, which is the one opened, and the name whose media type it is served with
#[derive(Debug)]
pub(super) struct Located {
    path: PathBuf,
    pub(super) name: PathBuf,
    pub(super) metadata: Metadata,
}

impl Located {
    // blocking; on Unix the file opened must be the one checked, so one put in its place since is not served
    pub(super) fn open(&self) -> io::Result<Option<File>> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if is_missing(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;

            let opened = file.metadata()?;
            if (opened.dev(), opened.ino()) != (self.metadata.dev(), self.metadata.ino()) {
                return Ok(None);
            }
        }
        Ok(Some(file))
    }
}

// blocking: each step asks the file system
pub(super) fn lookup(
    directory: &Path,
    relative: &Path,
    symlinks: Symlinks,
    hidden_files: HiddenFiles,
) -> io::Result<Option<Located>> {
    if hidden_files.refuse(relative) {
        return Ok(None);
    }
    let joined = directory.join(relative);
    let (path, name) = if (symlinks, hidden_files) == (Symlinks::Followed, HiddenFiles::Served) {
        (joined.clone(), joined)
    } else {
        // a symlink may point anywhere, and Windows reads `ENV~1` as `.env`, so the name found counts
        let (Some(root), Some(full)) = (canonical(directory)?, canonical(&joined)?) else {
            return Ok(None);
        };
        match full.strip_prefix(&root) {
            Ok(inside) if hidden_files.refuse(inside) => return Ok(None),
            Ok(_) => {}
            Err(_)
                if hidden_files == HiddenFiles::Refused
                    && has_hidden_name_apart_from(&full, &root) =>
            {
                return Ok(None);
            }
            Err(_) if symlinks == Symlinks::Followed => {}
            Err(_) => return Ok(None),
        }
        // a followed link keeps the name asked for, so its media type comes from that name
        match symlinks {
            Symlinks::Followed => (full, joined),
            Symlinks::Inside => (full.clone(), full),
        }
    };
    match fs::metadata(&path) {
        Ok(metadata) => Ok(Some(Located {
            path,
            name,
            metadata,
        })),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn canonical(path: &Path) -> io::Result<Option<PathBuf>> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(Some(path)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

// a name too long or one the system refuses cannot be a file, so it is a 404 as in Starlette
fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound
            | ErrorKind::NotADirectory
            | ErrorKind::InvalidFilename
            | ErrorKind::InvalidInput
    )
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn relative(path: &str) -> Option<PathBuf> {
        relative_path(path.split('/'))
    }

    #[test]
    fn drops_empty_and_dot_segments_and_resolves_dot_dots_inside() {
        assert_eq!(
            relative("css//./site.css"),
            Some(PathBuf::from("css/site.css"))
        );
        assert_eq!(
            relative("css/../js/app.js"),
            Some(PathBuf::from("js/app.js"))
        );
        assert_eq!(relative(""), Some(PathBuf::new()));
    }

    #[test]
    fn refuses_a_path_climbing_out_or_holding_a_null() {
        assert_eq!(relative("../secret.txt"), None);
        assert_eq!(relative("css/../../secret.txt"), None);
        assert_eq!(relative("site\0.css"), None);
    }

    #[test]
    fn splits_a_segment_holding_an_encoded_slash() {
        let decoded = "..%2F..".replace("%2F", "/");

        assert_eq!(relative_path(["css", decoded.as_str()]), None);
    }

    #[cfg(windows)]
    #[test]
    fn refuses_what_windows_reads_as_a_drive_a_stream_or_a_shortened_name() {
        for path in [
            "C:",
            "C:/secret.txt",
            "site.css::$DATA",
            "site.css.",
            "site.css ",
        ] {
            assert_eq!(relative(path), None, "{path}");
        }
        assert_eq!(relative("css\\..\\..\\secret.txt"), None);
    }

    #[test]
    fn a_missing_directory_finds_nothing() {
        let found = lookup(
            Path::new("no-such-directory"),
            Path::new("site.css"),
            Symlinks::Inside,
            HiddenFiles::Refused,
        );

        assert!(matches!(found, Ok(None)));
    }

    // a directory of its own per test, removed when the test ends
    struct Site(PathBuf);

    impl Site {
        #[allow(clippy::unwrap_used)]
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("thermite-lookup-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("public")).unwrap();
            fs::create_dir_all(root.join("outside")).unwrap();
            Self(root)
        }

        fn public(&self) -> PathBuf {
            self.0.join("public")
        }

        #[allow(clippy::unwrap_used)]
        fn find(&self, name: &str, symlinks: Symlinks) -> Located {
            lookup(
                &self.public(),
                Path::new(name),
                symlinks,
                HiddenFiles::Refused,
            )
            .unwrap()
            .unwrap()
        }
    }

    impl Drop for Site {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_file_removed_after_it_was_looked_up_is_not_opened() {
        let site = Site::new("removed");
        fs::write(site.public().join("notes.txt"), "notes").unwrap();
        let located = site.find("notes.txt", Symlinks::Inside);

        fs::remove_file(site.public().join("notes.txt")).unwrap();

        assert!(matches!(located.open(), Ok(None)));
    }

    #[cfg(windows)]
    #[test]
    fn a_directory_looked_up_cannot_be_opened_as_a_file() {
        let site = Site::new("directory");
        let located = site.find("", Symlinks::Inside);

        assert!(located.open().is_err());
    }

    #[cfg(unix)]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn opens_the_real_path_that_was_checked_and_not_the_link_repointed_since() {
        use std::io::Read;
        use std::os::unix::fs::symlink;

        let site = Site::new("repointed");
        let outside = site.0.join("outside");
        fs::write(outside.join("notes.txt"), "notes").unwrap();
        fs::write(outside.join(".env"), "SECRET=1").unwrap();
        let link = site.public().join("notes.txt");
        symlink(outside.join("notes.txt"), &link).unwrap();
        let located = site.find("notes.txt", Symlinks::Followed);

        fs::remove_file(&link).unwrap();
        symlink(outside.join(".env"), &link).unwrap();
        let mut opened = String::new();
        located
            .open()
            .unwrap()
            .unwrap()
            .read_to_string(&mut opened)
            .unwrap();

        assert_eq!(opened, "notes");
        assert_eq!(located.name, link);
    }

    #[cfg(unix)]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_file_put_in_place_of_the_one_checked_is_not_opened() {
        let site = Site::new("replaced");
        fs::write(site.public().join("notes.txt"), "notes").unwrap();
        let located = site.find("notes.txt", Symlinks::Inside);

        fs::write(site.public().join("other.txt"), "other").unwrap();
        fs::rename(
            site.public().join("other.txt"),
            site.public().join("notes.txt"),
        )
        .unwrap();

        assert!(matches!(located.open(), Ok(None)));
    }

    #[test]
    fn a_name_starting_with_a_dot_is_hidden_but_for_well_known_at_the_top() {
        for path in [
            ".env",
            ".git/config",
            "css/.hidden.css",
            ".well-known/.secret",
            "a/.well-known/x",
        ] {
            assert!(is_hidden(Path::new(path)), "{path}");
        }
        for path in [
            "",
            "site.css",
            "css/site.css",
            ".well-known/security.txt",
            "a.b/c..d",
        ] {
            assert!(!is_hidden(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn a_target_outside_is_hidden_by_a_name_below_where_it_parts_from_the_directory() {
        let root = Path::new("/home/u/.local/app/static");
        for path in [
            "/srv/.env",
            "/srv/.git/config",
            "/srv/.well-known/x",
            "/home/u/.ssh/id",
            "/home/u/.local/app/.env",
        ] {
            assert!(has_hidden_name_apart_from(Path::new(path), root), "{path}");
        }
        for path in [
            "/srv/app/notes.txt",
            "/srv/a.b/c",
            "/home/u/.local/app/shared/x",
        ] {
            assert!(!has_hidden_name_apart_from(Path::new(path), root), "{path}");
        }
    }

    proptest! {
        #[test]
        fn a_relative_path_never_climbs_out(path in "[a./\\\\:]{0,24}") {
            if let Some(relative) = relative(&path) {
                prop_assert!(relative.is_relative());
                prop_assert!(relative.components().all(|component| matches!(
                    component,
                    std::path::Component::Normal(_)
                )));
            }
        }
    }
}
