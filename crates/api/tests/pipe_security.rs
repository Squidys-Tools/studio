//! The live pipe's security descriptor: its owner, DACL and protection bits, an Authz
//! access check for the user, SYSTEM and principals who must stay out, a real connect as
//! anonymous, and the first-instance race.

#![cfg(windows)]

mod common;

use api::Session;
use api::serve;
use common::{session, temp_root};
use std::ffi::c_void;
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SUCCESS,
    GENERIC_READ, GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE, LUID, LocalFree,
};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    FILTER_NORMAL_ACCOUNT, MAX_PREFERRED_LENGTH, NERR_Success, NetApiBufferFree, NetUserEnum,
    USER_INFO_0,
};
use windows_sys::Win32::Security::Authorization::{
    AUTHZ_ACCESS_REPLY, AUTHZ_ACCESS_REQUEST, AUTHZ_CLIENT_CONTEXT_HANDLE,
    AUTHZ_RESOURCE_MANAGER_HANDLE, AUTHZ_RM_FLAG_NO_AUDIT, AUTHZ_SKIP_TOKEN_GROUPS,
    AuthzAccessCheck, AuthzFreeContext, AuthzFreeHandle, AuthzFreeResourceManager,
    AuthzInitializeContextFromSid, AuthzInitializeContextFromToken, AuthzInitializeResourceManager,
    ConvertSidToStringSidW, ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, CreateRestrictedToken, DACL_SECURITY_INFORMATION,
    DuplicateTokenEx, EqualSid, GetAce, GetLengthSid, GetSecurityDescriptorControl,
    GetTokenInformation, ImpersonateAnonymousToken, ImpersonateLoggedOnUser,
    InitializeSecurityDescriptor, LookupAccountNameW, LookupAccountSidW,
    OWNER_SECURITY_INFORMATION, PSID, RevertToSelf, SE_DACL_PRESENT, SE_DACL_PROTECTED,
    SECURITY_DESCRIPTOR, SECURITY_IMPERSONATION_LEVEL, SID_AND_ATTRIBUTES, SecurityImpersonation,
    SetSecurityDescriptorDacl, SetSecurityDescriptorOwner, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
    TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenImpersonation, TokenOwner, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken,
};

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const INHERITED_ACE: u8 = 0x10;
const SYSTEM_SID: &str = "S-1-5-18";
const OWNER_RIGHTS_SID: &str = "S-1-3-4";
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn wide_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct LocalAlloc(*mut c_void);

impl Drop for LocalAlloc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

struct Sid(Vec<u64>);

impl Sid {
    fn as_psid(&self) -> PSID {
        self.0.as_ptr() as PSID
    }
}

fn sid_buf(len: usize) -> Vec<u64> {
    vec![0u64; len.div_ceil(8)]
}

fn copy_sid(sid: PSID) -> Sid {
    assert!(!sid.is_null());
    let len = unsafe { GetLengthSid(sid) } as usize;
    let mut bytes = sid_buf(len);
    unsafe { ptr::copy_nonoverlapping(sid as *const u8, bytes.as_mut_ptr().cast(), len) };
    Sid(bytes)
}

fn sid_from_string(text: &str) -> Sid {
    let text = wide(text);
    let mut sid = ptr::null_mut();
    assert_ne!(
        unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) },
        0,
        "ConvertStringSidToSidW: {}",
        unsafe { GetLastError() }
    );
    let copied = copy_sid(sid);
    unsafe { LocalFree(sid) };
    copied
}

fn sid_string(sid: PSID) -> String {
    let mut text = ptr::null_mut();
    assert_ne!(
        unsafe { ConvertSidToStringSidW(sid, &mut text) },
        0,
        "ConvertSidToStringSidW: {}",
        unsafe { GetLastError() }
    );
    let out = wide_string(text);
    unsafe { LocalFree(text as *mut c_void) };
    out
}

fn process_token(access: u32) -> Handle {
    let mut token = ptr::null_mut();
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) },
        0,
        "OpenProcessToken: {}",
        unsafe { GetLastError() }
    );
    Handle(token)
}

