#[cfg(feature = "multipart")]
mod reader;
#[cfg(feature = "multipart")]
mod spool;
#[cfg(feature = "multipart")]
pub(crate) mod temp_file;

#[cfg(feature = "multipart")]
use std::future::Future;
#[cfg(feature = "multipart")]
use std::io;
#[cfg(feature = "multipart")]
use std::sync::Arc;

#[cfg(feature = "multipart")]
use bytes::Bytes;
#[cfg(feature = "multipart")]
use http::HeaderMap;
#[cfg(feature = "multipart")]
use serde_json::Map;
use serde_json::Value;

#[cfg(feature = "multipart")]
use crate::request_body::BodyRefusal;
#[cfg(feature = "multipart")]
pub use reader::UploadReader;
#[cfg(feature = "multipart")]
pub(crate) use spool::{SpoolStore, SpooledFile, Uploads};

/// A file part of a multipart body, kept in memory or, past the form's memory limit, in a temporary file.
///
/// A clone shares the file, which is deleted once the last clone is dropped.
#[cfg(feature = "multipart")]
#[derive(Debug, Clone)]
pub struct UploadedFile {
    filename: String,
    content_type: Option<String>,
    headers: HeaderMap,
    content: Content,
}

// where a file's bytes are
#[cfg(feature = "multipart")]
#[derive(Debug, Clone)]
pub(crate) enum Content {
    Memory(Bytes),
    Disk {
        file: Arc<SpooledFile>,
        offset: u64,
        length: usize,
    },
}

// where the files of a form past its memory limit are kept, so the parser hands their bytes over and does no I/O itself
#[cfg(feature = "multipart")]
pub(crate) trait FileStore {
    // adds `bytes` to the file being kept, after what it was given before
    fn write(&mut self, bytes: &[u8]) -> impl Future<Output = Result<(), BodyRefusal>> + Send;

    // ends the file being kept, `size` bytes long, and tells where it is
    fn end_file(&mut self, size: usize) -> Content;

    // once every file is in, so each reads whole
    fn finish(self) -> impl Future<Output = Result<(), BodyRefusal>> + Send;
}

#[cfg(feature = "multipart")]
impl Content {
    fn len(&self) -> usize {
        match self {
            Self::Memory(bytes) => bytes.len(),
            Self::Disk { length, .. } => *length,
        }
    }
}

/// The files of one request.
///
/// A form's validated value holds a marker in place of each file, which [`find`](Self::find) looks up.
// most requests hold none, which `None` keeps free of the shared counter even an empty `Arc` touches
#[cfg(feature = "multipart")]
#[derive(Debug, Clone, Default)]
pub struct UploadedFiles(Option<Arc<[UploadedFile]>>);

// the key of a marker that holds the file's position, beside what an error shows of the file
const INDEX: &str = "index";

#[cfg(feature = "multipart")]
impl UploadedFile {
    pub(crate) fn new(
        filename: String,
        content_type: Option<String>,
        headers: HeaderMap,
        content: Content,
    ) -> Self {
        Self {
            filename,
            content_type,
            headers,
            content,
        }
    }

    /// The file's name, as the client sent it.
    #[must_use]
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// The part's `Content-Type`, if it had one.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// The part's headers.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// The file's size in bytes.
    #[must_use]
    pub fn size(&self) -> usize {
        self.content.len()
    }

    /// The file's bytes when it is kept in memory, or `None` when it is in a temporary file.
    #[must_use]
    pub fn in_memory(&self) -> Option<&Bytes> {
        match &self.content {
            Content::Memory(bytes) => Some(bytes),
            Content::Disk { .. } => None,
        }
    }

    /// The file's bytes, read whole into memory if they are in a temporary file.
    ///
    /// # Errors
    ///
    /// Returns the error reading the temporary file failed with.
    pub async fn bytes(&self) -> io::Result<Bytes> {
        match &self.content {
            Content::Memory(bytes) => Ok(bytes.clone()),
            Content::Disk {
                file,
                offset,
                length,
            } => {
                let (file, offset, length) = (Arc::clone(file), *offset, *length);
                tokio::task::spawn_blocking(move || file.read_range(offset, length))
                    .await
                    .map_err(io::Error::other)?
            }
        }
    }

    /// A reader of the file from its start, with a position of its own.
    #[must_use]
    pub fn reader(&self) -> UploadReader {
        UploadReader::new(self.content.clone())
    }

