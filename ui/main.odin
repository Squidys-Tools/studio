// Studio's window (docs/ui.md): opens a film, shows its frames and scrubs through them. It
// is one client of the command API (docs/api.md) and does nothing an agent cannot.
package main

import "core:c"
import "core:fmt"
import "core:math"
import "core:os"
import "core:path/filepath"
import "core:strconv"
import "core:strings"
import "core:time"
import "gfx"
import SDL "vendor:sdl3"
import stbi "vendor:stb/image"

USAGE :: `usage: studio-ui [<film>] [options]

  <film>            a film to open; without one, choose from the project's
  --root <dir>      the project directory (the current one)
  --at <seconds>    where in the film to start
  --pipe <name>     use the studio server on this pipe instead of starting one
  --studio <path>   the studio program to start (the one beside this program)
  --software        render frames on the CPU
  --shot <out.png>  draw the window to a file instead of the screen, and exit
  --size <w>x<h>    the window's size, or the shot's, in CSS px (1280x800)
  --scale <n>       the shot's device px per CSS px (1)
  --validate        report misuse of Vulkan; needs its validation layers`

Args :: struct {
	using options: Options,
	shot:          string,
	size:          [2]int,
	scale:         f32,
	validate:      bool,
}

parse_args :: proc(args: []string) -> (out: Args, error: string) {
	out.size, out.scale = {1280, 800}, 1
	out.root = "."
	film := ""
	for i := 0; i < len(args); i += 1 {
		arg := args[i]
		switch arg {
		case "--software":
			out.software = true
			continue
		case "--validate":
			out.validate = true
			continue
		case "--root", "--at", "--pipe", "--studio", "--shot", "--size", "--scale":
		case:
			if strings.has_prefix(arg, "-") {
				return out, fmt.tprintf("no option `%s`", arg)
			}
			if film != "" {
				return out, "give one film"
			}
			film = arg
			continue
		}
		i += 1
		if i == len(args) {
			return out, fmt.tprintf("%s needs a value", arg)
		}
		value := args[i]
		ok := true
		switch arg {
		case "--root":
			out.root = value
		case "--at":
			out.at, ok = strconv.parse_f64(value)
			ok &&= out.at >= 0
		case "--pipe":
			out.pipe = value
		case "--studio":
			out.studio = value
		case "--shot":
			out.shot = value
		case "--size":
			w, _, h := strings.partition(value, "x")
			w_ok, h_ok: bool
			out.size.x, w_ok = strconv.parse_int(w, 10)
			out.size.y, h_ok = strconv.parse_int(h, 10)
			ok = w_ok && h_ok && min(out.size.x, out.size.y) >= 320 && max(out.size.x, out.size.y) <= 8192
		case "--scale":
			out.scale, ok = strconv.parse_f32(value)
			ok &&= out.scale >= 0.5 && out.scale <= 4
		}
		if !ok {
			return out, fmt.tprintf("%s cannot be `%s`", arg, value)
		}
	}
	root, err := os.get_absolute_path(out.root, context.allocator)
	if err != nil {
		return out, fmt.tprintf("--root %s: %v", out.root, err)
	}
	out.root = root
	if film != "" {
		out.film = film_path(film, root)
	}
	return
}

// How the server names a film given as a path from here: relative to the root when it is in
// it, with `/`.
film_path :: proc(path, root: string) -> string {
	full, err := os.get_absolute_path(path, context.temp_allocator)
	if err != nil {
		full = path
	}
	full, _ = filepath.replace_separators(full, '/', context.temp_allocator)
	base, _ := filepath.replace_separators(root, '/', context.temp_allocator)
	base = strings.concatenate({strings.trim_right(base, "/"), "/"}, context.temp_allocator)
	return strings.clone(strings.trim_prefix(full, base))
}

main :: proc() {
	args, error := parse_args(os.args[1:])
	if error != "" {
		fmt.eprintfln("%s\n%s", error, USAGE)
		os.exit(2)
	}
	if args.studio == "" {
		args.studio = find_studio()
	}
	code := shoot(args) if args.shot != "" else run(args)
	// Counted here, because closing down can be misuse too.
	if gfx.problems() > 0 {
		code = 1
	}
	os.exit(code)
}

