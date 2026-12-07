use blitz_traits::node_id::NodeId;
use parley::{AlignmentOptions, BreakReason, IndentOptions, YieldData};
use style::values::specified::box_::{DisplayInside, DisplayOutside};
use style::values::specified::text::{TextOverflowSide, TextWrapStyle};
use style::values::{
    computed::{BaselineSource, CSSPixelLength, Contain},
    generics::text::GenericTextIndent,
};
use stylo_taffy::CopyStyleGetters;
use taffy::{
    AvailableSpace, AxisStaticPosition, BlockContainerStyle, BlockContext, BlockFormattingContext,
    BoxSizing, CollapsibleMarginSet, CompactLength, CoreStyle as _, Direction, LayoutInput,
    LayoutOutput, LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _, OofCandidate,
    OofCandidates, OofItemStyle, OofPositioningArea, Overflow, Point, RequestedAxis,
    ResolveOrZero as _, RunMode, Size, SizingMode,
};

#[cfg(feature = "floats")]
use parley::{BreakerState, LineBreakData};
#[cfg(feature = "floats")]
use taffy::{BlockItemStyle as _, Clear, ContentSlot, Float, FloatInsets};

use stylo_taffy::StyleFlags;

use crate::layout::LayoutPassState;
use crate::layout::resolve_calc_value;
use crate::node::{
    InlineLayoutBoxKind, NodeFlags, TextBrush, TextLayout, TruncatedLine, Truncation,
};
use crate::text::parley::stylo_to_parley;

/// Rebreak `layout` at the narrowest width that keeps its line count, as Chromium does
/// for `text-wrap: balance` (limited to six lines). The input layout is restored to
/// its unbroken state before returning the width to use for the real line-breaking pass.
fn balanced_max_advance(layout: &mut parley::Layout<TextBrush>, max_advance: f32) -> f32 {
    let unbroken = layout.clone();
    layout.break_all_lines(Some(max_advance));
    let line_count = layout.len();
    if !(2..=6).contains(&line_count) {
        *layout = unbroken;
        return max_advance;
    }

    let average_advance = layout
        .lines()
        .map(|line| line.metrics().advance)
        .sum::<f32>()
        / line_count as f32;
    let mut low = average_advance * 0.8;
    let mut high = max_advance;
    for _ in 0..16 {
        let mid = (low + high) / 2.0;
        let mut trial = unbroken.clone();
        trial.break_all_lines(Some(mid));
        if trial.len() == line_count {
            high = mid;
        } else {
            low = mid;
        }
    }
    *layout = unbroken;
    high
}

#[cfg(not(feature = "floats"))]
fn break_lines_with_alignment_width(
    layout: &mut parley::Layout<TextBrush>,
    break_max_advance: f32,
    alignment_max_advance: f32,
) {
    let mut breaker = layout.break_lines();
    let state = breaker.state_mut();
    state.set_layout_max_advance(break_max_advance);
    state.set_line_max_advance(break_max_advance);
    while let Some(yield_data) = breaker.break_next() {
        if matches!(yield_data, YieldData::LineBreak(_)) {
            breaker.set_prior_line_width(alignment_max_advance);
        }
    }
    breaker.finish();
}

/// Subtract a child's margins from the definite axes of the available space it is laid out in.
/// Taffy's convention is that the parent subtracts a child's margins from the available space
/// before passing it to the child, and that the child does not subtract them again.
fn subtract_margins(mut child_inputs: LayoutInput, margin: taffy::Rect<f32>) -> LayoutInput {
    child_inputs.available_space = child_inputs
        .available_space
        .maybe_sub(margin.sum_axes())
        .maybe_max(Size::ZERO);
    child_inputs
}

/// Layout inputs for a float in an inline formatting context, from `child_inputs`, those of the
/// pass: sized in the containing block's inline room less its margins, with any sizing keyword on
/// its `width` style resolved, and as tall as it needs.
#[cfg(feature = "floats")]
fn float_box_inputs(
    width_style: taffy::Dimension,
    margin: taffy::Rect<f32>,
    child_inputs: LayoutInput,
) -> LayoutInput {
    let mut inputs = inline_box_inputs(width_style, margin, child_inputs);
    inputs.available_space.height = AvailableSpace::MaxContent;
    inputs
}

/// Layout inputs for an atomic inline box, with any sizing keyword on its `width` style
/// (`min-content`, `max-content`, `fit-content`, `fit-content(...)`, `stretch`) resolved
/// into the available space or known width the box is measured with.
fn inline_box_inputs(
    width_style: taffy::Dimension,
    margin: taffy::Rect<f32>,
    child_inputs: LayoutInput,
) -> LayoutInput {
    let mut inputs = subtract_margins(child_inputs, margin);
    let stretch_width = inputs.available_space.width.into_option();
    let percent_basis = child_inputs.parent_size.width;

    match width_style.tag() {
        CompactLength::MIN_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MinContent,
        CompactLength::MAX_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MaxContent,
        CompactLength::FIT_CONTENT_PX_TAG => {
            inputs.available_space.width = AvailableSpace::Definite(width_style.value())
        }
        CompactLength::FIT_CONTENT_PERCENT_TAG => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(basis * width_style.value());
            }
        }
        CompactLength::FIT_CONTENT_KEYWORD_TAG => {
            if let Some(width) = stretch_width {
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ if width_style.is_fit_content_calc() => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(resolve_calc_value(width_style.calc_value(), basis));
            }
        }
        CompactLength::STRETCH_TAG => {
            if let Some(width) = stretch_width {
                inputs.known_dimensions.width = Some(width);
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ => {}
    }
    inputs
}

/// A float met mid-line, laid out but not yet placed in the block formatting context
#[cfg(feature = "floats")]
struct PendingFloat {
    node_id: NodeId,
    output: LayoutOutput,
    margin: taffy::Rect<f32>,
    direction: taffy::FloatDirection,
    clear: Clear,
}

/// Tolerance (in CSS px) for content fitting into a slot
#[cfg(feature = "floats")]
const FIT_TOLERANCE: f32 = 0.001;

#[cfg(feature = "floats")]
fn line_slot_max_advance(slot: &ContentSlot, scale: f32, slack: f32, max_advance: f32) -> f32 {
    (slot.width * scale + slack).min(max_advance)
}

/// Lay out the next line into `slot` (content-box relative, in CSS px)
#[cfg(feature = "floats")]
fn set_line_slot(state: &mut BreakerState, slot: &ContentSlot, scale: f32, slack: f32) {
    // With huge insets, f32 rounding can make the slot slightly wider than the layout
    let max_advance = line_slot_max_advance(slot, scale, slack, state.layout_max_advance());
    state.set_line_max_advance(max_advance);
    state.set_line_x(slot.x * scale);
    state.set_line_y((slot.y * scale) as f64);
}

/// The slot to retry a just-broken line in if it doesn't fit the slot it was laid out into
/// (CSS 2.1 §9.5): a line taller than its slot is retried in the slot narrowed by the floats
/// beside its full height, and a line whose content overflows its slot is moved down to the
/// next slot (or below the floats if there is none). Like browsers, content that can't wrap
/// (`text-wrap-mode: nowrap`) is left to overflow its slot instead of being moved down.
#[cfg(feature = "floats")]
fn retry_line_slot(
    block_ctx: &BlockContext,
    slot: &ContentSlot,
    line: &LineBreakData,
    wraps: bool,
    scale: f32,
) -> Option<ContentSlot> {
    let segment_id = slot.segment_id?;
    let line_y = (line.line_y_start / scale as f64) as f32;
    let line_height = ((line.line_y_end - line.line_y_start) / scale as f64) as f32;
    let advance = (line.metrics.advance - line.metrics.hanging_advance) / scale;

    if wraps && advance > slot.width + FIT_TOLERANCE {
        let next_slot =
            block_ctx.find_content_slot(line_y, line_height, Clear::None, Some(segment_id));
        if next_slot.segment_id.is_some() {
            return Some(next_slot);
        }
        return Some(block_ctx.find_content_slot(line_y, line_height, Clear::Both, None));
    }

    if line_height <= slot.height {
        return None;
    }
    let narrowed_slot = block_ctx.find_content_slot(line_y, line_height, Clear::None, None);
    let narrowed = narrowed_slot.x > slot.x + FIT_TOLERANCE
        || narrowed_slot.width < slot.width - FIT_TOLERANCE;
    narrowed.then_some(narrowed_slot)
}

