package main

import "api"
import "core:fmt"
import "core:math"
import "core:slice"
import "core:strings"
import "core:unicode"
import "gfx"

TOP :: 44
INSPECTOR :: 256
TRANSPORT :: 48

// Draw the window and act on what the pointer did.
draw :: proc(ui: ^Ui, app: ^App) {
	ui.covered = app.menu != .None
	ui.cursor, app.editor.dragging = .Arrow, false
	all := Rect{0, 0, ui.size.x, ui.size.y}
	top := cut_top(&all, TOP)
	box(ui, top, FRAME)
	film_picker, copy_picker := top_bar(ui, app, top)

	if app.film.loaded {
		bottom := cut_bottom(&all, TRANSPORT + timeline_height(&app.film))
		box(ui, bottom, FRAME)
		transport(ui, app, cut_top(&bottom, TRANSPORT))
		if to, moved := timeline(ui, app, bottom).?; moved {
			app.frame = to
		}
		inspector(ui, app, cut_right(&all, INSPECTOR))
	}
	stage(ui, app, all)

	switch app.menu {
	case .None:
	case .Films:
		films_menu(ui, app, film_picker)
	case .Copies:
		copies_menu(ui, app, copy_picker)
	}
	if ui.input.released {
		ui.active = 0
	}
}

@(private = "file")
top_bar :: proc(ui: ^Ui, app: ^App, rect: Rect) -> (film_picker, copy_picker: Rect) {
	bar := inset(rect, 8, 8)
	clicked: bool
	half := bar.w * 0.4
	name := app.film.title if app.film.path != "" else "Open a film"
	clicked, film_picker = picker(ui, "films", bar.x, bar.y, bar.h, half, "", name, app.menu == .Films)
	if clicked {
		open_menu(app, .Films)
	}
	if app.film.path != "" {
		clicked, copy_picker = picker(ui, "copies", film_picker.x + film_picker.w + 4, bar.y, bar.h, half, "Filming", copy_name(app), app.menu == .Copies)
		if clicked {
			open_menu(app, .Copies)
		}
	}

	text: string
	color := FAINT
	switch app.status {
	case .Starting:
		text = "Starting studio…"
	case .Stopped:
		text, color = "Studio stopped", DANGER
	case .Ready:
		if playing, tint, on := play_status(app); on {
			text, color = playing, tint
			break
		}
		// Only once it has taken long enough to wonder about.
		if app.busy && now(app) - app.busy_since > 0.25 {
			text, color = "Rendering…", ACCENT
		} else {
			text, color = "Ready", SUCCESS
		}
	}
	if e := &app.editor; e.message != "" && now(app) - e.message_at < MESSAGE_SECONDS && !app.player.on {
		text, color = e.message, DANGER if e.message_is == .Trouble else ACCENT
	}
	right := bar
	right.w -= 8
	if app.film.path != "" {
		cut_left(&right, copy_picker.x + copy_picker.w + 32 - bar.x)
	}
	label(ui, right, text, MUTED, TEXT_SM, align = .Right)
	width := min(text_width(ui, .Sans, TEXT_SM, text), right.w)
	box(ui, {right.x + right.w - width - 14, rect.y + rect.h / 2 - 3, 6, 6}, color, 3)
	return
}

// ---------------------------------------------------------------- the picture

@(private = "file")
stage :: proc(ui: ^Ui, app: ^App, rect: Rect) {
	area := inset(rect, 20, 20)
	if app.film.path == "" {
		if app.status == .Stopped {
			trouble(ui, app, area, "Studio is not running")
		} else if app.project_known {
			welcome(ui, app, area)
		}
		return
	}
	// Films are 16:9.
	w := min(area.w, area.h * 16 / 9)
	h := w * 9 / 16
	picture := Rect{area.x + (area.w - w) / 2, area.y + (area.h - h) / 2, w, h}
	if app.film.loaded {
		app.frame_size = {int(math.round(w * ui.scale)), int(math.round(h * ui.scale))}
	}
	frame, seen := cache_get(&app.cache, app.shown)
	seen = seen && app.has_shown
	if seen {
		// On whole device px and at its own size, so a full frame shows texel for pixel.
		x, y := math.round(picture.x * ui.scale), math.round(picture.y * ui.scale)
		gfx.image(ui.r, {x, y, f32(app.frame_size.x), f32(app.frame_size.y)}, frame.texture)
	} else if app.film.loaded {
		box(ui, picture, WINDOW)
	}
	if app.film.loaded && app.status == .Ready {
		picture_controls(ui, app, picture)
	}
	switch {
	case app.status == .Stopped:
		trouble(ui, app, picture, "Studio is not running")
	case app.film.problem != "":
		trouble(ui, app, picture, "This film does not load")
	case app_error(app) != "":
		trouble(ui, app, picture, "This frame does not render")
	}
}

