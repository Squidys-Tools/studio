package main

import "api"
import "core:fmt"
import "core:os"
import "core:path/filepath"
import "core:strings"
import "core:sync"
import "core:thread"
import "core:time"
import SDL "vendor:sdl3"

// How long a server has to answer after it starts. A first start can wait on a virus scan.
START_WAIT :: 20 * time.Second

// What the threads that talk to the server tell the main thread.
Message :: union {
	Connected,
	Failed,
	Line,
	Frame_Done,
	Gone,
}

Connected :: struct {}

// There is no server to talk to, and why.
Failed :: struct {
	reason: string,
}

// An answer or an event on the control connection.
Line :: struct {
	bytes: []byte,
}

// The server hung up.
Gone :: struct {}

// The connections to one `studio serve`, and that process when the UI started it. Two
// connections, because a server answers one client's requests in order, and nothing else
// should wait for a frame to render.
Link :: struct {
	// `studio serve --pipe` name of a running server; empty to start one.
	pipe:    string,
	studio:  string,
	root:    string,
	process: ^SDL.Process,
	control: api.Client,
	worker:  Frame_Worker,
	reader:  ^thread.Thread,
	lock:    sync.Mutex,
	inbox:   [dynamic]Message, // under `lock`
	quit:    bool, // atomic
}

// Run by any thread to make the main one look at its inbox.
@(private = "file")
wake_event: u32

wake_init :: proc() {
	wake_event = SDL.RegisterEvents(1)
}

post :: proc(link: ^Link, message: Message) {
	sync.lock(&link.lock)
	append(&link.inbox, message)
	sync.unlock(&link.lock)
	if wake_event != 0 {
		event: SDL.Event
		event.type = SDL.EventType(wake_event)
		_ = SDL.PushEvent(&event)
	}
}

// The messages that came since the last call; the caller frees what they hold.
take_messages :: proc(link: ^Link) -> []Message {
	sync.guard(&link.lock)
	out := make([]Message, len(link.inbox), context.temp_allocator)
	copy(out, link.inbox[:])
	clear(&link.inbox)
	return out
}

// The `studio` to run: beside this program, or else the one on PATH.
find_studio :: proc() -> string {
	NAME :: "studio.exe" when ODIN_OS == .Windows else "studio"
	if dir, err := os.get_executable_directory(context.temp_allocator); err == nil {
		path, _ := filepath.join({dir, NAME}, context.allocator)
		if os.exists(path) {
			return path
		}
	}
	return strings.clone(NAME)
}

// Start connecting, on a thread of its own; `Connected` or `Failed` follows.
link_start :: proc(pipe, studio, root: string) -> ^Link {
	link := new(Link)
	link.pipe, link.studio, link.root = pipe, studio, root
	link.reader = thread.create_and_start_with_poly_data(link, link_run)
	return link
}

// A path in an answer, which is relative to the root unless it is outside it.
server_path :: proc(link: ^Link, path: string) -> string {
	if os.is_absolute_path(path) {
		return path
	}
	return strings.concatenate({link.root, "/", path}, context.temp_allocator)
}

// Hang up, and stop the server if the UI started it.
link_stop :: proc(link: ^Link) {
	sync.atomic_store(&link.quit, true)
	if link.process == nil {
		// Someone else's server stays up, so its connections do not end by themselves, and
		// their threads wait on them. The process is about to end or the link is dead.
		return
	}
	// The server ends when its stdin closes, which also covers this process crashing.
	_ = SDL.CloseIO(SDL.GetProcessInput(link.process))
	for _ in 0 ..< 200 {
		if SDL.WaitProcess(link.process, false, nil) {
			break
		}
		time.sleep(10 * time.Millisecond)
	}
	_ = SDL.KillProcess(link.process, true)
	SDL.DestroyProcess(link.process)
	link.process = nil
}

@(private = "file")
start_server :: proc(link: ^Link, name: string) -> (pid: int, error: string) {
	c :: proc(s: string) -> cstring {
		return strings.clone_to_cstring(s, context.temp_allocator)
	}
	args := [?]cstring{c(link.studio), "serve", "--stdio", "--pipe", c(name), "--root", c(link.root), nil}
	props := SDL.CreateProperties()
	defer SDL.DestroyProperties(props)
	_ = SDL.SetPointerProperty(props, SDL.PROP_PROCESS_CREATE_ARGS_POINTER, &args)
	_ = SDL.SetNumberProperty(props, SDL.PROP_PROCESS_CREATE_STDIN_NUMBER, i64(SDL.ProcessIO.STDIO_APP))
	_ = SDL.SetNumberProperty(props, SDL.PROP_PROCESS_CREATE_STDOUT_NUMBER, i64(SDL.ProcessIO.STDIO_NULL))
	_ = SDL.SetNumberProperty(props, SDL.PROP_PROCESS_CREATE_STDERR_NUMBER, i64(SDL.ProcessIO.STDIO_INHERITED))
	_ = SDL.SetBooleanProperty(props, SDL.PROP_PROCESS_CREATE_BACKGROUND_BOOLEAN, no_console())
	link.process = SDL.CreateProcessWithProperties(props)
	if link.process == nil {
		return 0, fmt.aprintf("%s does not start: %s", link.studio, SDL.GetError())
	}
	return int(SDL.GetNumberProperty(SDL.GetProcessProperties(link.process), SDL.PROP_PROCESS_PID_NUMBER, 0)), ""
}

@(private = "file")
link_run :: proc(link: ^Link) {
	name, pid := link.pipe, 0
	if name == "" {
		name = fmt.aprintf("studio-ui-%d", os.get_pid())
		error: string
		if pid, error = start_server(link, name); error != "" {
			post(link, Failed{error})
			return
		}
	}
	path := api.pipe_path(name, context.allocator)
	error: string
	if link.control, error = connect(link, path, pid); error != "" {
		post(link, Failed{error})
		return
	}
	if link.worker.client, error = connect(link, path, pid); error != "" {
		post(link, Failed{error})
		return
	}
	worker_start(link)
	post(link, Connected{})
	for {
		line, ok := api.read_line(&link.control)
		if !ok {
			break
		}
		bytes := make([]byte, len(line))
		copy(bytes, line)
		post(link, Line{bytes})
	}
	worker_stop(link)
	post(link, Gone{})
}

// Connect, waiting for a server that was just started to listen.
@(private = "file")
connect :: proc(link: ^Link, path: string, pid: int) -> (client: api.Client, error: string) {
	started := time.tick_now()
	for {
		err: api.Connect_Error
		client, err = api.connect(path, pid)
		switch err {
		case .None:
			return client, ""
		case .Not_Trusted:
			return {}, fmt.aprintf("%s belongs to another program, so the UI hung up.", path)
		case .Not_Listening:
		}
		if pid == 0 {
			return {}, fmt.aprintf("No studio server listens on %s.", path)
		}
		code: i32
		if SDL.WaitProcess(link.process, false, &code) {
			return {}, fmt.aprintf("%s stopped as it started, with code %d.", link.studio, code)
		}
		if time.tick_since(started) > START_WAIT {
			return {}, fmt.aprintf("%s started but does not answer.", link.studio)
		}
		time.sleep(10 * time.Millisecond)
	}
}
