package api

import "core:encoding/json"
import "core:fmt"
import "core:strings"

Connect_Error :: enum {
	None,
	// Nothing answers there.
	Not_Listening,
	// Something does, but it is not the server we started, or runs as another user.
	Not_Trusted,
}

// A connection to `studio serve` (docs/api.md): JSON-RPC 2.0, one object per line. One
// thread may read while another sends.
Client :: struct {
	stream:  Stream,
	last_id: u64,
	// What has been read; the lines before `start` have been handed out.
	buf:     [dynamic]byte,
	start:   int,
}

connect :: proc(path: string, pid := 0) -> (c: Client, err: Connect_Error) {
	c.stream = stream_open(path, pid) or_return
	return
}

disconnect :: proc(c: ^Client) {
	stream_close(&c.stream)
	delete(c.buf)
	c^ = {}
}

// Send a request; its answer carries the id returned. False when the server is gone.
send :: proc(c: ^Client, method: string, params: any) -> (id: u64, ok: bool) {
	c.last_id += 1
	b := strings.builder_make(context.temp_allocator)
	fmt.sbprintf(&b, `{{"jsonrpc":"2.0","id":%d,"method":"%s","params":`, c.last_id, method)
	if err := json.marshal_to_builder(&b, params); err != nil {
		fmt.panicf("%s: params that are not JSON: %v", method, err)
	}
	strings.write_string(&b, "}\n")
	return c.last_id, stream_write(&c.stream, b.buf[:])
}

// Split the first line off `buf`, from `start`.
@(private)
take_line :: proc(buf: []byte, start: ^int) -> (line: []byte, ok: bool) {
	for b, i in buf[start^:] {
		if b == '\n' {
			line = buf[start^:][:i]
			start^ += i + 1
			return line, true
		}
	}
	return nil, false
}

// The next line from the server, waiting for one; valid until the next call. False when
// the server is gone.
read_line :: proc(c: ^Client) -> (line: []byte, ok: bool) {
	for {
		if line, ok = take_line(c.buf[:], &c.start); ok {
			return
		}
		remove_range(&c.buf, 0, c.start)
		c.start = 0
		have := len(c.buf)
		resize(&c.buf, have + 64 * 1024)
		n := stream_read(&c.stream, c.buf[have:])
		resize(&c.buf, have + max(n, 0))
		if n <= 0 {
			return nil, false
		}
	}
}

// What a line is: the answer to the request `id`, or an event.
Header :: struct {
	id:     Maybe(u64) `json:"id"`,
	method: string `json:"method"`,
}

parse_header :: proc(line: []byte) -> (h: Header, ok: bool) {
	ok = json.unmarshal(line, &h, allocator = context.temp_allocator) == nil
	return
}

parse_event :: proc(line: []byte, allocator := context.temp_allocator) -> (e: Event, ok: bool) {
	Notification :: struct {
		params: Event `json:"params"`,
	}
	n: Notification
	ok = json.unmarshal(line, &n, allocator = allocator) == nil
	return n.params, ok
}

// The result an answer carries, or the message of the error it carries instead. Both are
// allocated with `allocator`.
parse_result :: proc(line: []byte, $Result: typeid, allocator := context.allocator) -> (result: Result, error: string) {
	Answer :: struct {
		result: Result `json:"result"`,
		error:  Maybe(Error_Object) `json:"error"`,
	}
	answer: Answer
	if err := json.unmarshal(line, &answer, allocator = allocator); err != nil {
		return {}, fmt.aprintf("an answer the UI cannot read: %v", err, allocator = allocator)
	}
	if e, failed := answer.error.?; failed {
		return {}, e.message if e.message != "" else "the command failed"
	}
	return answer.result, ""
}

// Send a request and wait for its answer, passing over events. `gone` when the server is.
call :: proc(
	c: ^Client,
	method: string,
	params: any,
	$Result: typeid,
	allocator := context.allocator,
) -> (
	result: Result,
	error: string,
	gone: bool,
) {
	id, sent := send(c, method, params)
	if !sent {
		return {}, "", true
	}
	for {
		line, ok := read_line(c)
		if !ok {
			return {}, "", true
		}
		h, known := parse_header(line)
		if known && h.id == id {
			result, error = parse_result(line, Result, allocator)
			return
		}
	}
}