// A card over the middle of `rect` with what went wrong and, when it helps, a way on.
@(private = "file")
trouble :: proc(ui: ^Ui, app: ^App, rect: Rect, title: string) {
	PAD, LINE, BUTTON :: 20, 18, 30
	width := min(rect.w - 24, 460)
	lines := wrap(ui, app_error(app), width - 2 * PAD, TEXT_SM, .Mono)
	if len(lines) > 8 {
		lines = lines[:8]
	}
	again := app.status == .Stopped
	height := f32(2 * PAD + 24 + len(lines) * LINE)
	if again {
		height += BUTTON + 14
	}
	card := Rect{rect.x + (rect.w - width) / 2, rect.y + (rect.h - height) / 2, width, height}
	shadow(ui, card, RADIUS_PANEL, 24, 10)
	box(ui, card, RAISED, RADIUS_PANEL, BORDER_STRONG)
	inner := inset(card, PAD, PAD)
	label(ui, cut_top(&inner, 24), title, INK_STRONG, TEXT_LG, .Sans_Semibold)
	for text in lines {
		label(ui, cut_top(&inner, LINE), text, INK_SOFT, TEXT_SM, .Mono)
	}
	if again {
		if text_button(ui, "again", {inner.x, inner.y + 14, 110, BUTTON}, "Start it again") {
			app_reconnect(app)
		}
	}
}

// What the window holds before a film is open.
@(private = "file")
welcome :: proc(ui: ^Ui, app: ^App, area: Rect) {
	ROW :: 52
	films := app.project.films
	width := min(area.w, 520)
	if len(films) == 0 {
		text := fmt.tprintf("A film is a file whose name ends in .film.json. There are none in %s. Drop one on the window to open it.", app.project.root)
		lines := wrap(ui, text, width)
		inner := Rect{area.x + (area.w - width) / 2, area.y + area.h / 2 - 40, width, area.h}
		label(ui, cut_top(&inner, 32), "No films here", INK_STRONG, 18, .Sans_Semibold)
		for l in lines {
			label(ui, cut_top(&inner, 20), l, MUTED)
		}
		return
	}
	rows := min(len(films), max(int((area.h - 48) / ROW), 1))
	list := Rect{area.x + (area.w - width) / 2, area.y + (area.h - f32(rows * ROW + 48)) / 2, width, area.h}
	head := cut_top(&list, 48)
	cut_left(&head, 14)
	label(ui, head, "Open a film", INK_STRONG, 18, .Sans_Semibold)
	for film, i in films[:rows] {
		row := cut_top(&list, ROW)
		on := interact(ui, id("welcome", i), row)
		box(ui, inset(row, 0, 1), fade(RAISED, on.glow), RADIUS_CONTROL + 2)
		film_row(ui, inset(row, 14, 7), film)
		if on.clicked {
			open_film(app, film.path)
		}
	}
}

// A film in a list: its title over its path, and its length.
@(private = "file")
film_row :: proc(ui: ^Ui, rect: Rect, film: api.Film_Item) {
	inner := rect
	problem, broken := film.problem.?
	if !broken {
		label(ui, cut_right(&inner, 56), duration_text(film.duration), MUTED, TEXT_SM, .Mono, .Right)
	}
	label(ui, cut_top(&inner, rect.h / 2), film.title, INK, font = .Sans_Medium)
	label(ui, inner, problem if broken else film.path, DANGER if broken else MUTED, TEXT_SM)
}

// ---------------------------------------------------------------- the transport

