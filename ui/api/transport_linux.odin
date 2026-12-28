package api

import "core:fmt"
import "core:os"
import "core:strings"
import "core:sys/linux"

// The socket a server listens on, open for reading on one thread and writing on another.
Stream :: struct {
	fd: linux.Fd,
}

@(private)
peer_credentials :: struct {
	pid: i32,
	uid: u32,
	gid: u32,
}

foreign import libc "system:c"
@(private)
foreign libc {
	getsockopt :: proc "c" (fd, level, name: i32, value: rawptr, len: ^u32) -> i32 ---
}

// Where `studio serve --pipe <name>` listens, as crates/api/src/serve/socket.rs has it.
pipe_path :: proc(name: string, allocator := context.temp_allocator) -> string {
	if strings.contains(name, "/") {
		return strings.clone(name, allocator)
	}
	dir := os.get_env("XDG_RUNTIME_DIR", context.temp_allocator)
	if !strings.has_prefix(dir, "/") {
		tmp := os.get_env("TMPDIR", context.temp_allocator)
		if tmp == "" {
			tmp = "/tmp"
		}
		dir = fmt.tprintf("%s/studio-%d", strings.trim_right(tmp, "/"), linux.geteuid())
	}
	return fmt.aprintf("%s/%s.sock", strings.trim_right(dir, "/"), name, allocator = allocator)
}

// Connect to the server at `path`, and hang up unless it is ours: the process `pid`, or,
// without one, any process of this user or root.
stream_open :: proc(path: string, pid: int) -> (s: Stream, err: Connect_Error) {
	addr := linux.Sock_Addr_Un {
		sun_family = .UNIX,
	}
	if len(path) >= len(addr.sun_path) {
		return {}, .Not_Listening
	}
	copy(addr.sun_path[:], path)
	fd, socket_err := linux.socket(.UNIX, .STREAM, {.CLOEXEC}, .UNSPECIFIED)
	if socket_err != .NONE {
		return {}, .Not_Listening
	}
	if linux.connect(fd, &addr) != .NONE {
		linux.close(fd)
		return {}, .Not_Listening
	}
	SOL_SOCKET, SO_PEERCRED :: 1, 17
	peer: peer_credentials
	size := u32(size_of(peer))
	known := getsockopt(i32(fd), SOL_SOCKET, SO_PEERCRED, &peer, &size) == 0
	trusted := pid == int(peer.pid) if pid != 0 else peer.uid == u32(linux.geteuid()) || peer.uid == 0
	if !known || !trusted {
		linux.close(fd)
		return {}, .Not_Trusted
	}
	return Stream{fd}, nil
}

// Read what has come, waiting for something; 0 when the server is gone.
stream_read :: proc(s: ^Stream, buf: []byte) -> int {
	for {
		n, err := linux.recv(s.fd, buf, {})
		if err == .EINTR {
			continue
		}
		return n if err == .NONE else 0
	}
}

stream_write :: proc(s: ^Stream, data: []byte) -> bool {
	data := data
	for len(data) > 0 {
		// Without NOSIGNAL, writing to a server that died would end this process.
		n, err := linux.send(s.fd, data, {.NOSIGNAL})
		if err == .EINTR {
			continue
		}
		if err != .NONE || n <= 0 {
			return false
		}
		data = data[n:]
	}
	return true
}

stream_close :: proc(s: ^Stream) {
	linux.close(s.fd)
}
