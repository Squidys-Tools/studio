use blitz_traits::node_id::NodeId;
use parley::ContentWidths;

use super::TextBrush;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineLayoutBoxKind {
    Inline,
    Floated,
    Absolute,
}

#[derive(Clone, Copy)]
pub(crate) struct InlineLayoutBox {
    pub node_id: NodeId,
    pub text_index: usize,
    pub kind: InlineLayoutBoxKind,
}

#[derive(Clone, Default)]
pub struct TextLayout {
    pub text: String,
    pub content_widths: Option<ContentWidths>,
    pub layout: parley::layout::Layout<TextBrush>,
    pub(crate) boxes: Vec<InlineLayoutBox>,
    /// Block-axis offset (in CSS px) of the line boxes from the top of the container's content
    /// box, as applied by `align-content`.
    pub block_offset: f32,
    /// The out-of-flow positions for which some inline span with an inline box below it is a
    /// containing block (as `SPAN_*_CB` flags). The inline root claims those boxes in its place.
    /// Set by each `RunMode::PerformLayout` run of inline layout.
    pub span_cb_flags: stylo_taffy::StyleFlags,
    /// Offset (in physical CSS px) of the unrounded content box origin from the rounded one in
    /// `final_layout`. Paint draws text from the unrounded origin so that it keeps its sub-pixel
    /// position while box edges stay snapped. Set by the `writing-mode` layout pass; zero otherwise.
    pub content_box_subpixel_offset: taffy::Point<f32>,
    /// Maps DOM offsets in the formatting context to byte offsets in `text`.
    pub offset_map: TextOffsetMap,
    /// Lines hidden by `line-clamp` or shortened by `text-overflow: ellipsis`. Set by each
    /// `RunMode::PerformLayout` run of inline layout.
    pub truncation: Option<Box<Truncation>>,
}

/// How paint truncates the lines of an inline formatting context (in layout units).
#[derive(Clone)]
pub struct Truncation {
    /// The number of lines painted: lines past a `line-clamp` are hidden.
    pub line_count: usize,
    /// Lines whose glyphs outside `kept` are hidden, with a marker painted at `marker_x`.
    pub lines: Vec<TruncatedLine>,
    /// The markers that end lines ("…" or a `text-overflow` string), each laid out as a single
    /// line in the inline root's style.
    pub markers: Vec<parley::Layout<TextBrush>>,
}

#[derive(Clone)]
pub struct TruncatedLine {
    pub index: usize,
    /// The x range of the glyphs that stay: an LTR line is cut at its right, an RTL one at its left.
    pub kept: std::ops::Range<f32>,
    pub marker_x: f32,
    /// The index of the line's marker in `Truncation::markers`.
    pub marker: usize,
}

impl Truncation {
    /// The x range of the glyphs of line `index` that are painted.
    pub fn kept(&self, index: usize) -> std::ops::Range<f32> {
        self.lines
            .iter()
            .find(|line| line.index == index)
            .map_or(f32::NEG_INFINITY..f32::INFINITY, |line| line.kept.clone())
    }
}

impl TextLayout {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn content_widths(&mut self) -> ContentWidths {
        *self
            .content_widths
            .get_or_insert_with(|| self.layout.calculate_content_widths())
    }

    /// Whether `byte_index` of `text` is the U+FFFC character that stands in for an in-flow
    /// inline box.
    pub fn is_inline_box_char(&self, byte_index: usize) -> bool {
        self.text
            .get(byte_index..)
            .is_some_and(|rest| rest.starts_with(INLINE_BOX_CHAR))
            && self
                .boxes
                .iter()
                .any(|b| b.text_index == byte_index && b.kind == InlineLayoutBoxKind::Inline)
    }

    /// The byte index in `text` of the U+FFFC character that stands in for `node_id`, if it is
    /// an in-flow inline box of this layout.
    pub fn inline_box_char_index(&self, node_id: NodeId) -> Option<usize> {
        self.boxes
            .iter()
            .find(|b| b.node_id == node_id && b.kind == InlineLayoutBoxKind::Inline)
            .map(|b| b.text_index)
    }

    /// The byte index and node id of each box in document order.
    pub fn boxes_in_document_order(&self) -> impl Iterator<Item = (usize, NodeId)> + '_ {
        self.boxes.iter().map(|b| (b.text_index, b.node_id))
    }
}

pub use parley_web::INLINE_BOX_CHAR;

/// Maps DOM offsets in an inline formatting context to offsets in its layout text, and back.
pub type TextOffsetMap = parley_web::TextOffsetMap<NodeId>;

impl std::fmt::Debug for TextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TextLayout")
    }
}