fn token_information(
    token: *mut c_void,
    class: windows_sys::Win32::Security::TOKEN_INFORMATION_CLASS,
) -> Vec<u64> {
    let mut len = 0;
    let _ = unsafe { GetTokenInformation(token, class, ptr::null_mut(), 0, &mut len) };
    assert_ne!(
        len, 0,
        "GetTokenInformation did not say how much memory it needs"
    );
    let mut buf = vec![0u64; len.div_ceil(8) as usize];
    assert_ne!(
        unsafe {
            GetTokenInformation(token, class, buf.as_mut_ptr() as *mut c_void, len, &mut len)
        },
        0,
        "GetTokenInformation: {}",
        unsafe { GetLastError() }
    );
    buf
}

fn token_user(token: *mut c_void) -> Sid {
    let buf = token_information(token, TokenUser);
    let user = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
    copy_sid(user)
}

fn token_owner(token: *mut c_void) -> Sid {
    let buf = token_information(token, TokenOwner);
    let owner = unsafe { (*(buf.as_ptr() as *const TOKEN_OWNER)).Owner };
    copy_sid(owner)
}

fn account_name(sid: PSID) -> String {
    let mut name_len = 0;
    let mut domain_len = 0;
    let mut kind = 0;
    let _ = unsafe {
        LookupAccountSidW(
            ptr::null(),
            sid,
            ptr::null_mut(),
            &mut name_len,
            ptr::null_mut(),
            &mut domain_len,
            &mut kind,
        )
    };
    if name_len == 0 {
        return sid_string(sid);
    }
    let mut name = vec![0u16; name_len as usize];
    let mut domain = vec![0u16; domain_len as usize];
    assert_ne!(
        unsafe {
            LookupAccountSidW(
                ptr::null(),
                sid,
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut kind,
            )
        },
        0,
        "LookupAccountSidW: {}",
        unsafe { GetLastError() }
    );
    format!(
        "{}\\{}",
        wide_string(domain.as_ptr()),
        wide_string(name.as_ptr())
    )
}

fn lookup_account(name: &str) -> Option<Sid> {
    let name_w = wide(name);
    let mut sid_len = 0;
    let mut domain_len = 0;
    let mut kind = 0;
    let _ = unsafe {
        LookupAccountNameW(
            ptr::null(),
            name_w.as_ptr(),
            ptr::null_mut(),
            &mut sid_len,
            ptr::null_mut(),
            &mut domain_len,
            &mut kind,
        )
    };
    if sid_len == 0 {
        return None;
    }
    let mut sid = sid_buf(sid_len as usize);
    let mut domain = vec![0u16; domain_len as usize];
    if unsafe {
        LookupAccountNameW(
            ptr::null(),
            name_w.as_ptr(),
            sid.as_mut_ptr() as PSID,
            &mut sid_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    } == 0
    {
        return None;
    }
    Some(Sid(sid))
}

fn local_user_sids() -> Vec<(String, Sid)> {
    let mut buf = ptr::null_mut();
    let mut read = 0;
    let mut total = 0;
    let mut resume = 0;
    let status = unsafe {
        NetUserEnum(
            ptr::null(),
            0,
            FILTER_NORMAL_ACCOUNT,
            &mut buf,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            &mut resume,
        )
    };
    if status != NERR_Success {
        println!("NetUserEnum failed with {status}; no local-account check");
        return Vec::new();
    }
    let users = unsafe { std::slice::from_raw_parts(buf as *const USER_INFO_0, read as usize) };
    let mut out = Vec::new();
    for user in users {
        let name = wide_string(user.usri0_name);
        if let Some(sid) = lookup_account(&name) {
            out.push((name, sid));
        }
    }
    unsafe { NetApiBufferFree(buf as *mut c_void) };
    out
}

fn open_pipe(pipe: &str) -> Result<Handle, u32> {
    let name = wide(pipe);
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        Err(unsafe { GetLastError() })
    } else {
        Ok(Handle(handle))
    }
}

