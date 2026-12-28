package gfx

import "core:math"
import "core:unicode/utf8"
import stbtt "vendor:stb/truetype"

ATLAS :: 1024

// Horizontal sub-pixel positions a glyph is drawn at, so letters keep their spacing.
@(private)
PHASES :: 4

Font :: enum {
	Sans,
	Sans_Medium,
	Sans_Semibold,
	Mono,
}

@(private)
FILES := [Font][]byte {
	.Sans          = #load("../fonts/dm-sans-400.ttf"),
	.Sans_Medium   = #load("../fonts/dm-sans-500.ttf"),
	.Sans_Semibold = #load("../fonts/dm-sans-600.ttf"),
	.Mono          = #load("../fonts/dm-mono-500.ttf"),
}

@(private)
Glyph_Key :: struct {
	font:  Font,
	size:  f32, // px
	glyph: i32,
	phase: u8,
}

@(private)
Glyph :: struct {
	x, y, w, h: int, // in the atlas
	dx, dy:     int, // from the pen to its top left
}

@(private)
Atlas :: struct {
	texture: Texture,
	pixels:  []byte,
	glyphs:  map[Glyph_Key]Glyph,
	fonts:   [Font]stbtt.fontinfo,
	// Shelves: glyphs go left to right, and a new row starts under the tallest.
	x, y:    int,
	row:     int,
	dirty:   bool,
	full:    bool,
}

@(private)
atlas_init :: proc(r: ^Renderer) {
	a := &r.atlas
	a.pixels = make([]byte, ATLAS * ATLAS)
	for &info, font in a.fonts {
		ok := stbtt.InitFont(&info, raw_data(FILES[font]), 0)
		assert(bool(ok), "a bundled font does not load")
	}
	a.texture = texture_create(r, ATLAS, ATLAS, a.pixels, .R8_UNORM)
}

@(private)
atlas_destroy :: proc(r: ^Renderer) {
	destroy_texture_now(r, r.atlas.texture)
	delete(r.atlas.pixels)
	delete(r.atlas.glyphs)
}

@(private)
atlas_upload :: proc(r: ^Renderer) {
	a := &r.atlas
	if a.dirty {
		upload(r, a.texture, 0, 0, ATLAS, ATLAS, a.pixels)
		a.dirty = false
	}
	if a.full {
		// Too many sizes have been drawn. Start over: the next frame fills it with what it
		// still uses.
		clear(&a.glyphs)
		a.x, a.y, a.row, a.full = 0, 0, 0, false
	}
}

@(private)
glyph_at :: proc(r: ^Renderer, key: Glyph_Key) -> (g: Glyph, ok: bool) {
	a := &r.atlas
	if g, ok = a.glyphs[key]; ok {
		return
	}
	info := &a.fonts[key.font]
	scale := stbtt.ScaleForMappingEmToPixels(info, key.size)
	shift := f32(key.phase) / PHASES
	x0, y0, x1, y1: i32
	stbtt.GetGlyphBitmapBoxSubpixel(info, key.glyph, scale, scale, shift, 0, &x0, &y0, &x1, &y1)
	g.w, g.h, g.dx, g.dy = int(x1 - x0), int(y1 - y0), int(x0), int(y0)
	if g.w > 0 && g.h > 0 {
		// A texel between glyphs keeps one from bleeding into another.
		if a.x + g.w + 1 > ATLAS {
			a.x = 0
			a.y += a.row + 1
			a.row = 0
		}
		if a.y + g.h + 1 > ATLAS {
			a.full = true
			return {}, false
		}
		g.x, g.y = a.x, a.y
		out := raw_data(a.pixels[g.y * ATLAS + g.x:])
		// The rows are cleared first, because an atlas that started over still has old glyphs.
		for row in 0 ..= g.h {
			start := (g.y + row) * ATLAS + g.x
			for &p in a.pixels[start:][:g.w + 1] {
				p = 0
			}
		}
		stbtt.MakeGlyphBitmapSubpixel(info, out, i32(g.w), i32(g.h), ATLAS, scale, scale, shift, 0, key.glyph)
		a.x += g.w + 1
		a.row = max(a.row, g.h)
		a.dirty = true
	}
	a.glyphs[key] = g
	return g, true
}