impl LayoutPassState<'_> {
    /// Place a float laid out by inline layout at or below `min_y` (content-box relative)
    #[cfg(feature = "floats")]
    fn place_inline_float(
        &mut self,
        block_ctx: &mut BlockContext,
        float: PendingFloat,
        min_y: f32,
        container_pb: taffy::Rect<f32>,
        oof_candidates: &mut OofCandidates,
    ) {
        let PendingFloat {
            node_id,
            mut output,
            margin,
            direction,
            clear,
        } = float;

        // Note: `pos` is content-box relative
        let pos = block_ctx.place_floated_box(
            crate::taffy_node_id(node_id).into(),
            output.size + margin.sum_axes(),
            min_y,
            direction,
            clear,
            false,
        );

        let location = taffy::Point {
            x: pos.x + margin.left + container_pb.left,
            y: pos.y + margin.top + container_pb.top,
        };
        let layout = self.nodes[node_id].unrounded_layout_mut();
        layout.size = output.size;
        layout.location = location;
        layout.margin = margin;

        // Translate anchors from item-relative to container-relative
        // coordinates and collect candidates bubbled from the float's subtree
        if !output.oof_candidates.is_empty() {
            output.oof_candidates.translate(location);
            oof_candidates.append(&mut output.oof_candidates);
        }
    }

    pub(crate) fn compute_inline_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::LayoutOutput {
        let LayoutInput {
            known_dimensions,
            parent_size,
            run_mode,
            ..
        } = inputs;
        let style = self.nodes[node_id].layout_style();

        // Pull these out earlier to avoid borrowing issues
        let is_scroll_container =
            style.overflow().x.is_scroll_container() || style.overflow().y.is_scroll_container();
        let padding = style
            .padding()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let padding_border_size = (padding + border).sum_axes();
        let box_sizing_adjustment = if style.box_sizing() == BoxSizing::ContentBox {
            padding_border_size
        } else {
            Size::ZERO
        };

        // Resolve node's preferred/min/max sizes (width/heights) against the available space (percentages resolve to pixel values)
        // For ContentSize mode, we pretend that the node has no size styles as these should be ignored.
        let (clamped_style_size, min_size, max_size, _aspect_ratio) = match inputs.sizing_mode {
            SizingMode::ContentSize => {
                let node_size = known_dimensions;
                let node_min_size = Size::NONE;
                let node_max_size = Size::NONE;
                (node_size, node_min_size, node_max_size, None)
            }
            SizingMode::InherentSize => {
                let aspect_ratio = style.aspect_ratio();
                let style_size = style
                    .size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_min_size = style
                    .min_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_max_size = style
                    .max_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_add(box_sizing_adjustment);

                let node_size =
                    known_dimensions.or(style_size.maybe_clamp(style_min_size, style_max_size));
                (node_size, style_min_size, style_max_size, aspect_ratio)
            }
        };

        // If both min and max in a given axis are set and max <= min then this determines the size in that axis
        let min_max_definite_size = min_size.zip_map(max_size, |min, max| match (min, max) {
            (Some(min), Some(max)) if max <= min => Some(min),
            _ => None,
        });

        let styled_based_known_dimensions = known_dimensions
            .or(min_max_definite_size)
            .or(clamped_style_size)
            .maybe_max(padding_border_size);

        // Short-circuit layout if the container's size is fully determined by the container's size and the run mode
        // is ComputeSize (and thus the container's size is all that we're interested in)
        if run_mode == RunMode::ComputeSize {
            if let Size {
                width: Some(width),
                height: Some(height),
            } = styled_based_known_dimensions
            {
                return LayoutOutput::from_outer_size(Size { width, height });
            }
        }

        drop(style);

        // Unwrap the block formatting context if one was passed, or else create a new one
        match block_ctx {
            Some(inherited_bfc) if !is_scroll_container => self.compute_inline_layout_inner(
                node_id,
                LayoutInput {
                    known_dimensions: styled_based_known_dimensions,
                    ..inputs
                },
                inherited_bfc,
            ),
            _ => {
                let mut root_bfc = BlockFormattingContext::new();
                let mut root_ctx = root_bfc.root_block_context();
                self.compute_inline_layout_inner(
                    node_id,
                    LayoutInput {
                        known_dimensions: styled_based_known_dimensions,
                        ..inputs
                    },
                    &mut root_ctx,
                )
            }
        }
    }

    /// The out-of-flow positions for which an inline span between the inline box `box_id` and its
    /// inline root `root_id` is a containing block (as `SPAN_*_CB` flags)
    fn inline_span_cb_flags(&self, root_id: NodeId, box_id: NodeId) -> StyleFlags {
        let root = &self.nodes[root_id];
        // The spans of an anonymous inline root are descendants of its parent
        let root_parent = root.is_anonymous().then_some(root.parent).flatten();

        let mut flags = StyleFlags::empty();
        let mut current = self.nodes[box_id].parent;
        while let Some(id) = current {
            if id == root_id || Some(id) == root_parent {
                return flags;
            }
            let ancestor = &self.nodes[id];
            if let Some(style) = ancestor.primary_styles() {
                let display = style.clone_display();
                if display.outside() == DisplayOutside::Inline
                    && display.inside() == DisplayInside::Flow
                {
                    let claims = stylo_taffy::convert::inline_containing_block_claims(&style);
                    if claims.absolute {
                        flags |= StyleFlags::SPAN_ABSOLUTE_CB;
                    }
                    if claims.fixed {
                        flags |= StyleFlags::SPAN_FIXED_CB;
                    }
                }
            }
            current = ancestor.parent;
        }
        StyleFlags::empty()
    }

    fn compute_inline_layout_inner(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: &mut BlockContext<'_>,
    ) -> taffy::LayoutOutput {
        let LayoutInput {
            known_dimensions,
            parent_size,
            available_space,
            sizing_mode,
            ..
        } = inputs;

        // Take inline layout to satisfy borrow checker
        let mut inline_layout = self.nodes[node_id]
            .data
            .downcast_element_mut()
            .unwrap()
            .take_inline_layout()
            .unwrap();
        let scale = inline_layout.layout.scale();

        let style = self.nodes[node_id].layout_style();

        // Note: both horizontal and vertical percentage padding/borders are resolved against the container's inline size (i.e. width).
        // This is not a bug, but is how CSS is specified (see: https://developer.mozilla.org/en-US/docs/Web/CSS/padding#values)
        let padding = style
            .padding()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let container_pb = padding + border;
        let pb_sum = container_pb.sum_axes();
        let box_sizing_adjustment = if style.box_sizing() == BoxSizing::ContentBox {
            pb_sum
        } else {
            Size::ZERO
        };

        // Scrollbar gutters are reserved when the `overflow` property is set to `Overflow::Scroll`.
        // However, the axis are switched (transposed) because a node that scrolls vertically needs
        // *horizontal* space to be reserved for a scrollbar
        let scrollbar_gutter = style.overflow().transpose().map(|overflow| match overflow {
            Overflow::Scroll => style.scrollbar_width(),
            _ => 0.0,
        });
        // TODO: make side configurable based on the `direction` property
        let mut content_box_inset = container_pb;
        content_box_inset.right += scrollbar_gutter.x;
        content_box_inset.bottom += scrollbar_gutter.y;

        let has_styles_preventing_being_collapsed_through = !style.is_block()
            || style.overflow().x.is_scroll_container()
            || style.overflow().y.is_scroll_container()
            || style.position().is_out_of_flow()
            || padding.top > 0.0
            || padding.bottom > 0.0
            || border.top > 0.0
            || border.bottom > 0.0;
        // || matches!(node_size.height, Some(h) if h > 0.0)
        // || matches!(node_min_size.height, Some(h) if h > 0.0)
        // || !inline_layout.text.is_empty();
        // || inline_layout.layout.inline_boxes().len() > 0;

        // Resolve node's preferred/min/max sizes (width/heights) against the available space (percentages resolve to pixel values)
        // For ContentSize mode, we pretend that the node has no size styles as these should be ignored.
        let (node_size, node_min_size, node_max_size, aspect_ratio) = match sizing_mode {
            SizingMode::ContentSize => {
                let node_size = known_dimensions;
                let node_min_size = Size::NONE;
                let node_max_size = Size::NONE;
                (node_size, node_min_size, node_max_size, None)
            }
            SizingMode::InherentSize => {
                let aspect_ratio = style.aspect_ratio();
                let style_size = style
                    .size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_min_size = style
                    .min_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_max_size = style
                    .max_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_add(box_sizing_adjustment);

                let node_size =
                    known_dimensions.or(style_size.maybe_clamp(style_min_size, style_max_size));
                (node_size, style_min_size, style_max_size, aspect_ratio)
            }
        };

        let suppresses_baseline = style.contain().suppresses_baseline();
        let overflow = style.overflow();
        let is_scroll_container =
            overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
        drop(style);

        // Empty content still contributes the box's preferred and minimum sizes.
        if !has_styles_preventing_being_collapsed_through
            && node_size == Size::NONE
            && node_min_size == Size::NONE
            && aspect_ratio.is_none()
            && inline_layout.text.is_empty()
            && inline_layout.boxes.is_empty()
        {
            // Put layout back
            self.nodes[node_id]
                .data
                .downcast_element_mut()
                .unwrap()
                .inline_layout_data = Some(inline_layout);
            return LayoutOutput::from_outer_size(
                Size::ZERO.maybe_max(container_pb.sum_axes().map(Some)),
            );
        }

        // Compute available space
        let available_space = Size {
            width: known_dimensions
                .width
                .map(AvailableSpace::from)
                .unwrap_or(available_space.width)
                .maybe_set(known_dimensions.width)
                .maybe_set(node_size.width)
                .map_definite_value(|size| {
                    (size.maybe_clamp(node_min_size.width, node_max_size.width)
                        - content_box_inset.horizontal_axis_sum())
                    .max(0.0)
                }),
            height: known_dimensions
                .height
                .map(AvailableSpace::from)
                .unwrap_or(available_space.height)
                .maybe_set(known_dimensions.height)
                .maybe_set(node_size.height)
                .map_definite_value(|size| {
                    (size.maybe_clamp(node_min_size.height, node_max_size.height)
                        - content_box_inset.vertical_axis_sum())
                    .max(0.0)
                }),
        };

        // Compute size of inline boxes
        let child_inputs = taffy::tree::LayoutInput {
            known_dimensions: Size::NONE,
            available_space,
            sizing_mode: SizingMode::InherentSize,
            parent_size: Size {
                width: available_space.width.into_option(),
                // Anonymous blocks do not establish the containing block for percentages.
                height: if self.nodes[node_id].is_anonymous() {
                    parent_size.height
                } else {
                    available_space.height.into_option()
                },
            },
            // Atomic inlines (e.g. inline-block) establish independent formatting
            // contexts: their margins never collapse with their children's margins.
            vertical_margins_are_collapsible: taffy::Line::FALSE,
            ..inputs
        };

        // Update inline boxes
        let inline_box_count = inline_layout.layout.inline_boxes().len();
        for index in 0..inline_box_count {
            inline_layout.layout.edit_inline_box(index, |ibox| {
                let style = self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                let margin = style
                    .margin()
                    .resolve_or_zero(inputs.parent_size, resolve_calc_value);

                // `baseline-source: auto` selects the last baseline for inline-blocks and the first
                // for other atomic inlines. A block-axis scroll-container inline-block (except buttons)
                // instead uses its bottom margin edge, but only with `auto` (css-align-3 §9.1).
                // `overflow: clip` is not a scroll container. Exported scroll-container baselines
                // are clamped to the border box.
                // A layout-contained box is treated as having no baseline (css-contain-1 §3.3).
                let overflow = style.overflow();
                let box_style = style.style.get_box();
                let is_flow = matches!(
                    style.effective_display().inside(),
                    DisplayInside::Flow | DisplayInside::FlowRoot
                );
                let baseline_source = box_style.slow_clone_baseline_source();
                let uses_last_baseline = match baseline_source {
                    BaselineSource::Auto => is_flow,
                    BaselineSource::First => false,
                    BaselineSource::Last => true,
                };
                let is_scroll_container = !matches!(overflow.y, Overflow::Visible | Overflow::Clip);
                let is_block_axis_scroll_container = is_flow
                    && is_scroll_container
                    && !style
                        .flags
                        .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT);
                let contain_layout = box_style.slow_clone_contain().contains(Contain::LAYOUT);
                let exports_baseline = !(contain_layout
                    || (baseline_source == BaselineSource::Auto && is_block_axis_scroll_container));
                let box_inputs = inline_box_inputs(style.size().width, margin, child_inputs);
                drop(style);

                let output = self.compute_child_layout(taffy::NodeId::from(ibox.id), box_inputs);
                ibox.width = (margin.left + margin.right + output.size.width) * scale;
                ibox.baseline = if exports_baseline {
                    let baseline = if uses_last_baseline {
                        output.baselines.last.or(output.baselines.first)
                    } else {
                        output.baselines.first.or(output.baselines.last)
                    };
                    baseline.map(|baseline| {
                        let baseline = if is_scroll_container {
                            baseline.clamp(0.0, output.size.height)
                        } else {
                            baseline
                        };
                        (margin.top + baseline) * scale
                    })
                } else {
                    None
                };
                // Vertical margins adjust the space the box reserves in the line. A box with a
                // baseline splits that space into ascent (`margin.top + baseline`) and descent
                // (`margin.bottom + height - baseline`), either of which may be negative. A box
                // without a baseline sits on the baseline and cannot reserve negative space.
                // Kept finite: huge author lengths can sum to infinity, which is taller than
                // the line breaker's `f32::MAX` height limit, and it then yields
                // `MaxHeightExceeded` for this box forever without advancing.
                let margin_box_height = margin.top + margin.bottom + output.size.height;
                ibox.height = if ibox.baseline.is_some() {
                    (margin_box_height * scale).min(f32::MAX)
                } else {
                    (margin_box_height.max(0.0) * scale).min(f32::MAX)
                };
            });
        }

        let text_indent = self.nodes[node_id]
            .primary_styles()
            .map(|s| s.slow_clone_text_indent())
            .unwrap_or_else(GenericTextIndent::zero);
        let indent_options = IndentOptions {
            each_line: text_indent.each_line,
            hanging: text_indent.hanging,
        };
        // Percentage indents do not contribute to intrinsic widths.
        inline_layout.layout.set_text_indent(
            text_indent.length.resolve(CSSPixelLength::new(0.0)).px() * scale,
            indent_options,
        );

        let pbw = container_pb.horizontal_components().sum();
        let width = known_dimensions
            .width
            .map(|border_box_width| border_box_width - pbw)
            .unwrap_or_else(|| {
                // TODO: Cache content widths.
                //
                // This is a little tricky as the size of the inline boxes may depend on whether we are sizing under
                // and a min-content or max-content constraint. So if we want to compute both widths in one pass then
                // we need to store both a min-content and max-content size on each box.
                let content_sizes = inline_layout.layout.calculate_content_widths();
                let min_content_width = content_sizes.min / scale;
                let max_content_width = content_sizes.max / scale;

                #[cfg(feature = "floats")]
                let float_width = match available_space.width {
                    AvailableSpace::MinContent => {
                        let mut width: f32 = 0.0;
                        for ibox in inline_layout.layout.floated_boxes() {
                            let (width_style, margin) = {
                                let style =
                                    self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                                (
                                    style.size().width,
                                    style
                                        .margin()
                                        .resolve_or_zero(inputs.parent_size, resolve_calc_value),
                                )
                            };

                            let output = self.compute_child_layout(
                                taffy::NodeId::from(ibox.id),
                                float_box_inputs(width_style, margin, child_inputs),
                            );
                            width = width.max(output.size.width + margin.left + margin.right);
                        }

                        width
                    }
                    // A definite available width only occurs here when shrink-to-fit sizing,
                    // which needs the max-content contribution of the floats.
                    AvailableSpace::MaxContent | AvailableSpace::Definite(_) => {
                        // When computing a max-content size the available width is effectively
                        // infinite, so floats never wrap onto a new "band" due to a lack of
                        // horizontal space. They only move below preceding floats when the `clear`
                        // property forces them to.
                        //
                        // Floats that share a band sit side-by-side and so their widths sum, whereas
                        // floats pushed onto a new band (via `clear`) stack vertically and so we
                        // take the maximum extent across bands rather than summing.
                        let mut left_band: f32 = 0.0;
                        let mut right_band: f32 = 0.0;
                        let mut width: f32 = 0.0;
                        for ibox in inline_layout.layout.floated_boxes() {
                            let (float, clear, width_style, margin) = {
                                let style =
                                    self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                                (
                                    style.float(),
                                    style.clear(),
                                    style.size().width,
                                    style
                                        .margin()
                                        .resolve_or_zero(inputs.parent_size, resolve_calc_value),
                                )
                            };

                            if matches!(clear, Clear::Left | Clear::Both) {
                                left_band = 0.0;
                            }
                            if matches!(clear, Clear::Right | Clear::Both) {
                                right_band = 0.0;
                            }

                            let output = self.compute_child_layout(
                                taffy::NodeId::from(ibox.id),
                                float_box_inputs(width_style, margin, child_inputs),
                            );
                            let box_width = output.size.width + margin.left + margin.right;

                            match float {
                                Float::Left => left_band += box_width,
                                Float::Right => right_band += box_width,
                                Float::None => {}
                            }
                            width = width.max(left_band + right_band);
                        }

                        width
                    }
                };

                #[cfg(not(feature = "floats"))]
                let float_width = 0.0;

                let computed_width = match available_space.width {
                    AvailableSpace::MinContent => min_content_width.max(float_width),
                    AvailableSpace::MaxContent => max_content_width + float_width,
                    AvailableSpace::Definite(limit) => limit
                        .min(max_content_width + float_width)
                        .max(min_content_width),
                };

                node_size
                    .width
                    .unwrap_or(computed_width + pbw)
                    .max(computed_width)
                    .maybe_clamp(node_min_size.width, node_max_size.width)
                    - pbw
            });

        #[cfg(not(feature = "floats"))]
        let _ = block_ctx; // Suppress unused variable warning

        // Set block context width if this is a block context root
        #[cfg(feature = "floats")]
        let is_bfc_root = block_ctx.is_bfc_root();
        #[cfg(feature = "floats")]
        if is_bfc_root {
            block_ctx.set_width(width + pbw);
        }

        // Create sub-context to account for the inline layout's padding/border
        #[cfg(feature = "floats")]
        let outer_block_ctx = block_ctx;
        #[cfg(feature = "floats")]
        let mut block_ctx = outer_block_ctx.sub_context(
            container_pb.top,
            FloatInsets::new(container_pb.left, container_pb.right),
        );
        // block_ctx.apply_content_box_inset([container_pb.left, container_pb.right]);

        if inputs.run_mode == taffy::RunMode::ComputeSize
            && inputs.axis == RequestedAxis::Horizontal
        {
            // Put layout back
            self.nodes[node_id]
                .data
                .downcast_element_mut()
                .unwrap()
                .inline_layout_data = Some(inline_layout);

            let measured_size = inputs.known_dimensions.unwrap_or(taffy::Size {
                width,
                // Height is ignored if RequestedAxis if Horizontal
                height: 0.0,
            });

            let clamped_size = inputs
                .known_dimensions
                .or(node_size)
                .unwrap_or(measured_size + content_box_inset.sum_axes())
                .maybe_clamp(node_min_size, node_max_size)
                .maybe_max(container_pb.sum_axes().map(Some));

            return LayoutOutput::from_outer_size(clamped_size);
        }

        let resolved_text_indent = text_indent
            .length
            .resolve(CSSPixelLength::new(width.max(0.0)))
            .px();
        inline_layout
            .layout
            .set_text_indent(resolved_text_indent * scale, indent_options);

        // Content sized to fit exactly (e.g. shrink-to-fit) can end up a few ulps wider than
        // `width`: the width goes through round trips in CSS px, and the line breaker sums
        // advances in a different order to `calculate_content_widths`. Give the line breaker a
        // few ulps of slack in that case so that the content doesn't wrap.
        let device_width = width * scale;
        let max_advance = {
            let max_content_width = inline_layout.layout.calculate_content_widths().max;
            let fit_width = device_width.max(max_content_width);
            let rounding_error = (fit_width + pbw * scale).abs() * 8.0 * f32::EPSILON;
            if (max_content_width - device_width).abs() <= rounding_error {
                fit_width + rounding_error
            } else {
                device_width
            }
        };
        #[cfg(feature = "floats")]
        let slack = max_advance - device_width;

        let (alignment, last_line_alignment) = self.nodes[node_id]
            .primary_styles()
            .map(|s| {
                (
                    stylo_to_parley::text_align(s.clone_text_align()),
                    stylo_to_parley::text_align_last(s.clone_text_align_last()),
                )
            })
            .unwrap_or((parley::layout::Alignment::Start, None));

        inline_layout.layout.set_alignment(
            alignment,
            AlignmentOptions {
                align_when_overflowing: false,
                last_line_alignment,
            },
        );

        let text_wrap_style = self.nodes[node_id]
            .primary_styles()
            .map(|s| s.clone_text_wrap_style());
        let balance = text_wrap_style == Some(TextWrapStyle::Balance)
            && !inline_layout
                .boxes
                .iter()
                .any(|b| b.kind == InlineLayoutBoxKind::Floated);
        let unbalanced_max_advance = max_advance;
        let max_advance = if balance {
            balanced_max_advance(&mut inline_layout.layout, max_advance)
        } else {
            max_advance
        };

        #[cfg(not(feature = "floats"))]
        {
            if balance {
                break_lines_with_alignment_width(
                    &mut inline_layout.layout,
                    max_advance,
                    unbalanced_max_advance,
                );
            } else {
                inline_layout.layout.break_all_lines(Some(max_advance));
            }
        }

        // Out-of-flow candidates bubbled up from this container and its in-flow subtree.
        // These are laid out by the out-of-flow positioning pass (`compute_oof_layout`).
        let mut oof_candidates = OofCandidates::new();

        // The bottoms of the last two line boxes (indexed by line index % 2), including any
        // space skipped to move them down past floats. Only the last counted line is read, which
        // is at most one line before the last.
        #[cfg(feature = "floats")]
        let mut line_bottoms = [0.0f64; 2];
        #[cfg(feature = "floats")]
        let mut line_count_so_far = 0usize;

        // Perform inline layout
        #[cfg(feature = "floats")]
        {
            let wraps = self.nodes[node_id].primary_styles().is_none_or(|s| {
                s.clone_text_wrap_mode() == stylo_to_parley::stylo::TextWrapMode::Wrap
            });
            let mut breaker = inline_layout.layout.break_lines();
            let mut line_slot = block_ctx.find_content_slot(0.0, 0.0, Clear::None, None);
            let mut has_active_floats = line_slot.segment_id.is_some();
            let mut pending_floats: Vec<PendingFloat> = Vec::new();
            let state = breaker.state_mut();
            state.set_layout_max_advance(max_advance);
            set_line_slot(state, &line_slot, scale, slack);

            // The state at the start of the current line, which is reverted to when the line
            // needs to be retried lower down (or narrower) to avoid floats.
            // `None` if the line can't be retried (no floats beside it, or a float was placed
            // part way through it).
            let mut line_start_state = has_active_floats.then(|| breaker.state().clone());

            while let Some(yield_data) = breaker.break_next() {
                match yield_data {
                    YieldData::LineBreak(line_break_data) => {
                        if let Some(saved_state) = line_start_state.take()
                            && let Some(retry_slot) = retry_line_slot(
                                &block_ctx,
                                &line_slot,
                                &line_break_data,
                                wraps,
                                scale,
                            )
                        {
                            // Floats queued during this line attempt will be encountered again
                            pending_floats.clear();
                            line_slot = retry_slot;
                            has_active_floats = line_slot.segment_id.is_some();
                            breaker.revert_to(saved_state);
                            set_line_slot(breaker.state_mut(), &line_slot, scale, slack);
                            line_start_state = has_active_floats.then(|| breaker.state().clone());
                            continue;
                        }
                        if balance {
                            let alignment_width = if has_active_floats {
                                line_slot_max_advance(
                                    &line_slot,
                                    scale,
                                    slack,
                                    unbalanced_max_advance,
                                )
                            } else {
                                unbalanced_max_advance
                            };
                            breaker.set_prior_line_width(alignment_width);
                        }
                        line_bottoms[line_count_so_far % 2] = line_break_data.line_y_end;
                        line_count_so_far += 1;

                        let state = breaker.state_mut();

                        if !pending_floats.is_empty() {
                            let min_y = state.line_y() as f32 / scale;
                            for float in pending_floats.drain(..) {
                                self.place_inline_float(
                                    &mut block_ctx,
                                    float,
                                    min_y,
                                    container_pb,
                                    &mut oof_candidates,
                                );
                            }
                            has_active_floats = true;
                        }

                        if has_active_floats {
                            let min_y = state.line_y() / scale as f64;
                            line_slot =
                                block_ctx.find_content_slot(min_y as f32, 0.0, Clear::None, None);
                            has_active_floats = line_slot.segment_id.is_some();
                            set_line_slot(state, &line_slot, scale, slack);
                        } else {
                            state.set_line_x(0.0);
                            state.set_line_max_advance(max_advance);
                        }

                        line_start_state = has_active_floats.then(|| breaker.state().clone());
                        continue;
                    }
                    YieldData::MaxHeightExceeded(_data) => {
                        // TODO
                        continue;
                    }
                    YieldData::FloatedBox(box_break_data) => {
                        let state = breaker.state_mut();
                        let node_id = NodeId::from_u64(box_break_data.id);

                        let (direction, clear, width_style, margin) = {
                            let style = self.child_layout_style(&self.nodes[node_id]);
                            let direction = match style.float() {
                                Float::Left => taffy::FloatDirection::Left,
                                Float::Right => taffy::FloatDirection::Right,
                                Float::None => unreachable!(),
                            };
                            (
                                direction,
                                style.clear(),
                                style.size().width,
                                style
                                    .margin()
                                    .resolve_or_zero(inputs.parent_size, resolve_calc_value),
                            )
                        };

                        let output = self.compute_child_layout(
                            crate::taffy_node_id(node_id),
                            float_box_inputs(width_style, margin, child_inputs),
                        );
                        let float_width = output.size.width + margin.left + margin.right;
                        let float = PendingFloat {
                            node_id,
                            output,
                            margin,
                            direction,
                            clear,
                        };

                        // A float that doesn't fit beside the content already on the line is
                        // placed below the line (CSS 2.1 §9.5.1), as are any floats after it
                        // (a float may not be higher than an earlier float).
                        let fits_on_line = pending_floats.is_empty()
                            && (box_break_data.advance <= 0.0
                                || box_break_data.advance + float_width * scale
                                    <= state.line_max_advance() + FIT_TOLERANCE * scale);
                        if !fits_on_line {
                            pending_floats.push(float);
                        } else {
                            let min_y = state.line_y() as f32 / scale;
                            self.place_inline_float(
                                &mut block_ctx,
                                float,
                                min_y,
                                container_pb,
                                &mut oof_candidates,
                            );

                            let min_y = state.line_y() / scale as f64;
                            line_slot =
                                block_ctx.find_content_slot(min_y as f32, 0.0, Clear::None, None);
                            has_active_floats = line_slot.segment_id.is_some();
                            set_line_slot(state, &line_slot, scale, slack);

                            // The float can't be unplaced, so the line can no longer be retried
                            line_start_state = None;
                        }
                    }
                }
            }
            breaker.finish();
        }

        // Propagate the height consumed by floats placed within this container to the
        // enclosing block context (so that the BFC root can contain them)
        #[cfg(feature = "floats")]
        let float_height_contribution = block_ctx.floated_content_height_contribution();
        #[cfg(feature = "floats")]
        outer_block_ctx.add_child_floated_content_height_contribution(
            container_pb.top + float_height_contribution,
        );

        // Parley lays out empty text as a single strut-height line (text-editor semantics),
        // but a line box containing no text, inline boxes or other in-flow content is a
        // zero-height line box in CSS (CSS2 §9.4.2).
        let has_inline_content =
            !inline_layout.text.is_empty() || inline_layout.layout.inline_boxes().len() > 0;

        let mut height = if has_inline_content {
            inline_layout.layout.height()
        } else {
            0.0
        };

        // A forced line break (e.g. `<br>` or a preserved newline) at the end of the inline
        // content ends the final line box without starting a new one. Parley still emits an
        // empty line after it (so that editors have a line to place the cursor on), so that
        // line is excluded from the measured height (and from the last baseline).
        let line_count = inline_layout.layout.len();
        let mut trailing_empty_line = None;
        if line_count >= 2
            && let (Some(prev_line), Some(last_line)) = (
                inline_layout.layout.get(line_count - 2),
                inline_layout.layout.get(line_count - 1),
            )
            && prev_line.break_reason() == BreakReason::Explicit
            && last_line.text_range().is_empty()
            && last_line.items().next().is_none()
        {
            height -= last_line.metrics().line_height;
            trailing_empty_line = Some(line_count - 1);
        }

        // Parley doesn't count an empty last line either.
        let counted_lines = match inline_layout.layout.get(line_count.wrapping_sub(1)) {
            Some(last_line) if last_line.is_empty() => line_count - 1,
            _ => trailing_empty_line.unwrap_or(line_count),
        };

        // Parley's height is the sum of the line heights, which misses the space skipped when a
        // line is moved down past floats, so extend it to the bottom of the last counted line.
        #[cfg(feature = "floats")]
        {
            if has_inline_content
                && let Some(bottom) = counted_lines
                    .checked_sub(1)
                    .filter(|&last| last < line_count_so_far && last + 2 >= line_count_so_far)
                    .map(|last| line_bottoms[last % 2])
            {
                height = height.max(bottom as f32);
            }
        }

        // `line-clamp` ends the content at the bottom of the last line it keeps. Without a clamp
        // of its own, the lines count against the clamp of the Block Formatting Context.
        let counted = if has_inline_content { counted_lines } else { 0 };
        let own_clamp = self.nodes[node_id].primary_styles().and_then(|s| {
            let max_lines = &s.get_box().line_clamp.max_lines;
            max_lines.lines_value().map(|n| n.0.max(1) as usize)
        });
        #[cfg(feature = "floats")]
        let lines_left = outer_block_ctx.line_clamp_lines_left();
        #[cfg(not(feature = "floats"))]
        let lines_left = block_ctx.line_clamp_lines_left();
        let clamped_lines = match (own_clamp, lines_left) {
            (Some(n), _) => Some(n).filter(|&n| n < counted),
            (None, Some(lines_left)) if counted > 0 && *lines_left > 0 => {
                let n = std::mem::replace(lines_left, lines_left.saturating_sub(counted));
                // A last line that is the clamp point is clamped only if in-flow content follows.
                Some(n).filter(|&n| {
                    n < counted || (n == counted && self.in_flow_box_follows_in_clamp(node_id))
                })
            }
            _ => None,
        };
        if let Some(last_line) = clamped_lines.and_then(|n| inline_layout.layout.get(n - 1)) {
            height = last_line.metrics().block_max_coord;
        }

        let height = height / scale;
        #[cfg(feature = "floats")]
        let height = if is_bfc_root {
            height.max(float_height_contribution)
        } else {
            height
        };

        // Note: `width` and `height` are content-box measurements of the inline content.
        // `known_dimensions` must not be substituted in here: those are border-box sizes, and
        // using them for the scrollable overflow rect (which adds padding below) would
        // double-count padding, incorrectly making the container's content overflow it.
        let measured_size = taffy::Size { width, height };

        // Unbreakable content (e.g. `white-space: pre` text) may overflow the max advance the
        // lines were broken at. `width` is the advance the lines were broken at, so the actual
        // extent of the line boxes must be taken from the laid-out lines for `content_size`.
        let content_width = f32_max(width, inline_layout.layout.width() / scale);

        let clamped_size = inputs
            .known_dimensions
            .or(node_size)
            .unwrap_or(measured_size + content_box_inset.sum_axes())
            .maybe_clamp(node_min_size, node_max_size);
        let final_size = Size {
            width: clamped_size.width,
            height: f32_max(
                clamped_size.height,
                aspect_ratio
                    .map(|ratio| clamped_size.width / ratio)
                    .unwrap_or(0.0),
            ),
        }
        .maybe_max(container_pb.sum_axes().map(Some));

        let container_direction = self.nodes[node_id].layout_style().direction();

        // `align-content` aligns the line boxes (as a single unit) within the content box in
        // the block axis. Floats are positioned relative to the formatting context and are not
        // moved. The offset is stored on the text layout for painting and hit-testing.
        let align_content = BlockContainerStyle::align_content(&self.nodes[node_id].layout_style());
        let block_offset = if align_content.keyword() == taffy::AlignContentKeyword::Normal {
            0.0
        } else {
            let free_space =
                final_size.height - content_box_inset.vertical_axis_sum() - measured_size.height;
            taffy::compute_block_align_content_offset(align_content, free_space)
        };
        inline_layout.block_offset = block_offset;
        let line_box_top = container_pb.top + block_offset;

        // Store sizes and positions of inline boxes. Walking a line's items builds every
        // glyph run on it, so lines are only walked when there are boxes to find.
        let has_inline_boxes = inline_layout.layout.inline_boxes().len() > 0;
        let lines = has_inline_boxes.then(|| inline_layout.layout.lines());
        for line in lines.into_iter().flatten() {
            for item in line.items() {
                if let parley::layout::PositionedLayoutItem::InlineBox(ibox) = item {
                    let node = &self.nodes[NodeId::from_u64(ibox.id)];
                    let style = self.child_layout_style(node);
                    let padding = style
                        .padding()
                        .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
                    let border = style
                        .border()
                        .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
                    let margin = style
                        .margin()
                        .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);

                    let position = style.position();

                    // Resolve relative inset offsets against the containing block
                    // (the content box of the inline container).
                    let container_content_size = final_size - content_box_inset.sum_axes();
                    let inset_style = style.inset();
                    let inset = taffy::Rect {
                        left: inset_style
                            .left
                            .maybe_resolve(container_content_size.width, resolve_calc_value),
                        right: inset_style
                            .right
                            .maybe_resolve(container_content_size.width, resolve_calc_value),
                        top: inset_style
                            .top
                            .maybe_resolve(container_content_size.height, resolve_calc_value),
                        bottom: inset_style
                            .bottom
                            .maybe_resolve(container_content_size.height, resolve_calc_value),
                    };
                    let box_inputs = inline_box_inputs(style.size().width, margin, child_inputs);
                    drop(style);

                    // Re-measure the box to get its border-box size (this hits the layout
                    // cache). The size cannot be recovered from `ibox` dimensions as the
                    // space reserved in the line is clamped to be non-negative.
                    let mut output =
                        self.compute_child_layout(taffy::NodeId::from(ibox.id), box_inputs);
                    let size = output.size;
                    let node = &mut self.nodes[NodeId::from_u64(ibox.id)];

                    let is_relative = position == taffy::Position::Relative;
                    let inset_offset = if is_relative {
                        taffy::Point {
                            x: if container_direction == Direction::Rtl {
                                inset.right.map(|x| -x).or(inset.left).unwrap_or(0.0)
                            } else {
                                inset.left.or(inset.right.map(|x| -x)).unwrap_or(0.0)
                            },
                            y: inset.top.or(inset.bottom.map(|x| -x)).unwrap_or(0.0),
                        }
                    } else {
                        taffy::Point::ZERO
                    };

                    let layout = node.unrounded_layout_mut();
                    layout.size = size;
                    layout.scrollable_overflow_rect = output.scrollable_overflow_rect;
                    layout.location.x =
                        (ibox.x / scale) + margin.left + container_pb.left + inset_offset.x;
                    // Parley positions the margin box; offset to the border box even
                    // when a negative top margin makes it extend above the margin box.
                    layout.location.y =
                        (ibox.y / scale) + margin.top + line_box_top + inset_offset.y;
                    layout.padding = padding; //.map(|p| p / scale);
                    layout.border = border; //.map(|p| p / scale);
                    layout.margin = margin;

                    // Translate anchors from item-relative to container-relative
                    // coordinates and collect candidates bubbled from the box's subtree
                    if !output.oof_candidates.is_empty() {
                        let location = layout.location;
                        output.oof_candidates.translate(location);
                        oof_candidates.append(&mut output.oof_candidates);
                    }
                }
            }
        }

        // Parley no longer stores absolute boxes in its lines; anchor them at the caret
        // for their position in the text. Floats have already been placed during line breaking.
        let mut span_cb_flags = StyleFlags::empty();
        let mut preceding_inline_index = None;
        for (order, inline_box) in inline_layout.boxes.iter().enumerate() {
            if inputs.run_mode == RunMode::PerformLayout {
                span_cb_flags |= self.inline_span_cb_flags(node_id, inline_box.node_id);
            }
            if inline_box.kind == InlineLayoutBoxKind::Inline {
                preceding_inline_index = Some(inline_box.text_index);
                continue;
            }
            let style = self.child_layout_style(&self.nodes[inline_box.node_id]);
            if inline_box.kind == InlineLayoutBoxKind::Floated {
                let padding = style
                    .padding()
                    .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
                let border = style
                    .border()
                    .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
                let margin = style
                    .margin()
                    .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
                drop(style);
                let layout = self.nodes[inline_box.node_id].unrounded_layout_mut();
                layout.padding = padding;
                layout.border = border;
                layout.margin = margin;
                continue;
            }

            let position = style.position();
            let item_direction = style.direction();
            // Inline formatting contexts have no `justify-items`/`align-items` for an
            // `auto` self-alignment to defer to, so it behaves as `normal`.
            let justify_self =
                OofItemStyle::justify_self(&style).unwrap_or(taffy::AlignItems::NORMAL);
            let align_self = OofItemStyle::align_self(&style).unwrap_or(taffy::AlignItems::NORMAL);

            // The static position of an absolutely positioned box depends on the
            // display its hypothetical box would have had (the display specified
            // before position:absolute blockified it): inline-level boxes sit at
            // their position within the line, while block-level boxes start at the
            // content-box left edge of their containing block.
            let is_inline_level =
                style.style.get_box().original_display.outside() == DisplayOutside::Inline;

            drop(style);

            let Some((line, caret_x)) = inline_layout.layout.primary_caret(inline_box.text_index)
            else {
                continue;
            };
            let line_has_in_flow_content = !is_inline_level
                && (preceding_inline_index.is_some_and(|index| line.text_range().contains(&index))
                    || line.runs().any(|run| {
                        run.text_range().start < inline_box.text_index && run.advance() > 0.0
                    }));

            // The static-position rectangle
            // (https://www.w3.org/TR/css-position-3/#staticpos-rect):
            // - An inline-level box's rectangle is zero-width at its position
            //   within the line and spans the line box in the block axis.
            // - A block-level box's rectangle spans the containing block's content
            //   box in the inline axis and is zero-height at the top of the line
            //   box, or below it if in-flow content precedes it on the line (its
            //   hypothetical box would start a new line after that content).
            let line_metrics = line.metrics();
            let line_top = (line_metrics.block_min_coord / scale) + line_box_top;
            let line_bottom = (line_metrics.block_max_coord / scale) + line_box_top;
            let (inline_area, block_area) = if is_inline_level {
                let x = (caret_x / scale) + container_pb.left;
                (
                    taffy::Line { start: x, end: x },
                    taffy::Line {
                        start: line_top,
                        end: line_bottom,
                    },
                )
            } else {
                let y = if line_has_in_flow_content {
                    line_bottom
                } else {
                    line_top
                };
                (
                    taffy::Line {
                        start: container_pb.left,
                        end: final_size.width - container_pb.right,
                    },
                    taffy::Line { start: y, end: y },
                )
            };

            oof_candidates.push(OofCandidate {
                node: crate::taffy_node_id(inline_box.node_id),
                order: order as u32,
                position,
                static_position: taffy::Point {
                    x: AxisStaticPosition::from_alignment(
                        justify_self.resolve_self_relative(
                            item_direction,
                            container_direction,
                            true,
                        ),
                        inline_area,
                        container_direction.is_rtl(),
                    ),
                    y: AxisStaticPosition::from_alignment(
                        align_self.resolve_self_relative(
                            item_direction,
                            container_direction,
                            false,
                        ),
                        block_area,
                        false,
                    ),
                },
            });
        }

        // println!("INLINE LAYOUT FOR {:?}. max_advance: {:?}", node_id, max_advance);
        // dbg!(&inline_layout.text);
        // println!("Computed: w: {} h: {}", inline_layout.layout.width(), inline_layout.layout.height());
        // println!("known_dimensions: w: {:?} h: {:?}", inputs.known_dimensions.width, inputs.known_dimensions.height);
        // println!("\n");

        let line_baseline =
            |line: parley::Line<'_, _>| (line.metrics().baseline / scale) + line_box_top;
        let exports_baseline = has_inline_content && !suppresses_baseline;
        let first_baseline = exports_baseline
            .then(|| inline_layout.layout.lines().next().map(line_baseline))
            .flatten();
        let last_line_index = clamped_lines
            .or(trailing_empty_line)
            .unwrap_or(line_count)
            .checked_sub(1);
        let last_baseline = exports_baseline
            .then(|| last_line_index.and_then(|i| inline_layout.layout.get(i)))
            .flatten()
            .map(line_baseline);

        if inputs.run_mode == RunMode::PerformLayout {
            inline_layout.span_cb_flags = span_cb_flags;
            inline_layout.truncation = self.compute_truncation(
                node_id,
                &inline_layout.layout,
                device_width,
                clamped_lines,
                overflow.x != Overflow::Visible,
            );
            self.mark_truncated_atoms(&inline_layout);
        }

        // Put layout back
        self.nodes[node_id]
            .data
            .downcast_element_mut()
            .unwrap()
            .inline_layout_data = Some(inline_layout);

        let oof_position_inset = taffy::Rect {
            left: border.left,
            right: border.right + scrollbar_gutter.x,
            top: border.top,
            bottom: border.bottom + scrollbar_gutter.y,
        };

        LayoutOutput {
            size: final_size,
            scrollable_overflow_rect: {
                let content_extent = taffy::Size {
                    width: content_width,
                    height: measured_size.height,
                } + padding.sum_axes();
                let mut rect = taffy::Rect {
                    left: 0.0,
                    right: content_extent.width,
                    top: 0.0,
                    bottom: content_extent.height + block_offset.max(0.0),
                };
                let client_width =
                    final_size.width - border.left - border.right - scrollbar_gutter.x;
                let is_rtl = container_direction.is_rtl();
                if is_rtl {
                    rect.left = (client_width - rect.right).min(0.0);
                    rect.right = client_width.max(0.0);
                }
                if is_scroll_container {
                    rect.left = if is_rtl { rect.left } else { 0.0 };
                    rect.top = 0.0;
                }
                taffy::ScrollableOverflow::new(
                    rect,
                    taffy::Point {
                        x: is_scroll_container && is_rtl,
                        y: false,
                    },
                )
            },
            baselines: taffy::Baselines {
                first: first_baseline,
                last: last_baseline,
            },
            top_margin: CollapsibleMarginSet::ZERO,
            bottom_margin: CollapsibleMarginSet::ZERO,
            margins_can_collapse_through: !has_styles_preventing_being_collapsed_through
                && final_size.height == 0.0
                && measured_size.height == 0.0,
            oof_candidates,
            oof_positioning_area: Some(OofPositioningArea {
                size: final_size - oof_position_inset.sum_axes(),
                offset: Point {
                    x: oof_position_inset.left,
                    y: oof_position_inset.top,
                },
            }),
        }
    }
}

