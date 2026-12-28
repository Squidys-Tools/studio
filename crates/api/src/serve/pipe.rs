//! The Windows transport: a named pipe.

use std::os::windows::io::AsRawHandle;
use std::time::Duration;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_SUCCESS, LocalFree};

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

    let buf = token_user()?;
    let user = sid_of(&buf);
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
    unsafe { LocalFree(text.cast()) };
    Ok(format!("O:{user}D:P(A;;GA;;;{user})(A;;GA;;;SY)"))
}

/// The SID inside a buffer that `token_user` filled; it lives as long as the buffer.
fn sid_of(buf: &[u64]) -> windows_sys::Win32::Security::PSID {
    use windows_sys::Win32::Security::TOKEN_USER;
    // SAFETY: GetTokenInformation(TokenUser) filled the buffer with a TOKEN_USER.
    unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid }
}

/// This process's user, as the TOKEN_USER the system returns.
fn token_user() -> Result<Vec<u64>, String> {
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenUser};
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
    Ok(buf)
}

/// A client's end of the pipe.
pub type Connection = NamedPipeClient;

/// Connect to the server at `pipe`, refusing one that another user runs: any user can make
/// a pipe under a name no server holds yet, so a client must not send a film to whatever
/// answers. The server writes its user as the pipe's owner, which another user cannot do
/// for them. Tokio opens the pipe so that the server can identify this client but not act
/// as it.
pub async fn connect(pipe: &str) -> Result<Connection, String> {
    let at = |e: std::io::Error| format!("{pipe}: {e}");
    let mut tries = 0;
    let conn = loop {
        match ClientOptions::new().open(pipe) {
            Ok(conn) => break conn,
            // The server makes the next instance just after each connect; wait for it.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 100 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => return Err(at(e)),
        }
    };
    if !owned_by_this_user(&conn)? {
        return Err(format!("{pipe}: refusing a server run by another user"));
    }
    Ok(conn)
}