// Walk `text` glyph by glyph, with each pen position in px from its start.
@(private)
Walk :: struct {
	info:  ^stbtt.fontinfo,
	scale: f32,
	rest:  string,
	last:  i32,
	x:     f32,
}

@(private)
walk :: proc(r: ^Renderer, font: Font, size: f32, text: string) -> Walk {
	info := &r.atlas.fonts[font]
	return {info = info, scale = stbtt.ScaleForMappingEmToPixels(info, size), rest = text}
}

@(private)
next :: proc(w: ^Walk) -> (glyph: i32, x: f32, ok: bool) {
	if len(w.rest) == 0 {
		return
	}
	c, n := utf8.decode_rune(w.rest)
	w.rest = w.rest[n:]
	glyph = stbtt.FindGlyphIndex(w.info, c)
	if w.last != 0 {
		w.x += f32(stbtt.GetGlyphKernAdvance(w.info, w.last, glyph)) * w.scale
	}
	x = w.x
	advance, bearing: i32
	stbtt.GetGlyphHMetrics(w.info, glyph, &advance, &bearing)
	w.x += f32(advance) * w.scale
	w.last = glyph
	return glyph, x, true
}

// How wide `text` is, in px.
text_width :: proc(r: ^Renderer, font: Font, size: f32, text: string) -> f32 {
	w := walk(r, font, size, text)
	for _ in next(&w) {
	}
	return w.x
}

// How tall a capital is, in px, for centring text on what the eye takes as its height.
cap_height :: proc(r: ^Renderer, font: Font, size: f32) -> f32 {
	info := &r.atlas.fonts[font]
	x0, y0, x1, y1: i32
	stbtt.GetCodepointBox(info, 'H', &x0, &y0, &x1, &y1)
	return f32(y1) * stbtt.ScaleForMappingEmToPixels(info, size)
}

// Draw one line of text with its baseline at `y`.
text :: proc(r: ^Renderer, font: Font, size: f32, x, y: f32, color: Color, text: string) {
	w := walk(r, font, size, text)
	baseline := math.round(y)
	for glyph, at in next(&w) {
		pen := x + at
		whole := math.floor(pen)
		phase := u8((pen - whole) * PHASES)
		g, ok := glyph_at(r, {font, size, glyph, phase})
		if !ok || g.w == 0 || g.h == 0 {
			continue
		}
		push(
			r,
			r.atlas.texture.set,
			Quad {
				rect = {whole + f32(g.dx), baseline + f32(g.dy), f32(g.w), f32(g.h)},
				uv = {f32(g.x) / ATLAS, f32(g.y) / ATLAS, f32(g.x + g.w) / ATLAS, f32(g.y + g.h) / ATLAS},
				fill = color,
				kind = f32(Kind.Glyph),
			},
		)
	}
}

// `text`, or as much of its start as fits in `width` px with an ellipsis.
fit :: proc(r: ^Renderer, font: Font, size: f32, text: string, width: f32, allocator := context.temp_allocator) -> string {
	if text_width(r, font, size, text) <= width {
		return text
	}
	room := width - text_width(r, font, size, "…")
	w := walk(r, font, size, text)
	keep := 0
	for {
		before := len(text) - len(w.rest)
		_, _, ok := next(&w)
		if !ok || w.x > room {
			keep = before
			break
		}
	}
	if room <= 0 {
		return ""
	}
	out := make([]byte, keep + len("…"), allocator)
	copy(out, text[:keep])
	copy(out[keep:], "…")
	return string(out)
}
