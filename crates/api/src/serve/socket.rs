//! The Unix transport: a socket file only this user can open.

use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use tokio::net::{UnixListener, UnixStream};

fn user() -> u32 {
    // SAFETY: geteuid always succeeds and touches no memory.
    unsafe { libc::geteuid() }
}

/// The user's runtime directory, or one of our own in the temp directory without it.
fn socket_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if Path::new(&dir).is_absolute() => dir.into(),
        _ => std::env::temp_dir().join(format!("studio-{}", user())),
    }
}

/// `<runtime dir>/studio.sock`, or `<runtime dir>/<name>.sock`; a name with a `/` is a path
/// and is kept as it is.
pub fn pipe_path(name: Option<&str>) -> String {
    match name {
        Some(n) if n.contains('/') => n.to_string(),
        name => {
            let file = format!("{}.sock", name.unwrap_or("studio"));
            socket_dir().join(file).to_string_lossy().into_owned()
        }
    }
}

/// Make the socket's directory if it is missing, for this user alone. One that is already
/// there must not be another user's, who could swap the socket for their own.
fn prepare_dir(dir: &Path) -> Result<(), String> {
    let at = |e: std::io::Error| format!("{}: {e}", dir.display());
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let owner = std::fs::symlink_metadata(dir).map_err(at)?.uid();
            if owner != user() && dir == socket_dir() {
                return Err(format!("{}: belongs to another user", dir.display()));
            }
            Ok(())
        }
        Err(e) => Err(at(e)),
    }
}

/// The listening socket; its file goes when this does.
pub struct Listener {
    listener: UnixListener,
    path: String,
}

impl Listener {
    /// Make the socket; fails if another server answers on it. A file left by a server that
    /// died is replaced.
    pub async fn bind(path: &str) -> Result<Listener, String> {
        let at = |e: std::io::Error| format!("{path}: {e}");
        if let Some(dir) = Path::new(path).parent().filter(|d| !d.as_os_str().is_empty()) {
            prepare_dir(dir)?;
        }
        let listener = match UnixListener::bind(path) {
            Err(e) if e.kind() == ErrorKind::AddrInUse => {
                let socket = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket());
                match UnixStream::connect(path).await {
                    // Nothing listens on it. Any other kind of file refuses too, but is not
                    // ours to delete.
                    Err(e) if e.kind() == ErrorKind::ConnectionRefused && socket => {}
                    _ => return Err(format!("{path}: {e} (is another studio serve using it?)")),
                }
                std::fs::remove_file(path).map_err(at)?;
                UnixListener::bind(path).map_err(at)?
            }
            other => other.map_err(at)?,
        };
        let out = Listener { listener, path: path.to_string() };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(at)?;
        Ok(out)
    }

    /// The next client, or `None` if one failed to connect or is another user. The file's
    /// mode already keeps other users out, but not between making it and setting the mode.
    pub async fn accept(&mut self) -> Result<Option<UnixStream>, String> {
        let conn = match self.listener.accept().await {
            Ok((conn, _)) => conn,
            Err(e) => {
                eprintln!("{}: {e}", self.path);
                // Out of file descriptors, say: accepting again at once would spin.
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                return Ok(None);
            }
        };
        match conn.peer_cred() {
            Ok(peer) if peer.uid() == user() || peer.uid() == 0 => Ok(Some(conn)),
            _ => Ok(None),
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_socket_is_private_exclusive_and_replaced_once_its_server_is_gone() {
        let dir = std::env::temp_dir().join(format!("studio-socket-test-{}", std::process::id()));
        let path = dir.join("s.sock");
        let path = path.to_str().unwrap();

        let first = Listener::bind(path).await.unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(Path::new(path)), 0o600);
        assert_eq!(mode(&dir), 0o700);
        let refused = Listener::bind(path).await.err().expect("a second server on one socket");
        assert!(refused.contains("another studio serve"), "{refused}");
        drop(first);
        assert!(!Path::new(path).exists(), "the socket file goes with its server");

        // A killed server leaves its file: std's listener does not remove it.
        drop(std::os::unix::net::UnixListener::bind(path).unwrap());
        assert!(Path::new(path).exists());
        drop(Listener::bind(path).await.unwrap());

        // A file that is not a socket is not ours to replace.
        std::fs::write(path, "mine").unwrap();
        assert!(Listener::bind(path).await.is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
