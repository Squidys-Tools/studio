package api

import "core:testing"

@(test)
lines_come_whole :: proc(t: ^testing.T) {
	start := 0
	buf := transmute([]byte)string("one\ntwo\nthr")
	line, ok := take_line(buf, &start)
	testing.expect(t, ok)
	testing.expect_value(t, string(line), "one")
	line, ok = take_line(buf, &start)
	testing.expect(t, ok)
	testing.expect_value(t, string(line), "two")
	_, ok = take_line(buf, &start)
	testing.expect(t, !ok)
	testing.expect_value(t, string(buf[start:]), "thr")
}

@(test)
an_answer_is_a_result_or_an_error :: proc(t: ^testing.T) {
	good := `{"jsonrpc":"2.0","id":7,"result":{"text":"wrote a\n","path":"a","width":8,"height":4,"reused":true}}`
	header, ok := parse_header(transmute([]byte)good)
	testing.expect(t, ok)
	testing.expect_value(t, header.id.? or_else 0, 7)
	frame, error := parse_result(transmute([]byte)good, Stage_Frame, context.temp_allocator)
	testing.expect_value(t, error, "")
	testing.expect_value(t, frame.path, "a")
	testing.expect_value(t, frame.width, 8)
	testing.expect(t, frame.reused)

	bad := `{"jsonrpc":"2.0","id":8,"error":{"code":1,"message":"no such film"}}`
	_, error = parse_result(transmute([]byte)bad, Stage_Frame, context.temp_allocator)
	testing.expect_value(t, error, "no such film")
	_, error = parse_result(transmute([]byte)string("{"), Stage_Frame, context.temp_allocator)
	testing.expect(t, error != "")
}

@(test)
events_say_which_film :: proc(t: ^testing.T) {
	line := `{"jsonrpc":"2.0","method":"event","params":{"kind":"film.changed","film":"films/a.film.json"}}`
	header, ok := parse_header(transmute([]byte)line)
	testing.expect(t, ok && header.id == nil)
	testing.expect_value(t, header.method, "event")
	event: Event
	event, ok = parse_event(transmute([]byte)line)
	testing.expect(t, ok)
	testing.expect_value(t, event.kind, "film.changed")
	testing.expect_value(t, event.film.? or_else "", "films/a.film.json")
}