fn open_pipe_when_ready(pipe: &str) -> Result<Handle, u32> {
    for _ in 0..200 {
        match open_pipe(pipe) {
            Err(ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            result => return result,
        }
    }
    Err(ERROR_PIPE_BUSY)
}

fn connect_pipe(pipe: &str) -> Handle {
    match open_pipe_when_ready(pipe) {
        Ok(h) => h,
        Err(e) => panic!("{pipe}: CreateFileW failed with {e}"),
    }
}

#[derive(Debug)]
struct Ace {
    kind: u8,
    flags: u8,
    mask: u32,
    sid: String,
}

struct PipeSecurityInfo {
    descriptor: LocalAlloc,
    owner: Sid,
    control: u16,
    aces: Vec<Ace>,
    dacl: *mut ACL,
}

impl PipeSecurityInfo {
    fn read(handle: *mut c_void) -> PipeSecurityInfo {
        let mut owner = ptr::null_mut();
        let mut dacl = ptr::null_mut();
        let mut sd = ptr::null_mut();
        let err = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(err, ERROR_SUCCESS, "GetSecurityInfo");
        assert!(!sd.is_null() && !owner.is_null() && !dacl.is_null());

        let mut control = 0;
        let mut revision = 0;
        assert_ne!(
            unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut revision) },
            0
        );
        let ace_count = unsafe { (*dacl).AceCount };
        let mut aces = Vec::new();
        for i in 0..ace_count {
            let mut ace = ptr::null_mut();
            assert_ne!(unsafe { GetAce(dacl, i.into(), &mut ace) }, 0);
            let header = unsafe { *(ace as *const ACE_HEADER) };
            let (mask, sid) = if header.AceType <= 1 {
                let simple = ace as *const ACCESS_ALLOWED_ACE;
                let sid = unsafe { &(*simple).SidStart as *const u32 as PSID };
                (unsafe { (*simple).Mask }, sid_string(sid))
            } else {
                (0, format!("<ace type {}>", header.AceType))
            };
            aces.push(Ace {
                kind: header.AceType,
                flags: header.AceFlags,
                mask,
                sid,
            });
        }
        PipeSecurityInfo {
            descriptor: LocalAlloc(sd),
            owner: copy_sid(owner),
            control,
            aces,
            dacl,
        }
    }
}

struct Authz {
    manager: AUTHZ_RESOURCE_MANAGER_HANDLE,
}

#[derive(Debug)]
struct AccessAnswer {
    error: u32,
    granted: u32,
}

impl Authz {
    fn new() -> Authz {
        let name = wide("studio pipe test");
        let mut manager = ptr::null_mut();
        assert_ne!(
            unsafe {
                AuthzInitializeResourceManager(
                    AUTHZ_RM_FLAG_NO_AUDIT,
                    None,
                    None,
                    None,
                    name.as_ptr(),
                    &mut manager,
                )
            },
            0,
            "AuthzInitializeResourceManager: {}",
            unsafe { GetLastError() }
        );
        Authz { manager }
    }

    fn check_context(&self, context: AUTHZ_CLIENT_CONTEXT_HANDLE, sd: *mut c_void) -> AccessAnswer {
        let desired = FILE_GENERIC_READ | FILE_GENERIC_WRITE;
        let request = AUTHZ_ACCESS_REQUEST {
            DesiredAccess: desired,
            PrincipalSelfSid: ptr::null_mut(),
            ObjectTypeList: ptr::null_mut(),
            ObjectTypeListLength: 0,
            OptionalArguments: ptr::null_mut(),
        };
        let mut granted = 0u32;
        let mut error = 0u32;
        let mut reply = AUTHZ_ACCESS_REPLY {
            ResultListLength: 1,
            GrantedAccessMask: &mut granted,
            SaclEvaluationResults: ptr::null_mut(),
            Error: &mut error,
        };
        let mut results = ptr::null_mut();
        assert_ne!(
            unsafe {
                AuthzAccessCheck(
                    0,
                    context,
                    &request,
                    ptr::null_mut(),
                    sd,
                    ptr::null_mut(),
                    0,
                    &mut reply,
                    &mut results,
                )
            },
            0,
            "AuthzAccessCheck: {}",
            unsafe { GetLastError() }
        );
        if !results.is_null() {
            unsafe { AuthzFreeHandle(results) };
        }
        AccessAnswer { error, granted }
    }

