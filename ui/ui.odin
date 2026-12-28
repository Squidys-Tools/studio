package main

import "core:hash"
import "core:math"
import "core:strings"
import "gfx"

// A small immediate-mode toolkit: a view draws a control and learns in the same call what
// the pointer did to it. Views measure in CSS px; the toolkit scales them to the display.
Rect :: gfx.Rect

// A control's name, the same every frame.
Id :: distinct u64

Input :: struct {
	mouse:    [2]f32,
	down:     bool,
	pressed:  bool, // the button went down since the last frame
	released: bool,
	moved:    bool,
	wheel:    [2]f32,
	zoom:     bool, // Ctrl is held, so the wheel zooms
	shift:    bool,
	middle:   bool, // the button is the middle one
}

Cursor :: enum {
	Arrow,
	Sideways,
	Move,
	Text,
}

Ui :: struct {
	r:         ^gfx.Renderer,
	scale:     f32, // device px per CSS px
	size:      [2]f32, // the window in CSS px
	input:     Input,
	dt:        f32, // s since the last frame
	// The control the button went down on; it hears the pointer until the button is let go.
	active:    Id,
	// Set while an open menu takes the pointer, so what lies under it does not.
	covered:   bool,
	glow:      map[Id]f32, // how far each control's hover has faded in
	animating: bool, // something is mid-fade, so draw again at once
	cursor:    Cursor, // what the pointer looks like where it is
}

id :: proc(name: string, index := 0) -> Id {
	return Id(hash.fnv64a(transmute([]byte)name) + u64(index) * 0x9e37_79b9_7f4a_7c15)
}

contains :: proc(rect: Rect, p: [2]f32) -> bool {
	return p.x >= rect.x && p.x < rect.x + rect.w && p.y >= rect.y && p.y < rect.y + rect.h
}

inset :: proc(rect: Rect, x, y: f32) -> Rect {
	return {rect.x + x, rect.y + y, max(rect.w - 2 * x, 0), max(rect.h - 2 * y, 0)}
}

// Take a strip off one side of `rect`.
cut_left :: proc(rect: ^Rect, width: f32) -> Rect {
	w := min(width, rect.w)
	out := Rect{rect.x, rect.y, w, rect.h}
	rect.x += w
	rect.w -= w
	return out
}

cut_right :: proc(rect: ^Rect, width: f32) -> Rect {
	w := min(width, rect.w)
	rect.w -= w
	return {rect.x + rect.w, rect.y, w, rect.h}
}

cut_top :: proc(rect: ^Rect, height: f32) -> Rect {
	h := min(height, rect.h)
	out := Rect{rect.x, rect.y, rect.w, h}
	rect.y += h
	rect.h -= h
	return out
}

cut_bottom :: proc(rect: ^Rect, height: f32) -> Rect {
	h := min(height, rect.h)
	rect.h -= h
	return {rect.x, rect.y + rect.h, rect.w, h}
}

// ---------------------------------------------------------------- drawing

// To device px, on whole ones, so edges stay sharp at any scale.
@(private = "file")
device :: proc(ui: ^Ui, rect: Rect) -> Rect {
	x0, y0 := math.round(rect.x * ui.scale), math.round(rect.y * ui.scale)
	x1, y1 := math.round((rect.x + rect.w) * ui.scale), math.round((rect.y + rect.h) * ui.scale)
	return {x0, y0, x1 - x0, y1 - y0}
}

box :: proc(ui: ^Ui, rect: Rect, fill: gfx.Color, radius: f32 = 0, edge: gfx.Color = {}) {
	border := max(math.round(ui.scale), 1) if edge.a > 0 else 0
	gfx.box(ui.r, device(ui, rect), fill, radius * ui.scale, border, edge)
}

shadow :: proc(ui: ^Ui, rect: Rect, radius, blur, drop: f32, color := SHADOW) {
	moved := rect
	moved.y += drop
	gfx.box(ui.r, device(ui, moved), color, (radius + blur / 2) * ui.scale, soft = blur * ui.scale)
}

line :: proc(ui: ^Ui, a, b: [2]f32, width: f32, color: gfx.Color) {
	gfx.line(ui.r, a * ui.scale, b * ui.scale, width * ui.scale, color)
}

clip :: proc(ui: ^Ui, rect: Rect) {
	gfx.push_clip(ui.r, device(ui, rect))
}

unclip :: proc(ui: ^Ui) {
	gfx.pop_clip(ui.r)
}

text_width :: proc(ui: ^Ui, font: gfx.Font, size: f32, text: string) -> f32 {
	return gfx.text_width(ui.r, font, size * ui.scale, text) / ui.scale
}

Align :: enum {
	Left,
	Center,
	Right,
}