impl LayoutPassState<'_> {
    /// Whether an in-flow box follows `node_id` inside its nearest ancestor with a `line-clamp`
    fn in_flow_box_follows_in_clamp(&self, node_id: NodeId) -> bool {
        let mut node = &self.nodes[node_id];
        while let Some(parent) = node.layout_parent.get().map(|id| &self.nodes[id]) {
            let children = parent.layout_children.borrow();
            let following = children.iter().flatten().skip_while(|&&id| id != node.id);
            if following.skip(1).any(|&id| {
                let child = &self.nodes[id];
                !child.is_out_of_flow()
                    && child.primary_styles().is_some_and(|s| {
                        !s.clone_display().is_none() && !s.clone_float().is_floating()
                    })
            }) {
                return true;
            }
            let styles = parent.primary_styles();
            if styles.is_some_and(|s| s.get_box().line_clamp.max_lines.lines_value().is_some()) {
                return false;
            }
            node = parent;
        }
        false
    }

    /// Flags the atomic inlines of `layout` that its truncation cuts off their line, so that
    /// paint skips them like the glyphs past the cut.
    fn mark_truncated_atoms(&mut self, layout: &TextLayout) {
        for (_, node_id) in layout.boxes_in_document_order() {
            self.nodes[node_id].flags.remove(NodeFlags::IS_TRUNCATED);
        }
        let Some(truncation) = layout.truncation.as_deref() else {
            return;
        };
        for truncated in &truncation.lines {
            let Some(line) = layout.layout.get(truncated.index) else {
                continue;
            };
            for item in line.items() {
                let parley::PositionedLayoutItem::InlineBox(ibox) = item else {
                    continue;
                };
                let node_id = NodeId::from_u64(ibox.id);
                if layout.inline_box_char_index(node_id).is_some()
                    && !truncated.kept.contains(&(ibox.x + ibox.width / 2.0))
                {
                    self.nodes[node_id].flags.insert(NodeFlags::IS_TRUNCATED);
                }
            }
        }
    }

    /// How paint truncates the lines of `layout`: `line-clamp` keeps `clamped_lines` lines, and
    /// `text-overflow` shortens the lines that overflow the content box (`0..max_x`) when the box
    /// clips its inline overflow (`clips_inline`).
    fn compute_truncation(
        &mut self,
        node_id: NodeId,
        layout: &parley::Layout<TextBrush>,
        max_x: f32,
        clamped_lines: Option<usize>,
        clips_inline: bool,
    ) -> Option<Box<Truncation>> {
        let styles = self.nodes[node_id].primary_styles()?;
        let rtl = layout.is_rtl();
        // One value is the end side's (the left in RTL); two are the left and right sides'.
        let text_overflow = &styles.get_text().text_overflow;
        let side = if rtl && !text_overflow.sides_are_logical {
            &text_overflow.first
        } else {
            &text_overflow.second
        };
        let overflow_marker = match side {
            _ if !clips_inline => None,
            TextOverflowSide::Clip => None,
            TextOverflowSide::Ellipsis => Some("\u{2026}".to_string()),
            TextOverflowSide::String(string) => Some(string.as_ref().to_string()),
        };
        let line_count = clamped_lines.unwrap_or(layout.len());
        // An overflowing line ends with the `text-overflow` marker, and the last line a clamp
        // keeps ends with an ellipsis even when it fits.
        let marked_lines: Vec<(usize, &str)> = layout
            .lines()
            .take(line_count)
            .enumerate()
            .filter_map(|(index, line)| {
                let (start, end) = content_span(&line, rtl);
                let overflows = start < -ELLIPSIS_TOLERANCE || end > max_x + ELLIPSIS_TOLERANCE;
                let marker = overflow_marker.as_deref().filter(|_| overflows);
                let marker = marker.or((Some(index + 1) == clamped_lines).then_some("\u{2026}"));
                Some((index, marker?))
            })
            .collect();
        if marked_lines.is_empty() && clamped_lines.is_none() {
            return None;
        }

        // Markers take the style of the block container, as in Chromium.
        let parley_style = stylo_to_parley::style(node_id, &styles);
        drop(styles);
        let doc = &mut *self.doc;
        let mut font_ctx = doc.font_ctx.lock().unwrap();
        let mut markers: Vec<(&str, parley::Layout<TextBrush>)> = Vec::new();
        let mut lines = Vec::new();
        for (index, text) in marked_lines {
            let Some(line) = layout.get(index) else {
                continue;
            };
            let marker = match markers.iter().position(|(t, _)| *t == text) {
                Some(marker) => marker,
                None => {
                    let mut builder = doc.layout_ctx.tree_builder(
                        &mut font_ctx,
                        layout.scale(),
                        true,
                        &parley_style,
                    );
                    builder.push_text(text);
                    let mut marker_layout = builder.build().0;
                    marker_layout.break_all_lines(None);
                    markers.push((text, marker_layout));
                    markers.len() - 1
                }
            };
            let width = markers[marker].1.full_width();
            lines.push(if rtl {
                let cut_x = ellipsis_cut_rtl(&line, width);
                TruncatedLine {
                    index,
                    kept: cut_x..f32::INFINITY,
                    marker_x: cut_x - width,
                    marker,
                }
            } else {
                let cut_x = ellipsis_cut(&line, max_x - width);
                TruncatedLine {
                    index,
                    kept: f32::NEG_INFINITY..cut_x,
                    marker_x: cut_x,
                    marker,
                }
            });
        }
        Some(Box::new(Truncation {
            lines,
            markers: markers.into_iter().map(|(_, layout)| layout).collect(),
        }))
    }
}