// Say why there is no window, where someone who did not start from a terminal sees it.
@(private = "file")
give_up :: proc(reason: string) -> int {
	fmt.eprintfln("studio-ui: %s", reason)
	_ = SDL.ShowSimpleMessageBox({.ERROR}, "Studio cannot open", strings.clone_to_cstring(reason), nil)
	return 1
}

@(private = "file")
run :: proc(args: Args) -> int {
	leave_console()
	_ = SDL.SetAppMetadata("Studio", nil, "tools.squidys.studio")
	if !SDL.Init({.VIDEO}) {
		return give_up(fmt.tprintf("There is no display to open a window on: %s", SDL.GetError()))
	}
	defer SDL.Quit()
	window := SDL.CreateWindow("Studio", i32(args.size.x), i32(args.size.y), {.VULKAN, .RESIZABLE, .HIGH_PIXEL_DENSITY})
	if window == nil {
		return give_up(fmt.tprintf("The window does not open: %s", SDL.GetError()))
	}
	defer SDL.DestroyWindow(window)
	_ = SDL.SetWindowMinimumSize(window, 900, 560)
	r, error := gfx.create(window, args.size.x, args.size.y, args.validate)
	if error != "" {
		return give_up(error)
	}
	defer gfx.destroy(r)
	wake_init()

	app: App
	app_init(&app, args.options)
	defer link_stop(app.link)
	defer cache_clear(&app.cache, r)
	defer editor_destroy(&app.editor)
	defer sound_unload(&app.player.sound)
	ui := Ui {
		r = r,
	}
	cursors: [Cursor]^SDL.Cursor
	for which in Cursor {
		cursors[which] = SDL.CreateSystemCursor(CURSORS[which])
	}
	defer for cursor in cursors {
		SDL.DestroyCursor(cursor)
	}
	cursor := Cursor.Arrow
	last := time.tick_now()
	wait := 0.0
	title := ""
	for {
		// Sleep until something happens, a request falls due, or at once mid-fade.
		event: SDL.Event
		ui.input.pressed, ui.input.released, ui.input.moved, ui.input.wheel = false, false, false, {}
		timeout: i32 = -1 if wait < 0 else i32(math.ceil(wait * 1000))
		for got := SDL.WaitEventTimeout(&event, timeout); got; got = SDL.PollEvent(&event) {
			if !handle(&ui, &app, r, window, &event) {
				return 0
			}
			if ui.input.pressed || ui.input.released {
				break // so a press and its release are never one frame's
			}
		}
		playing := play_update(&app)
		ui.dt = min(f32(time.duration_seconds(time.tick_lap_time(&last))), 0.1)
		app_receive(&app, r)
		if app.film.title != title {
			title = app.film.title
			name := fmt.tprintf("%s · Studio", title) if title != "" else "Studio"
			_ = SDL.SetWindowTitle(window, strings.clone_to_cstring(name, context.temp_allocator))
		}

		density := SDL.GetWindowDisplayScale(window)
		ui.scale = density if density > 0 else 1
		wait = playing
		if gfx.begin(r) {
			wait = soonest(step(&ui, &app), playing)
			gfx.end(r, APP)
			if r.stale {
				wait = 0
			}
		}
		if ui.cursor != cursor {
			cursor = ui.cursor
			_ = SDL.SetCursor(cursors[cursor])
		}
		if typing := app.editor.typing.field != ""; typing != SDL.TextInputActive(window) {
			_ = SDL.StartTextInput(window) if typing else SDL.StopTextInput(window)
		}
		free_all(context.temp_allocator)
	}
}

@(private = "file", rodata)
CURSORS := [Cursor]SDL.SystemCursor {
	.Arrow    = .DEFAULT,
	.Sideways = .EW_RESIZE,
	.Move     = .MOVE,
	.Text     = .TEXT,
}

// The sooner of two waits, either of which may be negative for no end.
soonest :: proc(a, b: f64) -> f64 {
	return b if a < 0 else a if b < 0 else min(a, b)
}

