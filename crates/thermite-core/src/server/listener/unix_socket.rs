use std::fs::{Metadata, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tokio::net::{UnixListener, UnixStream};

use crate::server::error::ServerError;

// the permission bits a socket file may be given, read, write and execute for its owner, group and others
const PERMISSION_BITS: u32 = 0o777;

// a Unix socket listened on, and the file the server made for it, which it removes when it stops or is dropped
#[derive(Debug)]
pub(in crate::server) struct UnixSocket {
    listener: UnixListener,
    path: Option<PathBuf>,
    made: Option<FileIdentity>,
}

// what tells the socket file the server made from one put at its path later, even with its inode reused
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    // the birth time, where the file system keeps one; not ctime, which a chmod changes
    created: Option<SystemTime>,
    socket: bool,
}

impl FileIdentity {
    fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            created: metadata.created().ok(),
            socket: metadata.file_type().is_socket(),
        }
    }

    // the path itself, not what a link there points to
    async fn of(path: &Path) -> io::Result<Self> {
        let metadata = tokio::fs::symlink_metadata(path).await?;
        Ok(Self::from_metadata(&metadata))
    }

    fn of_blocking(path: &Path) -> io::Result<Self> {
        let metadata = std::fs::symlink_metadata(path)?;
        Ok(Self::from_metadata(&metadata))
    }
}

impl UnixSocket {
    // binding fails for a path that exists, a socket left by a server that didn't stop included
    pub(in crate::server) async fn bind(path: &Path, mode: u32) -> Result<Self, ServerError> {
        let failed = |source| ServerError::Bind {
            address: path.display().to_string(),
            source,
        };
        if mode & !PERMISSION_BITS != 0 {
            return Err(ServerError::SocketPermissions { mode });
        }
        // the file is removed by this path later, which a change of working directory would move
        let path = std::path::absolute(path).map_err(failed)?;
        let listener = UnixListener::bind(&path).map_err(failed)?;
        let identity = match made_with(&path, mode).await {
            Ok(identity) => identity,
            Err(error) => {
                // what is at the path is the file just bound, but for the moment between the two calls, which the restricted directory covers
                if let Err(error) = tokio::fs::remove_file(&path).await {
                    tracing::warn!(%error, path = %path.display(), "failed to remove the socket file");
                }
                return Err(failed(error));
            }
        };
        Ok(Self {
            listener,
            path: Some(path),
            made: Some(identity),
        })
    }

    // the file of a listener made elsewhere is left to what made it
    pub(in crate::server) fn from_std(
        listener: std::os::unix::net::UnixListener,
    ) -> Result<Self, ServerError> {
        listener
            .set_nonblocking(true)
            .map_err(ServerError::Listener)?;
        let listener = UnixListener::from_std(listener).map_err(ServerError::Listener)?;
        let path = listener
            .local_addr()
            .map_err(ServerError::Listener)?
            .as_pathname()
            .map(Path::to_owned);
        Ok(Self {
            listener,
            path,
            made: None,
        })
    }

    pub(in crate::server) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub(in crate::server) async fn accept(&self) -> io::Result<UnixStream> {
        let (stream, _) = self.listener.accept().await?;
        Ok(stream)
    }

    // removes the file without blocking a thread of the runtime, so dropping the socket afterwards has nothing left to do
    pub(in crate::server) async fn close(mut self) {
        let (Some(path), Some(made)) = (self.path.as_deref(), self.made.take()) else {
            return;
        };
        let found = FileIdentity::of(path).await;
        if let Some(path) = removable(path, made, found)
            && let Err(error) = tokio::fs::remove_file(path).await
        {
            removal_failed(path, &error);
        }
    }
}

// the socket's permissions, set before anyone outside the restricted directory could connect, and what the file is
async fn made_with(path: &Path, mode: u32) -> io::Result<FileIdentity> {
    tokio::fs::set_permissions(path, Permissions::from_mode(mode)).await?;
    FileIdentity::of(path).await
}

// the path when what is found there is still the socket file the server made
fn removable(path: &Path, made: FileIdentity, found: io::Result<FileIdentity>) -> Option<&Path> {
    match found {
        Ok(found) if found == made => Some(path),
        Ok(_) => {
            tracing::warn!(
                path = %path.display(),
                "left the socket's path alone, as another file has taken its place"
            );
            None
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            tracing::debug!(path = %path.display(), "the socket file was already gone");
            None
        }
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "failed to check the socket file, so it is left in place and the next start will refuse its path");
            None
        }
    }
}

fn removal_failed(path: &Path, error: &io::Error) {
    tracing::warn!(%error, path = %path.display(), "failed to remove the socket file, so the next start will refuse its path");
}

impl Drop for UnixSocket {
    // a server dropped without a graceful shutdown, or a serve task aborted, still removes its file
    fn drop(&mut self) {
        let (Some(path), Some(made)) = (self.path.as_deref(), self.made.take()) else {
            return;
        };
        // blocking here is one stat and one unlink of a local file, as a server stops
        let found = FileIdentity::of_blocking(path);
        if let Some(path) = removable(path, made, found)
            && let Err(error) = std::fs::remove_file(path)
        {
            removal_failed(path, &error);
        }
    }
}