/// Tolerance (in layout units) for content fitting before an ellipsis.
const ELLIPSIS_TOLERANCE: f32 = 0.01;

/// The x extent of the content of `line`, without the trailing white space that hangs at its end
/// (at the left in an RTL paragraph).
fn content_span(line: &parley::Line<'_, TextBrush>, rtl: bool) -> (f32, f32) {
    let metrics = line.metrics();
    let (start, end) = (metrics.offset, metrics.offset + metrics.advance);
    if rtl {
        (start + metrics.hanging_advance, end)
    } else {
        (start, end - metrics.hanging_advance)
    }
}

/// The x extents of the clusters and atomic inlines of `line`, in visual order.
fn item_spans(line: &parley::Line<'_, TextBrush>) -> Vec<(f32, f32)> {
    let mut spans = Vec::new();
    for item in line.items() {
        match item {
            parley::PositionedLayoutItem::GlyphRun(glyph_run) => {
                let mut x = glyph_run.offset();
                for cluster in glyph_run.run().visual_clusters() {
                    spans.push((x, x + cluster.advance()));
                    x += cluster.advance();
                }
            }
            parley::PositionedLayoutItem::InlineBox(ibox) => {
                spans.push((ibox.x, ibox.x + ibox.width));
            }
        }
    }
    spans
}

/// The end of the clusters (and atomic inlines) at the start of an LTR `line` that end by
/// `limit`, leaving out the line's trailing white space.
fn ellipsis_cut(line: &parley::Line<'_, TextBrush>, limit: f32) -> f32 {
    let (content_start, content_end) = content_span(line, false);
    let mut cut = content_start;
    for (start, end) in item_spans(line) {
        if start >= content_end - ELLIPSIS_TOLERANCE || end > limit + ELLIPSIS_TOLERANCE {
            break;
        }
        cut = end;
    }
    cut
}

/// The start of the clusters (and atomic inlines) at the right of an RTL `line` that start at
/// or after `limit`, leaving out the line's trailing white space at its left.
fn ellipsis_cut_rtl(line: &parley::Line<'_, TextBrush>, limit: f32) -> f32 {
    let (content_start, content_end) = content_span(line, true);
    let mut cut = content_end;
    for (start, end) in item_spans(line).into_iter().rev() {
        if end <= content_start + ELLIPSIS_TOLERANCE || start < limit - ELLIPSIS_TOLERANCE {
            break;
        }
        cut = start;
    }
    cut
}

#[inline(always)]
fn f32_max(a: f32, b: f32) -> f32 {
    a.max(b)
}
