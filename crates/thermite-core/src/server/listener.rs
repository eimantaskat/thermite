#[cfg(unix)]
mod unix_socket;

use std::io;
use std::net::SocketAddr;

#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::net::{TcpListener, TcpStream};

use super::error::ServerError;
use crate::connection::Connection;
#[cfg(unix)]
use crate::connection::TrustedProxies;

#[cfg(unix)]
pub(super) use unix_socket::UnixSocket;

// what the server accepts connections on
#[derive(Debug)]
pub(super) enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(UnixSocket),
}

// an accepted connection, with what its requests are told about its two ends
pub(super) enum Accepted {
    Tcp(TcpStream, Connection),
    #[cfg(unix)]
    Unix(UnixStream, Connection),
}

impl Listener {
    // cancel safe, as each listener's accept is and nothing is awaited after it
    pub(super) async fn accept(&self) -> io::Result<Accepted> {
        match self {
            Self::Tcp(listener) => {
                let (stream, peer_address) = listener.accept().await?;
                // a second write before a read waits about 40 ms for the delayed ack on Linux
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::debug!(%error, "failed to turn off Nagle's algorithm");
                }
                // fails only for a socket already closed, which sends no request to read it
                let server_address = stream
                    .local_addr()
                    .unwrap_or(SocketAddr::from(([0, 0, 0, 0], 0)));
                Ok(Accepted::Tcp(
                    stream,
                    Connection::new(peer_address, server_address),
                ))
            }
            #[cfg(unix)]
            Self::Unix(socket) => {
                let stream = socket.accept().await?;
                Ok(Accepted::Unix(stream, Connection::unix_socket()))
            }
        }
    }

    pub(super) fn local_address(&self) -> Result<SocketAddr, ServerError> {
        match self {
            Self::Tcp(listener) => listener.local_addr().map_err(ServerError::LocalAddress),
            #[cfg(unix)]
            Self::Unix(_) => Err(ServerError::LocalAddress(io::Error::new(
                io::ErrorKind::Unsupported,
                "the server listens on a Unix socket, which has no IP address",
            ))),
        }
    }

    // a trust no peer of this listener can match is a mistake, refused rather than ignored
    #[cfg(unix)]
    pub(super) fn check_trust(&self, proxies: &TrustedProxies) -> Result<(), ServerError> {
        match self {
            Self::Tcp(_) if proxies.trusts_unix_socket() => {
                Err(ServerError::UnixSocketTrustedOnTcp)
            }
            Self::Unix(_) if proxies.names_addresses() && !proxies.trusts_unix_socket() => {
                Err(ServerError::UnixSocketNotTrusted)
            }
            Self::Tcp(_) | Self::Unix(_) => Ok(()),
        }
    }

    // stops listening, and removes the socket file the server made if it is still there; only that removal is awaited
    #[cfg_attr(
        not(unix),
        allow(clippy::unused_async, clippy::unused_async_trait_impl)
    )]
    pub(super) async fn close(self) {
        match self {
            Self::Tcp(listener) => drop(listener),
            #[cfg(unix)]
            Self::Unix(socket) => socket.close().await,
        }
    }
}
