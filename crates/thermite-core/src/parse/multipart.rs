use std::future::ready;
use std::mem;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use bytes::{Bytes, BytesMut};
use futures_util::stream::{self, Stream, StreamExt};
use http::header::CONTENT_TYPE;

use super::decode_latin1;
use super::error::{InputError, TextPart};
use super::limits::InputLimits;
use crate::request_body::{BodyChunks, BodyRefusal};
use crate::upload::{Content, FileStore, UploadedFile};

#[derive(Debug, Clone)]
pub(crate) enum PartValue {
    Text(String),
    File(UploadedFile),
}

// why a multipart body was not read: its own content, or the body or disk beneath it
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum MultipartError {
    #[error(transparent)]
    Input(InputError),
    #[error(transparent)]
    Body(BodyRefusal),
}

impl From<InputError> for MultipartError {
    fn from(error: InputError) -> Self {
        Self::Input(error)
    }
}

impl From<BodyRefusal> for MultipartError {
    fn from(refusal: BodyRefusal) -> Self {
        Self::Body(refusal)
    }
}

// read part by part as the body arrives; files past the memory limit go to `store`, or are refused without one
pub(crate) async fn parse_multipart<Store: FileStore + Send>(
    mut chunks: BodyChunks,
    boundary: Option<&str>,
    limits: &InputLimits,
    store: Option<Store>,
) -> Result<Vec<(String, PartValue)>, MultipartError> {
    // like Starlette, an empty body is an empty form, whatever else is wrong with the request
    let first = loop {
        match chunks.next().await.transpose()? {
            None => return Ok(Vec::new()),
            Some(chunk) if chunk.is_empty() => {}
            Some(chunk) => break chunk,
        }
    };
    let read = read_parts(first, &mut chunks, boundary, limits, store).await;
    if read.is_err() {
        // the rest is read and dropped, within the body's limit and timeout, so the client is sent the answer rather than a reset connection
        while let Some(Ok(_)) = chunks.next().await {}
    }
    read
}

async fn read_parts<Store: FileStore + Send>(
    first: Bytes,
    chunks: &mut BodyChunks,
    boundary: Option<&str>,
    limits: &InputLimits,
    store: Option<Store>,
) -> Result<Vec<(String, PartValue)>, MultipartError> {
    let boundary = boundary.ok_or(InputError::MissingBoundary)?;
    let unread = Arc::new(AtomicUsize::new(0));
    let body = Measured {
        chunks: stream::once(ready(Ok(first))).chain(chunks),
        rest: None,
        unread: Arc::clone(&unread),
        limit: limits.part_header_size_limit(),
        handed: false,
    };
    let mut multipart = multer::Multipart::new(body, boundary);
    let mut reading = Reading {
        limits,
        unread,
        memory: Memory::new(limits.file_memory_limit()),
        store,
    };
    let mut parts = Vec::new();
    let (mut files, mut fields) = (0, 0);
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|error| invalid(&error))?
    {
        reading.handed_out();
        let name = field.name().ok_or(InputError::MissingName)?.to_owned();
        let value = if let Some(filename) = field.file_name().map(str::to_owned) {
            files += 1;
            if files > limits.file_limit() {
                return Err(InputError::TooManyFiles(limits.file_limit()).into());
            }
            let headers = field.headers().clone();
            let content = reading.file(&mut field).await?;
            let content_type = headers
                .get(CONTENT_TYPE)
                .map(|value| decode_latin1(value.as_bytes()).into_owned());
            PartValue::File(UploadedFile::new(filename, content_type, headers, content))
        } else {
            fields += 1;
            if fields > limits.form_field_limit() {
                return Err(InputError::TooManyFields(limits.form_field_limit()).into());
            }
            PartValue::Text(reading.text(&mut field).await?)
        };
        parts.push((name, value));
    }
    if let Some(store) = reading.store {
        store.finish().await?;
    }
    Ok(parts)
}

// the body as multer reads it, handed over in pieces so it never takes in more than the limit before it hands out a part or any of its content
struct Measured<Chunks> {
    chunks: Chunks,
    // what is left of a chunk larger than the parser could take at once
    rest: Option<Bytes>,
    unread: Arc<AtomicUsize>,
    limit: usize,
    // a piece was just handed to multer, which must look at it before it takes another
    handed: bool,
}

