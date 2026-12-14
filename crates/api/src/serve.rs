//! `studio serve`: one session, served on a Windows named pipe to any number of clients,
//! and with `--stdio` to one client on stdin and stdout.

use crate::session::{ClientId, Session};
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::task::JoinHandle;

/// `\\.\pipe\studio`, or `\\.\pipe\<name>`; a full pipe path is kept as it is.
pub fn pipe_path(name: Option<&str>) -> String {
    match name {
        Some(n) if n.starts_with(r"\\.\pipe\") => n.to_string(),
        Some(n) => format!(r"\\.\pipe\{n}"),
        None => r"\\.\pipe\studio".to_string(),
    }
}

/// Who may open the pipe: the user who started the server and SYSTEM. The default for a
/// named pipe also lets Everyone and Anonymous read it. The owner is written explicitly:
/// when an elevated process creates an object, Windows can instead make
/// BUILTIN\Administrators its owner, handing every administrator owner control. Access does
/// not use OWNER RIGHTS either; it names the user exactly rather than depending on ownership.
fn pipe_sddl() -> Result<String, String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    struct Token(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: OpenProcessToken returned this handle and it is closed once.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }

    let mut token = std::ptr::null_mut();
    // SAFETY: the process pseudo-handle is valid and `token` is writable handle storage.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return Err(format!(
            "pipe security: open the process token: {}",
            std::io::Error::last_os_error()
        ));
    }
    let token = Token(token);

    let mut len = 0;
    // SAFETY: a null buffer only asks for the required length.
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    if len == 0 {
        return Err("pipe security: the process token has no user".into());
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` is aligned for TOKEN_USER and at least `len` bytes long.
    let ok =
        unsafe { GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) };
    if ok == 0 {
        return Err(format!(
            "pipe security: read the process token's user: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: GetTokenInformation(TokenUser) filled the buffer with a TOKEN_USER.
    let user = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    let mut text = std::ptr::null_mut();
    // SAFETY: `user` is a valid SID in `buf`, and `text` is writable pointer storage.
    let ok = unsafe { ConvertSidToStringSidW(user, &mut text) };
    if ok == 0 {
        return Err(format!(
            "pipe security: format the user's SID: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `text` is NUL-terminated and valid until the LocalFree below.
    let len = unsafe {
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        len
    };
    // SAFETY: `len` was measured inside the NUL-terminated string.
    let user = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(text, len)) };
    // SAFETY: allocated by ConvertSidToStringSidW.
    unsafe { windows_sys::Win32::Foundation::LocalFree(text.cast()) };
    Ok(format!("O:{user}D:P(A;;GA;;;{user})(A;;GA;;;SY)"))
}

/// Security attributes for each pipe instance, made from `pipe_sddl`.
struct PipeSecurity {
    attrs: windows_sys::Win32::Security::SECURITY_ATTRIBUTES,
}

impl PipeSecurity {
    fn new() -> Result<PipeSecurity, String> {
        use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
        let sddl: Vec<u16> = pipe_sddl()?.encode_utf16().chain([0]).collect();
        let mut sd = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string and an out pointer; the descriptor is ours to
        // LocalFree, which Drop does.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(format!(
                "pipe security: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(PipeSecurity {
            attrs: windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
                nLength: size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
        })
    }

    fn create(
        &mut self,
        opts: &tokio::net::windows::named_pipe::ServerOptions,
        pipe: &str,
    ) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        // SAFETY: the attributes and the descriptor they point to live as long as `self`,
        // and CreateNamedPipeW only reads them during the call.
        unsafe { opts.create_with_security_attributes_raw(pipe, (&raw mut self.attrs).cast()) }
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.attrs.lpSecurityDescriptor) };
    }
}

/// How often the session looks for films changed on disk.
const WATCH_EVERY: Duration = Duration::from_millis(250);

type Writers = Arc<Mutex<Vec<JoinHandle<()>>>>;

/// Serve one client: read requests line by line and answer each in order; events for it
/// go out through the same writer. Returns when the client hangs up or the server stops.
async fn serve_client<R, W>(session: Arc<Session>, read: R, write: W, writers: Writers)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (client, mut rx) = session.connect();
    let writer = tokio::spawn(async move {
        let mut write = write;
        while let Some(line) = rx.recv().await {
            let mut bytes = line.into_bytes();
            bytes.push(b'\n');
            if write.write_all(&bytes).await.is_err() || write.flush().await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    });
    writers.lock().unwrap().push(writer);
    read_requests(&session, client, read).await;
    session.disconnect(client);
}

async fn read_requests<R: AsyncRead + Unpin>(session: &Arc<Session>, client: ClientId, read: R) {
    let mut reader = BufReader::new(read);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\n', '\r']);
        if line.trim().is_empty() {
            continue;
        }
        let (s, line) = (session.clone(), line.to_string());
        let answer = tokio::task::spawn_blocking(move || s.handle_line(client, &line)).await;
        match answer {
            Ok(Some(response)) => session.send(client, response),
            Ok(None) => {}
            Err(_) => return,
        }
        if session.shutdown_pending() {
            session.signal_shutdown();
            return;
        }
    }
}

/// Run the server until `server.shutdown` (or, with `stdio`, until stdin closes).
/// Prints the pipe path as the first line of stdout, or of stderr with `--stdio`, where
/// stdout carries the protocol.
pub fn serve(session: Arc<Session>, pipe: &str, stdio: bool) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("start the runtime: {e}"))?;
    let result = rt.block_on(run(session, pipe.to_string(), stdio));
    // Reading stdin blocks a thread that never returns; don't wait for it.
    rt.shutdown_background();
    result
}

async fn run(session: Arc<Session>, pipe: String, stdio: bool) -> Result<(), String> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let mut security = PipeSecurity::new()?;
    let mut server = security
        .create(ServerOptions::new().first_pipe_instance(true), &pipe)
        .map_err(|e| format!("{pipe}: {e} (is another studio serve using it?)"))?;
    if stdio {
        eprintln!("{pipe}");
    } else {
        println!("{pipe}");
        let _ = std::io::stdout().flush();
    }
    session.watch_films(WATCH_EVERY);
    let writers: Writers = Arc::default();
    let mut stop = session.shutdown_signal();
    if stdio {
        let (s, w) = (session.clone(), writers.clone());
        tokio::spawn(async move {
            serve_client(s.clone(), tokio::io::stdin(), tokio::io::stdout(), w).await;
            // The process that spawned it is gone; nothing else should keep it alive.
            s.jobs().cancel_all(Duration::from_secs(10));
            s.signal_shutdown();
        });
    }
    loop {
        tokio::select! {
            connected = server.connect() => {
                if let Err(e) = connected {
                    eprintln!("{pipe}: {e}");
                    continue;
                }
                let next = security
                    .create(&ServerOptions::new(), &pipe)
                    .map_err(|e| format!("{pipe}: {e}"))?;
                let conn = std::mem::replace(&mut server, next);
                let (read, write) = tokio::io::split(conn);
                tokio::spawn(serve_client(session.clone(), read, write, writers.clone()));
            }
            _ = stop.wait_for(|stopped| *stopped) => break,
        }
    }
    drop(server);
    // Let each client's writer send what is queued (the answer to `server.shutdown`).
    session.disconnect_all();
    let pending: Vec<JoinHandle<()>> = std::mem::take(&mut *writers.lock().unwrap());
    for w in pending {
        let _ = tokio::time::timeout(Duration::from_secs(5), w).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // The integration test cannot tell an explicit owner from the non-elevated default,
    // so lock the elevated-owner defense in here.
    #[test]
    fn pipe_sddl_owns_the_pipe_as_the_allowed_user() {
        let sddl = super::pipe_sddl().unwrap();
        let (owner, aces) = sddl.split_once("D:P").expect("a protected DACL");
        let user = owner.strip_prefix("O:").expect("an explicit owner");
        assert!(user.starts_with("S-"), "owner is a SID: {sddl}");
        assert!(aces.contains(&format!("(A;;GA;;;{user})")), "{sddl}");
        assert!(aces.contains("(A;;GA;;;SY)"), "{sddl}");
        assert!(!aces.contains(";;;OW)"), "{sddl}");
    }
}