@(private = "file")
transport :: proc(ui: ^Ui, app: ^App, rect: Rect) {
	film := &app.film
	bar := inset(rect, 12, 9)
	BUTTON :: 30
	if icon_button(ui, "previous", cut_left(&bar, BUTTON), .Previous, app.frame > 0) {
		go_to_shot(app, -1)
	}
	if icon_button(ui, "back", cut_left(&bar, BUTTON), .Step_Back, app.frame > 0) {
		go_to(app, app.frame - 1)
	}
	play_button(ui, app, cut_left(&bar, BUTTON))
	if icon_button(ui, "forward", cut_left(&bar, BUTTON), .Step_Forward, app.frame < film.frames - 1) {
		go_to(app, app.frame + 1)
	}
	if icon_button(ui, "next", cut_left(&bar, BUTTON), .Next, app.frame < film.frames - 1) {
		go_to_shot(app, 1)
	}
	cut_left(&bar, 6)
	play_options(ui, app, cut_left(&bar, BUTTON), cut_left(&bar, BUTTON))
	cut_left(&bar, 6)
	if icon_button(ui, "undo", cut_left(&bar, BUTTON), .Undo, len(app.editor.undo) > 0) {
		edit_undo(app)
	}
	if icon_button(ui, "redo", cut_left(&bar, BUTTON), .Redo, len(app.editor.redo) > 0) {
		edit_redo(app)
	}
	cut_left(&bar, 10)
	at := timecode(app.frame, film.fps)
	label(ui, cut_left(&bar, text_width(ui, .Mono, TEXT_LG, at) + 10), at, INK_STRONG, TEXT_LG, .Mono)
	of := timecode(film.frames, film.fps)
	label(ui, cut_left(&bar, text_width(ui, .Mono, TEXT_SM, of) + 16), of, FAINT, TEXT_SM, .Mono)

	names := [len(Pass)]string{"Final", "Scene", "Depth", "CoC", "DoF", "Bloom"}
	clicked, left := segmented(ui, "pass", bar.x + bar.w, bar.y, bar.h, names[:], int(app.pass))
	if clicked >= 0 {
		app.pass = Pass(clicked)
	}
	if app.view.span < film.duration - 1e-9 {
		if icon_button(ui, "fit", {left - BUTTON - 8, bar.y, BUTTON, bar.h}, .Fit) {
			app.view = view_all(film.duration)
		}
		left -= BUTTON + 8
	}
	if shots := film.timeline.shots; len(shots) > 0 {
		bar.w = max(left - bar.x - 12, 0)
		label(ui, bar, shots[shot_at(shots, f64(app.frame) / film.fps)].id, MUTED)
	}
}

// ---------------------------------------------------------------- the inspector

// The frame state's groups in the order a shot is set up. Any others follow.
@(private = "file")
GROUPS := [?][2]string{{"camera", "Camera"}, {"dof", "Focus"}, {"light", "Light"}, {"grade", "Grade"}, {"window", "Window"}}

@(private = "file")
ROW :: 22

@(private = "file")
inspector :: proc(ui: ^Ui, app: ^App, rect: Rect) {
	box(ui, rect, FRAME)
	names, _ := slice.map_keys(app.look.values, context.temp_allocator)
	slice.sort(names)
	groups := make([dynamic][2]string, context.temp_allocator)
	append(&groups, ..GROUPS[:])
	for name in names {
		dot := strings.index_byte(name, '.')
		if dot < 0 {
			continue
		}
		known := false
		for g in groups {
			known ||= g[0] == name[:dot]
		}
		if !known {
			append(&groups, [2]string{name[:dot], field_label(name[:dot])})
		}
	}

	view := inset(rect, 0, 0)
	if contains(view, ui.input.mouse) && !ui.covered {
		app.inspector_at -= ui.input.wheel.y * 40
	}
	clip(ui, view)
	y := view.y + 8 - app.inspector_at
	head :: proc(ui: ^Ui, view: Rect, y: ^f32, name: string) {
		label(ui, {view.x + 16, y^, view.w - 32, 30}, name, INK_SOFT, TEXT_SM, .Sans_Semibold)
		y^ += 28
	}
	if len(app.look.titles) > 0 {
		head(ui, view, &y, "Titles")
		for title in app.look.titles {
			row := Rect{view.x + 16, y, view.w - 32, ROW}
			value := fmt.tprintf("%d%%", int(math.round(title.opacity * 100)))
			label(ui, cut_right(&row, 40), value, INK, TEXT_SM, .Mono, .Right)
			label(ui, row, title.text, MUTED, TEXT_SM)
			y += ROW
		}
		y += 10
	}
	for group in groups {
		first := true
		for name in names {
			if !strings.has_prefix(name, group[0]) || len(name) <= len(group[0]) || name[len(group[0])] != '.' {
				continue
			}
			field := name[len(group[0]) + 1:]
			if strings.has_suffix(field, ".y") {
				continue // shown with its x
			}
			if first {
				head(ui, view, &y, group[1])
				first = false
			}
			row := Rect{view.x + 16, y, view.w - 32, ROW}
			right := row.x + row.w
			if strings.has_suffix(field, ".x") {
				field = field[:len(field) - 2]
				right = number_field(ui, app, fmt.tprintf("%s.%s.y", group[0], field), right, y, ROW) - 2
			}
			row.w = number_field(ui, app, name, right, y, ROW) - row.x - 4
			label(ui, row, field_label(field), MUTED, TEXT_SM)
			y += ROW
		}
		if !first {
			y += 10
		}
	}
	unclip(ui)
	content := y + app.inspector_at - view.y
	app.inspector_at = clamp(app.inspector_at, 0, max(content - view.h, 0))
}

// `focalLength` as people write it: `Focal length`.
field_label :: proc(field: string) -> string {
	b := strings.builder_make(context.temp_allocator)
	for c, i in field {
		switch {
		case i == 0:
			strings.write_rune(&b, unicode.to_upper(c))
		case unicode.is_upper(c):
			strings.write_byte(&b, ' ')
			strings.write_rune(&b, unicode.to_lower(c))
		case:
			strings.write_rune(&b, c)
		}
	}
	return strings.to_string(b)
}