impl<Chunks> Stream for Measured<Chunks>
where
    Chunks: Stream<Item = Result<Bytes, BodyRefusal>> + Unpin,
{
    type Item = Result<Bytes, MultipartError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // multer takes every chunk that is ready before it looks at any, which would leave the limit unchecked until it had them all
        if mem::take(&mut self.handed) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let allowed = self
            .limit
            .saturating_sub(self.unread.load(Ordering::Relaxed));
        if allowed == 0 {
            return Poll::Ready(Some(
                Err(InputError::PartHeadersTooLarge(self.limit).into()),
            ));
        }
        let mut chunk = match self.rest.take() {
            Some(rest) => rest,
            None => match self.chunks.poll_next_unpin(cx) {
                Poll::Ready(Some(Ok(chunk))) => chunk,
                Poll::Ready(Some(Err(refusal))) => return Poll::Ready(Some(Err(refusal.into()))),
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            },
        };
        if chunk.len() > allowed {
            self.rest = Some(chunk.split_off(allowed));
        }
        self.unread.fetch_add(chunk.len(), Ordering::Relaxed);
        self.handed = true;
        Poll::Ready(Some(Ok(chunk)))
    }
}

struct Reading<'a, Store> {
    limits: &'a InputLimits,
    unread: Arc<AtomicUsize>,
    memory: Memory,
    store: Option<Store>,
}

impl<Store: FileStore + Send> Reading<'_, Store> {
    // multer gave out a part or some of its content, so what it took in so far was more than headers
    fn handed_out(&self) {
        self.unread.store(0, Ordering::Relaxed);
    }

    // bounded like an urlencoded value, by its own size, never by the memory the files take
    async fn text(&mut self, field: &mut multer::Field<'_>) -> Result<String, MultipartError> {
        let limit = self.limits.field_size_limit();
        let mut text = BytesMut::new();
        while let Some(chunk) = field.chunk().await.map_err(|error| invalid(&error))? {
            self.handed_out();
            if text.len() + chunk.len() > limit {
                return Err(InputError::FieldTooLarge(limit).into());
            }
            text.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8(text.into()).map_err(|_| InputError::InvalidUtf8(TextPart::Form))?)
    }

    async fn file(&mut self, field: &mut multer::Field<'_>) -> Result<Content, MultipartError> {
        let limit = self.limits.file_size_limit();
        let mut size = 0;
        let mut held = BytesMut::new();
        let mut on_disk = false;
        while let Some(chunk) = field.chunk().await.map_err(|error| invalid(&error))? {
            self.handed_out();
            size += chunk.len();
            if size > limit {
                return Err(InputError::FileTooLarge(limit).into());
            }
            if on_disk {
                self.kept()?.write(&chunk).await?;
            } else if self.memory.take(chunk.len()).is_ok() {
                held.extend_from_slice(&chunk);
            } else {
                // past the memory limit the file moves to disk, what it held included
                let store = self.kept()?;
                store.write(&held).await?;
                store.write(&chunk).await?;
                self.memory.give_back(held.len());
                held.clear();
                on_disk = true;
            }
        }
        Ok(if on_disk {
            self.kept()?.end_file(size)
        } else {
            Content::Memory(held.freeze())
        })
    }

    // where files that don't fit in memory go, or the refusal of one for a route that takes none
    fn kept(&mut self) -> Result<&mut Store, MultipartError> {
        let too_large = self.memory.too_large();
        self.store.as_mut().ok_or(too_large)
    }
}

// what the files of the form hold in memory, against its limit
struct Memory {
    limit: Option<usize>,
    held: usize,
}

impl Memory {
    const fn new(limit: Option<usize>) -> Self {
        Self { limit, held: 0 }
    }

    fn take(&mut self, bytes: usize) -> Result<(), MultipartError> {
        let held = self.held + bytes;
        match self.limit {
            Some(limit) if held > limit => Err(self.too_large()),
            _ => {
                self.held = held;
                Ok(())
            }
        }
    }

    fn give_back(&mut self, bytes: usize) {
        self.held -= bytes;
    }