    fn check_sid(&self, sd: *mut c_void, sid: PSID, groups: bool) -> AccessAnswer {
        let mut context = ptr::null_mut();
        let flags = if groups { 0 } else { AUTHZ_SKIP_TOKEN_GROUPS };
        assert_ne!(
            unsafe {
                AuthzInitializeContextFromSid(
                    flags,
                    sid,
                    self.manager,
                    ptr::null_mut(),
                    LUID::default(),
                    ptr::null_mut(),
                    &mut context,
                )
            },
            0,
            "AuthzInitializeContextFromSid({}): {}",
            sid_string(sid),
            unsafe { GetLastError() }
        );
        let answer = self.check_context(context, sd);
        unsafe { AuthzFreeContext(context) };
        answer
    }

    fn check_token(&self, sd: *mut c_void, token: *mut c_void) -> AccessAnswer {
        let mut context = ptr::null_mut();
        assert_ne!(
            unsafe {
                AuthzInitializeContextFromToken(
                    0,
                    token,
                    self.manager,
                    ptr::null_mut(),
                    LUID::default(),
                    ptr::null_mut(),
                    &mut context,
                )
            },
            0,
            "AuthzInitializeContextFromToken: {}",
            unsafe { GetLastError() }
        );
        let answer = self.check_context(context, sd);
        unsafe { AuthzFreeContext(context) };
        answer
    }
}

impl Drop for Authz {
    fn drop(&mut self) {
        unsafe { AuthzFreeResourceManager(self.manager) };
    }
}

struct ServerThread {
    session: Arc<Session>,
    rx: Receiver<Result<(), String>>,
    join: JoinHandle<()>,
}

fn start_server(root: &Path, pipe: &str) -> ServerThread {
    let session = session(root, api::standard());
    let (tx, rx) = channel();
    let thread_session = session.clone();
    let thread_pipe = pipe.to_string();
    let join = std::thread::spawn(move || {
        let result = serve::serve(thread_session, &thread_pipe, false);
        let _ = tx.send(result);
    });
    ServerThread { session, rx, join }
}

impl ServerThread {
    fn stop(self) -> Result<(), String> {
        self.session.signal_shutdown();
        let result = self
            .rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the server did not stop within 5 s");
        self.join.join().expect("the server thread panicked");
        result
    }
}

fn unique(tag: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("studio-security-{tag}-{}-{nanos}", std::process::id())
}

fn expect_access(
    authz: &Authz,
    sd: *mut c_void,
    name: &str,
    sid: PSID,
    groups: bool,
    allowed: bool,
) {
    let answer = authz.check_sid(sd, sid, groups);
    println!(
        "authz {name}: error={} granted=0x{:x}",
        answer.error, answer.granted
    );
    if allowed {
        assert_eq!(answer.error, ERROR_SUCCESS, "{name}");
        assert_eq!(
            answer.granted,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE,
            "{name}"
        );
    } else {
        assert_eq!(answer.error, ERROR_ACCESS_DENIED, "{name}");
        assert_eq!(answer.granted, 0, "{name}");
    }
}

fn connect_with_disabled_user(pipe: &str, token: &Handle, user: &Sid) -> Result<u32, String> {
    let mut impersonation = ptr::null_mut();
    if unsafe {
        DuplicateTokenEx(
            token.0,
            TOKEN_DUPLICATE | TOKEN_IMPERSONATE | TOKEN_QUERY,
            ptr::null_mut(),
            SecurityImpersonation as SECURITY_IMPERSONATION_LEVEL,
            TokenImpersonation,
            &mut impersonation,
        )
    } == 0
    {
        return Err(format!("DuplicateTokenEx: {}", unsafe { GetLastError() }));
    }
    let impersonation = Handle(impersonation);
    let disable = SID_AND_ATTRIBUTES {
        Sid: user.as_psid(),
        Attributes: 0,
    };
    let mut restricted = ptr::null_mut();
    if unsafe {
        CreateRestrictedToken(
            impersonation.0,
            0,
            1,
            &disable,
            0,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            &mut restricted,
        )
    } == 0
    {
        return Err(format!("CreateRestrictedToken: {}", unsafe {
            GetLastError()
        }));
    }
    let restricted = Handle(restricted);
    if unsafe { ImpersonateLoggedOnUser(restricted.0) } == 0 {
        return Err(format!("ImpersonateLoggedOnUser: {}", unsafe {
            GetLastError()
        }));
    }
    let opened = open_pipe_when_ready(pipe);
    if unsafe { RevertToSelf() } == 0 {
        return Err(format!("RevertToSelf: {}", unsafe { GetLastError() }));
    }
    match opened {
        Ok(_) => Ok(0),
        Err(e) => Ok(e),
    }
}

