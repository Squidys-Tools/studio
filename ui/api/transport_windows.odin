package api

import "core:strings"
import win "core:sys/windows"

// The named pipe a server listens on, open for reading on one thread and writing on
// another. It is opened overlapped, because on a synchronous handle a write waits for the
// read in progress, and a read waits until the server has something to say.
Stream :: struct {
	pipe:     win.HANDLE,
	read_io:  win.HANDLE,
	write_io: win.HANDLE,
}

foreign import kernel32 "system:Kernel32.lib"
foreign import advapi32 "system:Advapi32.lib"

@(private, default_calling_convention = "system")
foreign kernel32 {
	GetNamedPipeServerProcessId :: proc(pipe: win.HANDLE, pid: ^win.ULONG) -> win.BOOL ---
}

@(private, default_calling_convention = "system")
foreign advapi32 {
	GetSecurityInfo :: proc(handle: win.HANDLE, type: i32, what: win.DWORD, owner, group: ^win.PSID, dacl, sacl, descriptor: ^rawptr) -> win.DWORD ---
	EqualSid :: proc(a, b: win.PSID) -> win.BOOL ---
}

// Where `studio serve --pipe <name>` listens, as crates/api/src/serve/pipe.rs has it.
pipe_path :: proc(name: string, allocator := context.temp_allocator) -> string {
	PREFIX :: `\\.\pipe\`
	if strings.has_prefix(name, PREFIX) {
		return strings.clone(name, allocator)
	}
	return strings.concatenate({PREFIX, name}, allocator)
}

// Whether the pipe belongs to this user. The server writes its user as the pipe's owner.
@(private)
owned_by_me :: proc(pipe: win.HANDLE) -> bool {
	SE_KERNEL_OBJECT :: 6
	owner: win.PSID
	descriptor: rawptr
	if GetSecurityInfo(pipe, SE_KERNEL_OBJECT, win.OWNER_SECURITY_INFORMATION, &owner, nil, nil, nil, &descriptor) != 0 {
		return false
	}
	defer win.LocalFree(descriptor)
	token: win.HANDLE
	if !win.OpenProcessToken(win.GetCurrentProcess(), win.TOKEN_QUERY, &token) {
		return false
	}
	defer win.CloseHandle(token)
	user: struct #align (8) {
		info: win.TOKEN_USER,
		sid:  [68]byte, // SECURITY_MAX_SID_SIZE
	}
	size: win.DWORD
	if !win.GetTokenInformation(token, .TokenUser, &user, size_of(user), &size) {
		return false
	}
	return bool(EqualSid(owner, user.info.User.Sid))
}

// Connect to the server at `path`, and hang up unless it is ours: the process `pid`, or,
// without one, any process of this user.
stream_open :: proc(path: string, pid: int) -> (s: Stream, err: Connect_Error) {
	SECURITY_IDENTIFICATION :: 0x00010000 // a server that is not ours must not act as us
	READ_CONTROL :: 0x00020000
	pipe := win.CreateFileW(
		win.utf8_to_wstring(path),
		win.GENERIC_READ | win.GENERIC_WRITE | READ_CONTROL,
		0,
		nil,
		win.OPEN_EXISTING,
		win.FILE_FLAG_OVERLAPPED | win.SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
		nil,
	)
	if pipe == win.INVALID_HANDLE_VALUE {
		return {}, .Not_Listening
	}
	server: win.ULONG
	trusted :=
		bool(GetNamedPipeServerProcessId(pipe, &server)) && int(server) == pid if pid != 0 else owned_by_me(pipe)
	if !trusted {
		win.CloseHandle(pipe)
		return {}, .Not_Trusted
	}
	return Stream{pipe, win.CreateEventW(nil, true, false, nil), win.CreateEventW(nil, true, false, nil)}, nil
}

// Read what has come, waiting for something; 0 when the server is gone.
stream_read :: proc(s: ^Stream, buf: []byte) -> int {
	io := win.OVERLAPPED {
		hEvent = s.read_io,
	}
	n: win.DWORD
	if !win.ReadFile(s.pipe, raw_data(buf), win.DWORD(len(buf)), nil, &io) && win.GetLastError() != win.ERROR_IO_PENDING {
		return 0
	}
	return int(n) if win.GetOverlappedResult(s.pipe, &io, &n, true) else 0
}

stream_write :: proc(s: ^Stream, data: []byte) -> bool {
	data := data
	for len(data) > 0 {
		io := win.OVERLAPPED {
			hEvent = s.write_io,
		}
		n: win.DWORD
		if !win.WriteFile(s.pipe, raw_data(data), win.DWORD(len(data)), nil, &io) && win.GetLastError() != win.ERROR_IO_PENDING {
			return false
		}
		if !win.GetOverlappedResult(s.pipe, &io, &n, true) || n == 0 {
			return false
		}
		data = data[n:]
	}
	return true
}

stream_close :: proc(s: ^Stream) {
	win.CloseHandle(s.pipe)
	win.CloseHandle(s.read_io)
	win.CloseHandle(s.write_io)
}
