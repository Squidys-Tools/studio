//! The Windows transport: a named pipe.

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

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
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.attrs.lpSecurityDescriptor) };
    }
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
            .create(ServerOptions::new().first_pipe_instance(true), pipe)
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
            .create(&ServerOptions::new(), &self.pipe)
            .map_err(|e| format!("{}: {e}", self.pipe))?;
        Ok(Some(std::mem::replace(&mut self.server, next)))
    }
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