    // what a form's value holds in place of the file
    pub(crate) fn marker(&self, index: usize) -> Value {
        let mut marker = Map::new();
        marker.insert("filename".to_owned(), Value::from(self.filename.as_str()));
        marker.insert(
            "content_type".to_owned(),
            Value::from(self.content_type.as_deref()),
        );
        marker.insert("size".to_owned(), Value::from(self.size()));
        marker.insert(INDEX.to_owned(), Value::from(index));
        Value::Object(marker)
    }
}

#[cfg(feature = "multipart")]
impl UploadedFiles {
    pub(crate) fn new(files: Vec<UploadedFile>) -> Self {
        Self((!files.is_empty()).then(|| files.into()))
    }

    /// The file `marker` stands for, or `None` when it stands for none of them.
    #[must_use]
    pub fn find(&self, marker: &Value) -> Option<&UploadedFile> {
        let index = marker_index(marker)?;
        self.0.as_deref()?.get(usize::try_from(index).ok()?)
    }

    /// Whether the request held no files.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

// a form's text values are strings, so an object in one can only be a marker
pub(crate) fn is_marker(value: &Value) -> bool {
    marker_index(value).is_some()
}

// a file no field takes, as a 422 echoes it: the marker without the index only this request can read
pub(crate) fn without_index(mut value: Value) -> Value {
    if let Some(marker) = value.as_object_mut() {
        marker.remove(INDEX);
    }
    value
}

fn marker_index(value: &Value) -> Option<u64> {
    value.as_object()?.get(INDEX)?.as_u64()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_an_object_with_a_whole_index_is_a_marker() {
        assert!(is_marker(&json!({"filename": "a.txt", "index": 0})));
        for value in [
            json!("a.txt"),
            json!({}),
            json!({"index": "0"}),
            json!({"index": -1}),
        ] {
            assert!(!is_marker(&value), "{value}");
        }
    }

    #[test]
    fn an_echoed_marker_loses_only_its_index() {
        let marker = json!({"filename": "a.txt", "size": 1, "index": 0});

        assert_eq!(
            without_index(marker),
            json!({"filename": "a.txt", "size": 1})
        );
        assert_eq!(without_index(json!("a.txt")), json!("a.txt"));
    }

    #[cfg(feature = "multipart")]
    mod files {
        use std::io::SeekFrom;
        use std::pin::Pin;
        use std::task::Poll;

        use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf};

        use super::*;
        use crate::upload::temp_file::tests::TestDirectory;

        fn file(filename: &str) -> UploadedFile {
            in_memory(filename, b"hello")
        }

        fn in_memory(filename: &str, content: &'static [u8]) -> UploadedFile {
            UploadedFile::new(
                filename.to_owned(),
                Some("text/plain".to_owned()),
                HeaderMap::new(),
                Content::Memory(Bytes::from_static(content)),
            )
        }

        // the files written one after the other to a spool in `directory`
        async fn on_disk(directory: &TestDirectory, contents: &[&[u8]]) -> Vec<UploadedFile> {
            let mut uploads = Uploads::default();
            uploads.set_directory(directory.path().to_owned());
            let mut store = SpoolStore::new(&uploads);
            let mut files = Vec::new();
            for content in contents {
                store.write(content).await.unwrap();
                let content = store.end_file(content.len());
                files.push(UploadedFile::new(
                    "a.bin".to_owned(),
                    None,
                    HeaderMap::new(),
                    content,
                ));
            }
            store.finish().await.unwrap();
            files
        }

        async fn read_all(file: &UploadedFile) -> Vec<u8> {
            let mut read = Vec::new();
            file.reader().read_to_end(&mut read).await.unwrap();
            read
        }

        #[test]
        fn a_marker_shows_the_file_and_finds_it_again() {
            let files = UploadedFiles::new(vec![file("a.txt"), file("b.txt")]);
            let marker = file("b.txt").marker(1);
            assert_eq!(
                marker,
                json!({"filename": "b.txt", "content_type": "text/plain", "size": 5, "index": 1})
            );
            assert!(is_marker(&marker));
            assert_eq!(
                files.find(&marker).map(UploadedFile::filename),
                Some("b.txt")
            );
            assert!(!files.is_empty());
        }

        #[test]
        fn finds_no_file_for_anything_but_a_marker_of_one() {
            let files = UploadedFiles::new(vec![file("a.txt")]);
            for value in [
                json!("a.txt"),
                json!({}),
                json!({"index": "0"}),
                json!({"index": 1}),
            ] {
                assert!(files.find(&value).is_none(), "{value}");
            }
            assert!(UploadedFiles::new(Vec::new()).is_empty());
        }

        #[tokio::test]
        async fn gives_out_what_the_part_held() {
            let file = file("a.txt");
            assert_eq!(file.filename(), "a.txt");
            assert_eq!(file.content_type(), Some("text/plain"));
            assert!(file.headers().is_empty());
            assert_eq!(file.in_memory(), Some(&Bytes::from_static(b"hello")));
            assert_eq!(file.bytes().await.unwrap(), "hello");
            assert_eq!(file.size(), 5);
            assert_eq!(read_all(&file).await, b"hello");
        }

        #[tokio::test]
        async fn reads_each_file_of_a_spool_on_its_own() {
            let directory = TestDirectory::new();
            let files = on_disk(&directory, &[b"first", b"second"]).await;

            assert_eq!(files[0].in_memory(), None);
            assert_eq!(files[1].size(), 6);
            assert_eq!(files[1].bytes().await.unwrap(), "second");
            assert_eq!(files[0].bytes().await.unwrap(), "first");
            assert_eq!(read_all(&files[1]).await, b"second");
            assert_eq!(read_all(&files[0]).await, b"first");
            drop(files);
            assert_eq!(directory.file_count(), 0);
        }

        #[tokio::test]
        async fn reads_a_large_file_on_disk_in_pieces_to_its_end() {
            static LARGE: [u8; 200_000] = [7; 200_000];
            let directory = TestDirectory::new();
            let files = on_disk(&directory, &[b"before", &LARGE]).await;

            assert_eq!(read_all(&files[1]).await, LARGE);
        }

        #[tokio::test]
        async fn a_clone_shares_the_file_and_keeps_it_until_dropped_too() {
            let directory = TestDirectory::new();
            let file = on_disk(&directory, &[b"kept"]).await.remove(0);

            let clone = file.clone();
            drop(file);

            assert_eq!(clone.bytes().await.unwrap(), "kept");
            drop(clone);
            assert_eq!(directory.file_count(), 0);
        }

        #[tokio::test]
        async fn reads_in_memory_and_on_disk_alike_with_a_position_of_its_own() {
            let directory = TestDirectory::new();
            let mut files = on_disk(&directory, &[b"0123456789"]).await;
            files.push(in_memory("a.txt", b"0123456789"));
            for file in &files {
                let mut reader = file.reader();
                let mut two = [0; 2];

                reader.read_exact(&mut two).await.unwrap();
                assert_eq!(&two, b"01");
                assert_eq!(reader.seek(SeekFrom::Current(3)).await.unwrap(), 5);
                reader.read_exact(&mut two).await.unwrap();
                assert_eq!(&two, b"56");
                assert_eq!(reader.seek(SeekFrom::End(-1)).await.unwrap(), 9);
                reader.read_exact(&mut two[..1]).await.unwrap();
                assert_eq!(&two[..1], b"9");
                assert_eq!(reader.seek(SeekFrom::Start(20)).await.unwrap(), 20);
                assert_eq!(reader.read(&mut two).await.unwrap(), 0);
                let before_start = reader.seek(SeekFrom::End(-11)).await.unwrap_err();
                assert_eq!(before_start.kind(), io::ErrorKind::InvalidInput);

                let mut other = file.reader();
                other.read_exact(&mut two).await.unwrap();
                assert_eq!(&two, b"01");
            }
        }

        #[test]
        fn a_seek_while_reading_from_disk_reads_from_the_new_position() {
            // one blocking thread, held busy, so the read is still queued when the seek comes
            let runtime = tokio::runtime::Builder::new_current_thread()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                let directory = TestDirectory::new();
                let file = on_disk(&directory, &[b"0123456789"]).await.remove(0);
                let (release, held) = std::sync::mpsc::channel::<()>();
                let blocker = tokio::task::spawn_blocking(move || held.recv());
                let mut reader = file.reader();
                let mut one = [0; 1];
                let mut buffer = ReadBuf::new(&mut one);
                let started = std::future::poll_fn(|cx| {
                    Poll::Ready(Pin::new(&mut reader).poll_read(cx, &mut buffer))
                })
                .await;
                assert!(started.is_pending());
                release.send(()).unwrap();
                blocker.await.unwrap().unwrap();

                reader.seek(SeekFrom::Start(8)).await.unwrap();

                let mut rest = Vec::new();
                reader.read_to_end(&mut rest).await.unwrap();
                assert_eq!(rest, b"89");
            });
        }
    }
}