// Draw a frame and ask the server for what it lacks. Returns how long the next can wait.
@(private = "file")
step :: proc(ui: ^Ui, app: ^App) -> (wait: f64) {
	ui.size = {f32(ui.r.width), f32(ui.r.height)} / ui.scale
	ui.animating = false
	draw(ui, app)
	wait = app_ask(app)
	if app.busy {
		// For the word that says so to appear.
		if since := now(app) - app.busy_since; since <= 0.25 {
			wait = soonest(wait, 0.26 - since)
		}
	}
	if e := &app.editor; e.message != "" {
		wait = soonest(wait, max(e.message_at + MESSAGE_SECONDS - now(app), 0))
	}
	if ui.animating {
		wait = 0
	}
	return
}

// Take one event in. False to quit.
@(private = "file")
handle :: proc(ui: ^Ui, app: ^App, r: ^gfx.Renderer, window: ^SDL.Window, event: ^SDL.Event) -> bool {
	// SDL gives positions in window coordinates, which on some systems are not device px.
	to_css := SDL.GetWindowPixelDensity(window) / max(ui.scale, 0.01)
	#partial switch event.type {
	case .QUIT, .WINDOW_CLOSE_REQUESTED:
		return false
	case .WINDOW_PIXEL_SIZE_CHANGED, .WINDOW_DISPLAY_SCALE_CHANGED:
		gfx.resized(r)
	case .MOUSE_MOTION:
		ui.input.mouse = {event.motion.x, event.motion.y} * to_css
		ui.input.moved = true
	case .WINDOW_MOUSE_LEAVE:
		if !ui.input.down {
			ui.input.mouse = {-1, -1}
		}
	case .MOUSE_BUTTON_DOWN, .MOUSE_BUTTON_UP:
		button := event.button.button
		// One button at a time: a second one pressed during a drag is not heard.
		if (button == SDL.BUTTON_LEFT || button == SDL.BUTTON_MIDDLE) && ui.input.down != event.button.down && (event.button.down || ui.input.middle == (button == SDL.BUTTON_MIDDLE)) {
			ui.input.mouse = {event.button.x, event.button.y} * to_css
			ui.input.middle = button == SDL.BUTTON_MIDDLE
			ui.input.down = event.button.down
			ui.input.pressed, ui.input.released = event.button.down, !event.button.down
			// A drag goes on past the window's edge.
			_ = SDL.CaptureMouse(event.button.down)
		}
	case .MOUSE_WHEEL:
		ui.input.wheel += {event.wheel.x, event.wheel.y}
		ui.input.zoom = SDL.GetModState() & SDL.KMOD_CTRL != {}
	case .DROP_FILE:
		if event.drop.data != nil {
			app.menu = .None
			open_film(app, film_path(string(event.drop.data), app.options.root))
		}
	case .TEXT_INPUT:
		if app.editor.typing.field != "" {
			typing_insert(&app.editor.typing, string(event.text.text))
		}
	case .KEY_DOWN, .KEY_UP:
		ui.input.shift = event.key.mod & SDL.KMOD_SHIFT != {}
		if event.type == .KEY_UP {
			return true
		}
		return key(app, event.key.key, event.key.mod, event.key.repeat)
	}
	return true
}

