use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use tokio::io::{AsyncWriteExt, BufWriter};

use super::temp_file::create_in;
use super::{Content, FileStore};
use crate::request_body::BodyRefusal;

const DEFAULT_DISK_LIMIT: u64 = 1024 * 1024 * 1024;
// written to the file in pieces this large rather than in each chunk as it arrives
const WRITE_BUFFER: usize = 64 * 1024;

// where a router keeps the uploads that don't fit in memory, and how much of the disk they may take
#[derive(Clone)]
pub(crate) struct Uploads {
    directory: Option<PathBuf>,
    // the directory the files go to, found once, so it is the one checked at startup
    resolved: Arc<OnceLock<PathBuf>>,
    disk: Arc<DiskUsage>,
}

impl fmt::Debug for Uploads {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Uploads")
            .field("directory", &self.directory)
            .field("disk", &self.disk)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct DiskUsage {
    limit: Option<u64>,
    used: AtomicU64,
}

impl Default for Uploads {
    fn default() -> Self {
        Self {
            directory: None,
            resolved: Arc::default(),
            disk: Arc::new(DiskUsage::new(Some(DEFAULT_DISK_LIMIT))),
        }
    }
}

impl DiskUsage {
    const fn new(limit: Option<u64>) -> Self {
        Self {
            limit,
            used: AtomicU64::new(0),
        }
    }

    fn take(&self, bytes: u64) -> bool {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                let total = used.checked_add(bytes)?;
                self.limit
                    .is_none_or(|limit| total <= limit)
                    .then_some(total)
            })
            .is_ok()
    }

    fn give_back(&self, bytes: u64) {
        self.used.fetch_sub(bytes, Ordering::AcqRel);
    }
}

impl Uploads {
    // set while the app is built, before the directory is found
    pub(crate) fn set_directory(&mut self, directory: PathBuf) {
        self.directory = Some(directory);
        self.resolved = Arc::default();
    }

    // set while the app is built, before any upload counts against it
    pub(crate) fn set_disk_limit(&mut self, bytes: Option<u64>) {
        self.disk = Arc::new(DiskUsage::new(bytes));
    }

    pub(crate) fn directory(&self) -> &Path {
        self.resolved
            .get_or_init(|| self.directory.clone().unwrap_or_else(std::env::temp_dir))
    }

    // a temporary file created and dropped, so a directory that can't hold uploads fails the app at startup
    pub(crate) async fn check(&self) -> Result<(), UploadDirectoryError> {
        let directory = self.directory().to_owned();
        let probe = directory.clone();
        tokio::task::spawn_blocking(move || create_in(&probe).map(drop))
            .await
            .map_err(io::Error::other)
            .and_then(|created| created)
            .map_err(|source| UploadDirectoryError { directory, source })
    }
}

// why an app whose routes take files didn't start
#[derive(Debug, thiserror::Error)]
#[error("the upload directory `{}` can't hold temporary files: {source}", directory.display())]
pub(crate) struct UploadDirectoryError {
    directory: PathBuf,
    source: io::Error,
}

// the one temporary file the files of a request that don't fit in memory are written to, one after another
pub(crate) struct Spool {
    writer: BufWriter<tokio::fs::File>,
    file: Arc<SpooledFile>,
    written: u64,
    directory: PathBuf,
}

impl Spool {
    pub(crate) async fn create(uploads: &Uploads) -> Result<Self, BodyRefusal> {
        let directory = uploads.directory().to_owned();
        let created = {
            let directory = directory.clone();
            tokio::task::spawn_blocking(move || {
                let file = create_in(&directory)?;
                // a second handle to read from, sharing the file the first writes
                let reader = file.try_clone()?;
                Ok::<_, io::Error>((file, reader))
            })
            .await
            .map_err(io::Error::other)
            .and_then(|created| created)
        };
        let (file, reader) = created.map_err(|error| disk_refusal(&error, &directory))?;
        Ok(Self {
            writer: BufWriter::with_capacity(WRITE_BUFFER, tokio::fs::File::from_std(file)),
            file: Arc::new(SpooledFile {
                file: reader,
                disk: Arc::clone(&uploads.disk),
                reserved: AtomicU64::new(0),
            }),
            written: 0,
            directory,
        })
    }