    fn too_large(&self) -> MultipartError {
        InputError::FilesTooLarge(self.limit.unwrap_or_default()).into()
    }
}

fn invalid(error: &multer::Error) -> MultipartError {
    // a refusal from the body beneath, or of its part headers, answers as it would anywhere
    if let multer::Error::StreamReadFailed(source) = error
        && let Some(refusal) = source.downcast_ref::<MultipartError>()
    {
        return *refusal;
    }
    // the client gets Starlette's message, the log what multer found
    tracing::debug!(%error, "invalid multipart body");
    MultipartError::Input(InputError::InvalidMultipart)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use proptest::prelude::*;

    use super::*;
    use crate::upload::temp_file::tests::TestDirectory;
    use crate::upload::{SpoolStore, Uploads};

    type Parsed = Result<Vec<(String, PartValue)>, MultipartError>;

    const BOUNDARY: &str = "XyZ";
    const MIB: usize = 1024 * 1024;

    // files compared by name and bytes in memory, which is all these tests send
    impl PartialEq for PartValue {
        fn eq(&self, other: &Self) -> bool {
            match (self, other) {
                (Self::Text(text), Self::Text(other)) => text == other,
                (Self::File(file), Self::File(other)) => {
                    file.filename() == other.filename() && file.in_memory() == other.in_memory()
                }
                _ => false,
            }
        }
    }

    fn body(parts: &[(&[&str], &[u8])]) -> Bytes {
        let mut body = Vec::new();
        for (headers, content) in parts {
            body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
            for header in *headers {
                body.extend_from_slice(format!("{header}\r\n").as_bytes());
            }
            body.extend_from_slice(b"\r\n");
            body.extend_from_slice(content);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        Bytes::from(body)
    }

    fn text(name: &str) -> String {
        format!("Content-Disposition: form-data; name=\"{name}\"")
    }

    fn file(name: &str, filename: &str) -> String {
        format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"")
    }

    fn as_text(value: &PartValue) -> Option<&str> {
        match value {
            PartValue::Text(text) => Some(text),
            PartValue::File(_) => None,
        }
    }

    fn as_file(value: &PartValue) -> Option<&UploadedFile> {
        match value {
            PartValue::File(file) => Some(file),
            PartValue::Text(_) => None,
        }
    }

    fn in_memory(value: &PartValue) -> &[u8] {
        as_file(value).unwrap().in_memory().unwrap()
    }

    // the parser waits between chunks, so even a body that is all there needs a runtime
    fn block_on(reading: impl Future<Output = Parsed>) -> Parsed {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(reading)
    }

    fn without_store(chunks: BodyChunks, boundary: Option<&str>, limits: &InputLimits) -> Parsed {
        block_on(parse_multipart(
            chunks,
            boundary,
            limits,
            None::<SpoolStore<'_>>,
        ))
    }

    fn read_now(body: Bytes, chunk_size: usize, limits: &InputLimits) -> Parsed {
        without_store(
            BodyChunks::from_bytes(body, chunk_size),
            Some(BOUNDARY),
            limits,
        )
    }

    fn parse(parts: &[(&[&str], &[u8])]) -> Result<Vec<(String, PartValue)>, MultipartError> {
        parse_with(parts, &InputLimits::default())
    }

    fn parse_with(
        parts: &[(&[&str], &[u8])],
        limits: &InputLimits,
    ) -> Result<Vec<(String, PartValue)>, MultipartError> {
        read_now(body(parts), usize::MAX, limits)
    }

    fn refused(error: InputError) -> Result<Vec<(String, PartValue)>, MultipartError> {
        Err(MultipartError::Input(error))
    }

    fn uploads_in(directory: &TestDirectory, disk_limit: Option<u64>) -> Uploads {
        let mut uploads = Uploads::default();
        uploads.set_directory(directory.path().to_owned());
        uploads.set_disk_limit(disk_limit);
        uploads
    }

    async fn spill(
        parts: &[(&[&str], &[u8])],
        limits: &InputLimits,
        uploads: &Uploads,
    ) -> Result<Vec<(String, PartValue)>, MultipartError> {
        let chunks = BodyChunks::from_bytes(body(parts), 1000);
        parse_multipart(
            chunks,
            Some(BOUNDARY),
            limits,
            Some(SpoolStore::new(uploads)),
        )
        .await
    }

    #[test]
    fn reads_text_fields_and_files_in_order() {
        let (title, upload) = (text("title"), file("file", "a.txt"));
        let parts = parse(&[
            (&[&title], b"hello"),
            (
                &[&upload, "Content-Type: text/plain", "X-Custom: 1"],
                b"line\r\nmore",
            ),
        ])
        .unwrap();

        assert_eq!(parts[0].0, "title");
        assert_eq!(as_text(&parts[0].1), Some("hello"));
        assert_eq!(parts[1].0, "file");
        let file = as_file(&parts[1].1).unwrap();
        assert_eq!(file.filename(), "a.txt");
        assert_eq!(file.content_type(), Some("text/plain"));
        assert_eq!(file.headers()["x-custom"], "1");
        assert_eq!(in_memory(&parts[1].1), b"line\r\nmore");
    }

    #[test]
    fn a_file_without_a_content_type_has_none() {
        let upload = file("file", "a.bin");
        let parts = parse(&[(&[&upload], b"x")]).unwrap();
        assert_eq!(as_file(&parts[0].1).unwrap().content_type(), None);
    }

    #[test]
    fn reads_text_as_utf8_and_refuses_text_that_is_not() {
        let name = text("name");
        let parts = parse(&[(&[&name], "žė".as_bytes())]).unwrap();
        assert_eq!(as_text(&parts[0].1), Some("žė"));
        assert_eq!(
            parse(&[(&[&name], "a".as_bytes()), (&[&name], b"\xff\xfe")]),
            refused(InputError::InvalidUtf8(TextPart::Form))
        );
    }

    #[test]
    fn keeps_a_file_that_is_not_utf8_as_it_was_sent() {
        let upload = file("file", "a.bin");
        let parts = parse(&[(&[&upload], b"\xff\xfe")]).unwrap();
        assert_eq!(in_memory(&parts[0].1), b"\xff\xfe");
    }

    #[test]
    fn an_empty_body_is_an_empty_form_even_without_a_boundary() {
        let empty = BodyChunks::new(stream::iter([Ok(Bytes::new()), Ok(Bytes::new())]));
        let limits = InputLimits::default();

        assert_eq!(without_store(empty, None, &limits), Ok(Vec::new()));
        assert_eq!(read_now(Bytes::new(), 1, &limits), Ok(Vec::new()));
    }

    #[test]
    fn refuses_a_body_without_a_boundary() {
        let name = text("name");
        let chunks = BodyChunks::from_bytes(body(&[(&[&name], b"n")]), 10);

        let read = without_store(chunks, None, &InputLimits::default());

        assert_eq!(read, refused(InputError::MissingBoundary));
    }

    #[test]
    fn reads_the_rest_of_a_body_it_refuses() {
        let unnamed = body(&[(&["X-A: 1"], b"v"), (&[&text("name")], &[b'n'; 100])]);
        let total = unnamed.len();
        let read = Arc::new(AtomicUsize::new(0));
        let counted = {
            let read = Arc::clone(&read);
            BodyChunks::from_bytes(unnamed, 10).inspect(move |chunk| {
                if let Ok(chunk) = chunk {
                    read.fetch_add(chunk.len(), Ordering::Relaxed);
                }
            })
        };

        let parsed = without_store(
            BodyChunks::new(counted),
            Some(BOUNDARY),
            &InputLimits::default(),
        );

        assert_eq!(parsed, refused(InputError::MissingName));
        assert_eq!(read.load(Ordering::Relaxed), total);
    }

    // the bytes up to and including the blank line ending the first part's headers
    fn through_first_headers(body: &[u8]) -> usize {
        body.windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap()
            + 4
    }

    fn with_part_headers(limit: usize) -> InputLimits {
        InputLimits::default().with_part_header_size_limit(limit)
    }

    #[test]
    fn refuses_part_headers_one_byte_past_their_limit_however_the_body_arrives() {
        let long = format!("X-Long: {}", "h".repeat(200));
        let sent = body(&[
            (&[&text("name"), &long], b"value"),
            (&[&text("other")], b"v"),
        ]);
        let headers = through_first_headers(&sent);
        for chunk_size in [1, 7, 64, usize::MAX] {
            let at_limit = read_now(sent.clone(), chunk_size, &with_part_headers(headers));
            let past_limit = read_now(sent.clone(), chunk_size, &with_part_headers(headers - 1));

            assert_eq!(at_limit.unwrap().len(), 2, "{chunk_size}");
            assert_eq!(
                past_limit,
                refused(InputError::PartHeadersTooLarge(headers - 1)),
                "{chunk_size}"
            );
        }
    }

    #[test]
    fn counts_the_preamble_with_the_first_parts_headers() {
        let form = body(&[(&[&text("name")], b"value")]);
        let sent = Bytes::from([&[b'p'; 300][..], b"\r\n", &form].concat());
        let headers = through_first_headers(&sent);
        for chunk_size in [1, 50, usize::MAX] {
            assert!(read_now(sent.clone(), chunk_size, &with_part_headers(headers)).is_ok());
            assert_eq!(
                read_now(sent.clone(), chunk_size, &with_part_headers(headers - 1)),
                refused(InputError::PartHeadersTooLarge(headers - 1)),
                "{chunk_size}"
            );
        }
    }

    #[test]
    fn counts_none_of_a_parts_content_against_the_part_header_limit() {
        let (name, upload) = (text("name"), file("file", "a"));
        let sent = body(&[(&[&upload], &[b'f'; 5000]), (&[&name], &[b't'; 5000])]);
        let limits = with_part_headers(200).with_file_size_limit(5000);
        for chunk_size in [1, 100, usize::MAX] {
            assert_eq!(
                read_now(sent.clone(), chunk_size, &limits).unwrap().len(),
                2
            );
        }
    }

    #[test]
    fn refuses_with_16_kib_of_part_headers_by_default() {
        let long = format!("X-Long: {}", "h".repeat(16 * 1024));
        let sent = body(&[(&[&text("name"), &long], b"value")]);

        assert_eq!(
            read_now(sent, 1000, &InputLimits::default()),
            refused(InputError::PartHeadersTooLarge(16 * 1024))
        );
    }

    #[test]
    fn reads_a_body_that_arrives_a_chunk_at_a_time_with_waits_between() {
        let (name, upload) = (text("name"), file("file", "a.bin"));
        let sent = body(&[(&[&name], b"title"), (&[&upload], &[b'f'; 3000])]);
        let pieces: Vec<Bytes> = (0..sent.len())
            .step_by(3)
            .map(|start| sent.slice(start..sent.len().min(start + 3)))
            .collect();
        let arriving = stream::iter(pieces).then(|piece| async move {
            tokio::task::yield_now().await;
            Ok(piece)
        });

        let read = without_store(
            BodyChunks::new(arriving),
            Some(BOUNDARY),
            &InputLimits::default(),
        );

        assert_eq!(
            read,
            parse(&[(&[&name], b"title"), (&[&upload], &[b'f'; 3000])])
        );
    }

    #[test]
    fn refuses_a_part_without_a_name() {
        for headers in [&["X-A: 1"][..], &["Content-Disposition: form-data"][..]] {
            assert_eq!(parse(&[(headers, b"v")]), refused(InputError::MissingName));
        }
    }

    #[test]
    fn refuses_a_body_that_is_not_multipart() {
        let name = text("name");
        let truncated = body(&[(&[&name], b"n")]).slice(..20);
        for body in [Bytes::from_static(b"garbage"), truncated] {
            assert_eq!(
                read_now(body.clone(), 7, &InputLimits::default()),
                refused(InputError::InvalidMultipart),
                "{body:?}"
            );
        }
    }

    #[test]
    fn answers_a_refusal_of_the_body_beneath_as_that_refusal() {
        let name = text("name");
        let whole = body(&[(&[&name], b"value")]);
        for (at, refusal) in [(0, BodyRefusal::TooLarge), (30, BodyRefusal::TimedOut)] {
            let chunks =
                BodyChunks::new(stream::iter([Ok(whole.slice(..at.max(1))), Err(refusal)]));

            let read = without_store(chunks, Some(BOUNDARY), &InputLimits::default());

            assert_eq!(read.unwrap_err(), MultipartError::Body(refusal));
        }
        let refused_first = BodyChunks::new(stream::iter([Err(BodyRefusal::Unreadable)]));
        let read = without_store(refused_first, None, &InputLimits::default());
        assert_eq!(
            read.unwrap_err(),
            MultipartError::Body(BodyRefusal::Unreadable)
        );
    }

    #[test]
    fn allows_as_many_files_and_fields_as_starlette_by_default() {
        let (name, upload) = (text("name"), file("file", "a"));
        let (name, upload) = ([name.as_str()], [upload.as_str()]);
        let mut parts: Vec<(&[&str], &[u8])> = vec![(&name, b"n"); 1000];
        parts.extend(vec![(&upload[..], &b""[..]); 1000]);
        assert_eq!(parse(&parts).unwrap().len(), 2000);

        parts.push((&name, b"n"));
        assert_eq!(parse(&parts), refused(InputError::TooManyFields(1000)));
        parts.pop();
        parts.push((&upload, b""));
        assert_eq!(parse(&parts), refused(InputError::TooManyFiles(1000)));
    }

    #[test]
    fn counts_fields_and_files_apart_up_to_their_limits() {
        let limits = InputLimits::default()
            .with_form_field_limit(2)
            .with_file_limit(1);
        let (name, upload) = (text("name"), file("file", "a"));
        let (name, upload) = ([name.as_str()], [upload.as_str()]);
        let mut parts: Vec<(&[&str], &[u8])> = vec![(&name, b"n"), (&upload, b""), (&name, b"n")];
        assert_eq!(parse_with(&parts, &limits).unwrap().len(), 3);

        parts.push((&name, b"n"));
        assert_eq!(
            parse_with(&parts, &limits),
            refused(InputError::TooManyFields(2))
        );
        parts.pop();
        parts.push((&upload, b""));
        assert_eq!(
            parse_with(&parts, &limits),
            refused(InputError::TooManyFiles(1))
        );
    }

    #[test]
    fn a_limit_of_zero_refuses_the_first_field_or_file() {
        let limits = InputLimits::default()
            .with_form_field_limit(0)
            .with_file_limit(0);
        let (name, upload) = (text("name"), file("file", "a"));
        assert_eq!(
            parse_with(&[(&[&name], b"")], &limits),
            refused(InputError::TooManyFields(0))
        );
        assert_eq!(
            parse_with(&[(&[&upload], b"")], &limits),
            refused(InputError::TooManyFiles(0))
        );
        assert_eq!(read_now(Bytes::new(), 1, &limits), Ok(Vec::new()));
    }

    #[test]
    fn limits_a_text_field_and_a_file_to_a_mebibyte_by_default() {
        let (name, upload) = (text("name"), file("file", "a"));
        let largest = vec![b'a'; MIB];
        let larger = vec![b'a'; MIB + 1];
        let in_memory = InputLimits::default().with_file_memory_limit(None);
        assert!(parse_with(&[(&[&name], &largest), (&[&upload], &largest)], &in_memory).is_ok());
        assert_eq!(
            parse(&[(&[&name], &larger)]),
            refused(InputError::FieldTooLarge(MIB))
        );
        assert_eq!(
            parse(&[(&[&upload], &larger)]),
            refused(InputError::FileTooLarge(MIB))
        );
    }

    #[test]
    fn limits_text_fields_and_files_each_to_their_own_size() {
        let limits = InputLimits::default()
            .with_field_size_limit(3)
            .with_file_size_limit(5);
        let (name, upload) = (text("name"), file("file", "a"));
        assert!(parse_with(&[(&[&name], b"abc"), (&[&upload], b"abcde")], &limits).is_ok());
        assert_eq!(
            parse_with(&[(&[&name], b"abcd")], &limits),
            refused(InputError::FieldTooLarge(3))
        );
        assert_eq!(
            parse_with(&[(&[&upload], b"abcdef")], &limits),
            refused(InputError::FileTooLarge(5))
        );
    }

    #[test]
    fn holds_files_in_memory_up_to_their_limit_and_refuses_one_byte_past_it_without_a_store() {
        let limits = InputLimits::default().with_file_memory_limit(6);
        let upload = file("file", "a");
        assert!(parse_with(&[(&[&upload], b"abc"), (&[&upload], b"def")], &limits).is_ok());
        // a route taking no files has nowhere else to keep one
        assert_eq!(
            parse_with(&[(&[&upload], b"abc"), (&[&upload], b"defg")], &limits),
            refused(InputError::FilesTooLarge(6))
        );
    }

    #[test]
    fn bounds_text_fields_by_their_own_size_never_by_the_files_memory_limit() {
        let limits = InputLimits::default()
            .with_file_memory_limit(3)
            .with_field_size_limit(5);
        let (name, upload) = (text("name"), file("file", "a"));

        let read = parse_with(
            &[
                (&[&name], b"abcde"),
                (&[&upload], b"abc"),
                (&[&name], b"fghij"),
            ],
            &limits,
        );

        assert_eq!(read.unwrap().len(), 3);
        assert_eq!(
            parse_with(&[(&[&upload], b"abc"), (&[&name], b"abcdef")], &limits),
            refused(InputError::FieldTooLarge(5))
        );
    }

    #[tokio::test]
    async fn writes_the_files_past_the_forms_memory_limit_to_one_temporary_file() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, None);
        let limits = InputLimits::default()
            .with_file_memory_limit(1500)
            .with_file_size_limit(10_000);
        let (name, upload) = (text("name"), file("file", "a"));
        let (small, large) = (vec![b's'; 1000], vec![b'l'; 3000]);

        let parts = spill(
            &[
                (&[&name], b"title"),
                (&[&upload], &small),
                (&[&upload], &large),
                (&[&upload], &large),
                (&[&upload], b"tiny"),
            ],
            &limits,
            &uploads,
        )
        .await
        .unwrap();

        let files: Vec<&UploadedFile> = parts
            .iter()
            .filter_map(|(_, value)| as_file(value))
            .collect();
        assert_eq!(files[0].in_memory().map(AsRef::as_ref), Some(&small[..]));
        assert_eq!(files[1].in_memory(), None);
        assert_eq!(files[1].bytes().await.unwrap(), large);
        assert_eq!(files[2].bytes().await.unwrap(), large);
        assert_eq!(files[3].in_memory().map(AsRef::as_ref), Some(&b"tiny"[..]));
        assert_eq!(uploads.directory(), directory.path());
        drop(parts);
        assert_eq!(directory.file_count(), 0);
    }

    #[tokio::test]
    async fn writes_every_file_to_disk_with_a_memory_limit_of_zero() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, None);
        let limits = InputLimits::default().with_file_memory_limit(0);
        let upload = file("file", "a");

        let parts = spill(
            &[(&[&upload], b"abc"), (&[&upload], b"")],
            &limits,
            &uploads,
        )
        .await
        .unwrap();

        let first = as_file(&parts[0].1).unwrap();
        assert_eq!(first.in_memory(), None);
        assert_eq!(first.bytes().await.unwrap(), "abc");
        assert_eq!(as_file(&parts[1].1).unwrap().size(), 0);
    }

    #[tokio::test]
    async fn refuses_a_file_past_the_disk_limit_and_frees_what_it_wrote() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, Some(3000));
        let limits = InputLimits::default()
            .with_file_memory_limit(0)
            .with_file_size_limit(10_000);
        let upload = file("file", "a");
        let (at_limit, past_limit) = (vec![b'a'; 3000], vec![b'a'; 3001]);

        let kept = spill(&[(&[&upload], &at_limit)], &limits, &uploads).await;
        let refused = spill(&[(&[&upload], &past_limit)], &limits, &uploads).await;

        assert_eq!(
            refused.unwrap_err(),
            MultipartError::Body(BodyRefusal::DiskFull)
        );
        drop(kept.unwrap());
        assert!(
            spill(&[(&[&upload], &at_limit)], &limits, &uploads)
                .await
                .is_ok()
        );
        assert_eq!(directory.file_count(), 0);
    }

    #[tokio::test]
    async fn refuses_a_file_past_its_size_while_it_arrives_and_deletes_it() {
        let directory = TestDirectory::new();
        let uploads = uploads_in(&directory, None);
        let limits = InputLimits::default()
            .with_file_memory_limit(10)
            .with_file_size_limit(5000);
        let upload = file("file", "a");

        let at_limit = spill(&[(&[&upload], &[1; 5000])], &limits, &uploads).await;
        let past_limit = spill(&[(&[&upload], &[1; 5001])], &limits, &uploads).await;

        assert_eq!(as_file(&at_limit.unwrap()[0].1).unwrap().size(), 5000);
        assert_eq!(
            past_limit.unwrap_err(),
            MultipartError::Input(InputError::FileTooLarge(5000))
        );
        assert_eq!(directory.file_count(), 0);
    }

    #[tokio::test]
    async fn fails_when_the_temporary_file_cannot_be_created() {
        let directory = TestDirectory::new();
        let mut uploads = Uploads::default();
        uploads.set_directory(directory.path().join("missing"));
        let limits = InputLimits::default().with_file_memory_limit(0);
        let upload = file("file", "a");

        let read = spill(&[(&[&upload], b"abc")], &limits, &uploads).await;

        assert_eq!(
            read.unwrap_err(),
            MultipartError::Body(BodyRefusal::DiskFailed)
        );
    }

    proptest! {
        #[test]
        fn reads_back_any_text_it_was_sent(values in proptest::collection::vec("[^\r]{0,40}", 0..8)) {
            let name = text("name");
            let headers = [name.as_str()];
            let parts: Vec<(&[&str], &[u8])> =
                values.iter().map(|value| (&headers[..], value.as_bytes())).collect();
            let read: Vec<String> = parse(&parts)
                .unwrap()
                .into_iter()
                .map(|(_, value)| as_text(&value).unwrap().to_owned())
                .collect();

            prop_assert_eq!(read, values);
        }

        #[test]
        fn reads_the_same_form_however_the_body_is_split(
            values in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..64), 1..6),
            chunk_size in 1_usize..80,
        ) {
            let (name, upload) = (text("name"), file("file", "a.bin"));
            let (name, upload) = ([name.as_str()], [upload.as_str()]);
            let parts: Vec<(&[&str], &[u8])> = values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    if index % 2 == 0 { (&upload[..], &value[..]) } else { (&name[..], &b"text"[..]) }
                })
                .collect();
            let whole = parse(&parts);
            let split = read_now(body(&parts), chunk_size, &InputLimits::default());

            prop_assert_eq!(whole, split);
        }

        #[test]
        fn reads_the_same_form_whatever_order_its_parts_are_sent_in(
            (parts, shuffled) in proptest::collection::vec((any::<bool>(), 0_usize..40), 1..8)
                .prop_flat_map(|parts| (Just(parts.clone()), Just(parts).prop_shuffle())),
        ) {
            let limits = InputLimits::default()
                .with_file_memory_limit(60)
                .with_field_size_limit(40)
                .with_file_size_limit(40);
            let read = |parts: &[(bool, usize)]| {
                let headers: Vec<String> = parts
                    .iter()
                    .enumerate()
                    .map(|(index, (is_file, size))| {
                        let name = format!("part-{is_file}-{size}-{index}");
                        if *is_file { file(&name, "a.bin") } else { text(&name) }
                    })
                    .collect();
                let headers: Vec<[&str; 1]> = headers.iter().map(|header| [header.as_str()]).collect();
                let contents: Vec<Vec<u8>> = parts.iter().map(|(_, size)| vec![b'x'; *size]).collect();
                let sent: Vec<(&[&str], &[u8])> = headers
                    .iter()
                    .zip(&contents)
                    .map(|(headers, content)| (&headers[..], &content[..]))
                    .collect();
                parse_with(&sent, &limits).map(|parts| {
                    let mut values: Vec<(bool, Vec<u8>)> = parts
                        .into_iter()
                        .map(|(_, value)| match value {
                            PartValue::Text(text) => (false, text.into_bytes()),
                            PartValue::File(file) => (true, file.in_memory().unwrap().to_vec()),
                        })
                        .collect();
                    values.sort();
                    values
                })
            };

            prop_assert_eq!(read(&parts), read(&shuffled));
        }

        #[test]
        fn never_panics_on_any_body(body in proptest::collection::vec(any::<u8>(), 0..256), chunk_size in 1_usize..64) {
            let _ = read_now(Bytes::from(body), chunk_size, &InputLimits::default());
        }
    }
}
