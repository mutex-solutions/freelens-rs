//! Transport abstraction for the bridge server and client.
//!
//! On Unix the bridge listens on a filesystem Unix-domain socket. On Windows
//! it uses a loopback named pipe whose name is derived from the configured
//! `socket_path` identity (`\\.\pipe\freelens-bridge-<hash>`). The Windows
//! implementation is provided behind `cfg(windows)` and is untested in this
//! environment; it uses the same per-launch token authentication but performs
//! no peer-UID verification (Windows named pipes do not expose Unix peer
//! credentials; the bearer token is the primary authentication check).

use std::io;
use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite};

/// Object-safe wrapper trait for bidirectional streams.
pub(crate) trait TransportIo: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T> TransportIo for T where T: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

/// Boxed bidirectional stream used by both the server and the client.
pub(crate) type TransportStream = Box<dyn TransportIo>;

/// Accepted connection plus the platform peer identity, if any.
///
/// On Unix `peer_uid` is `Some(uid)` from `SO_PEERCRED` (`peer_cred`), and a
/// failure to read it is reported as an I/O error (fail closed). On Windows
/// `peer_uid` is `None` because no peer UID check is available; token
/// authentication is enforced on every request.
pub(crate) type Accepted = (TransportStream, Option<u32>);

#[cfg(unix)]
mod platform {
    use super::*;

    use tokio::net::{UnixListener, UnixStream};

    /// Unix-domain socket listener.
    pub(crate) struct TransportListener {
        inner: UnixListener,
    }

    pub(crate) fn bind(socket_path: &Path) -> io::Result<TransportListener> {
        Ok(TransportListener {
            inner: UnixListener::bind(socket_path)?,
        })
    }

    impl TransportListener {
        pub(crate) async fn accept(&self) -> io::Result<Accepted> {
            let (stream, _addr) = self.inner.accept().await?;
            let uid = stream
                .peer_cred()
                .map(|cred| cred.uid())
                .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err))?;
            Ok((Box::new(stream), Some(uid)))
        }
    }

    pub(crate) async fn connect(socket_path: &Path) -> io::Result<TransportStream> {
        let stream = UnixStream::connect(socket_path).await?;
        Ok(Box::new(stream))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};

    /// Windows named-pipe listener. Pipe instances are created one at a time
    /// and replaced before returning the connected instance.
    pub(crate) struct TransportListener {
        pipe_name: String,
        next: tokio::sync::Mutex<Option<NamedPipeServer>>,
    }

    pub(crate) fn bind(socket_path: &Path) -> io::Result<TransportListener> {
        let pipe_name = pipe_name_for(socket_path);
        let first = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)?;
        Ok(TransportListener {
            pipe_name,
            next: tokio::sync::Mutex::new(Some(first)),
        })
    }

    impl TransportListener {
        pub(crate) async fn accept(&self) -> io::Result<Accepted> {
            let mut guard = self.next.lock().await;
            let server = guard.take().ok_or_else(|| {
                io::Error::other("named-pipe listener has no pending pipe instance")
            })?;
            server.connect().await?;
            let replacement = ServerOptions::new().create(&self.pipe_name)?;
            *guard = Some(replacement);
            Ok((Box::new(server), None))
        }
    }

    pub(crate) async fn connect(socket_path: &Path) -> io::Result<TransportStream> {
        let pipe_name = pipe_name_for(socket_path);
        let client = ClientOptions::new().open(&pipe_name)?;
        Ok(Box::new(client))
    }

    /// Derive a deterministic loopback pipe name from the configured socket
    /// path identity. Uses 64-bit FNV-1a so the value is stable across runs.
    pub(crate) fn pipe_name_for(socket_path: &Path) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in socket_path.to_string_lossy().as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!(r"\\.\pipe\freelens-bridge-{hash:016x}")
    }
}

pub(crate) use platform::{bind, connect};

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn pipe_name_for(socket_path: &Path) -> String {
    platform::pipe_name_for(socket_path)
}
