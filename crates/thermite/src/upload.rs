use std::cell::RefCell;
use std::io;

use bytes::Bytes;
use http::HeaderMap;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use thermite_core::{Schema, UploadReader, UploadedFile, UploadedFiles, Value};

use crate::model::ToSchema;

/// FastAPI's `UploadFile`: a file part of a multipart form, kept in memory or, once the form is past its memory limit, in a temporary file.
///
/// It is a field of a [`Form`](crate::Form) model. The form is read whole before the handler
/// runs, so its files are all there; a file is read with [`bytes`](Self::bytes) or, a piece at
/// a time, with [`reader`](Self::reader). A clone shares the file, whose temporary file is
/// deleted once the last clone is dropped.
#[derive(Debug, Clone)]
pub struct UploadFile(UploadedFile);

impl UploadFile {
    /// The file's name, as the client sent it.
    #[must_use]
    pub fn filename(&self) -> &str {
        self.0.filename()
    }

    /// The part's `Content-Type`, if it had one.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.0.content_type()
    }

    /// The part's headers.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        self.0.headers()
    }

    /// The file's size in bytes.
    #[must_use]
    pub fn size(&self) -> usize {
        self.0.size()
    }

    /// The file's bytes when it is kept in memory, or `None` when it is in a temporary file.
    #[must_use]
    pub fn in_memory(&self) -> Option<&Bytes> {
        self.0.in_memory()
    }

    /// The file's bytes, like FastAPI's `await file.read()`, read whole into memory if they are in a temporary file.
    ///
    /// # Errors
    ///
    /// Returns the error reading the temporary file failed with.
    pub async fn bytes(&self) -> io::Result<Bytes> {
        self.0.bytes().await
    }

    /// A reader of the file from its start, with a position of its own, for reading it a piece at a time.
    ///
    /// ```
    /// use thermite::UploadFile;
    /// use tokio::io::AsyncReadExt;
    ///
    /// async fn first_bytes(file: &UploadFile) -> std::io::Result<Vec<u8>> {
    ///     let mut start = vec![0; file.size().min(16)];
    ///     file.reader().read_exact(&mut start).await?;
    ///     Ok(start)
    /// }
    /// ```
    #[must_use]
    pub fn reader(&self) -> UploadReader {
        self.0.reader()
    }
}

impl ToSchema for UploadFile {
    fn schema() -> Schema {
        Schema::file()
    }
}

thread_local! {
    static FILES: RefCell<Option<UploadedFiles>> = const { RefCell::new(None) };
}

// serde hands a type nothing but the value, so the files a form's markers stand for are lent to it on this thread
pub(crate) fn reading_files<R>(files: &UploadedFiles, read: impl FnOnce() -> R) -> R {
    if files.is_empty() {
        return read();
    }
    let _lent = Lent::start(files.clone());
    read()
}

struct Lent {
    previous: Option<UploadedFiles>,
}

impl Lent {
    fn start(files: UploadedFiles) -> Self {
        Self {
            previous: FILES.with_borrow_mut(|lent| lent.replace(files)),
        }
    }
}

// given back even when deserializing panics, so no request's files stay on the thread
impl Drop for Lent {
    fn drop(&mut self) {
        let previous = self.previous.take();
        FILES.with_borrow_mut(|lent| *lent = previous);
    }
}

impl<'de> Deserialize<'de> for UploadFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let marker = Value::deserialize(deserializer)?;
        FILES
            .with_borrow(|files| files.as_ref()?.find(&marker).cloned())
            .map(Self)
            .ok_or_else(|| D::Error::custom("an UploadFile is read only from a form's files"))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn is_read_only_from_the_files_a_form_lends() {
        let marker = json!({"filename": "a.txt", "content_type": null, "size": 0, "index": 0});

        let outside = UploadFile::deserialize(&marker);
        let unlent = reading_files(&UploadedFiles::default(), || {
            UploadFile::deserialize(&marker)
        });

        assert!(outside.is_err());
        assert!(unlent.is_err());
        assert_eq!(UploadFile::schema(), Schema::file());
    }
}