// One line of text, centred in the height of `rect` and cut with an ellipsis to its width.
label :: proc(ui: ^Ui, rect: Rect, text: string, color := INK, size: f32 = TEXT_MD, font := gfx.Font.Sans, align := Align.Left) {
	px := size * ui.scale
	shown := gfx.fit(ui.r, font, px, text, rect.w * ui.scale)
	x := rect.x * ui.scale
	if align != .Left {
		room := rect.w * ui.scale - gfx.text_width(ui.r, font, px, shown)
		x += room if align == .Right else room / 2
	}
	y := (rect.y + rect.h / 2) * ui.scale + gfx.cap_height(ui.r, font, px) / 2
	gfx.text(ui.r, font, px, x, y, color, shown)
}

// Break `text` into lines no wider than `width`, at spaces where it can.
wrap :: proc(ui: ^Ui, text: string, width: f32, size: f32 = TEXT_MD, font := gfx.Font.Sans) -> []string {
	lines := make([dynamic]string, context.temp_allocator)
	rest := text
	for paragraph in strings.split_lines_iterator(&rest) {
		left := paragraph
		for left != "" {
			end, space := len(left), 0
			for c, i in left {
				if c == ' ' {
					space = i
				}
				if i > 0 && text_width(ui, font, size, left[:i]) > width {
					end = space if space > 0 else i
					break
				}
			}
			append(&lines, left[:end])
			left = strings.trim_left_space(left[end:])
		}
	}
	return lines[:]
}

// ---------------------------------------------------------------- controls

Interaction :: struct {
	hover:   bool,
	held:    bool,
	pressed: bool, // the button went down on it
	clicked: bool, // and came up on it
	glow:    f32, // 0 to 1, for fading a hover in and out
}

// What the pointer is doing to the control over `rect`. `over` is for controls of an open
// menu, which the menu does not cover, and `middle` for those the middle button works on too.
interact :: proc(ui: ^Ui, control: Id, rect: Rect, over := false, middle := false) -> (out: Interaction) {
	inside := contains(rect, ui.input.mouse) && (over || !ui.covered)
	out.hover = inside && (ui.active == 0 || ui.active == control)
	if inside && ui.input.pressed && ui.active == 0 && (middle || !ui.input.middle) {
		ui.active = control
		out.pressed = true
	}
	out.held = ui.active == control
	if out.held && ui.input.released {
		out.clicked = inside
	}
	lit: f32 = 1 if out.hover || out.held else 0
	out.glow = ui.glow[control]
	if out.glow != lit {
		step := ui.dt / MICRO
		out.glow = clamp(lit, out.glow - step, out.glow + step)
		ui.glow[control] = out.glow
		if out.glow != lit {
			ui.animating = true
		}
	}
	if out.glow == 0 {
		delete_key(&ui.glow, control)
	}
	return
}

Icon :: enum {
	Chevron_Down,
	Step_Back,
	Step_Forward,
	Previous,
	Next,
	Play,
	Pause,
	Loop,
	Sound,
	Muted,
	Fit,
	Undo,
	Redo,
}

// Icons are strokes on a 16 px grid.
icon :: proc(ui: ^Ui, rect: Rect, which: Icon, color: gfx.Color) {
	x, y := rect.x + rect.w / 2 - 8, rect.y + rect.h / 2 - 8
	stroke :: proc(ui: ^Ui, x, y: f32, color: gfx.Color, points: ..[2]f32) {
		for i in 1 ..< len(points) {
			line(ui, points[i - 1] + {x, y}, points[i] + {x, y}, 1.5, color)
		}
	}
	switch which {
	case .Chevron_Down:
		stroke(ui, x, y, color, {5, 6.5}, {8, 9.5}, {11, 6.5})
	case .Step_Back:
		stroke(ui, x, y, color, {9.5, 4.5}, {6, 8}, {9.5, 11.5})
	case .Step_Forward:
		stroke(ui, x, y, color, {6.5, 4.5}, {10, 8}, {6.5, 11.5})
	case .Previous:
		stroke(ui, x, y, color, {11, 4.5}, {7.5, 8}, {11, 11.5})
		stroke(ui, x, y, color, {5, 4.5}, {5, 11.5})
	case .Next:
		stroke(ui, x, y, color, {5, 4.5}, {8.5, 8}, {5, 11.5})
		stroke(ui, x, y, color, {11, 4.5}, {11, 11.5})
	case .Play:
		stroke(ui, x, y, color, {5.5, 4}, {12, 8}, {5.5, 12}, {5.5, 4})
	case .Pause:
		stroke(ui, x, y, color, {5.5, 4}, {5.5, 12})
		stroke(ui, x, y, color, {10.5, 4}, {10.5, 12})
	case .Loop:
		stroke(ui, x, y, color, {11, 2.5}, {13, 4.5}, {11, 6.5})
		stroke(ui, x, y, color, {13, 4.5}, {4, 4.5}, {3, 5.5}, {3, 7.5})
		stroke(ui, x, y, color, {5, 13.5}, {3, 11.5}, {5, 9.5})
		stroke(ui, x, y, color, {3, 11.5}, {12, 11.5}, {13, 10.5}, {13, 8.5})
	case .Sound, .Muted:
		stroke(ui, x, y, color, {2.5, 6.3}, {5, 6.3}, {8, 3.8}, {8, 12.2}, {5, 9.7}, {2.5, 9.7}, {2.5, 6.3})
		if which == .Sound {
			stroke(ui, x, y, color, {10.6, 6}, {11.4, 8}, {10.6, 10})
			stroke(ui, x, y, color, {12.6, 4.4}, {13.9, 8}, {12.6, 11.6})
		} else {
			stroke(ui, x, y, color, {10.8, 6.4}, {14, 9.6})
			stroke(ui, x, y, color, {14, 6.4}, {10.8, 9.6})
		}
	case .Fit:
		stroke(ui, x, y, color, {5, 5.5}, {2.5, 8}, {5, 10.5})
		stroke(ui, x, y, color, {11, 5.5}, {13.5, 8}, {11, 10.5})
		stroke(ui, x, y, color, {2.5, 8}, {13.5, 8})
	case .Undo:
		stroke(ui, x, y, color, {5.5, 3}, {2.8, 5.7}, {5.5, 8.4})
		stroke(ui, x, y, color, {2.8, 5.7}, {9.6, 5.7}, {12, 6.7}, {13, 9}, {12, 11.3}, {9.6, 12.3}, {6.5, 12.3})
	case .Redo:
		stroke(ui, x, y, color, {10.5, 3}, {13.2, 5.7}, {10.5, 8.4})
		stroke(ui, x, y, color, {13.2, 5.7}, {6.4, 5.7}, {4, 6.7}, {3, 9}, {4, 11.3}, {6.4, 12.3}, {9.5, 12.3})
	}
}