    // the file to read from once the spool is finished
    pub(crate) fn file(&self) -> &Arc<SpooledFile> {
        &self.file
    }

    // where the next byte written goes
    pub(crate) fn position(&self) -> u64 {
        self.written
    }

    pub(crate) async fn write(&mut self, bytes: &[u8]) -> Result<(), BodyRefusal> {
        let length = bytes.len() as u64;
        if !self.file.reserve(length) {
            tracing::warn!("an upload was refused, the uploads on disk being at their limit");
            return Err(BodyRefusal::DiskFull);
        }
        self.written += length;
        self.writer
            .write_all(bytes)
            .await
            .map_err(|error| disk_refusal(&error, &self.directory))
    }

    // everything written reaches the file, so it reads whole from the other handle
    pub(crate) async fn finish(mut self) -> Result<Arc<SpooledFile>, BodyRefusal> {
        self.writer
            .flush()
            .await
            .map_err(|error| disk_refusal(&error, &self.directory))?;
        Ok(self.file)
    }
}

// a full disk is out of room as the disk limit is, anything else a failure of the server
fn disk_refusal(error: &io::Error, directory: &Path) -> BodyRefusal {
    if error.kind() == io::ErrorKind::StorageFull {
        tracing::warn!(%error, directory = %directory.display(), "an upload was refused, the disk being full");
        return BodyRefusal::DiskFull;
    }
    tracing::error!(%error, directory = %directory.display(), "failed to keep an upload on disk");
    BodyRefusal::DiskFailed
}

// the files of one form that don't fit in memory, written one after another to a spool created with the first
pub(crate) struct SpoolStore<'a> {
    uploads: &'a Uploads,
    spool: Option<Spool>,
    // where in the spool the file being written starts
    start: Option<u64>,
}

impl<'a> SpoolStore<'a> {
    pub(crate) const fn new(uploads: &'a Uploads) -> Self {
        Self {
            uploads,
            spool: None,
            start: None,
        }
    }
}

impl FileStore for SpoolStore<'_> {
    async fn write(&mut self, bytes: &[u8]) -> Result<(), BodyRefusal> {
        let spool = match &mut self.spool {
            Some(spool) => spool,
            None => self.spool.insert(Spool::create(self.uploads).await?),
        };
        self.start.get_or_insert(spool.position());
        spool.write(bytes).await
    }

    fn end_file(&mut self, size: usize) -> Content {
        match (&self.spool, self.start.take()) {
            (Some(spool), Some(offset)) => Content::Disk {
                file: Arc::clone(spool.file()),
                offset,
                length: size,
            },
            // nothing was written, so the file is empty
            _ => Content::Memory(Bytes::new()),
        }
    }

    async fn finish(self) -> Result<(), BodyRefusal> {
        match self.spool {
            Some(spool) => spool.finish().await.map(drop),
            None => Ok(()),
        }
    }
}

// a spool read by position, so that every file in it reads on its own; its disk is given back once it is dropped
#[derive(Debug)]
pub(crate) struct SpooledFile {
    file: File,
    disk: Arc<DiskUsage>,
    reserved: AtomicU64,
}

impl Drop for SpooledFile {
    fn drop(&mut self) {
        self.disk.give_back(*self.reserved.get_mut());
    }
}

impl SpooledFile {
    fn reserve(&self, bytes: u64) -> bool {
        let taken = self.disk.take(bytes);
        if taken {
            self.reserved.fetch_add(bytes, Ordering::AcqRel);
        }
        taken
    }

    // blocking, so called on a blocking thread
    pub(crate) fn read_range(&self, offset: u64, length: usize) -> io::Result<Bytes> {
        let mut buffer = vec![0; length];
        let mut filled = 0;
        while filled < length {
            match read_at(&self.file, &mut buffer[filled..], offset + filled as u64) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(buffer.into())
    }
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, offset)
}