/// Whether the owner of the pipe behind `conn` is this process's user.
fn owned_by_this_user(conn: &Connection) -> Result<bool, String> {
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{EqualSid, OWNER_SECURITY_INFORMATION};

    let user = token_user()?;
    let mut owner = std::ptr::null_mut();
    let mut sd = std::ptr::null_mut();
    // SAFETY: the handle is open while `conn` lives, and the out pointers are writable.
    let err = unsafe {
        GetSecurityInfo(
            conn.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if err != ERROR_SUCCESS {
        return Err(format!(
            "pipe security: read the pipe's owner: {}",
            std::io::Error::from_raw_os_error(err as i32)
        ));
    }
    // SAFETY: `owner` points into `sd`, which is freed only after the comparison.
    let same = !owner.is_null() && unsafe { EqualSid(owner, sid_of(&user)) } != 0;
    // SAFETY: allocated by GetSecurityInfo.
    unsafe { LocalFree(sd) };
    Ok(same)
}

/// Security attributes for each pipe instance, made from `pipe_sddl`.
struct PipeSecurity {
    attrs: windows_sys::Win32::Security::SECURITY_ATTRIBUTES,
}

impl PipeSecurity {
    fn new() -> Result<PipeSecurity, String> {
        PipeSecurity::from_sddl(&pipe_sddl()?)
    }

    fn from_sddl(sddl: &str) -> Result<PipeSecurity, String> {
        use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
        let sddl: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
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
        opts: &ServerOptions,
        pipe: &str,
    ) -> std::io::Result<NamedPipeServer> {
        // SAFETY: the attributes and the descriptor they point to live as long as `self`,
        // and CreateNamedPipeW only reads them during the call.
        unsafe { opts.create_with_security_attributes_raw(pipe, (&raw mut self.attrs).cast()) }
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(self.attrs.lpSecurityDescriptor) };
    }
}

/// How every instance of the pipe is made: clients on this machine only. A named pipe is
/// otherwise reachable as `\\host\pipe\name` by anyone the DACL lets in, over the network.
fn options() -> ServerOptions {
    let mut options = ServerOptions::new();
    options.reject_remote_clients(true);
    options
}

/// The pipe instance the next client connects to.
pub struct Listener {
    security: PipeSecurity,
    server: NamedPipeServer,
    pipe: String,
}

impl Listener {
    /// Make the pipe; fails if another server has it.
    pub async fn bind(pipe: &str) -> Result<Listener, String> {
        let mut security = PipeSecurity::new()?;
        let server = security
            .create(options().first_pipe_instance(true), pipe)
            .map_err(|e| format!("{pipe}: {e} (is another studio serve using it?)"))?;
        Ok(Listener { security, server, pipe: pipe.to_string() })
    }

    /// The next client, or `None` if one failed to connect. Cancel safe: until a client has
    /// connected nothing changes.
    pub async fn accept(&mut self) -> Result<Option<NamedPipeServer>, String> {
        if let Err(e) = self.server.connect().await {
            eprintln!("{}: {e}", self.pipe);
            return Ok(None);
        }
        let next = self
            .security
            .create(&options(), &self.pipe)
            .map_err(|e| format!("{}: {e}", self.pipe))?;
        Ok(Some(std::mem::replace(&mut self.server, next)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique(tag: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("studio-{tag}-{}-{nanos}", std::process::id())
    }

    /// The same pipe by its network name, which Windows serves through SMB even to this
    /// machine, so the client counts as remote.
    fn open_over_the_network(name: &str) -> std::io::Result<NamedPipeClient> {
        ClientOptions::new().open(format!(r"\\localhost\pipe\{name}"))
    }

    #[tokio::test]
    async fn a_client_over_the_network_is_refused() {
        // The control: the same security, but remote clients allowed. Without it, a refusal
        // below could just mean this machine cannot reach any pipe over the network.
        let name = unique("remote-control");
        let _control = PipeSecurity::new()
            .unwrap()
            .create(
                ServerOptions::new().reject_remote_clients(false),
                &pipe_path(Some(&name)),
            )
            .unwrap();
        open_over_the_network(&name)
            .expect("this test needs the Windows Server service, for SMB to this machine");

        let name = unique("local-only");
        let mut listener = Listener::bind(&pipe_path(Some(&name))).await.unwrap();
        let refused = open_over_the_network(&name).expect_err("the first instance let it in");
        println!("over the network: {refused}");

        // The instance made after a client has connected is as closed as the first.
        let pipe = pipe_path(Some(&name));
        let (client, server) = tokio::join!(connect(&pipe), listener.accept());
        client.unwrap();
        server.unwrap().expect("the local client");
        let refused = open_over_the_network(&name).expect_err("the next instance let it in");
        println!("over the network, again: {refused}");
    }

    #[tokio::test]
    async fn a_client_refuses_a_pipe_that_another_owner_made() {
        // What a squatter's pipe looks like from the client: open to it, owned by someone
        // else. Only an elevated process may make Administrators the owner, as CI's is.
        let sddl = pipe_sddl().unwrap();
        let (_, dacl) = sddl.split_once("D:").unwrap();
        let mut security = PipeSecurity::from_sddl(&format!("O:BAD:{dacl}")).unwrap();
        let pipe = pipe_path(Some(&unique("squatter")));
        let _squatter = match security.create(&options(), &pipe) {
            Ok(server) => server,
            // ERROR_INVALID_OWNER
            Err(e) if e.raw_os_error() == Some(1307) => {
                eprintln!("skipping: only an elevated process can make this pipe");
                return;
            }
            Err(e) => panic!("{pipe}: {e}"),
        };
        let refused = connect(&pipe).await.expect_err("connected to another owner's pipe");
        assert!(refused.contains("another user"), "{refused}");
    }

    // The integration test cannot tell an explicit owner from the non-elevated default,
    // so lock the elevated-owner defense in here.
    #[test]
    fn pipe_sddl_owns_the_pipe_as_the_allowed_user() {
        let sddl = pipe_sddl().unwrap();
        let (owner, aces) = sddl.split_once("D:P").expect("a protected DACL");
        let user = owner.strip_prefix("O:").expect("an explicit owner");
        assert!(user.starts_with("S-"), "owner is a SID: {sddl}");
        assert!(aces.contains(&format!("(A;;GA;;;{user})")), "{sddl}");
        assert!(aces.contains("(A;;GA;;;SY)"), "{sddl}");
        assert!(!aces.contains(";;;OW)"), "{sddl}");
    }
}