#[test]
fn live_pipe_locks_out_everyone_but_the_user_and_system() {
    let root = temp_root("pipe-security");
    let name = unique("live");
    let pipe = serve::pipe_path(Some(&name));
    let server = start_server(&root, &pipe);
    let client = connect_pipe(&pipe);
    let info = PipeSecurityInfo::read(client.0);

    let token = process_token(TOKEN_QUERY | TOKEN_DUPLICATE);
    let user = token_user(token.0);
    let default_owner = token_owner(token.0);
    let owner_text = sid_string(info.owner.as_psid());
    let user_text = sid_string(user.as_psid());
    println!(
        "pipe owner: {owner_text} ({}); token user: {user_text}; token default owner: {}",
        account_name(info.owner.as_psid()),
        sid_string(default_owner.as_psid())
    );
    assert_ne!(
        unsafe { EqualSid(info.owner.as_psid(), user.as_psid()) },
        0,
        "the pipe owner is the user who started the server, even when elevated"
    );
    if unsafe { EqualSid(info.owner.as_psid(), default_owner.as_psid()) } == 0 {
        println!("the token's default owner is not its user, but the pipe owner was explicit");
    }
    assert_ne!(info.control & SE_DACL_PRESENT, 0, "the DACL is present");
    assert_ne!(info.control & SE_DACL_PROTECTED, 0, "the DACL is protected");
    println!("security descriptor control: 0x{:x}", info.control);
    for ace in &info.aces {
        println!(
            "ace: type={} flags=0x{:x} mask=0x{:x} sid={}",
            ace.kind, ace.flags, ace.mask, ace.sid
        );
    }
    assert_eq!(info.aces.len(), 2, "exactly the user and SYSTEM ACEs");
    for ace in &info.aces {
        assert_eq!(
            ace.kind, ACCESS_ALLOWED_ACE_TYPE,
            "only allow ACEs: {ace:?}"
        );
        assert_eq!(ace.flags & INHERITED_ACE, 0, "no inherited ACEs: {ace:?}");
        assert_eq!(ace.mask, FILE_ALL_ACCESS, "full access only: {ace:?}");
    }
    assert!(
        info.aces.iter().any(|a| a.sid == SYSTEM_SID),
        "an ACE names SYSTEM: {:?}",
        info.aces
    );

    let authz = Authz::new();
    let sd = info.descriptor.0;
    let token_answer = authz.check_token(sd, token.0);
    println!(
        "authz current token: error={} granted=0x{:x}",
        token_answer.error, token_answer.granted
    );
    assert_eq!(token_answer.error, ERROR_SUCCESS);
    assert_eq!(token_answer.granted, FILE_GENERIC_READ | FILE_GENERIC_WRITE);

    let system = sid_from_string(SYSTEM_SID);
    expect_access(&authz, sd, "current user", user.as_psid(), true, true);
    expect_access(&authz, sd, "SYSTEM", system.as_psid(), false, true);
    for (name, sid) in [
        ("Everyone", "S-1-1-0"),
        ("Authenticated Users", "S-1-5-11"),
        ("BUILTIN\\Users", "S-1-5-32-545"),
        ("BUILTIN\\Administrators", ADMINISTRATORS_SID),
        ("Anonymous", "S-1-5-7"),
        ("BUILTIN\\Guests", "S-1-5-32-546"),
    ] {
        let sid = sid_from_string(sid);
        expect_access(&authz, sd, name, sid.as_psid(), false, false);
    }

    let users = local_user_sids();
    println!(
        "local users: {}",
        users
            .iter()
            .map(|u| u.0.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    if let Some((other_name, other)) = users
        .iter()
        .find(|(_, sid)| unsafe { EqualSid(sid.as_psid(), user.as_psid()) } == 0)
    {
        expect_access(
            &authz,
            sd,
            &format!("local user {other_name}"),
            other.as_psid(),
            true,
            false,
        );
    } else {
        println!("no other local user account found");
    }
    if let Some(guest) = lookup_account("Guest") {
        expect_access(&authz, sd, "Guest account", guest.as_psid(), true, false);
    } else {
        println!("no local account named Guest");
    }

    // Simulate what an elevated server gets under Windows' default owner policy: the
    // Administrators group owns the object. Even then the DACL must not let the group in.
    let admins = sid_from_string(ADMINISTRATORS_SID);
    let mut absolute = vec![0u64; size_of::<SECURITY_DESCRIPTOR>().div_ceil(8)];
    assert_ne!(
        unsafe { InitializeSecurityDescriptor(absolute.as_mut_ptr() as *mut c_void, 1) },
        0
    );
    assert_ne!(
        unsafe { SetSecurityDescriptorDacl(absolute.as_mut_ptr() as *mut c_void, 1, info.dacl, 0) },
        0
    );
    assert_ne!(
        unsafe {
            SetSecurityDescriptorOwner(absolute.as_mut_ptr() as *mut c_void, admins.as_psid(), 0)
        },
        0
    );
    expect_access(
        &authz,
        absolute.as_mut_ptr() as *mut c_void,
        "Administrators when Administrators owns the pipe",
        admins.as_psid(),
        false,
        false,
    );

    assert!(
        info.aces.iter().any(|a| a.sid == user_text),
        "an ACE names the user explicitly: {:?}",
        info.aces
    );
    assert!(
        !info.aces.iter().any(|a| a.sid == OWNER_RIGHTS_SID),
        "OWNER RIGHTS is too broad for an elevated server: {:?}",
        info.aces
    );

    drop(client);

    // A real kernel access check from a real non-owner context. Anonymous is not another
    // user account, but unlike Authz it is an actual CreateFileW attempt against the pipe.
    assert_ne!(
        unsafe { ImpersonateAnonymousToken(GetCurrentThread()) },
        0,
        "ImpersonateAnonymousToken: {}",
        unsafe { GetLastError() }
    );
    let anonymous = open_pipe_when_ready(&pipe);
    assert_ne!(unsafe { RevertToSelf() }, 0, "RevertToSelf");
    let err = anonymous.err().unwrap_or(0);
    println!("anonymous CreateFileW error: {err}");
    assert_eq!(err, ERROR_ACCESS_DENIED);

    // A normal client still connects while the server is running.
    let normal = connect_pipe(&pipe);
    drop(normal);

    // Disabling even the user SID in a restricted token is a proxy only: the token still
    // identifies this user, so it is not the same thing as another user's token.
    let proxied = connect_with_disabled_user(&pipe, &token, &user)
        .unwrap_or_else(|e| panic!("restricted-token proxy: {e}"));
    println!("restricted user-SID proxy CreateFileW error: {proxied}");
    assert_eq!(proxied, ERROR_ACCESS_DENIED);

    assert_eq!(server.stop(), Ok(()), "the server did not stop cleanly");
}

#[test]
fn a_second_server_cannot_take_a_pipe_name() {
    let root = temp_root("pipe-first-instance");
    let name = unique("first");
    let pipe = serve::pipe_path(Some(&name));
    let first = start_server(&root, &pipe);
    let client = connect_pipe(&pipe);
    drop(client);

    // The same user is allowed full access by the DACL, so this failure comes from
    // FILE_FLAG_FIRST_PIPE_INSTANCE rather than the pipe's user check.
    let second = start_server(&root, &pipe);
    match second.rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Err(e)) => {
            println!("second serve error: {e}");
            assert!(e.contains("is another studio serve using it?"), "{e}");
        }
        Ok(Ok(())) => panic!("a second server took the already-used pipe name"),
        Err(RecvTimeoutError::Timeout) => {
            second.session.signal_shutdown();
            let result = second
                .rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the second server did not stop");
            panic!("a second server is serving the already-used pipe name: {result:?}");
        }
        Err(e) => panic!("the second server thread went away without answering: {e}"),
    }
    second
        .join
        .join()
        .expect("the second server thread panicked");
    assert_eq!(
        first.stop(),
        Ok(()),
        "the first server did not stop cleanly"
    );
}