// moves the cursor the writing handle shares, which has finished writing before anything reads
#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, offset)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::upload::temp_file::tests::TestDirectory;

    fn uploads_in(directory: &TestDirectory, disk_limit: Option<u64>) -> Uploads {
        let mut uploads = Uploads::default();
        uploads.set_directory(directory.path().to_owned());
        uploads.set_disk_limit(disk_limit);
        uploads
    }

    fn used(uploads: &Uploads) -> u64 {
        uploads.disk.used.load(Ordering::Acquire)
    }

    #[test]
    fn keeps_uploads_in_the_systems_temporary_directory_up_to_a_gibibyte_by_default() {
        let uploads = Uploads::default();

        assert_eq!(uploads.directory(), std::env::temp_dir());
        assert!(std::ptr::eq(uploads.directory(), uploads.directory()));
        assert_eq!(uploads.disk.limit, Some(1024 * 1024 * 1024));
    }

    #[tokio::test]
    async fn reads_back_each_range_written_and_frees_the_disk_once_dropped() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, Some(100));
        let mut spool = Spool::create(&uploads).await.unwrap();

        spool.write(b"hello").await.unwrap();
        assert_eq!(spool.position(), 5);
        spool.write(b"world").await.unwrap();
        let file = spool.finish().await.unwrap();

        assert_eq!(file.read_range(5, 5).unwrap(), "world");
        assert_eq!(file.read_range(0, 5).unwrap(), "hello");
        assert_eq!(file.read_range(0, 0).unwrap(), "");
        assert_eq!(
            file.read_range(8, 5).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(used(&uploads), 10);
        drop(file);
        assert_eq!(used(&uploads), 0);
        assert_eq!(directory.file_count(), 0);
    }

    #[tokio::test]
    async fn writes_up_to_the_disk_limit_and_refuses_one_byte_past_it() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, Some(5));
        let mut first = Spool::create(&uploads).await.unwrap();
        let mut second = Spool::create(&uploads).await.unwrap();

        first.write(b"abc").await.unwrap();
        second.write(b"de").await.unwrap();
        assert_eq!(second.write(b"f").await.err(), Some(BodyRefusal::DiskFull));
        drop(first);
        second.write(b"fgh").await.unwrap();

        assert_eq!(used(&uploads), 5);
        drop(second);
        assert_eq!(used(&uploads), 0);
    }

    #[test]
    fn answers_a_full_disk_as_out_of_room_and_any_other_failure_as_its_own() {
        let directory = Path::new("uploads");
        let full = io::Error::from(io::ErrorKind::StorageFull);
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);

        assert_eq!(disk_refusal(&full, directory), BodyRefusal::DiskFull);
        assert_eq!(disk_refusal(&denied, directory), BodyRefusal::DiskFailed);
    }

    #[tokio::test]
    async fn keeps_each_file_where_it_was_written_and_an_empty_one_in_memory() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, None);
        let mut store = SpoolStore::new(&uploads);

        let empty = store.end_file(0);
        store.write(b"ab").await.unwrap();
        store.write(b"c").await.unwrap();
        let first = store.end_file(3);
        store.write(b"de").await.unwrap();
        let second = store.end_file(2);
        store.finish().await.unwrap();

        assert!(matches!(empty, Content::Memory(bytes) if bytes.is_empty()));
        assert!(matches!(
            first,
            Content::Disk {
                offset: 0,
                length: 3,
                ..
            }
        ));
        assert!(matches!(
            second,
            Content::Disk {
                offset: 3,
                length: 2,
                ..
            }
        ));
        SpoolStore::new(&uploads).finish().await.unwrap();
    }

    #[tokio::test]
    async fn without_a_disk_limit_writes_whatever_it_is_given() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, None);
        let mut spool = Spool::create(&uploads).await.unwrap();

        spool.write(&[0; 1000]).await.unwrap();

        assert_eq!(used(&uploads), 1000);
    }

    #[tokio::test]
    async fn fails_where_the_directory_cannot_hold_files() {
        let directory = TestDirectory::new();
        let mut uploads = Uploads::default();
        uploads.set_directory(directory.path().join("missing"));

        assert!(uploads.check().await.is_err());
        assert_eq!(
            Spool::create(&uploads).await.err(),
            Some(BodyRefusal::DiskFailed)
        );
        uploads.set_directory(directory.path().to_owned());
        assert!(uploads.check().await.is_ok());
        assert_eq!(directory.file_count(), 0);
    }
}