@(private = "file")
key :: proc(app: ^App, k: SDL.Keycode, mod: SDL.Keymod, repeat: bool) -> bool {
	command := mod & (SDL.KMOD_CTRL | SDL.KMOD_GUI) != {}
	shift := mod & SDL.KMOD_SHIFT != {}
	typing := &app.editor.typing
	if command {
		switch k {
		case SDL.K_Q, SDL.K_W:
			return false
		case SDL.K_A:
			typing.all = true
		case SDL.K_Z, SDL.K_Y:
			if typing.field != "" {
				typing_stop(app)
			} else if shift || k == SDL.K_Y {
				edit_redo(app)
			} else {
				edit_undo(app)
			}
		case SDL.K_O:
			open_menu(app, .Films)
		}
		return true
	}
	if app.menu != .None {
		rows := menu_rows(app)
		switch k {
		case SDL.K_ESCAPE:
			app.menu = .None
		case SDL.K_UP:
			app.menu_choice = max(app.menu_choice - 1, 0)
		case SDL.K_DOWN:
			app.menu_choice = min(app.menu_choice + 1, rows - 1)
		case SDL.K_RETURN, SDL.K_KP_ENTER:
			menu_pick(app, app.menu_choice)
		}
		return true
	}
	if typing.field != "" {
		switch k {
		case SDL.K_ESCAPE:
			typing_stop(app)
		case SDL.K_RETURN, SDL.K_KP_ENTER, SDL.K_TAB:
			typing_done(app)
		case SDL.K_LEFT:
			typing_key(typing, .Left)
		case SDL.K_RIGHT:
			typing_key(typing, .Right)
		case SDL.K_HOME:
			typing_key(typing, .Home)
		case SDL.K_END:
			typing_key(typing, .End)
		case SDL.K_BACKSPACE:
			typing_key(typing, .Back)
		case SDL.K_DELETE:
			typing_key(typing, .Delete)
		}
		return true
	}
	if !app.film.loaded {
		return true
	}
	second := int(math.round(app.film.fps))
	switch k {
	case SDL.K_SPACE:
		if !repeat {
			play_toggle(app)
		}
	case SDL.K_L:
		app.player.loop = !app.player.loop
	case SDL.K_M:
		play_mute(app)
	case SDL.K_LEFT:
		go_to(app, app.frame - (second if shift else 1))
	case SDL.K_RIGHT:
		go_to(app, app.frame + (second if shift else 1))
	case SDL.K_UP:
		go_to_shot(app, -1)
	case SDL.K_DOWN:
		go_to_shot(app, 1)
	case SDL.K_HOME:
		go_to(app, 0)
	case SDL.K_END:
		go_to(app, app.film.frames - 1)
	case SDL.K_F:
		app.view = view_all(app.film.duration)
	case SDL.K_1 ..= SDL.K_6:
		app.pass = Pass(k - SDL.K_1)
	}
	return true
}

// Draw the window to a PNG once it shows all it will, with no display. An agent's way to see
// the UI, and the tests'.
@(private = "file")
shoot :: proc(args: Args) -> int {
	WAIT :: 120 * time.Second
	size := [2]int{int(f32(args.size.x) * args.scale), int(f32(args.size.y) * args.scale)}
	r, error := gfx.create(nil, size.x, size.y, args.validate)
	if error != "" {
		fmt.eprintfln("studio-ui: %s", error)
		return 1
	}
	defer gfx.destroy(r)
	app: App
	app_init(&app, args.options)
	app.silent = true
	defer link_stop(app.link)
	defer cache_clear(&app.cache, r)
	defer editor_destroy(&app.editor)
	ui := Ui {
		r     = r,
		scale = args.scale,
	}
	ui.input.mouse = {-1, -1}
	for {
		app_receive(&app, r)
		gfx.begin(r)
		_ = step(&ui, &app)
		gfx.end(r, APP)
		// Decided after drawing, because drawing is what sets the size a frame is wanted at.
		if app_settled(&app) {
			break
		}
		if time.tick_since(app.started) > WAIT {
			fmt.eprintln("studio-ui: the frame did not come in time")
			return 1
		}
		free_all(context.temp_allocator)
		time.sleep(5 * time.Millisecond)
	}
	app.busy = false // a frame asked for again is not worth saying in a still
	gfx.begin(r)
	draw(&ui, &app)
	gfx.end(r, APP)
	pixels := gfx.read_pixels(r)
	path := strings.clone_to_cstring(args.shot)
	if stbi.write_png(path, i32(size.x), i32(size.y), 4, raw_data(pixels), c.ptrdiff_t(size.x * 4)) == 0 {
		fmt.eprintfln("studio-ui: %s cannot be written", args.shot)
		return 1
	}
	if trouble := app_error(&app); trouble != "" {
		fmt.eprintfln("studio-ui: %s", trouble)
		return 1
	}
	fmt.printfln("wrote %s", args.shot)
	return 0
}
