use std::collections::hash_map::RandomState;
use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// a name taken by another file is tried again under a new one this many times
const ATTEMPTS: usize = 16;

// a file no other process can open, gone from the directory once its last handle closes, even when the process is killed
pub(crate) fn create_in(directory: &Path) -> io::Result<File> {
    for _ in 0..ATTEMPTS {
        let path = directory.join(random_name());
        match open_new(&path) {
            Ok(file) => return unlinked(file, &path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every temporary file name tried was taken",
    ))
}

// the name is a secret hash only so it can't be taken ahead of time; creating it exclusively is what makes it safe
fn random_name() -> String {
    static CREATED: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(CREATED.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    hasher.write_u128(since_epoch);
    format!("thermite-upload-{:016x}", hasher.finish())
}

// read and written by its owner only; exclusive creation never follows a link planted under the name
#[cfg(unix)]
fn open_new(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(unix)]
fn unlinked(file: File, path: &Path) -> io::Result<File> {
    if let Err(error) = std::fs::remove_file(path) {
        // closed at once, so the request fails rather than writing to a file others could find
        drop(file);
        return Err(error);
    }
    Ok(file)
}

// shared with no other handle, and deleted by Windows when the last handle closes
#[cfg(windows)]
fn open_new(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x0000_0100;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .share_mode(0)
        .attributes(FILE_ATTRIBUTE_TEMPORARY)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path)
}

#[cfg(windows)]
#[allow(clippy::unnecessary_wraps)] // the same shape as on Unix, where unlinking may fail
fn unlinked(file: File, _path: &Path) -> io::Result<File> {
    Ok(file)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::path::PathBuf;

    use super::*;

    // a directory of its own, removed with what is left in it when the test ends
    pub(crate) struct TestDirectory(PathBuf);

    impl TestDirectory {
        pub(crate) fn new() -> Self {
            let path = std::env::temp_dir().join(format!("thermite-test-{}", random_name()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }

        pub(crate) fn file_count(&self) -> usize {
            std::fs::read_dir(&self.0).unwrap().count()
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn writes_and_reads_back_a_file_that_is_gone_once_dropped() {
        let directory = TestDirectory::new();

        let mut file = create_in(directory.path()).unwrap();
        file.write_all(b"hello").unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut read = String::new();
        file.read_to_string(&mut read).unwrap();
        assert_eq!(read, "hello");
        drop(file);

        assert_eq!(directory.file_count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn leaves_no_name_in_the_directory_even_while_open() {
        let directory = TestDirectory::new();

        let _file = create_in(directory.path()).unwrap();

        assert_eq!(directory.file_count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn no_other_handle_can_open_the_file_while_it_is_open() {
        let directory = TestDirectory::new();
        let _file = create_in(directory.path()).unwrap();

        let entry = std::fs::read_dir(directory.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap();

        assert!(File::open(entry.path()).is_err());
    }

    #[test]
    fn gives_every_file_a_name_of_its_own() {
        let names: std::collections::HashSet<String> = (0..100).map(|_| random_name()).collect();

        assert_eq!(names.len(), 100);
    }

    #[test]
    fn fails_in_a_directory_that_does_not_exist() {
        let directory = TestDirectory::new();

        let missing = create_in(&directory.path().join("missing"));

        assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