// A value to as many places as tell it apart: `900`, `58.5`, `0.012`.
number :: proc(v: f64) -> string {
	text := fmt.tprintf("%.3f" if abs(v) < 10 else "%.1f", v)
	text = strings.trim_right(strings.trim_right(text, "0"), ".") if strings.contains(text, ".") else text
	return "0" if text == "-0" || text == "" else text
}

// ---------------------------------------------------------------- menus

open_menu :: proc(app: ^App, menu: Menu) {
	if app.menu == menu {
		app.menu = .None
		return
	}
	// Films may have come or gone since the last look.
	app.project_stale = true
	app.menu, app.menu_choice = menu, 0
	switch menu {
	case .None:
	case .Films:
		for film, i in app.project.films {
			if film.path == app.film.path {
				app.menu_choice = i
			}
		}
	case .Copies:
		for c, i in app.project.copies {
			if c.path == app.film.copy {
				app.menu_choice = i + 1
			}
		}
	}
}

menu_rows :: proc(app: ^App) -> int {
	switch app.menu {
	case .None:
	case .Films:
		return len(app.project.films)
	case .Copies:
		return len(app.project.copies) + 1 // and none
	}
	return 0
}

// Take the row the keys or the pointer chose.
menu_pick :: proc(app: ^App, row: int) {
	menu := app.menu
	app.menu = .None
	if row < 0 || row >= menu_rows_of(app, menu) {
		return
	}
	switch menu {
	case .None:
	case .Films:
		open_film(app, app.project.films[row].path)
	case .Copies:
		set_copy(app, app.project.copies[row - 1].path if row > 0 else "")
	}
}

@(private = "file")
menu_rows_of :: proc(app: ^App, menu: Menu) -> int {
	saved := app.menu
	defer app.menu = saved
	app.menu = menu
	return menu_rows(app)
}

// The sheet a menu's rows lie on, under what opened it. A press outside closes the menu.
@(private = "file")
menu_sheet :: proc(ui: ^Ui, app: ^App, from: Rect, max_width, row_h: f32) -> (inner: Rect, rows: int) {
	room := ui.size.y - from.y - from.h - 24
	rows = min(menu_rows(app), max(int(room / row_h), 1))
	width := min(max_width, ui.size.x - from.x - 8)
	sheet := Rect{from.x, from.y + from.h + 6, width, f32(rows) * row_h + 12}
	shadow(ui, sheet, RADIUS_PANEL, 24, 10)
	box(ui, sheet, RAISED, RADIUS_PANEL, BORDER_STRONG)
	if ui.input.pressed && !contains(sheet, ui.input.mouse) {
		app.menu = .None
		// This press only closes the menu; the button it landed on should not open it again.
		ui.active = id("closing")
	}
	return inset(sheet, 6, 6), rows
}

// One row of a menu. The pointer moves the choice the keys move.
@(private = "file")
menu_row :: proc(ui: ^Ui, app: ^App, rect: Rect, row: int) -> (inner: Rect, clicked: bool) {
	on := interact(ui, id("menu", row), rect, over = true)
	if on.hover && ui.input.moved {
		app.menu_choice = row
	}
	if app.menu_choice == row {
		box(ui, rect, SELECTION, RADIUS_CONTROL)
	}
	return inset(rect, 10, 0), on.clicked
}

@(private = "file")
films_menu :: proc(ui: ^Ui, app: ^App, from: Rect) {
	ROW :: 46
	list, rows := menu_sheet(ui, app, from, 440, ROW)
	for film, i in app.project.films[:rows] {
		inner, clicked := menu_row(ui, app, cut_top(&list, ROW), i)
		film_row(ui, inset(inner, 0, 5), film)
		if clicked {
			menu_pick(app, i)
			return
		}
	}
}

@(private = "file")
copies_menu :: proc(ui: ^Ui, app: ^App, from: Rect) {
	ROW :: 30
	list, rows := menu_sheet(ui, app, from, 360, ROW)
	for i in 0 ..< rows {
		inner, clicked := menu_row(ui, app, cut_top(&list, ROW), i)
		if i == 0 {
			label(ui, inner, "Nothing, a blank window", INK_SOFT)
		} else {
			c := app.project.copies[i - 1]
			name := text_width(ui, .Sans_Medium, TEXT_MD, c.name) + 12
			label(ui, cut_left(&inner, name), c.name, font = .Sans_Medium)
			label(ui, inner, c.path, MUTED, TEXT_SM, align = .Right)
		}
		if clicked {
			menu_pick(app, i)
			return
		}
	}
}
