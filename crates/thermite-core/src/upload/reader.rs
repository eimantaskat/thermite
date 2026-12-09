use std::future::Future;
use std::io::{self, SeekFrom};
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes};
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tokio::task::JoinHandle;

use super::Content;

// read from a file on disk in pieces this large, each on a blocking thread
const READ_SIZE: usize = 64 * 1024;

/// Reads an [`UploadedFile`](crate::UploadedFile) from its start, with a position of its own, like FastAPI's `await file.read(size)` and `await file.seek(offset)`.
///
/// It implements tokio's `AsyncRead` and `AsyncSeek`, so `AsyncReadExt` and `AsyncSeekExt`
/// read and seek it, and `tokio::io::copy` writes it elsewhere. A position past the end reads
/// nothing.
#[derive(Debug)]
pub struct UploadReader {
    content: Content,
    position: u64,
    state: State,
}

#[derive(Debug)]
enum State {
    // the bytes read ahead from disk, starting at the position
    Ahead(Bytes),
    Reading(JoinHandle<io::Result<Bytes>>),
}

impl UploadReader {
    pub(crate) fn new(content: Content) -> Self {
        Self {
            content,
            position: 0,
            state: State::Ahead(Bytes::new()),
        }
    }

    fn remaining(&self) -> usize {
        let length = self.content.len() as u64;
        usize::try_from(length.saturating_sub(self.position)).unwrap_or(usize::MAX)
    }

    fn advance(&mut self, read: usize) {
        self.position += read as u64;
    }
}

impl AsyncRead for UploadReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let reader = self.get_mut();
        loop {
            let wanted = buffer.remaining().min(reader.remaining());
            if wanted == 0 {
                return Poll::Ready(Ok(()));
            }
            match (&reader.content, &mut reader.state) {
                (Content::Memory(bytes), _) => {
                    let start = usize::try_from(reader.position).unwrap_or(usize::MAX);
                    buffer.put_slice(&bytes[start..start + wanted]);
                    reader.advance(wanted);
                    return Poll::Ready(Ok(()));
                }
                (_, State::Ahead(ahead)) if !ahead.is_empty() => {
                    let read = wanted.min(ahead.len());
                    buffer.put_slice(&ahead[..read]);
                    ahead.advance(read);
                    reader.advance(read);
                    return Poll::Ready(Ok(()));
                }
                (Content::Disk { file, offset, .. }, State::Ahead(_)) => {
                    let (file, start) = (file.clone(), offset + reader.position);
                    let length = reader.remaining().min(READ_SIZE);
                    reader.state = State::Reading(tokio::task::spawn_blocking(move || {
                        file.read_range(start, length)
                    }));
                }
                (Content::Disk { .. }, State::Reading(reading)) => {
                    let read = ready!(Pin::new(reading).poll(cx));
                    match read.map_err(io::Error::other).and_then(|read| read) {
                        Ok(ahead) => reader.state = State::Ahead(ahead),
                        Err(error) => {
                            reader.state = State::Ahead(Bytes::new());
                            return Poll::Ready(Err(error));
                        }
                    }
                }
            }
        }
    }
}

impl AsyncSeek for UploadReader {
    fn start_seek(self: Pin<&mut Self>, position: SeekFrom) -> io::Result<()> {
        let reader = self.get_mut();
        let (base, offset) = match position {
            SeekFrom::Start(position) => (position, 0),
            SeekFrom::End(offset) => (reader.content.len() as u64, offset),
            SeekFrom::Current(offset) => (reader.position, offset),
        };
        reader.position = base.checked_add_signed(offset).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a position before the start of the file",
            )
        })?;
        // a read under way is left to finish on its own, its bytes no longer wanted
        reader.state = State::Ahead(Bytes::new());
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<u64>> {
        Poll::Ready(Ok(self.position))
    }
}
