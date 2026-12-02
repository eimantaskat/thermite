#[cfg(feature = "multipart")]
use std::sync::Arc;

#[cfg(feature = "multipart")]
use bytes::Bytes;
#[cfg(feature = "multipart")]
use http::HeaderMap;
#[cfg(feature = "multipart")]
use serde_json::Map;
use serde_json::Value;

/// A file part of a multipart body, kept in memory.
#[cfg(feature = "multipart")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedFile {
    filename: String,
    content_type: Option<String>,
    headers: HeaderMap,
    content: Bytes,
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
        content: Bytes,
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

    /// The file's bytes.
    #[must_use]
    pub fn content(&self) -> &Bytes {
        &self.content
    }

    /// The file's bytes, taken out of the file.
    #[must_use]
    pub fn into_content(self) -> Bytes {
        self.content
    }

    /// The file's size in bytes.
    #[must_use]
    pub fn size(&self) -> usize {
        self.content.len()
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
    fn file(filename: &str) -> UploadedFile {
        UploadedFile::new(
            filename.to_owned(),
            Some("text/plain".to_owned()),
            HeaderMap::new(),
            Bytes::from_static(b"hello"),
        )
    }

    #[cfg(feature = "multipart")]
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

    #[cfg(feature = "multipart")]
    #[test]
    fn finds_no_file_for_anything_but_a_marker_of_one() {
        let files = UploadedFiles::new(vec![file("a.txt")]);
        for value in [
            json!("a.txt"),
            json!({}),
            json!({"index": "0"}),
            json!({"index": 1}),
        ] {
            assert_eq!(files.find(&value), None, "{value}");
        }
        assert!(UploadedFiles::new(Vec::new()).is_empty());
    }

    #[cfg(feature = "multipart")]
    #[test]
    fn gives_out_what_the_part_held() {
        let file = file("a.txt");
        assert_eq!(file.filename(), "a.txt");
        assert_eq!(file.content_type(), Some("text/plain"));
        assert!(file.headers().is_empty());
        assert_eq!(file.content(), &Bytes::from_static(b"hello"));
        assert_eq!(file.size(), 5);
        assert_eq!(file.into_content(), Bytes::from_static(b"hello"));
    }
}