// `on` is for a button that stays pressed.
icon_button :: proc(ui: ^Ui, name: string, rect: Rect, which: Icon, enabled := true, on := false) -> bool {
	if !enabled {
		icon(ui, rect, which, BORDER_STRONG)
		return false
	}
	pointer := interact(ui, id(name), rect)
	box(ui, rect, fade(HOVER, pointer.glow), RADIUS_CONTROL)
	icon(ui, rect, which, ACCENT_STRONG if on else mix(INK_SOFT, INK_STRONG, pointer.glow))
	return pointer.clicked
}

text_button :: proc(ui: ^Ui, name: string, rect: Rect, text: string) -> bool {
	on := interact(ui, id(name), rect)
	box(ui, rect, mix(RAISED, HOVER, on.glow), RADIUS_CONTROL, BORDER_STRONG)
	label(ui, rect, text, INK, TEXT_SM, .Sans_Medium, .Center)
	return on.clicked
}

// A button that opens a menu: what is chosen now, and a chevron. Returns its click and the
// room it took.
picker :: proc(ui: ^Ui, name: string, x, y, h, max_w: f32, caption, value: string, open: bool) -> (clicked: bool, rect: Rect) {
	PAD :: 8
	caption_w := text_width(ui, .Sans, TEXT_MD, caption) + 6 if caption != "" else 0
	value_w := text_width(ui, .Sans_Medium, TEXT_MD, value) + 1
	rect = {x, y, min(PAD + caption_w + value_w + 20 + 4, max_w), h}
	on := interact(ui, id(name), rect)
	box(ui, rect, fade(HOVER, 1 if open else on.glow), RADIUS_CONTROL)
	inner := rect
	cut_left(&inner, PAD)
	label(ui, cut_left(&inner, caption_w), caption, MUTED)
	arrow := cut_right(&inner, 20)
	arrow.x -= 2
	label(ui, inner, value, INK, font = .Sans_Medium)
	icon(ui, arrow, .Chevron_Down, MUTED)
	return on.clicked, rect
}

// A row of choices, one of them on. Returns the one clicked, or -1.
segmented :: proc(ui: ^Ui, name: string, right, y, h: f32, choices: []string, chosen: int) -> (clicked: int, left: f32) {
	PAD :: 10
	clicked = -1
	width: f32 = 4
	for choice in choices {
		width += text_width(ui, .Sans_Medium, TEXT_SM, choice) + 2 * PAD
	}
	left = right - width
	box(ui, {left, y, width, h}, RAISED, RADIUS_CONTROL)
	x := left + 2
	for choice, i in choices {
		rect := Rect{x, y + 2, text_width(ui, .Sans_Medium, TEXT_SM, choice) + 2 * PAD, h - 4}
		on := interact(ui, id(name, i + 1), rect)
		if i == chosen {
			box(ui, rect, BORDER_STRONG, RADIUS_CONTROL - 2)
		}
		label(ui, rect, choice, INK_STRONG if i == chosen else mix(MUTED, INK, on.glow), TEXT_SM, .Sans_Medium, .Center)
		if on.clicked {
			clicked = i
		}
		x += rect.w
	}
	return
}
