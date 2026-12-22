use crate::image::{DecodedImage, ImageMap};
use crate::model::{
    AlignContent, AlignItems, BoxSizing, Clear, ComputedStyle, Display, Document, FlexDirection,
    FlexWrap, Float,
    GridAutoFlow, GridPlacement, GridTrackBreadth, InsetValue, JustifyContent, LineHeight, NodeId,
    NodeKind, Overflow, Position, TextAlign, TextIndent, WhiteSpace, Width,
};
use crate::paint::FontBook;
use std::collections::HashMap;

/// Native controls recognized by layout and paint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlKind {
    TextInput { disabled: bool },
    Textarea { disabled: bool },
    Select { disabled: bool },
    Button { disabled: bool },
    Checkbox { disabled: bool, checked: bool },
    Radio { disabled: bool, checked: bool },
}

/// A rectangle in document-space CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The laid-out representation of one document node.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutBox {
    pub node: NodeId,
    pub rect: Rect,
    pub style: ComputedStyle,
    pub text: Option<String>,
    pub control: Option<ControlKind>,
    pub link: Option<String>,
    pub children: Vec<LayoutBox>,
}

thread_local! {
    /// Heights measured by trial layouts during the current layout pass,
    /// keyed by node, available width and the forced width.
    static MEASURE_CACHE: std::cell::RefCell<std::collections::HashMap<(NodeId, u32, u32), f32>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

trait WidthKey {
    fn width_key(&self) -> u32;
}

impl WidthKey for ComputedStyle {
    fn width_key(&self) -> u32 {
        match self.width {
            Width::Auto => u32::MAX,
            Width::Px(v) => v.to_bits(),
            Width::Percent(f) => (f + 1000.0).to_bits(),
            Width::Calc { px, fraction } => (px + fraction * 7919.0 + 2000.0).to_bits(),
        }
    }
}

struct Flow<'a> {
    doc: &'a Document,
    styles: &'a [ComputedStyle],
    images: &'a ImageMap,
    font: &'a FontBook,
    x: f32,
    y: f32,
    line_start: f32,
    right: f32,
    line_height: f32,
    pending_collapsible_space: bool,
    /// Float exclusion areas (margin boxes, document coordinates) that shorten lines.
    floats: Vec<FloatArea>,
    /// The containing block's content edges, before float exclusions.
    base_start: f32,
    base_right: f32,
}

#[derive(Clone, Copy, Debug)]
struct FloatArea {
    side: Float,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}


struct TableRowGroup {
    node: Option<NodeId>,
    rows: Vec<NodeId>,
}
#[derive(Clone, Copy, Debug)]
struct TableCellPlacement {
    node: NodeId,
    column: usize,
    column_span: usize,
}
#[derive(Clone, Copy, Debug)]
struct GridItemPlacement {
    node: NodeId,
    row: usize,
    column: usize,
    row_span: usize,
    column_span: usize,
}
#[derive(Clone, Copy, Debug)]
struct GridTrackPlan {
    base: f32,
    flex: f32,
    stretch: bool,
    /// The size a squeezed stretch track may not shrink below.
    floor: f32,
    /// A growth limit the track grows toward with leftover space
    /// (`minmax(…, <length|percentage|max-content>)`).
    limit: Option<f32>,
}

const MAX_GEOMETRY: f32 = 10_000_000.0;
const MAX_GRID_TRACKS: usize = 64;
const MAX_TABLE_COLUMNS: usize = 64;

fn safe_geometry(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, MAX_GEOMETRY)
    } else {
        0.0
    }
}

/// Adjoining vertical margins collapse: the largest positive plus the most
/// negative.
fn collapse_margins(a: f32, b: f32) -> f32 {
    a.max(b).max(0.0) + a.min(b).min(0.0)
}

fn safe_coordinate(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-MAX_GEOMETRY, MAX_GEOMETRY)
    } else {
        0.0
    }
}

fn resolve_inset(value: InsetValue, reference: f32) -> Option<f32> {
    match value {
        InsetValue::Auto => None,
        InsetValue::Length(length) => Some(safe_coordinate(length)),
        InsetValue::Percent(fraction) => Some(safe_coordinate(reference * fraction)),
        InsetValue::Calc { px, fraction } => Some(safe_coordinate(px + reference * fraction)),
    }
}

fn relative_axis_offset(start: InsetValue, end: InsetValue, reference: f32) -> f32 {
    match (
        resolve_inset(start, reference),
        resolve_inset(end, reference),
    ) {
        (Some(start), _) => start,
        (None, Some(end)) => -end,
        (None, None) => 0.0,
    }
}

fn shift_subtree(node: &mut LayoutBox, dx: f32, dy: f32) {
    node.rect.x = safe_coordinate(node.rect.x + dx);
    node.rect.y = safe_coordinate(node.rect.y + dy);
    for child in &mut node.children {
        shift_subtree(child, dx, dy);
    }
}

fn is_out_of_flow(position: Position) -> bool {
    matches!(position, Position::Absolute | Position::Fixed)
}

fn padding_box(node: &LayoutBox) -> Rect {
    let left_border = node.style.border_width[3].max(0.0);
    let right_border = node.style.border_width[1].max(0.0);
    let top_border = node.style.border_width[0].max(0.0);
    let bottom_border = node.style.border_width[2].max(0.0);
    Rect {
        x: safe_coordinate(node.rect.x + left_border),
        y: safe_coordinate(node.rect.y + top_border),
        width: safe_geometry(node.rect.width - left_border - right_border),
        height: safe_geometry(node.rect.height - top_border - bottom_border),
    }
}

fn apply_positions(
    node: &mut LayoutBox,
    positioned_containing: Rect,
    relative_containing: Rect,
    viewport: Rect,
) {
    match node.style.position {
        Position::Relative => {
            let dx = relative_axis_offset(
                node.style.inset[3],
                node.style.inset[1],
                relative_containing.width,
            );
            let dy = relative_axis_offset(
                node.style.inset[0],
                node.style.inset[2],
                relative_containing.height,
            );
            if dx != 0.0 || dy != 0.0 {
                shift_subtree(node, dx, dy);
            }
        }
        Position::Absolute | Position::Fixed => {
            let block = if node.style.position == Position::Fixed {
                viewport
            } else {
                positioned_containing
            };
            let left = resolve_inset(node.style.inset[3], block.width);
            let right = resolve_inset(node.style.inset[1], block.width);
            let top = resolve_inset(node.style.inset[0], block.height);
            let bottom = resolve_inset(node.style.inset[2], block.height);
            // Margins may be negative (the `left: 50%; margin-left: -w/2`
            // centering idiom); `auto` margins center between both insets.
            let margin = |side: usize| {
                let value = node.style.margin[side];
                if value.is_finite() { value } else { 0.0 }
            };
            let target_x = match (left, right) {
                (Some(l), Some(r))
                    if node.style.margin_auto[3] && node.style.margin_auto[1] && node.style.width != Width::Auto =>
                {
                    let space = block.width - l - r - node.rect.width;
                    Some(block.x + l + (space / 2.0).max(0.0))
                }
                _ => left.map(|inset| block.x + inset + margin(3)).or_else(|| {
                    right.map(|inset| block.x + block.width - inset - margin(1) - node.rect.width)
                }),
            };
            let target_y = match (top, bottom) {
                (Some(t), Some(b))
                    if node.style.margin_auto[0] && node.style.margin_auto[2] && node.style.height.is_some() =>
                {
                    let space = block.height - t - b - node.rect.height;
                    Some(block.y + t + (space / 2.0).max(0.0))
                }
                _ => top.map(|inset| block.y + inset + margin(0)).or_else(|| {
                    bottom.map(|inset| block.y + block.height - inset - margin(2) - node.rect.height)
                }),
            };
            // Heights that depend on the containing block: `height: N%`, or
            // auto height with both top and bottom set.
            let vertical_margins = node.style.margin[0].max(0.0) + node.style.margin[2].max(0.0);
            let stretched_height = node
                .style
                .height_percent
                .map(|fraction| {
                    let extras = if node.style.box_sizing == BoxSizing::BorderBox {
                        0.0
                    } else {
                        node.style.padding[0].max(0.0)
                            + node.style.padding[2].max(0.0)
                            + node.style.border_width[0].max(0.0)
                            + node.style.border_width[2].max(0.0)
                    };
                    block.height * fraction + extras
                })
                .or_else(|| match (top, bottom, node.style.height) {
                    (Some(t), Some(b), None) => Some(block.height - t - b - vertical_margins),
                    _ => None,
                });
            if let Some(height) = stretched_height.filter(|h| h.is_finite() && *h > 0.0) {
                node.rect.height = safe_geometry(height);
            }
            // Replaced boxes (no laid-out children) also stretch between
            // left and right insets.
            if node.children.is_empty() && node.style.width == Width::Auto {
                if let (Some(l), Some(r)) = (left, right) {
                    let width = block.width
                        - l
                        - r
                        - node.style.margin[1].max(0.0)
                        - node.style.margin[3].max(0.0);
                    if width.is_finite() && width > 0.0 {
                        node.rect.width = safe_geometry(width);
                    }
                }
            }
            let target_y = if stretched_height.is_some() && top.is_none() {
                bottom.map(|inset| block.y + block.height - inset - margin(2) - node.rect.height)
            } else {
                target_y
            };
            let dx = target_x.map_or(0.0, |x| x - node.rect.x);
            let dy = target_y.map_or(0.0, |y| y - node.rect.y);
            if dx != 0.0 || dy != 0.0 {
                shift_subtree(node, dx, dy);
            }
        }
        Position::Static | Position::Sticky => {}
    }
    let [tx, tx_fraction, ty, ty_fraction] = node.style.translate;
    if tx != 0.0 || tx_fraction != 0.0 || ty != 0.0 || ty_fraction != 0.0 {
        let dx = tx + tx_fraction * node.rect.width;
        let dy = ty + ty_fraction * node.rect.height;
        if dx.is_finite() && dy.is_finite() && (dx != 0.0 || dy != 0.0) {
            shift_subtree(node, dx, dy);
        }
    }
    let child_positioned_containing = if node.style.position == Position::Static {
        positioned_containing
    } else {
        padding_box(node)
    };
    let child_relative_containing = padding_box(node);
    for child in &mut node.children {
        // Fragments of this same element (alt-text words, line pieces)
        // already moved with it.
        if child.node == node.node {
            continue;
        }
        apply_positions(
            child,
            child_positioned_containing,
            child_relative_containing,
            viewport,
        );
    }
}

fn normalize_segment_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn normalize_preserved_whitespace(text: &str) -> String {
    normalize_segment_breaks(text).replace('\t', "        ")
}

fn resolve_width(width: Width, available: f32) -> Option<f32> {
    let available = safe_geometry(available);
    match width {
        Width::Auto => None,
        Width::Px(value) => Some(safe_geometry(value)),
        Width::Percent(fraction) => Some(safe_geometry(available * safe_geometry(fraction))),
        Width::Calc { px, fraction } => Some(safe_geometry((px + available * fraction).max(0.0))),
    }
}

fn horizontal_decoration(style: &ComputedStyle) -> f32 {
    style.padding[1].max(0.0)
        + style.padding[3].max(0.0)
        + style.border_width[1].max(0.0)
        + style.border_width[3].max(0.0)
}

fn vertical_decoration(style: &ComputedStyle) -> f32 {
    style.padding[0].max(0.0)
        + style.padding[2].max(0.0)
        + style.border_width[0].max(0.0)
        + style.border_width[2].max(0.0)
}

fn width_to_content_size(style: &ComputedStyle, width: f32) -> f32 {
    let width = safe_geometry(width);
    if style.box_sizing == BoxSizing::BorderBox {
        safe_geometry((width - horizontal_decoration(style)).max(0.0))
    } else {
        width
    }
}

fn height_to_content_size(style: &ComputedStyle, height: f32) -> f32 {
    let height = safe_geometry(height);
    if style.box_sizing == BoxSizing::BorderBox {
        safe_geometry((height - vertical_decoration(style)).max(0.0))
    } else {
        height
    }
}

fn width_for_content_size(style: &ComputedStyle, width: f32) -> f32 {
    let width = safe_geometry(width);
    if style.box_sizing == BoxSizing::BorderBox {
        safe_geometry(width + horizontal_decoration(style))
    } else {
        width
    }
}

fn height_for_content_size(style: &ComputedStyle, height: f32) -> f32 {
    let height = safe_geometry(height);
    if style.box_sizing == BoxSizing::BorderBox {
        safe_geometry(height + vertical_decoration(style))
    } else {
        height
    }
}

fn resolve_style_height(style: &ComputedStyle) -> Option<f32> {
    style
        .height
        .map(|height| height_to_content_size(style, height))
}

fn constrain_used_width(style: &ComputedStyle, available: f32, width: f32) -> f32 {
    constrain_content_width(style, available, width_to_content_size(style, width))
}

fn constrain_content_width(style: &ComputedStyle, available: f32, width: f32) -> f32 {
    let available = safe_geometry(available);
    let minimum = resolve_width(style.min_width, available)
        .map(|width| width_to_content_size(style, width))
        .unwrap_or(0.0);
    let maximum = style
        .max_width
        .and_then(|maximum| resolve_width(maximum, available))
        .map(|width| width_to_content_size(style, width));
    let width = safe_geometry(width).max(minimum);
    maximum.map_or(width, |maximum| {
        if maximum >= minimum {
            width.min(maximum)
        } else {
            width
        }
    })
}

fn resolve_style_width(style: &ComputedStyle, available: f32) -> Option<f32> {
    resolve_width(style.width, available).map(|width| constrain_used_width(style, available, width))
}

fn used_content_width(style: &ComputedStyle, available: f32, fallback: f32) -> f32 {
    resolve_style_width(style, available)
        .unwrap_or_else(|| constrain_content_width(style, available, fallback))
}

fn ensure_grid_area(
    occupied: &mut Vec<Vec<bool>>,
    row: usize,
    column: usize,
    row_span: usize,
    column_span: usize,
) -> bool {
    let rows = row.saturating_add(row_span.max(1));
    let columns = column.saturating_add(column_span.max(1));
    if rows > MAX_GRID_TRACKS || columns > MAX_GRID_TRACKS {
        return false;
    }
    let current_columns = occupied.first().map_or(0, Vec::len);
    let needed_columns = current_columns.max(columns).max(1);
    for line in occupied.iter_mut() {
        line.resize(needed_columns, false);
    }
    while occupied.len() < rows.max(1) {
        occupied.push(vec![false; needed_columns]);
    }
    true
}

fn grid_area_is_free(
    occupied: &[Vec<bool>],
    row: usize,
    column: usize,
    row_span: usize,
    column_span: usize,
) -> bool {
    (row..row.saturating_add(row_span.max(1))).all(|r| {
        (column..column.saturating_add(column_span.max(1))).all(|c| {
            !occupied
                .get(r)
                .and_then(|line| line.get(c))
                .copied()
                .unwrap_or(false)
        })
    })
}

fn mark_grid_area(
    occupied: &mut [Vec<bool>],
    row: usize,
    column: usize,
    row_span: usize,
    column_span: usize,
) {
    for r in row..row.saturating_add(row_span.max(1)) {
        for c in column..column.saturating_add(column_span.max(1)) {
            if let Some(cell) = occupied.get_mut(r).and_then(|line| line.get_mut(c)) {
                *cell = true;
            }
        }
    }
}

fn grid_min_breadth(
    track: &GridTrackBreadth,
    available: f32,
    natural_min: f32,
    definite: bool,
) -> f32 {
    match track {
        GridTrackBreadth::Fixed(value) => safe_geometry(*value),
        GridTrackBreadth::Percent(fraction) if definite => {
            safe_geometry(available * fraction.max(0.0))
        }
        GridTrackBreadth::Auto | GridTrackBreadth::MinContent => natural_min,
        GridTrackBreadth::MinMax(minimum, _) => {
            grid_min_breadth(minimum, available, natural_min, definite)
        }
        _ => 0.0,
    }
}

fn grid_track_is_flexible(track: &GridTrackBreadth) -> bool {
    match track {
        GridTrackBreadth::Fraction(_) => true,
        GridTrackBreadth::MinMax(_, maximum) => matches!(maximum.as_ref(), GridTrackBreadth::Fraction(_)),
        _ => false,
    }
}

fn grid_track_plan(
    track: &GridTrackBreadth,
    available: f32,
    natural: f32,
    natural_min: f32,
    definite: bool,
) -> GridTrackPlan {
    let natural = safe_geometry(natural);
    let natural_min = safe_geometry(natural_min).min(natural);
    let fixed = |base: f32| GridTrackPlan { base, flex: 0.0, stretch: false, floor: base, limit: None };
    match track {
        GridTrackBreadth::Fixed(value) => fixed(safe_geometry(*value)),
        GridTrackBreadth::Percent(fraction) => fixed(if definite {
            safe_geometry(available * fraction.max(0.0))
        } else {
            natural
        }),
        GridTrackBreadth::Fraction(factor) => GridTrackPlan {
            base: if definite { 0.0 } else { natural },
            flex: factor.max(0.0),
            stretch: false,
            floor: 0.0,
            limit: None,
        },
        GridTrackBreadth::Auto => GridTrackPlan {
            base: natural,
            flex: 0.0,
            stretch: true,
            floor: natural_min,
            limit: None,
        },
        GridTrackBreadth::MinContent => fixed(natural_min),
        GridTrackBreadth::MaxContent => fixed(natural),
        GridTrackBreadth::MinMax(minimum, maximum) => {
            let floor = grid_min_breadth(minimum, available, natural_min, definite).max(0.0);
            match maximum.as_ref() {
                GridTrackBreadth::Fraction(factor) => GridTrackPlan {
                    base: if definite { floor } else { floor.max(natural) },
                    flex: factor.max(0.0),
                    stretch: false,
                    floor,
                    limit: None,
                },
                GridTrackBreadth::Auto => GridTrackPlan {
                    base: floor.max(natural),
                    flex: 0.0,
                    stretch: true,
                    floor,
                    limit: None,
                },
                GridTrackBreadth::Fixed(value) => {
                    let limit = floor.max(safe_geometry(*value));
                    GridTrackPlan {
                        base: if definite { floor } else { limit },
                        flex: 0.0,
                        stretch: false,
                        floor,
                        limit: Some(limit),
                    }
                }
                GridTrackBreadth::Percent(fraction) if definite => GridTrackPlan {
                    base: floor,
                    flex: 0.0,
                    stretch: false,
                    floor,
                    limit: Some(floor.max(safe_geometry(available * fraction.max(0.0)))),
                },
                GridTrackBreadth::MaxContent => GridTrackPlan {
                    base: if definite { floor } else { floor.max(natural) },
                    flex: 0.0,
                    stretch: false,
                    floor,
                    limit: Some(floor.max(natural)),
                },
                GridTrackBreadth::MinContent => fixed(floor.max(natural_min)),
                _ => fixed(floor.max(natural)),
            }
        }
    }
}

fn size_grid_tracks(
    tracks: &[GridTrackBreadth],
    implicit: &GridTrackBreadth,
    count: usize,
    available: f32,
    gap: f32,
    natural_sizes: &[f32],
    natural_min_sizes: &[f32],
    definite: bool,
) -> Vec<f32> {
    let count = count.min(MAX_GRID_TRACKS);
    let available = safe_geometry(available);
    let gap = safe_geometry(gap);
    let mut plans = Vec::with_capacity(count);
    for index in 0..count {
        let track = tracks.get(index).unwrap_or(implicit);
        plans.push(grid_track_plan(
            track,
            available,
            natural_sizes.get(index).copied().unwrap_or(0.0),
            natural_min_sizes
                .get(index)
                .or_else(|| natural_sizes.get(index))
                .copied()
                .unwrap_or(0.0),
            definite,
        ));
    }
    let gaps = gap * count.saturating_sub(1) as f32;
    let mut sizes: Vec<f32> = plans.iter().map(|plan| plan.base).collect();
    // Content-sized tracks may not push the grid past a definite container:
    // shrink the auto/stretch tracks proportionally so the rest still fit.
    if definite {
        let total: f32 = sizes.iter().sum::<f32>() + gaps;
        let flexible: f32 = sizes
            .iter()
            .zip(&plans)
            .filter(|(_, plan)| plan.stretch)
            .map(|(size, _)| *size)
            .sum();
        if total > available && flexible > 0.0 {
            // Shrink proportionally, but not below each track's min-content
            // floor; tracks that hit their floor freeze and the rest absorb
            // the remaining overflow.
            let mut frozen = vec![false; sizes.len()];
            for _ in 0..4 {
                let total: f32 = sizes.iter().sum::<f32>() + gaps;
                let shrinkable: f32 = sizes
                    .iter()
                    .zip(&plans)
                    .zip(&frozen)
                    .filter(|((_, plan), frozen)| plan.stretch && !**frozen)
                    .map(|((size, _), _)| *size)
                    .sum();
                if total <= available + 0.01 || shrinkable <= 0.0 {
                    break;
                }
                let scale = ((shrinkable - (total - available)).max(0.0) / shrinkable).clamp(0.0, 1.0);
                for ((size, plan), frozen) in sizes.iter_mut().zip(&plans).zip(frozen.iter_mut()) {
                    if plan.stretch && !*frozen {
                        let scaled = safe_geometry(*size * scale);
                        if scaled <= plan.floor {
                            *size = plan.floor.min(*size);
                            *frozen = true;
                        } else {
                            *size = scaled;
                        }
                    }
                }
            }
        }
    }
    let mut free = (available - gaps - sizes.iter().sum::<f32>()).max(0.0);
    // Maximize tracks: grow tracks with a growth limit toward it.
    if definite && free > 0.0 {
        for _ in 0..4 {
            let growable: Vec<usize> = (0..sizes.len())
                .filter(|&i| plans[i].limit.is_some_and(|limit| limit > sizes[i] + 0.01))
                .collect();
            if growable.is_empty() || free <= 0.01 {
                break;
            }
            let share = free / growable.len() as f32;
            for i in growable {
                let limit = plans[i].limit.unwrap_or(sizes[i]);
                let grown = (sizes[i] + share).min(limit);
                free -= grown - sizes[i];
                sizes[i] = safe_geometry(grown);
            }
        }
        free = free.max(0.0);
    }
    let flex_sum: f32 = plans.iter().map(|plan| plan.flex).sum();
    if flex_sum > 0.0 {
        if definite {
            for (size, plan) in sizes.iter_mut().zip(&plans) {
                if plan.flex > 0.0 {
                    *size = safe_geometry(*size + free * plan.flex / flex_sum);
                }
            }
            free = (available - gaps - sizes.iter().sum::<f32>()).max(0.0);
        } else {
            for (size, plan) in sizes.iter_mut().zip(&plans) {
                if plan.flex > 0.0 {
                    *size = size.max(plan.base);
                }
            }
            free = 0.0;
        }
    }
    let stretch_count = plans.iter().filter(|plan| plan.stretch).count();
    if definite && stretch_count > 0 && free > 0.0 {
        let share = free / stretch_count as f32;
        for (size, plan) in sizes.iter_mut().zip(&plans) {
            if plan.stretch {
                *size = safe_geometry(*size + share);
            }
        }
    }
    sizes
}

fn grid_track_alignment(
    justify: JustifyContent,
    free: f32,
    count: usize,
    base_gap: f32,
) -> (f32, f32) {
    let free = free.max(0.0);
    match justify {
        JustifyContent::Center => (free * 0.5, base_gap),
        JustifyContent::FlexEnd => (free, base_gap),
        JustifyContent::SpaceBetween if count > 1 => (0.0, base_gap + free / (count - 1) as f32),
        JustifyContent::SpaceAround if count > 0 => {
            let share = free / count as f32;
            (share * 0.5, base_gap + share)
        }
        JustifyContent::SpaceEvenly if count > 0 => {
            let share = free / (count + 1) as f32;
            (share, base_gap + share)
        }
        _ => (0.0, base_gap),
    }
}

/// The rectangle (row, row span, column, column span) a named template area covers.
fn grid_named_area(areas: &[Vec<String>], name: &str) -> Option<(usize, usize, usize, usize)> {
    let mut found: Option<(usize, usize, usize, usize)> = None;
    for (r, row) in areas.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            if cell == name {
                found = Some(match found {
                    None => (r, r, c, c),
                    Some((r0, r1, c0, c1)) => (r0.min(r), r1.max(r), c0.min(c), c1.max(c)),
                });
            }
        }
    }
    found.map(|(r0, r1, c0, c1)| (r0, r1 - r0 + 1, c0, c1 - c0 + 1))
}

fn grid_axis_placement(placement: &GridPlacement, explicit_tracks: usize) -> (Option<usize>, usize) {
    // Negative lines count back from the end of the explicit grid (-1 is
    // the last line).
    let resolve = |line: i32| -> Option<i32> {
        if line > 0 {
            Some(line)
        } else if line < 0 {
            Some((explicit_tracks as i32 + 2 + line).max(1))
        } else {
            None
        }
    };
    let explicit_start = placement
        .start
        .and_then(resolve)
        .map(|line| (line as usize - 1).min(MAX_GRID_TRACKS - 1));
    let requested_span = (placement.span.max(1) as usize).min(MAX_GRID_TRACKS);
    let end = placement
        .end
        .and_then(resolve)
        .map(|line| (line as usize - 1).min(MAX_GRID_TRACKS));
    let (start, span) = match (explicit_start, end) {
        (Some(start), Some(end)) => (
            Some(start),
            end.saturating_sub(start).max(1).min(MAX_GRID_TRACKS),
        ),
        (Some(start), None) => (Some(start), requested_span),
        (None, Some(end)) => (Some(end.saturating_sub(requested_span)), requested_span),
        (None, None) => (None, requested_span),
    };
    (start, span)
}

impl<'a> Flow<'a> {
    fn style(&self, id: NodeId) -> ComputedStyle {
        self.styles
            .get(id)
            .cloned()
            .unwrap_or_else(ComputedStyle::initial)
    }

    /// Replaced image elements: `<img>`, and outermost inline `<svg>` (which
    /// the loader rasterizes into the page's image map).
    fn is_img(&self, id: NodeId) -> bool {
        match self.doc.tag_name(id) {
            Some(tag) if tag.eq_ignore_ascii_case("img") => true,
            Some(tag) if tag.eq_ignore_ascii_case("svg") => self.images.contains_key(&id),
            _ => false,
        }
    }

    fn tag_is(&self, id: NodeId, expected: &str) -> bool {
        self.doc
            .tag_name(id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case(expected))
    }

    fn is_block_level(&self, id: NodeId) -> bool {
        matches!(
            self.doc.nodes.get(id).map(|node| &node.kind),
            Some(NodeKind::Element { .. })
        ) && self.style(id).float == Float::None
            && (matches!(
            self.style(id).display,
            Display::Block | Display::Flex | Display::Grid | Display::InlineGrid
        ) || self.tag_is(id, "table"))
    }

    fn row_cells(&self, row: NodeId) -> Vec<NodeId> {
        self.doc
            .nodes
            .get(row)
            .map(|node| {
                node.children
                    .iter()
                    .copied()
                    .filter(|&child| {
                        self.style(child).display != Display::None
                            && (self.tag_is(child, "td") || self.tag_is(child, "th"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn row_cell_placements(&self, row: NodeId) -> Vec<TableCellPlacement> {
        let mut placements = Vec::new();
        let mut column = 0;
        for cell in self.row_cells(row) {
            let remaining = MAX_TABLE_COLUMNS.saturating_sub(column);
            if remaining == 0 {
                break;
            }
            let requested_span = self
                .doc
                .attr(cell, "colspan")
                .and_then(|value| value.trim().parse::<usize>().ok())
                .filter(|&value| value > 0)
                .unwrap_or(1)
                .min(MAX_TABLE_COLUMNS);
            let column_span = requested_span.min(remaining);
            placements.push(TableCellPlacement {
                node: cell,
                column,
                column_span,
            });
            column += column_span;
        }
        placements
    }

    fn cell_width_requirements(
        &self,
        id: NodeId,
        available: f32,
        style: &ComputedStyle,
    ) -> (f32, f32) {
        // Rendered content only: skips display:none subtrees such as inline
        // <style> blocks, and treats element boundaries as break chances.
        let decorations = style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let minimum_text = (self.min_content_width(id, style) - decorations).max(0.0);
        let preferred_text = if matches!(style.width, Width::Auto) {
            (self.max_content_width(id, 0) - decorations).max(0.0)
        } else {
            (self.max_content_width_unsized(id) - decorations).max(0.0)
        }
        .max(minimum_text);

        let horizontal_extras = style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0)
            + style.margin[1].max(0.0)
            + style.margin[3].max(0.0);
        let specified_content = constrain_used_width(
            style,
            available,
            resolve_width(style.width, available).unwrap_or(0.0),
        );
        let minimum = safe_geometry(minimum_text.max(specified_content) + horizontal_extras);
        let preferred = safe_geometry(preferred_text.max(specified_content) + horizontal_extras);
        (minimum, preferred.max(minimum))
    }

    fn finish_line(&mut self) {
        if self.line_height > 0.0 {
            self.y += self.line_height.max(1.0);
        }
        self.refresh_line_bounds();
        self.x = self.line_start;
        self.line_height = 0.0;
        self.pending_collapsible_space = false;
    }

    fn hard_break(&mut self, style: &ComputedStyle) {
        self.y += self.line_height.max(self.line_height_for(style));
        self.refresh_line_bounds();
        self.x = self.line_start;
        self.line_height = 0.0;
        self.pending_collapsible_space = false;
    }

    /// Line edges at document height `y`, after subtracting float exclusions.
    fn bounds_at(&self, y: f32, height: f32) -> (f32, f32) {
        let mut start = self.base_start;
        let mut right = self.base_right;
        for area in &self.floats {
            if area.top < y + height.max(1.0) && area.bottom > y {
                match area.side {
                    Float::Left => start = start.max(area.right),
                    Float::Right => right = right.min(area.left),
                    Float::None => {}
                }
            }
        }
        (start, right.max(start))
    }

    /// Recompute the current line's edges from the float list. When floats leave
    /// too little room for anything, move below them.
    fn refresh_line_bounds(&mut self) {
        if self.floats.is_empty() {
            self.line_start = self.base_start;
            self.right = self.base_right;
            return;
        }
        let mut guard = 0;
        loop {
            let (start, right) = self.bounds_at(self.y, 1.0);
            if right - start >= 24.0_f32.min(self.base_right - self.base_start) || guard > 64 {
                self.line_start = start;
                self.right = right.max(start + 1.0);
                return;
            }
            let next = self
                .floats
                .iter()
                .filter(|area| area.top <= self.y && area.bottom > self.y)
                .map(|area| area.bottom)
                .fold(f32::INFINITY, f32::min);
            if !next.is_finite() {
                self.line_start = start;
                self.right = right.max(start + 1.0);
                return;
            }
            self.y = next;
            guard += 1;
        }
    }

    fn floats_bottom(&self, clear: Clear) -> f32 {
        self.floats
            .iter()
            .filter(|area| match clear {
                Clear::None => false,
                Clear::Left => area.side == Float::Left,
                Clear::Right => area.side == Float::Right,
                Clear::Both => true,
            })
            .map(|area| area.bottom)
            .fold(f32::NEG_INFINITY, f32::max)
    }

    /// Move the flow below floats per `clear`.
    fn apply_clear(&mut self, clear: Clear) {
        if clear == Clear::None {
            return;
        }
        let bottom = self.floats_bottom(clear);
        if bottom.is_finite() && bottom > self.y {
            self.finish_line();
            self.y = bottom;
            self.refresh_line_bounds();
            self.x = self.line_start;
        }
    }

    /// A scratch flow for laying a box out at the origin before positioning it.
    fn scratch(&self, width: f32) -> Flow<'a> {
        Flow {
            doc: self.doc,
            styles: self.styles,
            images: self.images,
            font: self.font,
            x: 0.0,
            y: 0.0,
            line_start: 0.0,
            right: width.max(1.0),
            line_height: 0.0,
            pending_collapsible_space: false,
            floats: Vec::new(),
            base_start: 0.0,
            base_right: width.max(1.0),
        }
    }

    /// Approximate max-content (preferred) border-box width of an element.
    /// Max-content width of an element's children, ignoring its own specified width.
    fn max_content_width_unsized(&self, id: NodeId) -> f32 {
        let style = self.style(id);
        let decorations = style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let mut best = 0.0f32;
        let mut line = 0.0f32;
        for &child in self.doc.nodes.get(id).map(|n| n.children.as_slice()).unwrap_or(&[]) {
            let cs = self.style(child);
            if cs.display == Display::None || is_out_of_flow(cs.position) {
                continue;
            }
            let width = self.max_content_width(child, 1) + cs.margin[1].max(0.0) + cs.margin[3].max(0.0);
            if self.is_block_level(child) {
                best = best.max(line).max(width);
                line = 0.0;
            } else {
                line += width;
            }
        }
        best.max(line) + decorations
    }

    fn max_content_width(&self, id: NodeId, depth: usize) -> f32 {
        let style = self.style(id);
        if style.display == Display::None || depth > 48 {
            return 0.0;
        }
        let decorations = style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        match self.doc.nodes.get(id).map(|node| &node.kind) {
            Some(NodeKind::Text(text)) => {
                let collapsed = if matches!(
                    style.white_space,
                    WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces | WhiteSpace::PreLine
                ) {
                    return text
                        .split('\n')
                        .map(|line| line.chars().map(|c| self.advance(c, &style)).sum::<f32>())
                        .fold(0.0, f32::max);
                } else {
                    text.split_whitespace().collect::<Vec<_>>().join(" ")
                };
                let mut width: f32 = style
                    .text_transform
                    .apply(&collapsed)
                    .chars()
                    .map(|c| self.advance(c, &style))
                    .sum();
                if !collapsed.is_empty() && text.ends_with(char::is_whitespace) {
                    width += self.advance(' ', &style);
                }
                return width;
            }
            Some(NodeKind::Element { .. }) => {}
            _ => return 0.0,
        }
        if let Some(width) = resolve_width(style.width, 0.0).filter(|_| !style.width.is_relative()) {
            return if style.box_sizing == BoxSizing::BorderBox {
                width
            } else {
                width + decorations
            };
        }
        if self.is_img(id) {
            let natural = self
                .images
                .get(&id)
                .and_then(|entry| entry.as_deref())
                .map(|image| {
                    let w = image.css_width();
                    match style.height {
                        Some(h) if image.height > 0 => h * w / image.css_height(),
                        _ => w,
                    }
                })
                .or_else(|| html_dimension(self.doc, id, "width"))
                .unwrap_or(0.0);
            let natural = style
                .max_width
                .and_then(|m| resolve_width(m, natural))
                .map_or(natural, |m| natural.min(m));
            return natural + decorations;
        }
        if let Some(control) = self.control_kind(id) {
            let base = match control {
                ControlKind::TextInput { .. } | ControlKind::Select { .. } => 180.0,
                ControlKind::Textarea { .. } => 240.0,
                ControlKind::Button { .. } => {
                    let label = if self.tag_is(id, "input") {
                        self.doc.attr(id, "value").unwrap_or("Button").to_string()
                    } else {
                        self.doc.rendered_text(id).trim().to_string()
                    };
                    (label.chars().map(|c| self.advance(c, &style)).sum::<f32>() + 24.0).max(72.0)
                }
                ControlKind::Checkbox { .. } | ControlKind::Radio { .. } => 16.0,
            };
            return base + decorations;
        }
        let children = self
            .doc
            .nodes
            .get(id)
            .map(|node| node.children.clone())
            .unwrap_or_default();
        let row_flex = matches!(style.display, Display::Flex | Display::InlineFlex)
            && matches!(style.flex_direction, FlexDirection::Row | FlexDirection::RowReverse);
        let mut best: f32 = 0.0;
        let mut line: f32 = 0.0;
        let mut items = 0usize;
        for child in children {
            let child_style = self.style(child);
            if child_style.display == Display::None || is_out_of_flow(child_style.position) {
                continue;
            }
            if self.tag_is(child, "br") {
                best = best.max(line);
                line = 0.0;
                continue;
            }
            let margins = child_style.margin[1].max(0.0) + child_style.margin[3].max(0.0);
            let width = self.max_content_width(child, depth + 1) + margins;
            if row_flex {
                if width > 0.0 {
                    items += 1;
                }
                line += width;
            } else if self.is_block_level(child) && child_style.float == Float::None {
                best = best.max(line).max(width);
                line = 0.0;
            } else {
                line += width;
            }
        }
        if row_flex && items > 1 {
            line += style.column_gap.max(0.0) * (items - 1) as f32;
        }
        let content = best.max(line);
        let content = style
            .max_width
            .and_then(|m| resolve_width(m, content))
            .map_or(content, |m| content.min(width_to_content_size(&style, m)));
        content + decorations
    }

    /// Lay an element out as a shrink-to-fit block at the origin and return its
    /// box (margin box origin at 0,0) and outer margin-box size.
    fn shrink_to_fit_box(
        &mut self,
        id: NodeId,
        link: Option<String>,
        available: f32,
        mut style: ComputedStyle,
    ) -> (LayoutBox, f32, f32) {
        let margin_h = style.margin[1].max(0.0) + style.margin[3].max(0.0);
        let margin_v = style.margin[0].max(0.0) + style.margin[2].max(0.0);
        let available_border = (available - margin_h).max(0.0);
        style.display = match style.display {
            Display::InlineFlex | Display::Flex => Display::Flex,
            Display::Grid | Display::InlineGrid => style.display,
            _ => Display::Block,
        };
        style.float = Float::None;
        style.margin_auto = [false; 4];
        let is_img = self.is_img(id);
        if !is_img && self.control_kind(id).is_none() && resolve_width(style.width, available_border).is_none() {
            let preferred = self.max_content_width(id, 0).min(available_border).max(0.0);
            let decorations = style.padding[1].max(0.0)
                + style.padding[3].max(0.0)
                + style.border_width[1].max(0.0)
                + style.border_width[3].max(0.0);
            style.width = Width::Px(if style.box_sizing == BoxSizing::BorderBox {
                preferred
            } else {
                (preferred - decorations).max(0.0)
            });
        }
        let mut scratch = self.scratch(available);
        let laid_out = if is_img {
            scratch.image_node(id, link, available, Some(style.clone()), false)
        } else if self.control_kind(id).is_some() {
            scratch.control_box(id, link, style.clone(), available, false)
        } else {
            scratch.block_node_with_style(id, link, available, style.clone())
        };
        let outer_w = laid_out.rect.width + margin_h;
        let outer_h = laid_out.rect.height + margin_v;
        (laid_out, outer_w, outer_h)
    }

    /// Place a floated element against the current line's left or right edge.
    fn float_node(&mut self, id: NodeId, link: Option<String>) -> LayoutBox {
        let style = self.style(id);
        let side = style.float;
        let container = (self.base_right - self.base_start).max(1.0);
        let (mut laid_out, outer_w, outer_h) =
            self.shrink_to_fit_box(id, link, container, style.clone());
        let line_empty = self.x <= self.line_start + 0.5;
        let mut top = if line_empty { self.y } else { self.y + self.line_height };
        let clear_bottom = self.floats_bottom(style.clear);
        if clear_bottom.is_finite() {
            top = top.max(clear_bottom);
        }
        // Never place a float above an earlier one.
        if let Some(last_top) = self.floats.iter().map(|area| area.top).reduce(f32::max) {
            top = top.max(last_top);
        }
        let mut x;
        let mut guard = 0;
        loop {
            let (start, right) = self.bounds_at(top, outer_h);
            x = if side == Float::Left { start } else { right - outer_w };
            if right - start >= outer_w || guard > 64 {
                if right - start < outer_w {
                    x = if side == Float::Left { self.base_start } else { self.base_right - outer_w };
                }
                break;
            }
            let next = self
                .floats
                .iter()
                .filter(|area| area.top < top + outer_h && area.bottom > top)
                .map(|area| area.bottom)
                .fold(f32::INFINITY, f32::min);
            if !next.is_finite() {
                break;
            }
            top = next;
            guard += 1;
        }
        Self::shift_box(&mut laid_out, x, top);
        self.floats.push(FloatArea {
            side,
            left: x,
            right: x + outer_w,
            top,
            bottom: top + outer_h,
        });
        if line_empty {
            self.refresh_line_bounds();
            self.x = self.x.max(self.line_start);
        }
        laid_out
    }

    /// Lay out an inline-block / inline-flex element as one atomic inline box.
    fn atomic_inline_node(&mut self, id: NodeId, link: Option<String>, parent_style: &ComputedStyle) -> LayoutBox {
        if self.pending_collapsible_space && self.x > self.line_start {
            self.advance_space(parent_style, true);
        }
        self.pending_collapsible_space = false;
        let style = self.style(id);
        let available = (self.base_right - self.base_start).max(1.0);
        let (mut laid_out, outer_w, outer_h) = self.shrink_to_fit_box(id, link, available, style);
        if self.x > self.line_start && self.x + outer_w > self.right + 0.5 {
            self.finish_line();
        }
        Self::shift_box(&mut laid_out, self.x, self.y);
        self.x += outer_w;
        self.line_height = self.line_height.max(outer_h);
        laid_out
    }

    /// For atomic inline boxes (inline-blocks, images, controls without text),
    /// the top of the line they sit on.
    fn atomic_line_top(&self, node: &LayoutBox) -> Option<f32> {
        let is_element = self.doc.tag_name(node.node).is_some();
        let atomic = is_element
            && (matches!(node.style.display, Display::InlineBlock | Display::InlineFlex)
                || (self.is_img(node.node) && node.text.is_none())
                || (node.control.is_some() && node.text.is_none()));
        atomic.then(|| node.rect.y - node.style.margin[0].max(0.0))
    }

    fn is_atomic_inline(&self, id: NodeId) -> bool {
        matches!(self.style(id).display, Display::InlineBlock | Display::InlineFlex)
            && matches!(self.doc.nodes.get(id).map(|n| &n.kind), Some(NodeKind::Element { .. }))
            && self.control_kind(id).is_none()
            && !self.is_img(id)
    }

    fn is_float(&self, id: NodeId) -> bool {
        matches!(self.doc.nodes.get(id).map(|n| &n.kind), Some(NodeKind::Element { .. }))
            && self.style(id).float != Float::None
            && !is_out_of_flow(self.style(id).position)
            && self.style(id).display != Display::None
    }


    fn align_lines(
        &self,
        children: &mut [LayoutBox],
        left: f32,
        right: f32,
        align: TextAlign,
        first_line_indent: f32,
    ) {
        if align == TextAlign::Left {
            return;
        }
        let mut bounds: HashMap<i32, (f32, f32)> = HashMap::new();
        for child in children.iter() {
            self.collect_line_bounds(child, &mut bounds);
        }
        let first_line = bounds.keys().min().copied();
        let shifts: HashMap<i32, f32> = bounds
            .into_iter()
            .map(|(line, (min_x, max_x))| {
                let line_left = if Some(line) == first_line {
                    left + first_line_indent
                } else {
                    left
                };
                let shift = match align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => ((right - line_left) - (max_x - min_x)).max(0.0) * 0.5,
                    TextAlign::Right => (right - max_x).max(0.0),
                };
                (line, shift)
            })
            .collect();
        for child in children {
            self.shift_line_boxes(child, &shifts);
        }
    }

    fn collect_line_bounds(&self, node: &LayoutBox, bounds: &mut HashMap<i32, (f32, f32)>) {
        if is_out_of_flow(node.style.position) || node.style.float != Float::None {
            return;
        }
        if let Some(line_top) = self.atomic_line_top(node) {
            let line = (line_top * 1000.0).round() as i32;
            let start = node.rect.x - node.style.margin[3].max(0.0);
            let end = node.rect.x + node.rect.width + node.style.margin[1].max(0.0);
            bounds
                .entry(line)
                .and_modify(|b| {
                    b.0 = b.0.min(start);
                    b.1 = b.1.max(end);
                })
                .or_insert((start, end));
            return;
        }
        if node.text.is_some() {
            let line = (node.rect.y * 1000.0).round() as i32;
            let end = node.rect.x + node.rect.width;
            bounds
                .entry(line)
                .and_modify(|b| {
                    b.0 = b.0.min(node.rect.x);
                    b.1 = b.1.max(end);
                })
                .or_insert((node.rect.x, end));
            return;
        }
        if self.doc.tag_name(node.node).is_some() && node.style.display == Display::Block {
            return;
        }
        for child in &node.children {
            self.collect_line_bounds(child, bounds);
        }
    }

    fn shift_line_boxes(&self, node: &mut LayoutBox, shifts: &HashMap<i32, f32>) {
        if is_out_of_flow(node.style.position) || node.style.float != Float::None {
            return;
        }
        if let Some(line_top) = self.atomic_line_top(node) {
            let line = (line_top * 1000.0).round() as i32;
            let dx = shifts.get(&line).copied().unwrap_or(0.0);
            if dx != 0.0 {
                Self::shift_box(node, dx, 0.0);
            }
            return;
        }
        if node.text.is_some() {
            let line = (node.rect.y * 1000.0).round() as i32;
            node.rect.x += shifts.get(&line).copied().unwrap_or(0.0);
            return;
        }
        if self.doc.tag_name(node.node).is_some() && node.style.display == Display::Block {
            return;
        }
        let before = node.children.first().map(|c| c.rect.x);
        for child in &mut node.children {
            self.shift_line_boxes(child, shifts);
        }
        if let (Some(before), Some(after)) = (before, node.children.first().map(|c| c.rect.x)) {
            if node.style.display == Display::Inline && (after - before).abs() > f32::EPSILON {
                node.rect.x += after - before;
            }
        }
    }

    fn advance_space(&mut self, style: &ComputedStyle, allow_wrap: bool) {
        if self.line_height <= 0.0 {
            return;
        }
        let w = self.advance(' ', style);
        if allow_wrap && self.x + w > self.right {
            self.finish_line();
        } else {
            self.x += w;
        }
    }

    fn advance(&self, ch: char, style: &ComputedStyle) -> f32 {
        let size = style.font_size.max(1.0);
        let extra = style.letter_spacing + if ch == ' ' { style.word_spacing } else { 0.0 };
        let bold = style.font_weight >= 600;
        (self.font.advance_weighted(ch, size, style.font_family, bold).max(0.0) + extra).max(0.0)
    }

    fn line_height_for(&self, style: &ComputedStyle) -> f32 {
        let height = match style.line_height {
            LineHeight::Number(multiplier) => style.font_size.max(1.0) * multiplier,
            LineHeight::Length(pixels) => pixels,
        };
        height.max(0.1).max(1.0)
    }

    fn text_boxes(
        &mut self,
        id: NodeId,
        text: &str,
        style: &ComputedStyle,
        link: Option<String>,
    ) -> Vec<LayoutBox> {
        let transformed = style.text_transform.apply(text);
        let mut result = Vec::new();
        match style.white_space {
            WhiteSpace::Normal => {
                self.collapsed_text_boxes(id, &transformed, style, link, true, &mut result)
            }
            WhiteSpace::Nowrap => {
                self.collapsed_text_boxes(id, &transformed, style, link, false, &mut result)
            }
            WhiteSpace::PreLine => {
                let normalized = normalize_segment_breaks(&transformed);
                for (line, part) in normalized.split('\n').enumerate() {
                    if line > 0 {
                        self.hard_break(style);
                    }
                    self.collapsed_text_boxes(id, part, style, link.clone(), true, &mut result);
                }
            }
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => {
                let normalized = normalize_preserved_whitespace(&transformed);
                let allow_wrap = matches!(
                    style.white_space,
                    WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
                );
                for (line, part) in normalized.split('\n').enumerate() {
                    if line > 0 {
                        self.hard_break(style);
                    }
                    self.preserved_line_boxes(
                        id,
                        part,
                        style,
                        link.clone(),
                        allow_wrap,
                        &mut result,
                    );
                }
            }
        }
        result
    }

    fn collapsed_text_boxes(
        &mut self,
        id: NodeId,
        text: &str,
        style: &ComputedStyle,
        link: Option<String>,
        allow_wrap: bool,
        result: &mut Vec<LayoutBox>,
    ) {
        let starts_with_space = text.chars().next().is_some_and(char::is_whitespace);
        let ends_with_space = text.chars().last().is_some_and(char::is_whitespace);
        let mut first = true;
        for word in text.split_whitespace() {
            if !first || self.pending_collapsible_space || starts_with_space {
                if style.propagated_text_decoration.is_none() {
                    self.advance_space(style, allow_wrap);
                } else {
                    self.collapsed_space_box(id, style, link.clone(), allow_wrap, result);
                }
            }
            self.pending_collapsible_space = false;
            first = false;
            self.word_boxes(id, word, style, link.clone(), allow_wrap, result);
        }
        if !text.is_empty() {
            self.pending_collapsible_space = ends_with_space;
        }
    }

    fn collapsed_space_box(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        link: Option<String>,
        allow_wrap: bool,
        result: &mut Vec<LayoutBox>,
    ) {
        if self.line_height <= 0.0 {
            return;
        }
        let width = self.advance(' ', style);
        if allow_wrap && self.x + width > self.right {
            self.finish_line();
        } else {
            self.push_text_box(id, " ".into(), width, style, link, result);
        }
    }

    fn preserved_line_boxes(
        &mut self,
        id: NodeId,
        text: &str,
        style: &ComputedStyle,
        link: Option<String>,
        allow_wrap: bool,
        result: &mut Vec<LayoutBox>,
    ) {
        let mut run_start = 0;
        let mut run_is_space = None;
        for (index, ch) in text.char_indices() {
            let is_space = ch == ' ';
            if let Some(previous) = run_is_space {
                if previous != is_space {
                    self.preserved_run_boxes(
                        id,
                        &text[run_start..index],
                        previous,
                        style,
                        link.clone(),
                        allow_wrap,
                        result,
                    );
                    run_start = index;
                    run_is_space = Some(is_space);
                }
            } else {
                run_is_space = Some(is_space);
            }
        }
        if let Some(is_space) = run_is_space {
            self.preserved_run_boxes(
                id,
                &text[run_start..],
                is_space,
                style,
                link,
                allow_wrap,
                result,
            );
        }
    }

    fn preserved_run_boxes(
        &mut self,
        id: NodeId,
        run: &str,
        is_space: bool,
        style: &ComputedStyle,
        link: Option<String>,
        allow_wrap: bool,
        result: &mut Vec<LayoutBox>,
    ) {
        if is_space && allow_wrap {
            let remaining = run.chars().count();
            let space_width = self.advance(' ', style);
            let mut placed = 0;
            while placed < remaining {
                if self.x > self.line_start && self.x + space_width > self.right {
                    self.finish_line();
                }
                let available = (self.right - self.x).max(0.0);
                let fit = if space_width > 0.0 {
                    (available / space_width).floor() as usize
                } else {
                    remaining - placed
                };
                let count = fit.max(1).min(remaining - placed);
                self.push_text_box(
                    id,
                    " ".repeat(count),
                    space_width * count as f32,
                    style,
                    link.clone(),
                    result,
                );
                placed += count;
            }
        } else if allow_wrap {
            // pre-wrap words wrap like normal text: whole words move to the
            // next line, and only words wider than a line break inside.
            self.word_boxes(id, run, style, link, true, result);
        } else {
            let width = run.chars().map(|ch| self.advance(ch, style)).sum();
            self.push_text_box(id, run.to_string(), width, style, link, result);
        }
    }

    fn word_boxes(
        &mut self,
        id: NodeId,
        word: &str,
        style: &ComputedStyle,
        link: Option<String>,
        allow_wrap: bool,
        result: &mut Vec<LayoutBox>,
    ) {
        if !allow_wrap {
            let width = word.chars().map(|ch| self.advance(ch, style)).sum();
            self.push_text_box(id, word.to_string(), width, style, link, result);
            return;
        }
        // Move a word that does not fit to the next line whole; only words wider
        // than an entire line are broken between characters.
        let word_width: f32 = word.chars().map(|ch| self.advance(ch, style)).sum();
        if self.x > self.line_start && self.x + word_width > self.right {
            self.finish_line();
        }
        let mut remaining = word;
        while !remaining.is_empty() {
            let mut width = 0.0;
            let mut end = 0usize;
            for (index, ch) in remaining.char_indices() {
                let next = width + self.advance(ch, style);
                if end > 0 && self.x + next > self.right {
                    break;
                }
                width = next;
                end = index + ch.len_utf8();
                // A single glyph is placed even when it is wider than the viewport.
                if self.x <= self.line_start && width >= self.right - self.line_start {
                    break;
                }
            }
            if end == 0 {
                if let Some(ch) = remaining.chars().next() {
                    end = ch.len_utf8();
                    width = self.advance(ch, style);
                } else {
                    break;
                }
            }
            self.push_text_box(
                id,
                remaining[..end].to_string(),
                width,
                style,
                link.clone(),
                result,
            );
            remaining = &remaining[end..];
            if !remaining.is_empty() {
                self.finish_line();
            }
        }
    }

    fn push_text_box(
        &mut self,
        id: NodeId,
        text: String,
        width: f32,
        style: &ComputedStyle,
        link: Option<String>,
        result: &mut Vec<LayoutBox>,
    ) {
        let rect = Rect {
            x: self.x,
            y: self.y,
            width,
            height: self.line_height_for(style),
        };
        self.x += width;
        self.line_height = self.line_height.max(rect.height);
        result.push(LayoutBox {
            node: id,
            rect,
            style: style.clone(),
            text: Some(text),
            control: None,
            link,
            children: Vec::new(),
        });
    }

    fn image_node(
        &mut self,
        id: NodeId,
        link: Option<String>,
        available: f32,
        style_override: Option<ComputedStyle>,
        inline_flow: bool,
    ) -> LayoutBox {
        let style = style_override.unwrap_or_else(|| self.style(id));
        let start_x = self.x;
        let start_y = self.y;
        let asset: Option<&DecodedImage> = self.images.get(&id).and_then(|entry| entry.as_deref());
        let css_width = resolve_style_width(&style, available);
        let css_height = resolve_style_height(&style);
        // An <svg>'s width/height attributes reach layout through the
        // cascade as presentation hints.
        let is_svg = self.tag_is(id, "svg");
        let attr_width = html_dimension(self.doc, id, "width")
            .filter(|_| !is_svg)
            .map(|width| width_to_content_size(&style, width));
        let attr_height = html_dimension(self.doc, id, "height")
            .filter(|_| !is_svg)
            .map(|height| height_to_content_size(&style, height));
        let mut content_width = css_width.or(attr_width);
        let mut content_height = css_height.or(attr_height);

        if let Some(image) = asset {
            let natural_width = image.css_width();
            let natural_height = image.css_height();
            let ratio = natural_width / natural_height;
            match (content_width, content_height) {
                (Some(width), Some(height)) => {
                    content_width = Some(width);
                    content_height = Some(height);
                }
                (Some(width), None) => content_height = Some(width / ratio),
                (None, Some(height)) => content_width = Some(height * ratio),
                (None, None) if self.tag_is(id, "svg") && available.is_finite() && available > 0.0 => {
                    // An inline <svg> with only a viewBox has an aspect ratio but
                    // no natural width: it fills its containing block.
                    let width = safe_geometry((available - horizontal_decoration(&style)).max(0.0));
                    content_width = Some(width);
                    content_height = Some(width / ratio);
                }
                (None, None) => {
                    content_width = Some(natural_width);
                    content_height = Some(natural_height);
                }
            }
        } else if content_width.is_some() || content_height.is_some() {
            content_width.get_or_insert(16.0);
            content_height.get_or_insert(self.line_height_for(&style));
        } else {
            let alt = self.doc.attr(id, "alt").unwrap_or("").to_string();
            if !alt.is_empty() {
                let children = self.text_boxes(id, &alt, &style, link.clone());
                let right = children
                    .iter()
                    .map(|child| child.rect.x + child.rect.width)
                    .fold(start_x, f32::max);
                let bottom = children
                    .iter()
                    .map(|child| child.rect.y + child.rect.height)
                    .fold(start_y, f32::max);
                return LayoutBox {
                    node: id,
                    rect: Rect {
                        x: start_x,
                        y: start_y,
                        width: (right - start_x).max(0.0),
                        height: (bottom - start_y).max(0.0),
                    },
                    style,
                    text: None,
                    control: None,
                    link,
                    children,
                };
            }
            return LayoutBox {
                node: id,
                rect: Rect {
                    x: start_x,
                    y: start_y,
                    width: 0.0,
                    height: 0.0,
                },
                style,
                text: None,
                control: None,
                link,
                children: Vec::new(),
            };
        }

        if let Some(width) = content_width {
            let constrained = constrain_content_width(&style, available, width);
            if (constrained - width).abs() > f32::EPSILON
                && css_height.is_none()
                && attr_height.is_none()
            {
                if let Some(image) = asset {
                    let ratio = image.width as f32 / image.height.max(1) as f32;
                    content_height = Some(constrained / ratio.max(f32::EPSILON));
                }
            }
            content_width = Some(constrained);
        }
        if let (Some(height), Some(max_height)) = (content_height, style.max_height) {
            let max_content = height_to_content_size(&style, max_height);
            if height > max_content {
                if css_width.is_none() && attr_width.is_none() {
                    if let (Some(width), true) = (content_width, height > 0.0) {
                        content_width = Some(width * max_content / height);
                    }
                }
                content_height = Some(max_content);
            }
        }
        if let (Some(height), Some(min_height)) = (content_height, style.min_height) {
            content_height = Some(height.max(height_to_content_size(&style, min_height)));
        }
        let content_width = safe_geometry(content_width.unwrap_or(0.0));
        let content_height = safe_geometry(content_height.unwrap_or(0.0));
        let padding = style.padding.map(safe_geometry);
        let border = style.border_width.map(safe_geometry);
        let margin = style.margin.map(safe_geometry);
        let outer_width = content_width + padding[1] + padding[3] + border[1] + border[3];
        let outer_height = content_height + padding[0] + padding[2] + border[0] + border[2];
        let margin_left = margin[3];
        let margin_right = margin[1];
        if inline_flow
            && self.x > self.line_start
            && self.x + margin_left + outer_width > self.right
        {
            self.finish_line();
        }
        let node_x = self.x + margin_left;
        let node_y = self.y + margin[0];
        let alt = if asset.is_none() {
            self.doc.attr(id, "alt").unwrap_or("").to_string()
        } else {
            String::new()
        };
        if inline_flow {
            self.x = node_x + outer_width + margin_right;
            self.line_height = self.line_height.max(outer_height + margin[0] + margin[2]);
        }
        LayoutBox {
            node: id,
            rect: Rect {
                x: node_x,
                y: node_y,
                width: outer_width,
                height: outer_height,
            },
            style,
            text: (!alt.is_empty()).then_some(alt),
            control: None,
            link,
            children: Vec::new(),
        }
    }

    fn control_kind(&self, id: NodeId) -> Option<ControlKind> {
        let tag = self.doc.tag_name(id)?;
        let disabled = self.doc.is_disabled_form_control(id);
        if tag.eq_ignore_ascii_case("button") {
            return Some(ControlKind::Button { disabled });
        }
        if tag.eq_ignore_ascii_case("textarea") {
            return Some(ControlKind::Textarea { disabled });
        }
        if tag.eq_ignore_ascii_case("select") {
            return Some(ControlKind::Select { disabled });
        }
        if !tag.eq_ignore_ascii_case("input") {
            return None;
        }
        match crate::forms::normalized_input_type(self.doc, id).as_str() {
            "text" | "search" | "email" | "url" => Some(ControlKind::TextInput { disabled }),
            "button" | "submit" | "reset" | "image" => Some(ControlKind::Button { disabled }),
            "checkbox" => Some(ControlKind::Checkbox {
                disabled,
                checked: self.doc.attr(id, "checked").is_some(),
            }),
            "radio" => Some(ControlKind::Radio {
                disabled,
                checked: self.doc.attr(id, "checked").is_some(),
            }),
            _ => None,
        }
    }

    fn control_box(
        &mut self,
        id: NodeId,
        link: Option<String>,
        style: ComputedStyle,
        available: f32,
        inline_flow: bool,
    ) -> LayoutBox {
        let control = self
            .control_kind(id)
            .expect("control_box called for a control");
        let label = match control {
            ControlKind::TextInput { .. } => {
                let value = self.doc.control_value(id);
                if value.is_empty() {
                    self.doc.attr(id, "placeholder").unwrap_or("").to_string()
                } else {
                    value
                }
            }
            ControlKind::Textarea { .. } => {
                let value = self.doc.control_value(id);
                if value.is_empty() {
                    self.doc.attr(id, "placeholder").unwrap_or("").to_string()
                } else {
                    value
                }
            }
            ControlKind::Select { .. } => self.doc.control_value(id),
            ControlKind::Button { .. } => {
                if self.tag_is(id, "input") {
                    self.doc.attr(id, "value").unwrap_or("Button").to_string()
                } else {
                    let content = self.doc.rendered_text(id);
                    if content.trim().is_empty() {
                        self.doc.attr(id, "value").unwrap_or("Button").to_string()
                    } else {
                        content.trim().to_string()
                    }
                }
            }
            ControlKind::Checkbox { .. } | ControlKind::Radio { .. } => String::new(),
        };
        let default_width = match control {
            ControlKind::TextInput { .. } => 180.0,
            ControlKind::Textarea { .. } => 240.0,
            ControlKind::Select { .. } => 180.0,
            ControlKind::Button { .. } => {
                let measured = label
                    .chars()
                    .map(|ch| self.advance(ch, &style))
                    .sum::<f32>();
                (measured + 24.0).max(72.0)
            }
            ControlKind::Checkbox { .. } | ControlKind::Radio { .. } => 16.0,
        };
        let textarea_rows = self
            .doc
            .attr(id, "rows")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(3)
            .clamp(1, 12);
        let height = resolve_style_height(&style).unwrap_or(match control {
            ControlKind::TextInput { .. } | ControlKind::Select { .. } => 24.0,
            ControlKind::Textarea { .. } => {
                (textarea_rows as f32 * self.line_height_for(&style) + 8.0).min(240.0)
            }
            ControlKind::Button { .. } => 24.0,
            ControlKind::Checkbox { .. } | ControlKind::Radio { .. } => 16.0,
        });
        let width = used_content_width(&style, available, default_width);
        let padding = style.padding.map(safe_geometry);
        let border = style.border_width.map(safe_geometry);
        let margin = style.margin.map(safe_geometry);
        let outer_width = safe_geometry(width + padding[1] + padding[3] + border[1] + border[3]);
        let outer_height = safe_geometry(height + padding[0] + padding[2] + border[0] + border[2]);
        if inline_flow && self.x > self.line_start && self.x + margin[3] + outer_width > self.right
        {
            self.finish_line();
        }
        let x = safe_geometry(self.x + margin[3]);
        let y = safe_geometry(self.y + margin[0]);
        if inline_flow {
            self.x = x + outer_width + margin[1];
            self.line_height = self.line_height.max(outer_height + margin[0] + margin[2]);
        }
        LayoutBox {
            node: id,
            rect: Rect {
                x,
                y,
                width: outer_width,
                height: outer_height,
            },
            style,
            text: if matches!(
                control,
                ControlKind::Checkbox { .. } | ControlKind::Radio { .. }
            ) || label.is_empty()
            {
                None
            } else {
                Some(label)
            },
            control: Some(control),
            link,
            children: Vec::new(),
        }
    }

    fn out_of_flow_node(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
    ) -> LayoutBox {
        let (saved_x, saved_y, saved_line_start, saved_right, saved_line_height, saved_space) = (
            self.x,
            self.y,
            self.line_start,
            self.right,
            self.line_height,
            self.pending_collapsible_space,
        );
        self.line_start = self.x;
        self.right = safe_geometry(self.x + available.max(1.0));
        self.line_height = 0.0;
        self.pending_collapsible_space = false;
        let node = self.block_node(id, inherited_link, available);
        self.x = saved_x;
        self.y = saved_y;
        self.line_start = saved_line_start;
        self.right = saved_right;
        self.line_height = saved_line_height;
        self.pending_collapsible_space = saved_space;
        node
    }

    fn append_out_of_flow_children(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
        children: &mut Vec<LayoutBox>,
    ) {
        let ids = self
            .doc
            .nodes
            .get(id)
            .map(|node| node.children.clone())
            .unwrap_or_default();
        for child in ids {
            let style = self.style(child);
            if style.display != Display::None && is_out_of_flow(style.position) {
                children.push(self.out_of_flow_node(child, inherited_link.clone(), available));
            }
        }
    }

    fn inline_node(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        parent_style: &ComputedStyle,
    ) -> LayoutBox {
        if self.is_float(id) {
            return self.float_node(id, inherited_link);
        }
        if self.is_atomic_inline(id) {
            let link = if self.tag_is(id, "a") {
                self.doc.attr(id, "href").map(str::to_string).or(inherited_link)
            } else {
                inherited_link
            };
            return self.atomic_inline_node(id, link, parent_style);
        }
        let style = self.style(id);
        let effective = if style.display == Display::Inline {
            style
        } else {
            parent_style.clone()
        };
        if self.control_kind(id).is_some() {
            return self.control_box(
                id,
                inherited_link,
                effective,
                self.right - self.line_start,
                true,
            );
        }
        let mut link = inherited_link;
        if self
            .doc
            .tag_name(id)
            .map(|tag| tag.eq_ignore_ascii_case("a"))
            .unwrap_or(false)
        {
            if let Some(href) = self.doc.attr(id, "href") {
                link = Some(href.to_string());
            }
        }
        let start_x = self.x;
        let start_y = self.y;
        if self.is_img(id) {
            // A replaced element keeps its own sizing whatever its display.
            let own = self.style(id);
            return self.image_node(id, link, self.right - self.line_start, Some(own), true);
        }
        if self
            .doc
            .tag_name(id)
            .map_or(false, |tag| tag.eq_ignore_ascii_case("br"))
        {
            let height = self.line_height_for(&effective);
            self.hard_break(&effective);
            return LayoutBox {
                node: id,
                rect: Rect {
                    x: start_x,
                    y: start_y,
                    width: 0.0,
                    height,
                },
                style: effective,
                text: None,
                control: None,
                link,
                children: Vec::new(),
            };
        }
        let mut children = Vec::new();
        let kind = self.doc.nodes.get(id).map(|n| n.kind.clone());
        // Inline boxes reserve their own horizontal margin, border and padding.
        let own_inline_box = matches!(kind, Some(NodeKind::Element { .. }))
            && self.style(id).display == Display::Inline;
        let (lead, trail) = if own_inline_box {
            (
                effective.margin[3].max(0.0) + effective.border_width[3].max(0.0) + effective.padding[3].max(0.0),
                effective.padding[1].max(0.0) + effective.border_width[1].max(0.0) + effective.margin[1].max(0.0),
            )
        } else {
            (0.0, 0.0)
        };
        if lead > 0.0 {
            if self.pending_collapsible_space && self.x > self.line_start {
                self.advance_space(&effective, true);
                self.pending_collapsible_space = false;
            }
            self.x += lead;
        }
        match kind {
            Some(NodeKind::Text(text)) => {
                children.extend(self.text_boxes(id, &text, &effective, link.clone()))
            }
            Some(NodeKind::Element { .. }) | Some(NodeKind::Document) => {
                let child_ids = self
                    .doc
                    .nodes
                    .get(id)
                    .map(|n| n.children.clone())
                    .unwrap_or_default();
                for child in child_ids {
                    if self.style(child).display == Display::None {
                        continue;
                    }
                    if is_out_of_flow(self.style(child).position) {
                        children.push(self.out_of_flow_node(
                            child,
                            link.clone(),
                            self.right - self.line_start,
                        ));
                        continue;
                    }
                    if self.is_block_level(child) {
                        self.finish_line();
                        let block =
                            self.block_node(child, link.clone(), self.right - self.line_start);
                        self.y = (block.rect.y + block.rect.height).max(self.y);
                        children.push(block);
                    } else {
                        children.push(self.inline_node(child, link.clone(), &effective));
                    }
                }
            }
            _ => {}
        }
        if trail > 0.0 {
            self.x += trail;
        }
        if own_inline_box && inline_has_box_decoration(&effective) {
            let mut node = LayoutBox {
                node: id,
                rect: Rect { x: start_x, y: start_y, width: 0.0, height: 0.0 },
                style: effective,
                text: None,
                control: None,
                link,
                children,
            };
            let line_height = self.line_height_for(&node.style);
            fit_inline_box(&mut node, start_x, start_y, line_height);
            return node;
        }
        let right = children
            .iter()
            .map(|c| c.rect.x + c.rect.width)
            .fold(start_x, f32::max);
        let bottom = children
            .iter()
            .map(|c| c.rect.y + c.rect.height)
            .fold(start_y, f32::max);
        LayoutBox {
            node: id,
            rect: Rect {
                x: start_x,
                y: start_y,
                width: (right - start_x).max(0.0),
                height: (bottom - start_y).max(0.0),
            },
            style: effective,
            text: None,
            control: None,
            link,
            children,
        }
    }

    fn shift_box(node: &mut LayoutBox, dx: f32, dy: f32) {
        node.rect.x += dx;
        node.rect.y += dy;
        for child in &mut node.children {
            Self::shift_box(child, dx, dy);
        }
    }

    fn intrinsic_main(&self, id: NodeId, style: &ComputedStyle, horizontal: bool) -> f32 {
        if self.tag_is(id, "input")
            && matches!(
                self.doc
                    .attr(id, "type")
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "checkbox" | "radio"
            )
        {
            let (before, after, border_before, border_after) = if horizontal {
                (
                    style.padding[3],
                    style.padding[1],
                    style.border_width[3],
                    style.border_width[1],
                )
            } else {
                (
                    style.padding[0],
                    style.padding[2],
                    style.border_width[0],
                    style.border_width[2],
                )
            };
            return (16.0
                + before.max(0.0)
                + after.max(0.0)
                + border_before.max(0.0)
                + border_after.max(0.0))
            .max(0.0);
        }
        let text_width = if horizontal {
            // Max-content size of the in-flow, rendered content (CSS's content
            // size for flex bases and auto grid tracks); padding/border are
            // added below, so strip the estimator's own decorations.
            let own = style.padding[1].max(0.0)
                + style.padding[3].max(0.0)
                + style.border_width[1].max(0.0)
                + style.border_width[3].max(0.0);
            (self.max_content_width(id, 0) - own).max(0.0)
        } else {
            0.0
        };
        let image_size = self
            .images
            .get(&id)
            .and_then(|entry| entry.as_deref())
            .map(|image| {
                if horizontal {
                    image.css_width()
                } else {
                    image.css_height()
                }
            });
        let html_size = html_dimension(self.doc, id, if horizontal { "width" } else { "height" });
        let content = if self.is_img(id)
        {
            image_size.or(html_size).unwrap_or(16.0)
        } else if horizontal {
            text_width
        } else {
            self.line_height_for(style)
        };
        let (padding_before, padding_after, border_before, border_after) = if horizontal {
            (
                style.padding[3],
                style.padding[1],
                style.border_width[3],
                style.border_width[1],
            )
        } else {
            (
                style.padding[0],
                style.padding[2],
                style.border_width[0],
                style.border_width[2],
            )
        };
        (content
            + padding_before.max(0.0)
            + padding_after.max(0.0)
            + border_before.max(0.0)
            + border_after.max(0.0))
        .max(0.0)
    }

    /// Min-content width: the longest unbreakable word of the rendered text,
    /// plus horizontal padding and border. Used as a flex item's automatic
    /// minimum size so shrinking never squeezes text below one word per line.
    /// Border-box min-content width: the narrowest the element can be
    /// without overflowing (longest word, or a whole unbreakable run).
    fn min_content_width(&self, id: NodeId, style: &ComputedStyle) -> f32 {
        let _ = style;
        self.min_content(id, 0)
    }

    /// A grid item's min-content contribution: its min-content size (or
    /// definite width), floored by min-width, plus margins.
    fn min_content_contribution(&self, id: NodeId, style: &ComputedStyle, containing: f32) -> f32 {
        let decorations = horizontal_decoration(style);
        let mut size = match resolve_width(style.width, containing) {
            Some(width) if !style.width.is_relative() => {
                if style.box_sizing == BoxSizing::BorderBox { width.max(decorations) } else { width + decorations }
            }
            _ => self.min_content(id, 0),
        };
        if let Some(min) = resolve_width(style.min_width, containing) {
            let min = if style.box_sizing == BoxSizing::BorderBox { min } else { min + decorations };
            size = size.max(min);
        }
        size + style.margin[1].max(0.0) + style.margin[3].max(0.0)
    }

    fn min_content(&self, id: NodeId, depth: usize) -> f32 {
        let style = self.style(id);
        if style.display == Display::None || depth > 48 {
            return 0.0;
        }
        let nowrap = matches!(style.white_space, WhiteSpace::Nowrap | WhiteSpace::Pre);
        match self.doc.nodes.get(id).map(|node| &node.kind) {
            Some(NodeKind::Text(text)) => {
                if nowrap {
                    return self.max_content_width(id, depth);
                }
                return text
                    .split_whitespace()
                    .map(|word| {
                        style
                            .text_transform
                            .apply(word)
                            .chars()
                            .map(|c| self.advance(c, &style))
                            .sum::<f32>()
                    })
                    .fold(0.0, f32::max);
            }
            Some(NodeKind::Element { .. }) => {}
            _ => return 0.0,
        }
        let decorations = horizontal_decoration(&style);
        if let Some(width) = resolve_width(style.width, 0.0).filter(|_| !style.width.is_relative()) {
            return if style.box_sizing == BoxSizing::BorderBox { width.max(decorations) } else { width + decorations };
        }
        if self.is_img(id) || self.control_kind(id).is_some() || nowrap {
            return self.max_content_width(id, depth);
        }
        let row_flex = matches!(style.display, Display::Flex | Display::InlineFlex)
            && matches!(style.flex_direction, FlexDirection::Row | FlexDirection::RowReverse)
            && style.flex_wrap == FlexWrap::NoWrap;
        let mut best = 0.0f32;
        let mut sum = 0.0f32;
        let mut items = 0usize;
        for &child in self.doc.nodes.get(id).map(|n| n.children.as_slice()).unwrap_or(&[]) {
            let child_style = self.style(child);
            if child_style.display == Display::None || is_out_of_flow(child_style.position) {
                continue;
            }
            let width = self.min_content(child, depth + 1)
                + child_style.margin[1].max(0.0)
                + child_style.margin[3].max(0.0);
            if width > 0.0 {
                items += 1;
            }
            best = best.max(width);
            sum += width;
        }
        let content = if row_flex {
            sum + style.column_gap.max(0.0) * items.saturating_sub(1) as f32
        } else {
            best
        };
        let mut size = content + decorations;
        if let Some(min) = resolve_width(style.min_width, 0.0).filter(|_| !style.min_width.is_relative()) {
            size = size.max(if style.box_sizing == BoxSizing::BorderBox { min } else { min + decorations });
        }
        size
    }

    /// Clamp shrunk flex items to their automatic minimum (min-content unless
    /// they clip their overflow or set an explicit min-width), then hand the
    /// space they could not give up to the items that can still shrink.
    fn apply_flex_min_content(&self, ids: &[NodeId], bases: &[f32], sizes: &mut [f32], free: f32) {
        let mut floors = Vec::with_capacity(ids.len());
        for &child in ids {
            let cs = self.style(child);
            let clips = !matches!(cs.overflow_x, Overflow::Visible);
            let floor = if clips || cs.flex_shrink <= 0.0 {
                0.0
            } else {
                self.min_content_width(child, &cs)
            };
            floors.push(floor);
        }
        let _ = free;
        for _ in 0..4 {
            let mut deficit = 0.0f32;
            for (size, (&floor, &base)) in sizes.iter_mut().zip(floors.iter().zip(bases)) {
                let floor = floor.min(base);
                if *size < floor {
                    deficit += floor - *size;
                    *size = floor;
                }
            }
            if deficit <= 0.01 {
                break;
            }
            let shrinkable: Vec<usize> = (0..sizes.len())
                .filter(|&i| sizes[i] > floors[i].min(bases[i]) + 0.01)
                .collect();
            let pool: f32 = shrinkable.iter().map(|&i| sizes[i] - floors[i].min(bases[i])).sum();
            if pool <= 0.0 {
                break;
            }
            let take = deficit.min(pool);
            for i in shrinkable {
                let room = sizes[i] - floors[i].min(bases[i]);
                sizes[i] -= take * room / pool;
            }
        }
    }

    /// Lay an item out on the side and return its border-box height, leaving
    /// the flow's state untouched. Memoized per layout pass so nested column
    /// containers do not measure their subtrees repeatedly.
    fn measure_item_height(&mut self, child: NodeId, content_width: f32, forced: ComputedStyle) -> f32 {
        let key = (child, content_width.to_bits(), forced.width_key());
        if let Some(height) = MEASURE_CACHE.with(|cache| cache.borrow().get(&key).copied()) {
            return height;
        }
        let height = self.measure_item_height_uncached(child, content_width, forced);
        MEASURE_CACHE.with(|cache| cache.borrow_mut().insert(key, height));
        height
    }

    fn measure_item_height_uncached(
        &mut self,
        child: NodeId,
        content_width: f32,
        forced: ComputedStyle,
    ) -> f32 {
        let saved = (
            self.x,
            self.y,
            self.line_start,
            self.right,
            self.line_height,
            self.pending_collapsible_space,
            self.floats.clone(),
            self.base_start,
            self.base_right,
        );
        let item = self.flex_item_box(child, None, content_width, forced);
        (
            self.x,
            self.y,
            self.line_start,
            self.right,
            self.line_height,
            self.pending_collapsible_space,
            self.floats,
            self.base_start,
            self.base_right,
        ) = saved;
        item.rect.height.max(0.0)
    }

    fn flex_item_box(
        &mut self,
        child: NodeId,
        inherited_link: Option<String>,
        content_width: f32,
        forced: ComputedStyle,
    ) -> LayoutBox {
        if self.is_img(child) {
            self.image_node(child, inherited_link, content_width, Some(forced), false)
        } else {
            // A flex item can itself be a flex, grid or table container.
            let mut forced = forced;
            if forced.display == Display::InlineFlex {
                forced.display = Display::Flex;
            }
            if matches!(forced.display, Display::Flex | Display::Grid | Display::InlineGrid)
                || self.tag_is(child, "table")
            {
                self.block_node_with_style(child, inherited_link, content_width, forced)
            } else {
                self.block_node_normal(child, inherited_link, content_width, Some(forced))
            }
        }
    }

    /// `id`'s children in flex/grid `order` (stable: ties keep DOM order).
    fn ordered_children(&self, id: NodeId) -> Vec<NodeId> {
        let mut children = self.doc.nodes.get(id).map(|node| node.children.clone()).unwrap_or_default();
        if children.iter().any(|&child| self.style(child).order != 0) {
            children.sort_by_key(|&child| self.style(child).order);
        }
        children
    }

    fn flex_row_wrapped(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        style: ComputedStyle,
        node_x: f32,
        node_y: f32,
        content_width: f32,
    ) -> LayoutBox {
        struct FlexLine {
            indices: Vec<usize>,
            sizes: Vec<f32>,
            cross_size: f32,
            cross_start: f32,
        }

        let content_x = node_x + style.border_width[3].max(0.0) + style.padding[3].max(0.0);
        let content_y = node_y + style.border_width[0].max(0.0) + style.padding[0].max(0.0);
        let main_size = safe_geometry(content_width);
        let main_gap = style.column_gap.max(0.0);
        let line_gap = style.row_gap.max(0.0);
        let ids: Vec<NodeId> = self.ordered_children(id)
            .into_iter()
            .filter(|&child| {
                self.style(child).display != Display::None
                    && !is_out_of_flow(self.style(child).position)
                    && matches!(
                        self.doc.nodes.get(child).map(|node| &node.kind),
                        Some(NodeKind::Element { .. })
                    )
            })
            .collect();

        let mut bases = Vec::with_capacity(ids.len());
        let mut margins = Vec::with_capacity(ids.len());
        for &child in &ids {
            let child_style = self.style(child);
            let margin = child_style.margin[3].max(0.0) + child_style.margin[1].max(0.0);
            let intrinsic = self.intrinsic_main(child, &child_style, true);
            let specified = child_style
                .flex_basis
                .and_then(|basis| resolve_width(basis, content_width))
                .map(|basis| constrain_used_width(&child_style, content_width, basis))
                .or_else(|| resolve_style_width(&child_style, content_width));
            let base = specified
                .map(|value| {
                    safe_geometry(
                        value
                            + child_style.padding[1].max(0.0)
                            + child_style.padding[3].max(0.0)
                            + child_style.border_width[1].max(0.0)
                            + child_style.border_width[3].max(0.0),
                    )
                })
                .unwrap_or_else(|| safe_geometry(intrinsic));
            bases.push(base);
            margins.push(margin);
        }

        let mut grouped: Vec<Vec<usize>> = Vec::new();
        let mut current = Vec::new();
        let mut current_main = 0.0f32;
        for index in 0..ids.len() {
            let outer = bases[index] + margins[index];
            let candidate = if current.is_empty() {
                outer
            } else {
                current_main + main_gap + outer
            };
            if !current.is_empty() && candidate > main_size + 0.001 {
                grouped.push(std::mem::take(&mut current));
                current_main = outer;
            } else {
                current_main = candidate;
            }
            current.push(index);
        }
        if !current.is_empty() {
            grouped.push(current);
        }

        let mut lines = Vec::with_capacity(grouped.len());
        for indices in grouped {
            let total_base = indices
                .iter()
                .map(|&index| bases[index] + margins[index])
                .sum::<f32>()
                + main_gap * indices.len().saturating_sub(1) as f32;
            let free = main_size - total_base;
            let grow_sum = indices
                .iter()
                .map(|&index| self.style(ids[index]).flex_grow.max(0.0))
                .sum::<f32>();
            let shrink_sum = indices
                .iter()
                .map(|&index| self.style(ids[index]).flex_shrink.max(0.0) * bases[index])
                .sum::<f32>();
            let mut sizes: Vec<f32> = indices.iter().map(|&index| bases[index]).collect();
            if free > 0.0 && grow_sum > 0.0 {
                for (position, &index) in indices.iter().enumerate() {
                    sizes[position] += free * self.style(ids[index]).flex_grow.max(0.0) / grow_sum;
                }
            } else if free < 0.0 && shrink_sum > 0.0 {
                for (position, &index) in indices.iter().enumerate() {
                    sizes[position] = (sizes[position]
                        + free * self.style(ids[index]).flex_shrink.max(0.0) * bases[index]
                            / shrink_sum)
                        .max(0.0);
                }
                let line_ids: Vec<NodeId> = indices.iter().map(|&index| ids[index]).collect();
                let line_bases: Vec<f32> = indices.iter().map(|&index| bases[index]).collect();
                self.apply_flex_min_content(&line_ids, &line_bases, &mut sizes, free);
            }

            let mut cross_size = 0.0f32;
            for (position, &index) in indices.iter().enumerate() {
                let child = ids[index];
                let child_style = self.style(child);
                let content_main = sizes[position]
                    - child_style.padding[1].max(0.0)
                    - child_style.padding[3].max(0.0)
                    - child_style.border_width[1].max(0.0)
                    - child_style.border_width[3].max(0.0);
                let mut forced = child_style.clone();
                forced.width = Width::Px(width_for_content_size(&child_style, content_main));
                self.x = node_x;
                self.y = node_y;
                let measured =
                    self.flex_item_box(child, inherited_link.clone(), content_width, forced);
                let outer_cross = measured.rect.height
                    + child_style.margin[0].max(0.0)
                    + child_style.margin[2].max(0.0);
                cross_size = cross_size.max(safe_geometry(outer_cross));
            }
            lines.push(FlexLine {
                indices,
                sizes,
                cross_size,
                cross_start: 0.0,
            });
        }

        let natural_cross = lines.iter().map(|line| line.cross_size).sum::<f32>()
            + line_gap * lines.len().saturating_sub(1) as f32;
        // An auto height is still bounded by min/max-height.
        let definite_cross = resolve_style_height(&style).or_else(|| {
            let mut cross = natural_cross;
            if let Some(max) = style.max_height {
                cross = cross.min(height_to_content_size(&style, max));
            }
            if let Some(min) = style.min_height {
                cross = cross.max(height_to_content_size(&style, min));
            }
            ((cross - natural_cross).abs() > 0.5).then_some(cross)
        });
        let (_container_cross, line_offset, distributed_gap) =
            if let Some(container_cross) = definite_cross {
                let spare = (container_cross - natural_cross).max(0.0);
                let count = lines.len();
                let (offset, extra_gap) = match style.align_content {
                    AlignContent::Stretch if count > 0 => {
                        let per_line = spare / count as f32;
                        for line in &mut lines {
                            line.cross_size += per_line;
                        }
                        (0.0, 0.0)
                    }
                    AlignContent::FlexStart | AlignContent::Stretch => (0.0, 0.0),
                    AlignContent::Center => (spare * 0.5, 0.0),
                    AlignContent::FlexEnd => (spare, 0.0),
                    AlignContent::SpaceBetween if count > 1 => (0.0, spare / (count - 1) as f32),
                    AlignContent::SpaceAround if count > 0 => {
                        let slot = spare / count as f32;
                        (slot * 0.5, slot)
                    }
                    AlignContent::SpaceEvenly if count > 0 => {
                        let slot = spare / (count + 1) as f32;
                        (slot, slot)
                    }
                    _ => (0.0, 0.0),
                };
                (container_cross, offset, extra_gap)
            } else {
                (natural_cross, 0.0, 0.0)
            };
        let lines_cross = lines.iter().map(|line| line.cross_size).sum::<f32>()
            + (line_gap + distributed_gap) * lines.len().saturating_sub(1) as f32;
        let content_height = definite_cross.unwrap_or(lines_cross);
        if style.flex_wrap == FlexWrap::WrapReverse {
            let mut cursor = line_offset;
            for line in &mut lines {
                line.cross_start = content_height - cursor - line.cross_size;
                cursor += line.cross_size + line_gap + distributed_gap;
            }
        } else {
            let mut cursor = line_offset;
            for line in &mut lines {
                line.cross_start = cursor;
                cursor += line.cross_size + line_gap + distributed_gap;
            }
        }

        let mut laid_out: Vec<Option<LayoutBox>> = (0..ids.len()).map(|_| None).collect();
        for line in &lines {
            let used = line
                .indices
                .iter()
                .enumerate()
                .map(|(position, &index)| line.sizes[position] + margins[index])
                .sum::<f32>()
                + main_gap * line.indices.len().saturating_sub(1) as f32;
            let leftover = (main_size - used).max(0.0);
            let (mut offset, between) = match style.justify_content {
                JustifyContent::FlexStart => (0.0, main_gap),
                JustifyContent::Center => (leftover * 0.5, main_gap),
                JustifyContent::FlexEnd => (leftover, main_gap),
                JustifyContent::SpaceBetween if line.indices.len() > 1 => {
                    (0.0, main_gap + leftover / (line.indices.len() - 1) as f32)
                }
                JustifyContent::SpaceAround if !line.indices.is_empty() => (
                    leftover / line.indices.len() as f32 * 0.5,
                    main_gap + leftover / line.indices.len() as f32,
                ),
                JustifyContent::SpaceEvenly if !line.indices.is_empty() => {
                    let share = leftover / (line.indices.len() + 1) as f32;
                    (share, main_gap + share)
                }
                _ => (0.0, main_gap),
            };
            for (position, &index) in line.indices.iter().enumerate() {
                let child = ids[index];
                let child_style = self.style(child);
                let margin_before = child_style.margin[3].max(0.0);
                let margin_after = child_style.margin[1].max(0.0);
                let cross_before = child_style.margin[0].max(0.0);
                let cross_after = child_style.margin[2].max(0.0);
                let mut forced = child_style.clone();
                let content_main = line.sizes[position]
                    - child_style.padding[1].max(0.0)
                    - child_style.padding[3].max(0.0)
                    - child_style.border_width[1].max(0.0)
                    - child_style.border_width[3].max(0.0);
                forced.width = Width::Px(width_for_content_size(&child_style, content_main));
                if style.align_items == AlignItems::Stretch && child_style.height.is_none() {
                    let cross_target = (line.cross_size - cross_before - cross_after).max(0.0);
                    forced.height = Some(height_for_content_size(
                        &child_style,
                        (cross_target
                            - child_style.padding[0].max(0.0)
                            - child_style.padding[2].max(0.0)
                            - child_style.border_width[0].max(0.0)
                            - child_style.border_width[2].max(0.0))
                        .max(0.0),
                    ));
                }
                self.x = node_x;
                self.y = node_y;
                let mut item =
                    self.flex_item_box(child, inherited_link.clone(), content_width, forced);
                let item_cross = item.rect.height.max(0.0);
                let align = if style.flex_wrap == FlexWrap::WrapReverse {
                    match style.align_items {
                        AlignItems::FlexStart => AlignItems::FlexEnd,
                        AlignItems::FlexEnd => AlignItems::FlexStart,
                        other => other,
                    }
                } else {
                    style.align_items
                };
                let cross_pos = match align {
                    AlignItems::FlexStart | AlignItems::Stretch => cross_before,
                    AlignItems::Center => ((line.cross_size - item_cross) * 0.5).max(cross_before),
                    AlignItems::FlexEnd => {
                        (line.cross_size - item_cross - cross_after).max(cross_before)
                    }
                };
                let forward_pos = offset + margin_before;
                let main_pos = if style.flex_direction == FlexDirection::RowReverse {
                    main_size - forward_pos - line.sizes[position] - margin_after
                } else {
                    forward_pos
                };
                let target_x = content_x + main_pos;
                let target_y = content_y + line.cross_start + cross_pos;
                let dx = target_x - item.rect.x;
                let dy = target_y - item.rect.y;
                Self::shift_box(&mut item, dx, dy);
                laid_out[index] = Some(item);
                offset += margin_before + line.sizes[position] + margin_after + between;
            }
        }
        let mut children: Vec<LayoutBox> = laid_out.into_iter().flatten().collect();
        let outer_width = content_width
            + style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let outer_height = content_height
            + style.padding[0].max(0.0)
            + style.padding[2].max(0.0)
            + style.border_width[0].max(0.0)
            + style.border_width[2].max(0.0);
        self.x = node_x;
        self.y = node_y;
        self.append_out_of_flow_children(id, inherited_link.clone(), content_width, &mut children);
        LayoutBox {
            node: id,
            rect: Rect {
                x: node_x,
                y: node_y,
                width: outer_width.max(0.0),
                height: outer_height.max(0.0),
            },
            style,
            text: None,
            control: None,
            link: inherited_link,
            children,
        }
    }

    fn flex_node_with_style(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
        style: ComputedStyle,
    ) -> LayoutBox {
        let (start_x, start_y) = (self.x, self.y);
        // The wrapped horizontal-row path is handled above. This path retains
        // the one-line subset for nowrap rows and column directions, with
        // element children, px/em/rem gaps, and common grow/shrink/basis and
        // alignment controls. Column wrapping, intrinsic min/max rules,
        // automatic minimum sizes, and full flex formatting-context semantics
        // remain outside this renderer's current subset.
        let node_x = self.x + style.margin[3].max(0.0);
        let node_y = self.y + style.margin[0].max(0.0);
        let content_width = used_content_width(
            &style,
            available,
            safe_geometry(
                available
                    - style.margin[1].max(0.0)
                    - style.margin[3].max(0.0)
                    - horizontal_decoration(&style),
            ),
        );
        let content_x = node_x + style.border_width[3].max(0.0) + style.padding[3].max(0.0);
        let content_y = node_y + style.border_width[0].max(0.0) + style.padding[0].max(0.0);
        let horizontal = matches!(
            style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        );
        if horizontal && style.flex_wrap != FlexWrap::NoWrap {
            return self.flex_row_wrapped(id, inherited_link, style, node_x, node_y, content_width);
        }
        let main_size = if horizontal {
            content_width
        } else {
            resolve_style_height(&style).unwrap_or(0.0)
        };
        let gap = if horizontal {
            style.column_gap
        } else {
            style.row_gap
        }
        .max(0.0);
        let ids: Vec<NodeId> = self.ordered_children(id)
            .into_iter()
            .filter(|child| {
                self.style(*child).display != Display::None
                    && !is_out_of_flow(self.style(*child).position)
                    && matches!(
                        self.doc.nodes.get(*child).map(|n| &n.kind),
                        Some(NodeKind::Element { .. })
                    )
            })
            .collect();
        let mut bases = Vec::new();
        let mut min_mains: Vec<f32> = Vec::new();
        let mut outer_margins = Vec::new();
        for &child in &ids {
            let cs = self.style(child);
            let margin_main = if horizontal {
                cs.margin[3].max(0.0) + cs.margin[1].max(0.0)
            } else {
                cs.margin[0].max(0.0) + cs.margin[2].max(0.0)
            };
            let measure_column = !horizontal && !self.is_img(child);
            let intrinsic = if measure_column {
                // A column item's content height depends on its width: measure
                // it with the width it will get.
                let mut probe = cs.clone();
                probe.height = None;
                probe.flex_basis = None;
                if style.align_items == AlignItems::Stretch && matches!(cs.width, Width::Auto) {
                    let cross = (content_width - cs.margin[1].max(0.0) - cs.margin[3].max(0.0)).max(0.0);
                    probe.width = Width::Px(width_for_content_size(
                        &cs,
                        (cross - horizontal_decoration(&cs)).max(0.0),
                    ));
                }
                self.measure_item_height(child, content_width, probe)
            } else {
                self.intrinsic_main(child, &cs, horizontal)
            };
            // Automatic minimum size of a column item: its content height
            // (when overflow is visible), or its explicit min-height.
            let auto_min = if !horizontal {
                let explicit = cs.min_height.map(|m| {
                    height_to_content_size(&cs, m)
                        + cs.padding[0].max(0.0)
                        + cs.padding[2].max(0.0)
                        + cs.border_width[0].max(0.0)
                        + cs.border_width[2].max(0.0)
                });
                let content = (measure_column
                    && matches!(cs.overflow_y, crate::model::Overflow::Visible)
                    && cs.height.is_none())
                .then_some(intrinsic);
                explicit.or(content).unwrap_or(0.0)
            } else {
                0.0
            };
            let specified = if horizontal {
                cs.flex_basis
                    .and_then(|basis| resolve_width(basis, content_width))
                    .map(|basis| constrain_used_width(&cs, content_width, basis))
                    .or_else(|| resolve_style_width(&cs, content_width))
            } else {
                cs.flex_basis
                    .and_then(|basis| match basis {
                        // Percentages of an indefinite column height act as auto.
                        Width::Px(px) => Some(px),
                        _ => None,
                    })
                    .map(|basis| height_to_content_size(&cs, basis))
                    .or_else(|| resolve_style_height(&cs))
            };
            let base = specified
                .map(|value| {
                    let (padding, border) = if horizontal {
                        (
                            cs.padding[1].max(0.0) + cs.padding[3].max(0.0),
                            cs.border_width[1].max(0.0) + cs.border_width[3].max(0.0),
                        )
                    } else {
                        (
                            cs.padding[0].max(0.0) + cs.padding[2].max(0.0),
                            cs.border_width[0].max(0.0) + cs.border_width[2].max(0.0),
                        )
                    };
                    safe_geometry(value + padding + border)
                })
                .unwrap_or_else(|| safe_geometry(intrinsic));
            bases.push(base);
            min_mains.push(auto_min);
            outer_margins.push(margin_main);
        }
        let total_base: f32 = bases
            .iter()
            .zip(&outer_margins)
            .map(|(b, m)| b + m)
            .sum::<f32>()
            + gap * ids.len().saturating_sub(1) as f32;
        let main_size = if horizontal {
            main_size
        } else {
            // An auto-height column is as tall as its items' hypothetical
            // sizes (floored at their minimums), within min/max-height.
            let hypothetical: f32 = bases
                .iter()
                .zip(&min_mains)
                .zip(&outer_margins)
                .map(|((b, m), margin)| b.max(*m) + margin)
                .sum::<f32>()
                + gap * ids.len().saturating_sub(1) as f32;
            let mut size = resolve_style_height(&style).unwrap_or(hypothetical);
            if let Some(max) = style.max_height {
                size = size.min(height_to_content_size(&style, max));
            }
            if let Some(min) = style.min_height {
                size = size.max(height_to_content_size(&style, min));
            }
            size
        };
        let free = main_size - total_base;
        let grow_sum: f32 = ids.iter().map(|&c| self.style(c).flex_grow.max(0.0)).sum();
        let shrink_sum: f32 = ids
            .iter()
            .zip(&bases)
            .map(|(&c, b)| self.style(c).flex_shrink.max(0.0) * *b)
            .sum();
        let mut sizes = bases.clone();
        if free > 0.0 && grow_sum > 0.0 {
            for (i, &child) in ids.iter().enumerate() {
                sizes[i] += free * self.style(child).flex_grow.max(0.0) / grow_sum;
            }
        } else if free < 0.0 && shrink_sum > 0.0 {
            for (i, &child) in ids.iter().enumerate() {
                sizes[i] = (sizes[i]
                    + free * self.style(child).flex_shrink.max(0.0) * bases[i] / shrink_sum)
                    .max(0.0);
            }
            if horizontal {
                self.apply_flex_min_content(&ids, &bases, &mut sizes, free);
            }
        }
        if !horizontal {
            // Re-resolve with items frozen at their minimums (one pass of the
            // spec's loop): those below the minimum take it, and the
            // remaining free space goes to the other growable items.
            let frozen: Vec<bool> = sizes.iter().zip(&min_mains).map(|(s, m)| s < m).collect();
            if frozen.iter().any(|f| *f) {
                let fixed: f32 = min_mains
                    .iter()
                    .zip(&frozen)
                    .map(|(m, f)| if *f { *m } else { 0.0 })
                    .sum::<f32>();
                let flexible_base: f32 = bases.iter().zip(&frozen).filter(|(_, f)| !**f).map(|(b, _)| *b).sum();
                let margins: f32 = outer_margins.iter().sum::<f32>() + gap * ids.len().saturating_sub(1) as f32;
                let free = main_size - fixed - flexible_base - margins;
                let grow: f32 = ids
                    .iter()
                    .zip(&frozen)
                    .filter(|(_, f)| !**f)
                    .map(|(&c, _)| self.style(c).flex_grow.max(0.0))
                    .sum();
                for i in 0..ids.len() {
                    if frozen[i] {
                        sizes[i] = min_mains[i];
                    } else if free > 0.0 && grow > 0.0 {
                        sizes[i] = bases[i] + free * self.style(ids[i]).flex_grow.max(0.0) / grow;
                    } else {
                        sizes[i] = sizes[i].max(min_mains[i]);
                    }
                }
            }
        }
        let used: f32 = sizes
            .iter()
            .zip(&outer_margins)
            .map(|(s, m)| s + m)
            .sum::<f32>()
            + gap * ids.len().saturating_sub(1) as f32;
        let leftover = (main_size - used).max(0.0);
        let (mut offset, between) = match style.justify_content {
            JustifyContent::FlexStart => (0.0, gap),
            JustifyContent::Center => (leftover * 0.5, gap),
            JustifyContent::FlexEnd => (leftover, gap),
            JustifyContent::SpaceBetween if ids.len() > 1 => {
                (0.0, gap + leftover / (ids.len() - 1) as f32)
            }
            JustifyContent::SpaceAround if !ids.is_empty() => (
                leftover / ids.len() as f32 * 0.5,
                gap + leftover / ids.len() as f32,
            ),
            JustifyContent::SpaceEvenly if !ids.is_empty() => {
                let share = leftover / (ids.len() + 1) as f32;
                (share, gap + share)
            }
            _ => (0.0, gap),
        };
        let cross_limit = if horizontal {
            resolve_style_height(&style)
        } else {
            Some(content_width)
        };
        let mut children = Vec::new();
        for (i, &child) in ids.iter().enumerate() {
            let cs = self.style(child);
            let main_before = if horizontal {
                cs.margin[3].max(0.0)
            } else {
                cs.margin[0].max(0.0)
            };
            let cross_before = if horizontal {
                cs.margin[0].max(0.0)
            } else {
                cs.margin[3].max(0.0)
            };
            let cross_after = if horizontal {
                cs.margin[2].max(0.0)
            } else {
                cs.margin[1].max(0.0)
            };
            let cross_target = cross_limit.map(|v| (v - cross_before - cross_after).max(0.0));
            let mut forced = cs.clone();
            let content_main = if horizontal {
                sizes[i]
                    - cs.padding[1].max(0.0)
                    - cs.padding[3].max(0.0)
                    - cs.border_width[1].max(0.0)
                    - cs.border_width[3].max(0.0)
            } else {
                sizes[i]
                    - cs.padding[0].max(0.0)
                    - cs.padding[2].max(0.0)
                    - cs.border_width[0].max(0.0)
                    - cs.border_width[2].max(0.0)
            };
            if horizontal {
                forced.width = Width::Px(width_for_content_size(&cs, content_main));
            } else {
                forced.height = Some(height_for_content_size(&cs, content_main.max(0.0)));
            }
            if style.align_items == AlignItems::Stretch {
                if let Some(v) = cross_target {
                    if horizontal && cs.height.is_none() {
                        forced.height = Some(height_for_content_size(
                            &cs,
                            (v - cs.padding[0].max(0.0)
                                - cs.padding[2].max(0.0)
                                - cs.border_width[0].max(0.0)
                                - cs.border_width[2].max(0.0))
                            .max(0.0),
                        ));
                    } else if !horizontal && matches!(cs.width, Width::Auto) {
                        forced.width = Width::Px(width_for_content_size(
                            &cs,
                            (v - cs.padding[1].max(0.0)
                                - cs.padding[3].max(0.0)
                                - cs.border_width[1].max(0.0)
                                - cs.border_width[3].max(0.0))
                            .max(0.0),
                        ));
                    }
                }
            }
            let mut item = self.flex_item_box(child, inherited_link.clone(), content_width, forced);
            let cross_size = if horizontal {
                item.rect.height
            } else {
                item.rect.width
            }
            .max(0.0);
            let cross_space = cross_limit.unwrap_or(cross_size + cross_before + cross_after);
            let cross_pos = match style.align_items {
                AlignItems::FlexStart | AlignItems::Stretch => cross_before,
                AlignItems::Center => ((cross_space - cross_size) * 0.5).max(cross_before),
                AlignItems::FlexEnd => (cross_space - cross_size - cross_after).max(cross_before),
            };
            let forward_pos = offset + main_before;
            let reverse = matches!(
                style.flex_direction,
                FlexDirection::RowReverse | FlexDirection::ColumnReverse
            );
            let main_pos = if reverse {
                main_size
                    - forward_pos
                    - sizes[i]
                    - if horizontal {
                        cs.margin[1].max(0.0)
                    } else {
                        cs.margin[2].max(0.0)
                    }
            } else {
                forward_pos
            };
            let (target_x, target_y) = if horizontal {
                (content_x + main_pos, content_y + cross_pos)
            } else {
                (content_x + cross_pos, content_y + main_pos)
            };
            let dx = target_x - item.rect.x;
            let dy = target_y - item.rect.y;
            Self::shift_box(&mut item, dx, dy);
            offset += main_before
                + sizes[i]
                + if horizontal {
                    cs.margin[1].max(0.0)
                } else {
                    cs.margin[2].max(0.0)
                }
                + between;
            children.push(item);
        }
        let clamp_auto_height = |height: f32| {
            let mut height = height;
            if let Some(max) = style.max_height {
                height = height.min(height_to_content_size(&style, max));
            }
            if let Some(min) = style.min_height {
                height = height.max(height_to_content_size(&style, min));
            }
            height
        };
        let content_height = if horizontal {
            match cross_limit {
                Some(limit) => limit.max(0.0),
                None => {
                    let natural = children
                        .iter()
                        .map(|c| c.rect.y + c.rect.height - content_y)
                        .fold(0.0, f32::max)
                        .max(0.0);
                    let clamped = clamp_auto_height(natural);
                    if clamped > natural + 0.5 && style.height.is_none() {
                        // min-height makes the line taller than its items:
                        // lay out again with that cross size, so items stretch
                        // and align within it.
                        let mut definite = style.clone();
                        definite.height = Some(height_for_content_size(&style, clamped));
                        self.x = start_x;
                        self.y = start_y;
                        let mut laid_out =
                            self.flex_node_with_style(id, inherited_link, available, definite);
                        laid_out.style = style;
                        return laid_out;
                    }
                    clamped
                }
            }
        } else {
            resolve_style_height(&style).unwrap_or_else(|| clamp_auto_height(offset))
        };
        let outer_width = content_width
            + style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let outer_height = content_height
            + style.padding[0].max(0.0)
            + style.padding[2].max(0.0)
            + style.border_width[0].max(0.0)
            + style.border_width[2].max(0.0);
        self.x = node_x;
        self.y = node_y;
        self.append_out_of_flow_children(id, inherited_link.clone(), content_width, &mut children);
        LayoutBox {
            node: id,
            rect: Rect {
                x: node_x,
                y: node_y,
                width: outer_width.max(0.0),
                height: outer_height.max(0.0),
            },
            style,
            text: None,
            control: None,
            link: inherited_link,
            children,
        }
    }

    fn grid_node(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
        style: ComputedStyle,
    ) -> LayoutBox {
        let node_x = safe_geometry(self.x + style.margin[3].max(0.0));
        let node_y = safe_geometry(self.y + style.margin[0].max(0.0));
        let available_content = safe_geometry(
            available
                - style.margin[1].max(0.0)
                - style.margin[3].max(0.0)
                - horizontal_decoration(&style),
        );
        let content_width = used_content_width(&style, available, available_content);
        let mut style = style;
        let content_x =
            safe_geometry(node_x + style.border_width[3].max(0.0) + style.padding[3].max(0.0));
        let content_y =
            safe_geometry(node_y + style.border_width[0].max(0.0) + style.padding[0].max(0.0));
        let ids: Vec<NodeId> = self.ordered_children(id)
            .into_iter()
            .filter(|child| {
                self.style(*child).display != Display::None
                    && !is_out_of_flow(self.style(*child).position)
                    && matches!(
                        self.doc.nodes.get(*child).map(|node| &node.kind),
                        Some(NodeKind::Element { .. })
                    )
            })
            .collect();

        // Expand repeat(auto-fill|auto-fit, ...) to as many repetitions as
        // fit (auto-fit: no more than there are items to fill them).
        if let Some(auto_repeat) = style.grid_auto_repeat.take() {
            let track_floor = |track: &GridTrackBreadth| -> f32 {
                match track {
                    GridTrackBreadth::Fixed(px) => *px,
                    GridTrackBreadth::Percent(fraction) => content_width * fraction,
                    GridTrackBreadth::MinMax(min, max) => match (min.as_ref(), max.as_ref()) {
                        (GridTrackBreadth::Fixed(px), _) => *px,
                        (GridTrackBreadth::Percent(fraction), _) => content_width * fraction,
                        (_, GridTrackBreadth::Fixed(px)) => *px,
                        _ => 0.0,
                    },
                    _ => 0.0,
                }
            };
            let fixed_other: f32 = style.grid_template_columns.iter().map(track_floor).sum();
            let repeat_size: f32 = auto_repeat.tracks.iter().map(track_floor).sum();
            let gaps_per_repeat = auto_repeat.tracks.len() as f32 * style.column_gap.max(0.0);
            let other_gaps = style.grid_template_columns.len() as f32 * style.column_gap.max(0.0);
            let room = (content_width - fixed_other - other_gaps + style.column_gap.max(0.0)).max(0.0);
            let mut repetitions = if repeat_size + gaps_per_repeat > 0.0 {
                (room / (repeat_size + gaps_per_repeat)).floor() as usize
            } else {
                1
            };
            repetitions = repetitions.clamp(1, (MAX_GRID_TRACKS / auto_repeat.tracks.len().max(1)).max(1));
            if auto_repeat.fit {
                let per = auto_repeat.tracks.len().max(1);
                repetitions = repetitions.min(ids.len().div_ceil(per).max(1));
            }
            let mut expanded = style.grid_template_columns[..auto_repeat.index.min(style.grid_template_columns.len())].to_vec();
            for _ in 0..repetitions {
                expanded.extend(auto_repeat.tracks.iter().cloned());
            }
            expanded.extend(style.grid_template_columns[auto_repeat.index.min(style.grid_template_columns.len())..].iter().cloned());
            style.grid_template_columns = expanded;
        }
        let explicit_columns = style
            .grid_template_columns
            .len()
            .max(style.grid_template_areas.first().map_or(0, Vec::len));
        let explicit_rows = style.grid_template_rows.len().max(style.grid_template_areas.len());
        let mut axis = Vec::with_capacity(ids.len());
        let mut column_count = style.grid_template_columns.len().clamp(1, MAX_GRID_TRACKS);
        let mut row_count = style.grid_template_rows.len().clamp(1, MAX_GRID_TRACKS);
        let areas = &style.grid_template_areas;
        if !areas.is_empty() {
            row_count = row_count.max(areas.len()).min(MAX_GRID_TRACKS);
            column_count = column_count.max(areas[0].len()).min(MAX_GRID_TRACKS);
        }
        for &child in &ids {
            let child_style = self.style(child);
            if let Some((row, row_span, column, column_span)) = child_style
                .grid_area
                .as_deref()
                .and_then(|name| grid_named_area(areas, name))
            {
                axis.push((Some(row), row_span, Some(column), column_span));
                continue;
            }
            let (column, column_span) =
                grid_axis_placement(&child_style.grid_column, explicit_columns);
            let (row, row_span) = grid_axis_placement(&child_style.grid_row, explicit_rows);
            if let Some(column) = column {
                column_count =
                    column_count.max(column.saturating_add(column_span).min(MAX_GRID_TRACKS));
            }
            if let Some(row) = row {
                row_count = row_count.max(row.saturating_add(row_span).min(MAX_GRID_TRACKS));
            }
            axis.push((row, row_span, column, column_span));
        }
        let mut occupied = vec![vec![false; column_count]; row_count];
        let mut placements: Vec<Option<GridItemPlacement>> = vec![None; ids.len()];

        // Definite placements reserve their cells before any auto-placement.
        for (index, &(row, row_span, column, column_span)) in axis.iter().enumerate() {
            let (Some(row), Some(column)) = (row, column) else {
                continue;
            };
            let row_span = row_span.min(MAX_GRID_TRACKS - row);
            let column_span = column_span.min(MAX_GRID_TRACKS - column);
            if ensure_grid_area(&mut occupied, row, column, row_span, column_span) {
                mark_grid_area(&mut occupied, row, column, row_span, column_span);
                placements[index] = Some(GridItemPlacement {
                    node: ids[index],
                    row,
                    column,
                    row_span,
                    column_span,
                });
            }
        }

        let row_flow = matches!(
            style.grid_auto_flow,
            GridAutoFlow::Row | GridAutoFlow::RowDense
        );
        let dense = matches!(
            style.grid_auto_flow,
            GridAutoFlow::RowDense | GridAutoFlow::ColumnDense
        );
        let mut cursor_row = 0usize;
        let mut cursor_column = 0usize;
        for (index, &(fixed_row, row_span, fixed_column, column_span)) in axis.iter().enumerate() {
            if placements[index].is_some() {
                continue;
            }
            let row_span = row_span.min(MAX_GRID_TRACKS);
            let column_span = column_span.min(MAX_GRID_TRACKS);
            let mut row = fixed_row.unwrap_or(if dense { 0 } else { cursor_row });
            let mut column = fixed_column.unwrap_or(if dense { 0 } else { cursor_column });
            let flow_column_limit = column_count.max(column_span).min(MAX_GRID_TRACKS);
            let flow_row_limit = row_count.max(row_span).min(MAX_GRID_TRACKS);
            let mut placed = None;
            for _ in 0..(MAX_GRID_TRACKS * MAX_GRID_TRACKS) {
                if row_flow {
                    if fixed_row.is_none()
                        && fixed_column.is_none()
                        && column.saturating_add(column_span) > flow_column_limit
                    {
                        row = row.saturating_add(1);
                        column = 0;
                    }
                } else if fixed_row.is_none()
                    && fixed_column.is_none()
                    && row.saturating_add(row_span) > flow_row_limit
                {
                    column = column.saturating_add(1);
                    row = 0;
                }
                if row.saturating_add(row_span) > MAX_GRID_TRACKS
                    || column.saturating_add(column_span) > MAX_GRID_TRACKS
                {
                    break;
                }
                if ensure_grid_area(&mut occupied, row, column, row_span, column_span)
                    && grid_area_is_free(&occupied, row, column, row_span, column_span)
                {
                    mark_grid_area(&mut occupied, row, column, row_span, column_span);
                    placed = Some(GridItemPlacement {
                        node: ids[index],
                        row,
                        column,
                        row_span,
                        column_span,
                    });
                    if row_flow {
                        cursor_row = row;
                        cursor_column = column.saturating_add(column_span);
                        if cursor_column >= flow_column_limit {
                            cursor_row = cursor_row.saturating_add(1);
                            cursor_column = 0;
                        }
                    } else {
                        cursor_column = column;
                        cursor_row = row.saturating_add(row_span);
                        if cursor_row >= flow_row_limit {
                            cursor_column = cursor_column.saturating_add(1);
                            cursor_row = 0;
                        }
                    }
                    break;
                }
                if row_flow {
                    if fixed_row.is_some() {
                        column = column.saturating_add(1);
                    } else if fixed_column.is_some() {
                        row = row.saturating_add(1);
                    } else {
                        column = column.saturating_add(1);
                    }
                } else if fixed_column.is_some() {
                    row = row.saturating_add(1);
                } else if fixed_row.is_some() {
                    column = column.saturating_add(1);
                } else {
                    row = row.saturating_add(1);
                }
            }
            // If the bounded implicit grid is full, omit this item rather than
            // silently relocating it over already occupied content.
            placements[index] = placed;
        }
        let placements: Vec<GridItemPlacement> = placements.into_iter().flatten().collect();
        let row_count = occupied.len().clamp(1, MAX_GRID_TRACKS);
        let column_count = occupied
            .first()
            .map_or(1, |line| line.len())
            .clamp(1, MAX_GRID_TRACKS);
        let column_gap = style.column_gap.max(0.0);
        let row_gap = style.row_gap.max(0.0);

        let mut natural_columns = vec![0.0f32; column_count];
        let mut natural_min_columns = vec![0.0f32; column_count];
        for placement in &placements {
            let child_style = self.style(placement.node);
            let natural_min = self.min_content_contribution(placement.node, &child_style, content_width);
            let natural = self.intrinsic_main(placement.node, &child_style, true).max(
                constrain_used_width(
                    &child_style,
                    content_width,
                    resolve_width(child_style.width, content_width).unwrap_or(0.0),
                ) + child_style.padding[1].max(0.0)
                    + child_style.padding[3].max(0.0)
                    + child_style.border_width[1].max(0.0)
                    + child_style.border_width[3].max(0.0),
            );
            let spanned = placement.column..placement.column + placement.column_span;
            // CSS Grid §11.5: items spanning a flexible track don't size the
            // intrinsic tracks; the fr tracks absorb them instead.
            if placement.column_span > 1
                && spanned.clone().any(|column| {
                    grid_track_is_flexible(
                        style.grid_template_columns.get(column).unwrap_or(&style.grid_auto_columns),
                    )
                })
            {
                continue;
            }
            let share = natural / placement.column_span.max(1) as f32;
            let min_share = natural_min.min(natural) / placement.column_span.max(1) as f32;
            for column in spanned {
                if let Some(track) = natural_columns.get_mut(column) {
                    *track = track.max(share);
                }
                if let Some(track) = natural_min_columns.get_mut(column) {
                    *track = track.max(min_share);
                }
            }
        }
        let column_sizes = size_grid_tracks(
            &style.grid_template_columns,
            &style.grid_auto_columns,
            column_count,
            content_width,
            column_gap,
            &natural_columns,
            &natural_min_columns,
            true,
        );
        let column_used = column_sizes.iter().sum::<f32>()
            + column_gap * column_sizes.len().saturating_sub(1) as f32;
        let (column_offset, distributed_column_gap) = grid_track_alignment(
            style.justify_content,
            content_width - column_used,
            column_sizes.len(),
            column_gap,
        );
        let mut column_offsets = Vec::with_capacity(column_sizes.len());
        let mut offset = column_offset;
        for &size in &column_sizes {
            column_offsets.push(offset);
            offset = safe_geometry(offset + size + distributed_column_gap);
        }

        // Measure items in their assigned column areas, then use the resulting
        // heights as intrinsic contributions to auto-sized rows.
        let mut measured = Vec::with_capacity(placements.len());
        let mut natural_rows = vec![0.0f32; row_count];
        for placement in &placements {
            let area_width = column_sizes
                .iter()
                .skip(placement.column)
                .take(placement.column_span)
                .sum::<f32>()
                + column_gap * placement.column_span.saturating_sub(1) as f32;
            let area_x = content_x + column_offsets.get(placement.column).copied().unwrap_or(0.0);
            self.x = safe_geometry(area_x);
            self.y = content_y;
            let child_style = self.style(placement.node);
            let mut item_style = child_style.clone();
            if matches!(item_style.width, Width::Auto)
                && style.justify_items != AlignItems::Stretch
                && self.control_kind(placement.node).is_none()
                && !self.is_img(placement.node)
            {
                let text = self.doc.rendered_text(placement.node);
                if !text.is_empty() {
                    let text_width = text
                        .chars()
                        .map(|ch| self.advance(ch, &child_style))
                        .sum::<f32>();
                    let horizontal_decoration = child_style.padding[1].max(0.0)
                        + child_style.padding[3].max(0.0)
                        + child_style.border_width[1].max(0.0)
                        + child_style.border_width[3].max(0.0);
                    let intrinsic_outer = (text_width + horizontal_decoration)
                        .max(self.intrinsic_main(placement.node, &child_style, true));
                    let available_outer = (area_width
                        - child_style.margin[1].max(0.0)
                        - child_style.margin[3].max(0.0))
                    .max(0.0);
                    let outer_width = intrinsic_outer.min(available_outer);
                    item_style.width = Width::Px(width_for_content_size(
                        &child_style,
                        (outer_width - horizontal_decoration).max(0.0),
                    ));
                }
            }
            let item = self.block_node_with_style(
                placement.node,
                inherited_link.clone(),
                area_width,
                item_style,
            );
            let natural_height =
                item.rect.height + child_style.margin[0].max(0.0) + child_style.margin[2].max(0.0);
            let share = natural_height / placement.row_span.max(1) as f32;
            for row in placement.row..placement.row + placement.row_span {
                if let Some(track) = natural_rows.get_mut(row) {
                    *track = track.max(share);
                }
            }
            measured.push(item);
        }
        let container_height_is_definite = style.height.is_some();
        let natural_height = natural_rows.iter().sum::<f32>()
            + row_gap * natural_rows.len().saturating_sub(1) as f32;
        let available_height = resolve_style_height(&style).unwrap_or(natural_height);
        let row_sizes = size_grid_tracks(
            &style.grid_template_rows,
            &style.grid_auto_rows,
            row_count,
            available_height,
            row_gap,
            &natural_rows,
            &natural_rows,
            container_height_is_definite,
        );
        let row_used =
            row_sizes.iter().sum::<f32>() + row_gap * row_sizes.len().saturating_sub(1) as f32;
        let content_height = resolve_style_height(&style).unwrap_or(row_used);
        let (row_offset, distributed_row_gap) = grid_track_alignment(
            match style.align_content {
                AlignContent::Center => JustifyContent::Center,
                AlignContent::FlexEnd => JustifyContent::FlexEnd,
                AlignContent::SpaceBetween => JustifyContent::SpaceBetween,
                AlignContent::SpaceAround => JustifyContent::SpaceAround,
                AlignContent::SpaceEvenly => JustifyContent::SpaceEvenly,
                AlignContent::Stretch => JustifyContent::FlexStart,
                AlignContent::FlexStart => JustifyContent::FlexStart,
            },
            content_height - row_used,
            row_sizes.len(),
            row_gap,
        );
        let mut row_offsets = Vec::with_capacity(row_sizes.len());
        let mut offset = row_offset;
        for &size in &row_sizes {
            row_offsets.push(offset);
            offset = safe_geometry(offset + size + distributed_row_gap);
        }

        let mut children = Vec::with_capacity(measured.len());
        for (placement, mut item) in placements.iter().zip(measured) {
            let area_x = content_x + column_offsets.get(placement.column).copied().unwrap_or(0.0);
            let area_y = content_y + row_offsets.get(placement.row).copied().unwrap_or(0.0);
            let area_width = column_sizes
                .iter()
                .skip(placement.column)
                .take(placement.column_span)
                .sum::<f32>()
                + column_gap * placement.column_span.saturating_sub(1) as f32;
            let area_height = row_sizes
                .iter()
                .skip(placement.row)
                .take(placement.row_span)
                .sum::<f32>()
                + row_gap * placement.row_span.saturating_sub(1) as f32;
            let child_style = self.style(placement.node);
            let margin_left = child_style.margin[3].max(0.0);
            let margin_right = child_style.margin[1].max(0.0);
            let margin_top = child_style.margin[0].max(0.0);
            let margin_bottom = child_style.margin[2].max(0.0);
            let horizontal_free =
                (area_width - margin_left - margin_right - item.rect.width).max(0.0);
            let horizontal_align = match style.justify_items {
                AlignItems::Stretch | AlignItems::FlexStart => 0.0,
                AlignItems::Center => horizontal_free * 0.5,
                AlignItems::FlexEnd => horizontal_free,
            };
            if style.align_items == AlignItems::Stretch && child_style.height.is_none() {
                let stretch_height = (area_height - margin_top - margin_bottom).max(0.0);
                item.rect.height = item.rect.height.max(stretch_height);
            }
            let vertical_free =
                (area_height - margin_top - margin_bottom - item.rect.height).max(0.0);
            let vertical_align = match style.align_items {
                AlignItems::Stretch | AlignItems::FlexStart => 0.0,
                AlignItems::Center => vertical_free * 0.5,
                AlignItems::FlexEnd => vertical_free,
            };
            let target_x = area_x + margin_left + horizontal_align;
            let target_y = area_y + margin_top + vertical_align;
            let dx = target_x - item.rect.x;
            let dy = target_y - item.rect.y;
            Self::shift_box(&mut item, dx, dy);
            children.push(item);
        }
        let outer_width = content_width
            + style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let outer_height = content_height
            + style.padding[0].max(0.0)
            + style.padding[2].max(0.0)
            + style.border_width[0].max(0.0)
            + style.border_width[2].max(0.0);
        self.x = node_x;
        self.y = node_y;
        self.append_out_of_flow_children(id, inherited_link.clone(), content_width, &mut children);
        LayoutBox {
            node: id,
            rect: Rect {
                x: node_x,
                y: node_y,
                width: safe_geometry(outer_width),
                height: safe_geometry(outer_height),
            },
            style,
            text: None,
            control: None,
            link: inherited_link,
            children,
        }
    }

    fn block_node(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
    ) -> LayoutBox {
        let style = self.style(id);
        self.block_node_with_style(id, inherited_link, available, style)
    }

    fn block_node_with_style(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
        style: ComputedStyle,
    ) -> LayoutBox {
        match style.display {
            Display::Flex => {
                return self.flex_node_with_style(id, inherited_link, available, style)
            }
            Display::Grid | Display::InlineGrid => {
                return self.grid_node(id, inherited_link, available, style)
            }
            _ => {}
        }
        if self.tag_is(id, "table") {
            return self.table_node(id, inherited_link, available);
        }
        if self.is_img(id)
        {
            return self.image_node(id, inherited_link, available, Some(style), false);
        }
        self.block_node_normal(id, inherited_link, available, Some(style))
    }

    fn table_node(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
    ) -> LayoutBox {
        let style = self.style(id);
        let node_x = safe_geometry(self.x + style.margin[3].max(0.0));
        let node_y = safe_geometry(self.y + style.margin[0].max(0.0));
        let content_x =
            safe_geometry(node_x + style.border_width[3].max(0.0) + style.padding[3].max(0.0));
        let content_y =
            safe_geometry(node_y + style.border_width[0].max(0.0) + style.padding[0].max(0.0));
        let available_content = safe_geometry(
            available
                - style.margin[1].max(0.0)
                - style.margin[3].max(0.0)
                - horizontal_decoration(&style),
        );
        // An auto-width table shrinks to fit its columns (capped at the
        // available width) unless the presentational width attribute says
        // otherwise.
        let auto_width = matches!(style.width, Width::Auto);
        let attribute_width = if auto_width {
            self.doc.attr(id, "width").and_then(|value| {
                let value = value.trim();
                match value.strip_suffix('%') {
                    Some(percent) => percent
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|p| safe_geometry(available_content * (p / 100.0).clamp(0.0, 1.0))),
                    None => value.parse::<f32>().ok().map(|px| safe_geometry(px.max(0.0))),
                }
            })
        } else {
            None
        };
        let shrink_to_fit = auto_width && attribute_width.is_none();
        let requested_width = attribute_width
            .unwrap_or_else(|| used_content_width(&style, available, available_content));

        let mut groups: Vec<TableRowGroup> = Vec::new();
        let table_children = self
            .doc
            .nodes
            .get(id)
            .map(|node| node.children.clone())
            .unwrap_or_default();
        for child in table_children {
            if self.style(child).display == Display::None {
                continue;
            }
            if self.tag_is(child, "thead")
                || self.tag_is(child, "tbody")
                || self.tag_is(child, "tfoot")
            {
                let rows = self
                    .doc
                    .nodes
                    .get(child)
                    .map(|section| {
                        section
                            .children
                            .iter()
                            .copied()
                            .filter(|&row| {
                                self.tag_is(row, "tr") && self.style(row).display != Display::None
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                groups.push(TableRowGroup {
                    node: Some(child),
                    rows,
                });
            } else if self.tag_is(child, "tr") {
                if let Some(group) = groups.last_mut().filter(|group| group.node.is_none()) {
                    group.rows.push(child);
                } else {
                    groups.push(TableRowGroup {
                        node: None,
                        rows: vec![child],
                    });
                }
            }
        }

        let mut column_minimums: Vec<f32> = Vec::new();
        let mut column_preferred: Vec<f32> = Vec::new();
        let mut column_fixed: Vec<bool> = Vec::new();
        let mut spanning_requirements = Vec::new();
        for group in &groups {
            for &row in &group.rows {
                for placement in self.row_cell_placements(row) {
                    let end_column = placement.column + placement.column_span;
                    column_minimums.resize(column_minimums.len().max(end_column), 0.0);
                    column_preferred.resize(column_preferred.len().max(end_column), 0.0);
                    let cell_style = self.style(placement.node);
                    let (minimum, preferred) =
                        self.cell_width_requirements(placement.node, requested_width, &cell_style);
                    column_fixed.resize(column_minimums.len(), false);
                    if placement.column_span == 1 {
                        let column = placement.column;
                        column_minimums[column] = column_minimums[column].max(minimum);
                        column_preferred[column] = column_preferred[column].max(preferred);
                        if !matches!(cell_style.width, Width::Auto)
                            || html_dimension(self.doc, placement.node, "width").is_some()
                        {
                            column_fixed[column] = true;
                        }
                    } else {
                        spanning_requirements.push((
                            placement.column,
                            placement.column_span,
                            minimum,
                            preferred,
                        ));
                    }
                }
            }
        }

        spanning_requirements.sort_by_key(|(_, span, _, _)| *span);
        for (start, span, minimum, preferred) in spanning_requirements {
            let end = start + span;
            let current_minimum = column_minimums[start..end].iter().sum::<f32>();
            let minimum_extra = (minimum - current_minimum).max(0.0) / span as f32;
            for column in start..end {
                column_minimums[column] = safe_geometry(column_minimums[column] + minimum_extra);
                column_preferred[column] = column_preferred[column].max(column_minimums[column]);
            }
            let current_preferred = column_preferred[start..end].iter().sum::<f32>();
            let preferred_extra = (preferred - current_preferred).max(0.0) / span as f32;
            for preferred_width in &mut column_preferred[start..end] {
                *preferred_width = safe_geometry(*preferred_width + preferred_extra);
            }
        }

        let column_count = column_minimums.len();
        let minimum_total = safe_geometry(column_minimums.iter().sum());
        let preferred_extra = safe_geometry(
            column_preferred
                .iter()
                .zip(&column_minimums)
                .map(|(preferred, minimum)| (preferred - minimum).max(0.0))
                .sum(),
        );
        let preferred_total = minimum_total + preferred_extra;
        // Separated borders put `border-spacing` around every cell.
        let spacing = if style.border_collapse { 0.0 } else { safe_geometry(style.border_spacing) };
        let spacing_total = if column_count > 0 { spacing * (column_count + 1) as f32 } else { 0.0 };
        let columns_target = if shrink_to_fit {
            preferred_total.min(requested_width - spacing_total).max(minimum_total)
        } else {
            (requested_width - spacing_total).max(minimum_total)
        };
        let content_width = safe_geometry(columns_target + spacing_total);
        let free_width = (columns_target - minimum_total).max(0.0);
        let preferred_allocation = free_width.min(preferred_extra);
        let preferred_scale = if preferred_extra > 0.0 {
            preferred_allocation / preferred_extra
        } else {
            0.0
        };
        // Width beyond every column's preferred size goes to the auto-width
        // columns, in proportion to their preferred widths (all columns
        // share it equally only when every column has a fixed width).
        column_fixed.resize(column_count, false);
        let surplus = free_width - preferred_allocation;
        let auto_columns: Vec<usize> = (0..column_count).filter(|&c| !column_fixed[c]).collect();
        let auto_preferred: f32 = auto_columns.iter().map(|&c| column_preferred[c]).sum();
        let surplus_share = |column: usize| -> f32 {
            if column_count == 0 || surplus <= 0.0 {
                0.0
            } else if auto_columns.is_empty() {
                surplus / column_count as f32
            } else if column_fixed[column] {
                0.0
            } else if auto_preferred > 0.0 {
                surplus * column_preferred[column] / auto_preferred
            } else {
                surplus / auto_columns.len() as f32
            }
        };
        let column_widths: Vec<f32> = column_minimums
            .iter()
            .zip(&column_preferred)
            .enumerate()
            .map(|(column, (minimum, preferred))| {
                let preferred_delta = (preferred - minimum).max(0.0);
                safe_geometry(minimum + preferred_delta * preferred_scale + surplus_share(column))
            })
            .collect();
        let mut column_offsets = Vec::with_capacity(column_count);
        let mut offset = spacing;
        for &column_width in &column_widths {
            column_offsets.push(offset);
            offset = safe_geometry(offset + column_width + spacing);
        }

        let mut children = Vec::new();
        let has_rows = groups.iter().any(|group| !group.rows.is_empty());
        let mut cursor_y = content_y + if has_rows { spacing } else { 0.0 };
        for group in groups {
            let group_y = cursor_y;
            let mut row_boxes = Vec::new();
            for row in group.rows {
                let row_style = self.style(row);
                let row_y = cursor_y;
                let mut cell_boxes = Vec::new();
                let mut row_height = resolve_style_height(&row_style).unwrap_or(0.0);
                for placement in self.row_cell_placements(row) {
                    let column = placement.column;
                    let Some(&_) = column_widths.get(column) else {
                        continue;
                    };
                    let span_end = (column + placement.column_span).min(column_widths.len());
                    let column_width = column_widths[column..span_end].iter().sum::<f32>()
                        + spacing * (span_end - column).saturating_sub(1) as f32;
                    let cell_style = self.style(placement.node);
                    let horizontal_extras = cell_style.padding[1].max(0.0)
                        + cell_style.padding[3].max(0.0)
                        + cell_style.border_width[1].max(0.0)
                        + cell_style.border_width[3].max(0.0)
                        + cell_style.margin[1].max(0.0)
                        + cell_style.margin[3].max(0.0);
                    let content_cell_width = (column_width - horizontal_extras).max(0.0);
                    let mut cell_layout_style = cell_style.clone();
                    cell_layout_style.width =
                        Width::Px(width_for_content_size(&cell_style, content_cell_width));
                    let cell_x = safe_geometry(
                        content_x + column_offsets.get(column).copied().unwrap_or(0.0),
                    );
                    let mut cell_flow = Flow {
                        doc: self.doc,
                        styles: self.styles,
                        images: self.images,
                        font: self.font,
                        x: cell_x,
                        y: row_y,
                        line_start: cell_x,
                        right: safe_geometry(cell_x + column_width),
                        line_height: 0.0,
                        pending_collapsible_space: false,
                        floats: Vec::new(),
                        base_start: cell_x,
                        base_right: safe_geometry(cell_x + column_width),
                    };
                    let cell_box = cell_flow.block_node_normal(
                        placement.node,
                        inherited_link.clone(),
                        column_width,
                        Some(cell_layout_style),
                    );
                    row_height = row_height.max(
                        cell_box.rect.height
                            + cell_style.margin[0].max(0.0)
                            + cell_style.margin[2].max(0.0),
                    );
                    cell_boxes.push(cell_box);
                }
                row_height = safe_geometry(row_height);
                // Cells fill the row; their content sits per vertical-align
                // (table cells default to middle).
                for cell in &mut cell_boxes {
                    let slack = row_height - cell.rect.height;
                    if slack <= 0.0 {
                        continue;
                    }
                    let dy = match cell.style.vertical_align {
                        crate::model::VerticalAlign::Middle => slack * 0.5,
                        crate::model::VerticalAlign::Bottom => slack,
                        _ => 0.0,
                    };
                    if dy > 0.0 {
                        for child in &mut cell.children {
                            Self::shift_box(child, 0.0, dy);
                        }
                    }
                    cell.rect.height = row_height;
                }
                row_boxes.push(LayoutBox {
                    node: row,
                    rect: Rect {
                        x: content_x,
                        y: row_y,
                        width: content_width,
                        height: row_height,
                    },
                    style: row_style,
                    text: None,
                    control: None,
                    link: inherited_link.clone(),
                    children: cell_boxes,
                });
                cursor_y = safe_geometry(cursor_y + row_height + spacing);
            }
            let group_height = (cursor_y - group_y).max(0.0);
            if let Some(section) = group.node {
                children.push(LayoutBox {
                    node: section,
                    rect: Rect {
                        x: content_x,
                        y: group_y,
                        width: content_width,
                        height: group_height,
                    },
                    style: self.style(section),
                    text: None,
                    control: None,
                    link: inherited_link.clone(),
                    children: row_boxes,
                });
            } else {
                children.extend(row_boxes);
            }
        }

        let content_height =
            (cursor_y - content_y).max(resolve_style_height(&style).unwrap_or(0.0));
        let outer_width = content_width
            + style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let outer_height = content_height
            + style.padding[0].max(0.0)
            + style.padding[2].max(0.0)
            + style.border_width[0].max(0.0)
            + style.border_width[2].max(0.0);
        self.x = node_x;
        self.y = node_y;
        let mut table_box = LayoutBox {
            node: id,
            rect: Rect {
                x: node_x,
                y: node_y,
                width: safe_geometry(outer_width),
                height: safe_geometry(outer_height),
            },
            style,
            text: None,
            control: None,
            link: inherited_link,
            children,
        };
        // Auto horizontal margins center (or push) the table in its line.
        let (auto_left, auto_right) = (table_box.style.margin_auto[3], table_box.style.margin_auto[1]);
        if auto_left {
            let free = available
                - outer_width
                - table_box.style.margin[1].max(0.0) * (!auto_right) as u8 as f32;
            if free > 0.0 {
                let dx = if auto_right { free * 0.5 } else { free };
                Self::shift_box(&mut table_box, dx, 0.0);
            }
        }
        table_box
    }

    fn block_node_normal(
        &mut self,
        id: NodeId,
        inherited_link: Option<String>,
        available: f32,
        override_style: Option<ComputedStyle>,
    ) -> LayoutBox {
        let style = override_style.unwrap_or_else(|| self.style(id));
        if self.control_kind(id).is_some() {
            return self.control_box(id, inherited_link, style, available, false);
        }
        // Horizontal margins may be negative (e.g. a `.row { margin: 0 -15px }`
        // that widens past its parent's padding).
        let margin_left = if style.margin_auto[3] {
            0.0
        } else {
            safe_coordinate(style.margin[3])
        };
        let margin_right = if style.margin_auto[1] {
            0.0
        } else {
            safe_coordinate(style.margin[1])
        };
        let node_y = self.y + style.margin[0].max(0.0);
        let horizontal_decoration = style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let available_content =
            safe_geometry(available - margin_left - margin_right - horizontal_decoration);
        let content_width = used_content_width(&style, available, available_content);
        let auto_margin_count = style.margin_auto[3] as u8 + style.margin_auto[1] as u8;
        let auto_margin_share = if auto_margin_count > 0 {
            (available - content_width - horizontal_decoration - margin_left - margin_right)
                .max(0.0)
                / auto_margin_count as f32
        } else {
            0.0
        };
        let used_margin_left = if style.margin_auto[3] {
            auto_margin_share
        } else {
            margin_left
        };
        let node_x = safe_coordinate(self.x + used_margin_left);
        let content_x = node_x + style.border_width[3].max(0.0) + style.padding[3].max(0.0);
        let content_y = node_y + style.border_width[0].max(0.0) + style.padding[0].max(0.0);
        let inner_right = content_x + content_width;
        let text_indent = match style.text_indent {
            TextIndent::Length(length) => length,
            TextIndent::Percent(fraction) => fraction * content_width,
        };
        let text_indent = if text_indent.is_finite() {
            text_indent.clamp(-MAX_GEOMETRY, MAX_GEOMETRY)
        } else {
            0.0
        };
        let mut local = Flow {
            doc: self.doc,
            styles: self.styles,
            images: self.images,
            font: self.font,
            x: safe_geometry(content_x + text_indent),
            y: content_y,
            line_start: content_x,
            right: inner_right.max(content_x + 1.0),
            line_height: 0.0,
            pending_collapsible_space: false,
            floats: self
                .floats
                .iter()
                .copied()
                .filter(|area| area.bottom > node_y)
                .collect(),
            base_start: content_x,
            base_right: inner_right.max(content_x + 1.0),
        };
        local.refresh_line_bounds();
        local.x = safe_geometry(local.line_start + text_indent);
        let mut children = Vec::new();
        let mut positioned_children = Vec::new();
        let link = if self
            .doc
            .tag_name(id)
            .map(|tag| tag.eq_ignore_ascii_case("a"))
            .unwrap_or(false)
        {
            self.doc
                .attr(id, "href")
                .map(str::to_string)
                .or(inherited_link)
        } else {
            inherited_link
        };
        let child_ids = self
            .doc
            .nodes
            .get(id)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        let mut previous_block_bottom_margin: Option<f32> = None;
        let inherited_float_count = local.floats.len();
        for child in child_ids {
            if local.style(child).display == Display::None {
                continue;
            }
            if is_out_of_flow(local.style(child).position) {
                positioned_children.push(local.out_of_flow_node(
                    child,
                    link.clone(),
                    content_width,
                ));
                continue;
            }
            let is_block = local.is_block_level(child);
            if is_block {
                local.finish_line();
                let child_style = local.style(child);
                if child_style.clear != Clear::None {
                    local.apply_clear(child_style.clear);
                    previous_block_bottom_margin = None;
                }
                // Margins are signed; the child itself adds only the positive
                // part of its top margin, so apply the rest here.
                let signed = |value: f32| if value.is_finite() { value.clamp(-MAX_GEOMETRY, MAX_GEOMETRY) } else { 0.0 };
                let top_margin = signed(child_style.margin[0]);
                let applied_by_child = top_margin.max(0.0);
                if let Some(previous_bottom_margin) = previous_block_bottom_margin {
                    let collapsed_margin = collapse_margins(previous_bottom_margin, top_margin);
                    local.y = safe_coordinate(
                        local.y + collapsed_margin - previous_bottom_margin - applied_by_child,
                    );
                } else if top_margin < 0.0 {
                    local.y = safe_coordinate(local.y + top_margin);
                }
                let child_box = local.block_node(child, link.clone(), content_width);
                let bottom_margin = signed(child_style.margin[2]);
                local.y = safe_coordinate(child_box.rect.y + child_box.rect.height + bottom_margin);
                previous_block_bottom_margin = Some(bottom_margin);
                local.refresh_line_bounds();
                local.x = local.line_start;
                children.push(child_box);
            } else {
                let contributes_inline_content = match local.doc.nodes.get(child).map(|n| &n.kind) {
                    Some(NodeKind::Text(text)) => !text.trim().is_empty(),
                    Some(NodeKind::Element { .. }) => true,
                    _ => false,
                };
                if contributes_inline_content {
                    previous_block_bottom_margin = None;
                }
                children.push(local.inline_node(child, link.clone(), &style));
            }
        }
        local.finish_line();
        local.align_lines(
            &mut children,
            content_x,
            inner_right,
            style.text_align,
            text_indent,
        );
        children.extend(positioned_children);
        // Contain this block's own floats (like a block formatting context).
        let own_float_bottom = local.floats[inherited_float_count.min(local.floats.len())..]
            .iter()
            .map(|area| area.bottom)
            .fold(local.y, f32::max);
        let content_height = (own_float_bottom - content_y).max(0.0);
        // aspect-ratio gives an auto height from the width (content that
        // is taller still grows the box, as min-height:auto does).
        let ratio_height = style.aspect_ratio.map(|ratio| {
            let horizontal = style.padding[1].max(0.0)
                + style.padding[3].max(0.0)
                + style.border_width[1].max(0.0)
                + style.border_width[3].max(0.0);
            let vertical = style.padding[0].max(0.0)
                + style.padding[2].max(0.0)
                + style.border_width[0].max(0.0)
                + style.border_width[2].max(0.0);
            let height = if style.box_sizing == BoxSizing::BorderBox {
                ((content_width + horizontal) / ratio - vertical).max(0.0)
            } else {
                content_width / ratio
            };
            safe_geometry(height).max(content_height)
        });
        let mut specified_height = resolve_style_height(&style)
            .or(ratio_height)
            .unwrap_or(content_height);
        if let Some(max_height) = style.max_height {
            specified_height = specified_height.min(height_to_content_size(&style, max_height));
        }
        if let Some(min_height) = style.min_height {
            specified_height = specified_height.max(height_to_content_size(&style, min_height));
        }
        // The box takes its used height (specified or content, clamped by
        // min/max-height); taller content overflows, and `overflow` decides
        // whether that overflow is painted.
        let content_height = specified_height;
        let outer_width = content_width
            + style.padding[1].max(0.0)
            + style.padding[3].max(0.0)
            + style.border_width[1].max(0.0)
            + style.border_width[3].max(0.0);
        let outer_height = content_height
            + style.padding[0].max(0.0)
            + style.padding[2].max(0.0)
            + style.border_width[0].max(0.0)
            + style.border_width[2].max(0.0);
        self.x = node_x;
        self.y = node_y;
        LayoutBox {
            node: id,
            rect: Rect {
                x: node_x,
                y: node_y,
                width: outer_width.max(0.0),
                height: outer_height.max(0.0),
            },
            style,
            text: None,
            control: None,
            link,
            children,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn text_boxes<'a>(node: &'a LayoutBox, out: &mut Vec<&'a LayoutBox>) {
        if node.text.is_some() {
            out.push(node);
        }
        for child in &node.children {
            text_boxes(child, out);
        }
    }

    fn find_node(node: &LayoutBox, id: NodeId) -> Option<&LayoutBox> {
        if node.node == id {
            return Some(node);
        }
        node.children.iter().find_map(|child| find_node(child, id))
    }

    fn test_images(id: NodeId, width: u32, height: u32) -> ImageMap {
        let mut images = ImageMap::new();
        images.insert(
            id,
            Some(Arc::new(DecodedImage {
            density: 1.0,
                width,
                height,
                rgba: vec![255; width as usize * height as usize * 4],
            })),
        );
        images
    }

    #[test]
    fn br_starts_a_new_line() {
        let doc = crate::html::parse("<p>one<br>two</p>");
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let mut leaves = Vec::new();
        text_boxes(&tree, &mut leaves);
        let one = leaves
            .iter()
            .find(|n| n.text.as_deref() == Some("one"))
            .unwrap();
        let two = leaves
            .iter()
            .find(|n| n.text.as_deref() == Some("two"))
            .unwrap();
        assert!(two.rect.y > one.rect.y);
    }

    #[test]
    fn inline_link_boundaries_keep_collapsed_spaces_and_serif_slogan_fits() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}</style><p>The <a id="link" href="/wiki">Free</a> Encyclopedia</p><div id="slogan" style="font-family:serif;font-size:24px">The Free Encyclopedia</div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let mut leaves = Vec::new();
        text_boxes(&tree, &mut leaves);
        let text = |value: &str| {
            leaves
                .iter()
                .copied()
                .find(|leaf| leaf.text.as_deref() == Some(value))
                .unwrap()
        };
        let first = text("The");
        let linked = text("Free");
        let last = text("Encyclopedia");
        let expected_space = font.advance(' ', 16.0, crate::model::FontFamily::SansSerif);
        let before_gap = linked.rect.x - (first.rect.x + first.rect.width);
        let after_gap = last.rect.x - (linked.rect.x + linked.rect.width);
        assert!(
            (before_gap - expected_space).abs() < 0.1,
            "space before anchor was {before_gap}px"
        );
        assert!(
            (after_gap - expected_space).abs() < 0.1,
            "space after anchor was {after_gap}px"
        );

        let slogan_id = doc
            .nodes
            .iter()
            .enumerate()
            .find_map(|(id, _)| (doc.attr(id, "id") == Some("slogan")).then_some(id))
            .unwrap();
        let slogan = find_node(&tree, slogan_id).unwrap();
        assert_eq!(slogan.style.font_family, crate::model::FontFamily::Serif);
        let mut slogan_leaves = Vec::new();
        text_boxes(slogan, &mut slogan_leaves);
        let line_y = slogan_leaves[0].rect.y;
        assert!(slogan_leaves
            .iter()
            .all(|leaf| (leaf.rect.y - line_y).abs() < 0.01));
        let left = slogan_leaves
            .iter()
            .map(|leaf| leaf.rect.x)
            .fold(f32::INFINITY, f32::min);
        let right = slogan_leaves
            .iter()
            .map(|leaf| leaf.rect.x + leaf.rect.width)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            right - left <= 270.0,
            "serif slogan width was {}px",
            right - left
        );
    }

    #[test]
    fn positioned_children_do_not_change_block_flow_and_use_their_containing_blocks() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}</style><div id="parent" style="position:relative;width:200px;margin:0"><div id="first" style="height:10px;margin:0"></div><div id="absolute" style="position:absolute;left:30px;top:40px;width:20px;height:5px"></div><div id="second" style="height:10px;margin:0"></div></div><div id="next" style="height:10px;margin:0"></div><div id="fixed" style="position:fixed;left:4px;top:3px;width:7px;height:8px"></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let by_id = |name: &str| {
            let id = doc
                .nodes
                .iter()
                .enumerate()
                .find_map(|(id, _)| (doc.attr(id, "id") == Some(name)).then_some(id))
                .unwrap();
            find_node(&tree, id).unwrap()
        };
        let parent = by_id("parent");
        let first = by_id("first");
        let second = by_id("second");
        let next = by_id("next");
        let absolute = by_id("absolute");
        let fixed = by_id("fixed");
        assert!((parent.rect.height - 20.0).abs() < 0.01);
        assert!((second.rect.y - first.rect.y - first.rect.height).abs() < 0.01);
        assert!((next.rect.y - parent.rect.y - parent.rect.height).abs() < 0.01);
        assert!((absolute.rect.x - parent.rect.x - 30.0).abs() < 0.01);
        assert!((absolute.rect.y - parent.rect.y - 40.0).abs() < 0.01);
        assert_eq!((fixed.rect.x, fixed.rect.y), (4.0, 3.0));
    }

    #[test]
    fn adjacent_positive_vertical_block_margins_collapse_to_larger() {
        let doc = crate::html::parse(
            "<div style='margin:0'><p style='margin:20px 0 10px;height:10px'>first</p><!-- no box --><p style='margin:15px 0 20px;height:10px'>second</p></div>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let paragraphs = doc.elements_by_tag("p");
        let first = find_node(&tree, paragraphs[0]).unwrap();
        let second = find_node(&tree, paragraphs[1]).unwrap();
        let expected_y = first.rect.y + first.rect.height + 15.0;

        assert!(
            (second.rect.y - expected_y).abs() < 0.01,
            "adjacent positive margins should collapse to 15px, got {}px",
            second.rect.y - first.rect.y - first.rect.height
        );
    }

    #[test]
    fn white_space_modes_preserve_or_collapse_and_wrap_as_expected() {
        let doc = crate::html::parse(
            "<div style=\"width:70px;white-space:normal\">one two three four</div><div style=\"width:70px;white-space:nowrap\">one two three four</div><pre> a  b\nc </pre><div style=\"width:70px;white-space:pre-wrap\">one  two three four</div><div style=\"width:70px;white-space:pre-line\">one   two\nthree</div><div style=\"width:70px;white-space:break-spaces\">one   two three four</div>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 300.0, &font);
        let divs = doc.elements_by_tag("div");
        let pre = doc.elements_by_tag("pre")[0];
        let text_ids = divs
            .iter()
            .map(|&id| doc.nodes[id].children[0])
            .collect::<Vec<_>>();
        let pre_text = doc.nodes[pre].children[0];
        let mut all_leaves = Vec::new();
        text_boxes(&tree, &mut all_leaves);
        let leaves_for = |id| {
            all_leaves
                .iter()
                .copied()
                .filter(|leaf| leaf.node == id)
                .collect::<Vec<_>>()
        };

        let normal = leaves_for(text_ids[0]);
        assert!(normal.first().unwrap().rect.y < normal.last().unwrap().rect.y);
        let nowrap = leaves_for(text_ids[1]);
        assert!(nowrap
            .iter()
            .all(|leaf| (leaf.rect.y - nowrap[0].rect.y).abs() < 0.01));
        let nowrap_box = find_node(&tree, divs[1]).unwrap();
        assert!(
            nowrap.last().unwrap().rect.x + nowrap.last().unwrap().rect.width
                > nowrap_box.rect.x + nowrap_box.rect.width
        );

        let pre_leaves = leaves_for(pre_text);
        let pre_text_content = pre_leaves
            .iter()
            .filter_map(|leaf| leaf.text.as_deref())
            .collect::<String>();
        assert_eq!(pre_text_content, " a  bc ");
        assert!(pre_leaves.first().unwrap().rect.y < pre_leaves.last().unwrap().rect.y);
        assert_eq!(styles[pre].white_space, WhiteSpace::Pre);

        let pre_wrap = leaves_for(text_ids[2]);
        let pre_wrap_text = pre_wrap
            .iter()
            .filter_map(|leaf| leaf.text.as_deref())
            .collect::<String>();
        assert!(pre_wrap_text.contains("  "));
        assert!(pre_wrap.first().unwrap().rect.y < pre_wrap.last().unwrap().rect.y);

        let pre_line = leaves_for(text_ids[3]);
        let one = pre_line
            .iter()
            .find(|leaf| leaf.text.as_deref() == Some("one"))
            .unwrap();
        let three = pre_line
            .iter()
            .find(|leaf| leaf.text.as_deref() == Some("three"))
            .unwrap();
        assert!(three.rect.y > one.rect.y);

        let break_spaces = leaves_for(text_ids[4]);
        let break_spaces_text = break_spaces
            .iter()
            .filter_map(|leaf| leaf.text.as_deref())
            .collect::<String>();
        assert!(break_spaces_text.contains("   "));
        assert!(break_spaces.first().unwrap().rect.y < break_spaces.last().unwrap().rect.y);
        assert_eq!(styles[divs[4]].white_space, WhiteSpace::BreakSpaces);
    }

    #[test]
    fn underlined_collapsed_spaces_receive_text_fragments() {
        let doc = crate::html::parse("<a>one two</a><div>three four</div><span style='text-decoration:line-through'>five six</span>");
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let link_text = doc.nodes[doc.elements_by_tag("a")[0]].children[0];
        let plain_text = doc.nodes[doc.elements_by_tag("div")[0]].children[0];
        let strike_text = doc.nodes[doc.elements_by_tag("span")[0]].children[0];
        let mut leaves = Vec::new();
        text_boxes(&tree, &mut leaves);
        let link = leaves
            .iter()
            .filter(|leaf| leaf.node == link_text)
            .collect::<Vec<_>>();
        let plain = leaves
            .iter()
            .filter(|leaf| leaf.node == plain_text)
            .collect::<Vec<_>>();
        let strike = leaves
            .iter()
            .filter(|leaf| leaf.node == strike_text)
            .collect::<Vec<_>>();

        assert!(link.iter().any(|leaf| leaf.text.as_deref() == Some(" ")));
        assert!(link.iter().all(|leaf| {
            leaf.style
                .propagated_text_decoration
                .contains(crate::model::TextDecoration::UNDERLINE)
        }));
        assert!(!plain.iter().any(|leaf| leaf.text.as_deref() == Some(" ")));
        assert!(strike.iter().any(|leaf| leaf.text.as_deref() == Some(" ")));
    }

    #[test]
    fn text_transform_changes_layout_text_without_mutating_the_dom() {
        let doc = crate::html::parse(
            "<div style='text-transform:uppercase'>straße</div><p style='text-transform:lowercase'>MIXED</p><p style='text-transform:capitalize'>hello-world</p>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let elements = [
            doc.elements_by_tag("div")[0],
            doc.elements_by_tag("p")[0],
            doc.elements_by_tag("p")[1],
        ];
        let expected = ["STRASSE", "mixed", "Hello-World"];
        let mut leaves = Vec::new();
        text_boxes(&tree, &mut leaves);
        for (index, element) in elements.into_iter().enumerate() {
            let source = doc.nodes[element].children[0];
            let rendered = leaves
                .iter()
                .filter(|leaf| leaf.node == source)
                .filter_map(|leaf| leaf.text.as_deref())
                .collect::<String>();
            assert_eq!(rendered, expected[index]);
            assert_eq!(
                doc.text_content(element),
                ["straße", "MIXED", "hello-world"][index]
            );
        }
    }

    #[test]
    fn bold_text_uses_the_wider_bold_face_and_italic_keeps_advances() {
        let doc = crate::html::parse(
            "<p id=regular style='font-weight:400;font-style:normal'>Kiln</p><p id=styled style='font-weight:700;font-style:italic'>Kiln</p>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let mut leaves = Vec::new();
        text_boxes(&tree, &mut leaves);
        let text_width = |element_id| {
            let element = doc
                .nodes
                .iter()
                .enumerate()
                .find(|(node, _)| doc.attr(*node, "id") == Some(element_id))
                .map(|(node, _)| node)
                .unwrap();
            let source = doc.nodes[element].children[0];
            leaves
                .iter()
                .find(|leaf| leaf.node == source)
                .unwrap()
                .rect
                .width
        };
        // The styled paragraph is bold, which uses DejaVu Sans Bold's wider advances.
        assert!(text_width("styled") > text_width("regular"));
    }

    #[test]
    fn letter_and_word_spacing_expand_text_geometry() {
        let doc = crate::html::parse(
            "<p id=normal>ab cd</p><p id=letters style='letter-spacing:1px'>ab cd</p><p id=words style='word-spacing:3px'>ab cd</p>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let mut leaves = Vec::new();
        text_boxes(&tree, &mut leaves);
        let width_for = |id: &str| {
            let element = doc
                .nodes
                .iter()
                .enumerate()
                .find(|(node, _)| doc.attr(*node, "id") == Some(id))
                .map(|(node, _)| node)
                .unwrap();
            let source = doc.nodes[element].children[0];
            let boxes = leaves
                .iter()
                .filter(|leaf| leaf.node == source)
                .collect::<Vec<_>>();
            let left = boxes
                .iter()
                .map(|leaf| leaf.rect.x)
                .fold(f32::INFINITY, f32::min);
            let right = boxes
                .iter()
                .map(|leaf| leaf.rect.x + leaf.rect.width)
                .fold(f32::NEG_INFINITY, f32::max);
            right - left
        };
        let normal = width_for("normal");
        assert!(width_for("letters") > normal + 4.9);
        assert!(width_for("words") > normal + 2.9);
    }

    #[test]
    fn table_cells_form_columns_and_rows() {
        let doc = crate::html::parse(
            "<table><tr><td>one</td><td>two</td></tr><tr><td>three</td><td>four</td></tr></table>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let rows = doc.elements_by_tag("tr");
        let cells = doc.elements_by_tag("td");
        assert_eq!(rows.len(), 2);
        assert_eq!(cells.len(), 4);

        let first = find_node(&tree, cells[0]).unwrap();
        let second = find_node(&tree, cells[1]).unwrap();
        let third = find_node(&tree, cells[2]).unwrap();
        let fourth = find_node(&tree, cells[3]).unwrap();
        let first_row = find_node(&tree, rows[0]).unwrap();
        let second_row = find_node(&tree, rows[1]).unwrap();
        assert!(second.rect.x > first.rect.x);
        assert!((first.rect.x - third.rect.x).abs() < 0.01);
        assert!((second.rect.x - fourth.rect.x).abs() < 0.01);
        assert!(second_row.rect.y >= first_row.rect.y + first_row.rect.height);
    }

    #[test]
    fn table_colspan_spans_columns_and_keeps_following_cells_aligned() {
        let doc = crate::html::parse(
            "<table style='width:40px'><tr><th id='span' colspan='2'>Supercalifragilisticexpialidocious</th><th id='last-header'>Last</th></tr><tr><td id='first'>one</td><td id='second'>two</td><td id='third'>three</td></tr><tr><td id='zero' colspan='0'>zero</td><td id='after-zero'>after</td><td>third</td></tr><tr><td id='invalid' colspan='not-a-number'>invalid</td><td id='after-invalid'>after</td><td>third</td></tr></table>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let element = |id| {
            (0..doc.nodes.len())
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let spanning = find_node(&tree, element("span")).unwrap();
        let last_header = find_node(&tree, element("last-header")).unwrap();
        let first = find_node(&tree, element("first")).unwrap();
        let second = find_node(&tree, element("second")).unwrap();
        let third = find_node(&tree, element("third")).unwrap();
        let after_zero = find_node(&tree, element("after-zero")).unwrap();
        let after_invalid = find_node(&tree, element("after-invalid")).unwrap();

        let first_two_columns_width = second.rect.x + second.rect.width - first.rect.x;
        assert!(
            (spanning.rect.x - first.rect.x).abs() < 0.01,
            "spanning cell should start at the first column"
        );
        assert!(
            (spanning.rect.width - first_two_columns_width).abs() < 0.01,
            "spanning cell width {} should cover the first two columns ({first_two_columns_width})",
            spanning.rect.width
        );
        assert!(
            spanning.rect.width > 100.0,
            "a long unbreakable spanning-cell word should contribute to the covered columns' minimum widths"
        );
        assert!(
            (last_header.rect.x - third.rect.x).abs() < 0.01,
            "the cell after colspan should align with the third column"
        );
        assert!(
            (after_zero.rect.x - second.rect.x).abs() < 0.01,
            "a zero colspan should fall back to one column"
        );
        assert!(
            (after_invalid.rect.x - second.rect.x).abs() < 0.01,
            "an invalid colspan should fall back to one column"
        );
    }

    #[test]
    fn table_colspan_caps_tracks_and_omits_cells_past_the_bound() {
        let doc = crate::html::parse(
            "<table><tr><td id='wide' colspan='1000'>wide</td><td id='overflow'>beyond the bound</td></tr></table>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let element = |id| {
            (0..doc.nodes.len())
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let wide = find_node(&tree, element("wide")).unwrap();
        assert!(wide.rect.width.is_finite() && wide.rect.width > 0.0);
        assert!(find_node(&tree, element("overflow")).is_none());
    }

    #[test]
    fn items_spanning_fr_tracks_do_not_size_intrinsic_tracks() {
        let doc = crate::html::parse(
            r#"<div style="display:grid;width:572px;gap:16px;grid-template-columns:1fr 1fr max-content 1fr 1fr;grid-template-areas:'title title media media media'"><p id="t" style="grid-area:title;margin:0">Headline text</p><div id="m" style="grid-area:media;width:600px;height:10px"></div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 700.0, &font);
        let node = (0..doc.nodes.len()).find(|&i| doc.attr(i, "id") == Some("t")).unwrap();
        let title = find_node(&tree, node).unwrap();
        assert!(title.rect.width > 200.0, "{:?}", title.rect);
    }

    #[test]
    fn flex_order_rearranges_items() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:300px"><i id="a" style="width:50px;height:10px;order:2"></i><i id="b" style="width:50px;height:10px"></i><i id="c" style="width:50px;height:10px;order:-1"></i></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let x = |name: &str| {
            let node = (0..doc.nodes.len()).find(|&i| doc.attr(i, "id") == Some(name)).unwrap();
            find_node(&tree, node).unwrap().rect.x
        };
        assert!(x("c") < x("b") && x("b") < x("a"), "{} {} {}", x("c"), x("b"), x("a"));
    }

    #[test]
    fn percentage_flex_basis_and_flex_shorthand() {
        let doc = crate::html::parse(
            r#"<style>.c:not(.x)>.col{flex-basis:0;flex-grow:1}.c>.col[style*=flex-basis]{flex-grow:0}</style>
            <div class="c" style="display:flex;width:400px"><div id="a" class="col" style="flex-basis:25%">aaa</div><div id="b" class="col" style="flex-basis:75%">bbb</div></div>
            <div style="display:flex;width:400px"><div id="c" style="flex:1 1 0%">long long text</div><div id="d" style="flex:1 1 0%">x</div><div id="e" style="flex:0 0 50%">y</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let w = |name: &str| {
            let node = (0..doc.nodes.len()).find(|&i| doc.attr(i, "id") == Some(name)).unwrap();
            find_node(&tree, node).unwrap().rect.width
        };
        assert!((w("a") - 100.0).abs() < 1.0, "{}", w("a"));
        assert!((w("b") - 300.0).abs() < 1.0, "{}", w("b"));
        assert!((w("c") - 100.0).abs() < 1.0, "{}", w("c"));
        assert!((w("d") - 100.0).abs() < 1.0, "{}", w("d"));
        assert!((w("e") - 200.0).abs() < 1.0, "{}", w("e"));
    }

    #[test]
    fn flex_containers_respect_min_height() {
        let doc = crate::html::parse(
            r#"<div id="row" style="display:flex;min-height:300px"><div id="col" style="display:flex;flex-direction:column;justify-content:flex-end"><p id="t" style="margin:0;height:20px">hi</p></div></div>
            <div id="wrap" style="display:flex;flex-wrap:wrap;min-height:100px"><i style="width:10px;height:10px"></i></div>
            <div id="column" style="display:flex;flex-direction:column;min-height:120px"><i style="height:10px"></i></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let rect = |name: &str| {
            let node = (0..doc.nodes.len()).find(|&i| doc.attr(i, "id") == Some(name)).unwrap();
            find_node(&tree, node).unwrap().rect
        };
        assert!((rect("row").height - 300.0).abs() < 0.5, "{:?}", rect("row"));
        // The stretched column item puts its content at the bottom.
        assert!((rect("t").y + 20.0 - (rect("row").y + 300.0)).abs() < 0.5, "{:?}", rect("t"));
        assert!((rect("wrap").height - 100.0).abs() < 0.5, "{:?}", rect("wrap"));
        assert!((rect("column").height - 120.0).abs() < 0.5, "{:?}", rect("column"));
    }

    #[test]
    fn min_content_tracks_and_percentage_growth_limits() {
        let doc = crate::html::parse(
            r#"<div style="display:grid;width:800px;grid-template-columns:min-content min-content 0 minmax(100px,100%)">
              <b id="logo" style="width:60px;height:10px"></b>
              <nav id="nav" style="min-width:0"><ul style="display:flex;margin:0;padding:0"><li style="display:flex"><a id="a" style="padding:0 10px">Articles</a></li><li style="display:flex"><a style="padding:0 10px">Books</a></li></ul></nav>
              <i></i>
              <div id="rest">search</div>
            </div>
            <div style="display:grid;width:800px;grid-template-columns:minmax(100px,300px) 1fr"><p id="capped" style="margin:0">x</p><p style="margin:0">y</p></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 900.0, &font);
        let rect = |name: &str| {
            let node = (0..doc.nodes.len()).find(|&i| doc.attr(i, "id") == Some(name)).unwrap();
            find_node(&tree, node).unwrap().rect
        };
        let a = rect("a");
        let nav = rect("nav");
        // The nav's min-content track holds both padded links side by side.
        assert!(nav.x >= rect("logo").x + 60.0 - 0.5, "{nav:?}");
        assert!(nav.width >= a.width + 50.0, "{nav:?} {a:?}");
        // The minmax(100px, 100%) track takes the remaining space.
        assert!((rect("rest").x + rect("rest").width - (rect("logo").x + 800.0)).abs() < 1.0, "{:?}", rect("rest"));
        // minmax(100px, 300px) grows to its limit but no further; 1fr takes the rest.
        assert!((rect("capped").width - 300.0).abs() < 1.0, "{:?}", rect("capped"));
    }

    #[test]
    fn absolute_boxes_honor_negative_and_auto_margins() {
        let doc = crate::html::parse(
            r#"<div style="position:relative;width:400px;height:300px">
              <div id="neg" style="position:absolute;left:50%;width:100px;margin-left:-50px;height:10px"></div>
              <div id="auto" style="position:absolute;left:0;right:0;top:0;bottom:0;margin:auto;width:200px;height:100px"></div>
            </div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 600.0, &font);
        let rect = |name: &str| {
            let node = (0..doc.nodes.len()).find(|&i| doc.attr(i, "id") == Some(name)).unwrap();
            find_node(&tree, node).unwrap().rect
        };
        let container_x = rect("neg").x - 150.0;
        assert!((rect("neg").x - (8.0 + 150.0)).abs() < 0.5, "{:?}", rect("neg"));
        assert!((rect("auto").x - (container_x + 100.0)).abs() < 0.5, "{:?}", rect("auto"));
        assert!((rect("auto").y - (8.0 + 100.0)).abs() < 0.5, "{:?}", rect("auto"));
    }

    #[test]
    fn pre_wrap_text_wraps_words_at_the_line_edge() {
        let text = "alpha ".repeat(40) + &"x".repeat(200);
        let html = format!(r#"<body style="margin:0"><pre style="white-space:pre-wrap;width:300px;margin:0">{text}</pre>"#);
        let doc = crate::html::parse(&html);
        let styles = crate::css::compute_styles_for_viewport(&doc, 800.0);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 800.0, &font);
        fn walk(node: &LayoutBox, out: &mut Vec<Rect>) {
            if node.text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                out.push(node.rect);
            }
            node.children.iter().for_each(|child| walk(child, out));
        }
        let mut words = Vec::new();
        walk(&tree, &mut words);
        assert!(words.len() > 40);
        for rect in words {
            assert!(rect.x + rect.width <= 300.5, "word overflows: {rect:?}");
        }
    }

    #[test]
    fn negative_margins_in_normal_flow() {
        let doc = crate::html::parse(
            r#"<body style="margin:0"><div style="padding:0 15px;width:300px">
              <div id="row" style="margin:0 -15px;height:10px"></div>
              <div id="a" style="height:20px;margin-bottom:10px"></div>
              <div id="b" style="height:20px;margin-top:-30px"></div>
              <div id="c" style="height:20px;margin-top:-5px"></div>
            </div></body>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 600.0, &font);
        let rect = |name: &str| {
            let node = (0..doc.nodes.len()).find(|&i| doc.attr(i, "id") == Some(name)).unwrap();
            find_node(&tree, node).unwrap().rect
        };
        assert!((rect("row").x - 0.0).abs() < 0.5 && (rect("row").width - 330.0).abs() < 0.5, "{:?}", rect("row"));
        // 10px and -30px collapse to -20px: b overlaps a.
        assert!((rect("b").y - (rect("a").y + 20.0 - 20.0)).abs() < 0.5, "{:?} {:?}", rect("a"), rect("b"));
        assert!((rect("c").y - (rect("b").y + 15.0)).abs() < 0.5, "{:?}", rect("c"));
    }

    #[test]
    fn grid_named_lines_negative_lines_and_auto_fill() {
        let doc = crate::html::parse(
            r#"<div style="width:600px">
            <div style="display:grid;grid-template-columns:[full-start] 100px [content-start] 1fr [content-end] 100px [full-end]">
              <p id="named" style="grid-column:content;margin:0">c</p>
              <p id="wide" style="grid-column:1 / -1;margin:0">w</p>
            </div>
            <div style="display:grid;grid-template-columns:repeat(auto-fill, minmax(150px, 1fr))">
              <p id="a" style="margin:0">a</p><p style="margin:0">b</p><p style="margin:0">c</p><p style="margin:0">d</p><p id="e" style="margin:0">e</p>
            </div>
            <div style="display:grid;grid-template-columns:repeat(auto-fit, minmax(100px, 1fr))">
              <p id="fit" style="margin:0">only</p>
            </div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 800.0, &font);
        let element = |id: &str| {
            (0..doc.nodes.len())
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let named = find_node(&tree, element("named")).unwrap();
        assert!((named.rect.width - 400.0).abs() < 0.5, "{:?}", named.rect);
        let wide = find_node(&tree, element("wide")).unwrap();
        assert!((wide.rect.width - 600.0).abs() < 0.5, "{:?}", wide.rect);
        // 600px fits four 150px columns: the fifth item wraps to row two.
        let a = find_node(&tree, element("a")).unwrap();
        let e = find_node(&tree, element("e")).unwrap();
        assert!((a.rect.width - 150.0).abs() < 0.5, "{:?}", a.rect);
        assert!((e.rect.x - a.rect.x).abs() < 0.5 && e.rect.y > a.rect.y);
        // auto-fit collapses to the one item, which takes the full width.
        let fit = find_node(&tree, element("fit")).unwrap();
        assert!((fit.rect.width - 600.0).abs() < 0.5, "{:?}", fit.rect);
    }

    #[test]
    fn tallest_wrapped_cell_sets_row_height() {
        let doc = crate::html::parse(
            "<table style='width:120px'><tr><td>this cell wraps across several lines</td><td>x</td></tr><tr><td>y</td><td>z</td></tr></table>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let rows = doc.elements_by_tag("tr");
        let first = find_node(&tree, rows[0]).unwrap();
        let second = find_node(&tree, rows[1]).unwrap();
        assert!(first.rect.height > second.rect.height);
        // Rows are separated by the default 2px border-spacing.
        assert!((second.rect.y - (first.rect.y + first.rect.height) - 2.0).abs() < 0.01);
    }

    #[test]
    fn table_sections_keep_their_layout_order() {
        let doc = crate::html::parse(
            "<table><thead><tr><th>head</th></tr></thead><tbody><tr><td>body</td></tr></tbody><tfoot><tr><td>foot</td></tr></tfoot></table>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let header = find_node(&tree, doc.elements_by_tag("thead")[0]).unwrap();
        let body = find_node(&tree, doc.elements_by_tag("tbody")[0]).unwrap();
        let footer = find_node(&tree, doc.elements_by_tag("tfoot")[0]).unwrap();
        assert!(header.rect.y < body.rect.y);
        assert!(body.rect.y < footer.rect.y);
        assert!(header.rect.height > 0.0 && body.rect.height > 0.0 && footer.rect.height > 0.0);
    }

    #[test]
    fn percentage_table_width_and_recovered_rows_stay_finite() {
        let doc = crate::html::parse(
            "<table style='width:50%'><tr><td style='width:50%'>alpha<td>beta<tr><td>gamma<td>delta</table>",
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let table = find_node(&tree, doc.elements_by_tag("table")[0]).unwrap();
        assert!(
            (table.rect.width - 192.0).abs() < 0.01,
            "expected 50% of the 384px body content width, got {}",
            table.rect.width
        );

        fn check(node: &LayoutBox) {
            assert!(node.rect.x.is_finite() && node.rect.x >= 0.0);
            assert!(node.rect.y.is_finite() && node.rect.y >= 0.0);
            assert!(node.rect.width.is_finite() && node.rect.width >= 0.0);
            assert!(node.rect.height.is_finite() && node.rect.height >= 0.0);
            for child in &node.children {
                check(child);
            }
        }
        check(&tree);
    }

    #[test]
    fn flex_row_places_items_in_document_order() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:300px"><div style="width:50px">a</div><div style="width:70px">b</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let a = find_node(&tree, divs[1]).unwrap();
        let b = find_node(&tree, divs[2]).unwrap();
        assert!(b.rect.x >= a.rect.x + a.rect.width - 0.01);
        assert_eq!(a.rect.width, 50.0);
        assert_eq!(b.rect.width, 70.0);
    }

    #[test]
    fn out_of_flow_children_do_not_consume_flex_or_grid_slots() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}</style><div id="flex" style="display:flex;width:100px;height:20px"><div id="f1" style="width:20px;height:10px"></div><div id="fa" style="position:absolute;left:70px;top:0;width:5px;height:5px"></div><div id="f2" style="width:20px;height:10px"></div></div><div id="grid" style="display:grid;width:100px;grid-template-columns:20px 20px;grid-template-rows:10px"><div id="g1" style="width:20px;height:10px"></div><div id="ga" style="position:absolute;left:70px;top:0;width:5px;height:5px"></div><div id="g2" style="width:20px;height:10px"></div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let by_id = |name: &str| {
            let id = doc
                .nodes
                .iter()
                .enumerate()
                .find_map(|(id, _)| (doc.attr(id, "id") == Some(name)).then_some(id))
                .unwrap();
            find_node(&tree, id).unwrap()
        };
        let f1 = by_id("f1");
        let f2 = by_id("f2");
        let g1 = by_id("g1");
        let g2 = by_id("g2");
        assert!((f2.rect.x - f1.rect.x - f1.rect.width).abs() < 0.01);
        assert!((g2.rect.x - g1.rect.x - 20.0).abs() < 0.01);
        assert!((g2.rect.y - g1.rect.y).abs() < 0.01);
    }

    #[test]
    fn flex_column_places_items_vertically() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;flex-direction:column"><div style="height:20px">a</div><div style="height:30px">b</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 300.0, &font);
        let divs = doc.elements_by_tag("div");
        let a = find_node(&tree, divs[1]).unwrap();
        let b = find_node(&tree, divs[2]).unwrap();
        assert!(b.rect.y >= a.rect.y + a.rect.height - 0.01);
        assert_eq!(a.rect.height, 20.0);
        assert_eq!(b.rect.height, 30.0);
    }

    #[test]
    fn text_directly_in_flex_and_grid_containers_is_laid_out() {
        let doc = crate::html::parse(
            r#"<div style="display:flex">Platform <span>x</span></div><div style="display:grid">Grid text</div><div style="display:flex;flex-direction:column">Column text</div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let mut texts = Vec::new();
        fn collect(node: &LayoutBox, out: &mut Vec<String>) {
            if let Some(text) = &node.text {
                out.push(text.clone());
            }
            node.children.iter().for_each(|c| collect(c, out));
        }
        collect(&tree, &mut texts);
        let all = texts.join(" ");
        for expected in ["Platform", "Grid", "Column"] {
            assert!(all.contains(expected), "{expected} missing from {all:?}");
        }
    }

    #[test]
    fn flex_grow_distributes_free_row_space() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:300px"><div style="flex-basis:50px;flex-grow:1">a</div><div style="flex-basis:50px;flex-grow:1">b</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        assert!((find_node(&tree, divs[1]).unwrap().rect.width - 150.0).abs() < 0.01);
        assert!((find_node(&tree, divs[2]).unwrap().rect.width - 150.0).abs() < 0.01);
    }

    #[test]
    fn flex_one_shorthand_grows_items_evenly() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:300px"><div style="flex:1">a</div><div style="flex:1">b</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        assert!((find_node(&tree, divs[1]).unwrap().rect.width - 150.0).abs() < 0.01);
        assert!((find_node(&tree, divs[2]).unwrap().rect.width - 150.0).abs() < 0.01);
    }

    #[test]
    fn flex_gap_justify_and_align_are_applied() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:200px;height:100px;gap:10px;justify-content:space-between;align-items:center"><div style="width:20px;height:20px">a</div><div style="width:20px;height:20px">b</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 300.0, &font);
        let divs = doc.elements_by_tag("div");
        let a = find_node(&tree, divs[1]).unwrap();
        let b = find_node(&tree, divs[2]).unwrap();
        assert!((b.rect.x - (a.rect.x + a.rect.width + 160.0)).abs() < 0.01);
        assert!((a.rect.y - 48.0).abs() < 0.01);
    }

    #[test]
    fn flex_space_evenly_distributes_items_and_wrapped_lines() {
        let doc = crate::html::parse(
            r#"
            <div id="justify" style="display:flex;width:100px;justify-content:space-evenly">
              <div style="width:20px;height:10px">a</div><div style="width:20px;height:10px">b</div>
            </div>
            <div id="align" style="display:flex;width:100px;height:100px;flex-wrap:wrap;align-content:space-evenly">
              <div style="width:100px;height:20px">a</div><div style="width:100px;height:20px">b</div><div style="width:100px;height:20px">c</div>
            </div>
            "#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 300.0, &font);
        let by_id = |id: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };

        let justify = find_node(&tree, by_id("justify")).unwrap();
        let justify_children = &justify.children;
        assert!((justify_children[0].rect.x - justify.rect.x - 20.0).abs() < 0.01);
        assert!((justify_children[1].rect.x - justify.rect.x - 60.0).abs() < 0.01);

        let align = find_node(&tree, by_id("align")).unwrap();
        assert!((align.children[0].rect.y - align.rect.y - 10.0).abs() < 0.01);
        assert!((align.children[1].rect.y - align.rect.y - 40.0).abs() < 0.01);
        assert!((align.children[2].rect.y - align.rect.y - 70.0).abs() < 0.01);
    }

    #[test]
    fn flex_wrap_collects_items_into_lines_and_keeps_source_order() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:200px;flex-wrap:wrap;gap:10px"><div style="width:80px;height:20px">a</div><div style="width:80px;height:20px">b</div><div style="width:80px;height:20px">c</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let container = find_node(&tree, divs[0]).unwrap();
        let a = find_node(&tree, divs[1]).unwrap();
        let b = find_node(&tree, divs[2]).unwrap();
        let c = find_node(&tree, divs[3]).unwrap();
        assert!((a.rect.y - b.rect.y).abs() < 0.01);
        assert!(b.rect.x > a.rect.x);
        assert!(c.rect.y > a.rect.y);
        assert!(container.rect.height >= c.rect.y + c.rect.height - container.rect.y);
    }

    #[test]
    fn flex_wrap_reverse_stacks_the_first_line_at_the_cross_end() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:200px;height:80px;flex-wrap:wrap-reverse;gap:10px"><div style="width:80px;height:20px">a</div><div style="width:80px;height:20px">b</div><div style="width:80px;height:20px">c</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let a = find_node(&tree, divs[1]).unwrap();
        let b = find_node(&tree, divs[2]).unwrap();
        let c = find_node(&tree, divs[3]).unwrap();
        assert!((a.rect.y - b.rect.y).abs() < 0.01);
        assert!(a.rect.y > c.rect.y);
    }

    #[test]
    fn align_content_centers_and_distributes_wrapped_lines() {
        let centered = crate::html::parse(
            r#"<div style="display:flex;width:200px;height:100px;flex-wrap:wrap;align-content:center"><div style="width:80px;height:20px">a</div><div style="width:80px;height:20px">b</div><div style="width:80px;height:20px">c</div></div>"#,
        );
        let styles = crate::css::compute_styles(&centered);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&centered, &styles, 400.0, &font);
        let divs = centered.elements_by_tag("div");
        let a = find_node(&tree, divs[1]).unwrap();
        let c = find_node(&tree, divs[3]).unwrap();
        assert!((a.rect.y - 38.0).abs() < 0.01);
        assert!((c.rect.y - 58.0).abs() < 0.01);

        let distributed = crate::html::parse(
            r#"<div style="display:flex;width:200px;height:100px;flex-wrap:wrap;align-content:space-between"><div style="width:80px;height:20px">a</div><div style="width:80px;height:20px">b</div><div style="width:80px;height:20px">c</div></div>"#,
        );
        let styles = crate::css::compute_styles(&distributed);
        let tree = layout_document(&distributed, &styles, 400.0, &font);
        let divs = distributed.elements_by_tag("div");
        let a = find_node(&tree, divs[1]).unwrap();
        let c = find_node(&tree, divs[3]).unwrap();
        assert!((a.rect.y - 8.0).abs() < 0.01);
        assert!((c.rect.y - 88.0).abs() < 0.01);
    }

    #[test]
    fn align_content_center_reverses_line_order_without_changing_item_order() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:200px;height:100px;flex-wrap:wrap-reverse;align-content:center"><div style="width:80px;height:20px">a</div><div style="width:80px;height:20px">b</div><div style="width:80px;height:20px">c</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let a = find_node(&tree, divs[1]).unwrap();
        let c = find_node(&tree, divs[3]).unwrap();
        assert!((a.rect.y - 58.0).abs() < 0.01);
        assert!((c.rect.y - 38.0).abs() < 0.01);
    }

    #[test]
    fn viewport_media_switches_between_wrapped_row_and_column_layout() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}.cards{display:flex;width:300px;flex-wrap:wrap;gap:10px}.card{width:140px;height:20px}@media (max-width: 500px){.cards{width:140px;flex-direction:column}}</style><div class="cards"><div class="card">a</div><div class="card">b</div><div class="card">c</div></div>"#,
        );
        let font = crate::paint::load_default_font().unwrap();
        let wide_styles = crate::css::compute_styles_for_viewport(&doc, 800.0);
        let narrow_styles = crate::css::compute_styles_for_viewport(&doc, 320.0);
        let wide = layout_document(&doc, &wide_styles, 800.0, &font);
        let narrow = layout_document(&doc, &narrow_styles, 320.0, &font);
        let cards = doc.elements_by_tag("div");
        let wide_first = find_node(&wide, cards[1]).unwrap();
        let wide_second = find_node(&wide, cards[2]).unwrap();
        let wide_third = find_node(&wide, cards[3]).unwrap();
        let narrow_first = find_node(&narrow, cards[1]).unwrap();
        let narrow_second = find_node(&narrow, cards[2]).unwrap();
        let narrow_third = find_node(&narrow, cards[3]).unwrap();
        assert!(wide_second.rect.x > wide_first.rect.x);
        assert!(wide_third.rect.y > wide_first.rect.y);
        assert!((narrow_first.rect.x - narrow_second.rect.x).abs() < 0.01);
        assert!(narrow_second.rect.y > narrow_first.rect.y);
        assert!(narrow_third.rect.y > narrow_second.rect.y);
    }

    #[test]
    fn column_flex_centers_item_on_horizontal_cross_axis() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;flex-direction:column;align-items:center;width:200px"><div style="width:40px;height:10px">a</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 300.0, &font);
        let divs = doc.elements_by_tag("div");
        let container = find_node(&tree, divs[0]).unwrap();
        let item = find_node(&tree, divs[1]).unwrap();
        assert!((item.rect.x - container.rect.x - 80.0).abs() < 0.01);
    }

    #[test]
    fn narrow_flex_container_never_makes_negative_widths() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:10px"><div style="width:100px">a</div><div style="width:100px">b</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 100.0, &font);
        fn check(node: &LayoutBox) {
            assert!(node.rect.width.is_finite() && node.rect.width >= 0.0);
            assert!(node.rect.height.is_finite() && node.rect.height >= 0.0);
            for child in &node.children {
                check(child);
            }
        }
        check(&tree);
    }

    #[test]
    fn centered_text_moves_as_a_line() {
        let doc = crate::html::parse("<p style=\"text-align:center;width:200px\">center</p>");
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let p = doc.elements_by_tag("p")[0];
        let paragraph = find_node(&tree, p).unwrap();
        let mut leaves = Vec::new();
        text_boxes(paragraph, &mut leaves);
        assert!(leaves[0].rect.x > paragraph.rect.x + 40.0);
    }

    #[test]
    fn text_indent_offsets_only_the_first_inline_line_and_resolves_percentages() {
        let doc = crate::html::parse(
            r#"<div id="pixels" style="width:180px;text-indent:20px">alpha beta<br>gamma</div><div id="percent" style="width:200px;text-indent:10%">delta</div><div id="center" style="width:200px;text-indent:20px;text-align:center">center</div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let by_id = |id: &str| {
            let node = doc
                .nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap();
            find_node(&tree, node).unwrap()
        };

        let pixels = by_id("pixels");
        let mut lines = Vec::new();
        text_boxes(pixels, &mut lines);
        let first_y = lines
            .iter()
            .filter(|line| line.text.is_some())
            .map(|line| line.rect.y)
            .min_by(f32::total_cmp)
            .unwrap();
        let second_y = lines
            .iter()
            .filter(|line| line.text.is_some() && line.rect.y > first_y)
            .map(|line| line.rect.y)
            .min_by(f32::total_cmp)
            .unwrap();
        let first_x = lines
            .iter()
            .filter(|line| line.text.is_some() && line.rect.y == first_y)
            .map(|line| line.rect.x)
            .min_by(f32::total_cmp)
            .unwrap();
        let second_x = lines
            .iter()
            .filter(|line| line.text.is_some() && line.rect.y == second_y)
            .map(|line| line.rect.x)
            .min_by(f32::total_cmp)
            .unwrap();
        assert!((first_x - pixels.rect.x - 20.0).abs() < 0.01);
        assert!((second_x - pixels.rect.x).abs() < 0.01);

        let percent = by_id("percent");
        let mut percent_text = Vec::new();
        text_boxes(percent, &mut percent_text);
        assert!((percent_text[0].rect.x - percent.rect.x - 20.0).abs() < 0.01);

        let centered = by_id("center");
        let mut centered_text = Vec::new();
        text_boxes(centered, &mut centered_text);
        let expected_x =
            centered.rect.x + 20.0 + (200.0 - 20.0 - centered_text[0].rect.width) * 0.5;
        assert!((centered_text[0].rect.x - expected_x).abs() < 0.01);
    }

    #[test]
    fn inherited_text_indent_does_not_create_an_empty_line_before_a_block_child() {
        let doc = crate::html::parse(
            r#"<div id="outer" style="width:180px;text-indent:20px;margin:0"><div id="inner" style="display:block;margin:0">nested</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let outer = find_node(&tree, divs[0]).unwrap();
        let inner = find_node(&tree, divs[1]).unwrap();
        assert_eq!(inner.rect.y, outer.rect.y);
        let mut text = Vec::new();
        text_boxes(inner, &mut text);
        assert!((text[0].rect.x - inner.rect.x - 20.0).abs() < 0.01);
    }

    #[test]
    fn percentage_block_width_uses_the_available_content_width() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}</style><div style="display:block;width:50%;height:1px"></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let div = find_node(&tree, doc.elements_by_tag("div")[0]).unwrap();
        assert_eq!(tree.rect.width, 400.0);
        assert_eq!(div.rect.width, 200.0);
    }

    #[test]
    fn auto_width_block_and_grid_boxes_fit_available_width_with_decorations() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}</style><div id="block" style="padding:10px;border-width:5px;border-style:solid"><div id="grid" style="display:grid;grid-template-columns:200px;padding:10px;border-width:5px;border-style:solid"><div id="item" style="padding:10px;border-width:5px;border-style:solid"></div></div></div><table id="table" style="padding:10px;border-width:5px;border-style:solid"><tr><td>cell</td></tr></table>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let by_id = |id: &str| {
            let node = doc
                .nodes
                .iter()
                .enumerate()
                .position(|(node_id, _)| doc.attr(node_id, "id") == Some(id))
                .unwrap();
            find_node(&tree, node).unwrap()
        };
        assert_eq!(by_id("block").rect.width, 400.0);
        assert_eq!(by_id("grid").rect.width, 370.0);
        assert_eq!(by_id("item").rect.width, 200.0);
        // An auto-width table shrinks to fit its content (CSS 2.1 §17.5.2).
        let table = by_id("table").rect.width;
        assert!(table > 30.0 && table < 100.0, "table width {table}");
    }

    #[test]
    fn table_width_attribute_and_fixed_columns_keep_their_size() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}td{padding:0}</style><table width="50%" cellspacing="0"><tr><td style="width:18px">a</td><td>title text</td></tr></table>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let table = find_node(&tree, doc.elements_by_tag("table")[0]).unwrap();
        assert!((table.rect.width - 200.0).abs() < 4.5, "table width {}", table.rect.width);
        let cells = doc.elements_by_tag("td");
        let fixed = find_node(&tree, cells[0]).unwrap();
        assert!(fixed.rect.width < 30.0, "fixed column grew to {}", fixed.rect.width);
    }

    #[test]
    fn percentage_widths_resolve_against_each_nested_parent() {
        let doc = crate::html::parse(
            r#"<div style="display:block;width:300px"><div style="display:block;width:50%"><div style="display:block;width:50%;height:1px"></div></div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let divs = doc.elements_by_tag("div");
        assert_eq!(find_node(&tree, divs[0]).unwrap().rect.width, 300.0);
        assert_eq!(find_node(&tree, divs[1]).unwrap().rect.width, 150.0);
        assert_eq!(find_node(&tree, divs[2]).unwrap().rect.width, 75.0);
    }

    #[test]
    fn percentage_width_scales_with_viewport_but_pixel_sibling_does_not() {
        let doc = crate::html::parse(
            r#"<style>body{margin:0}</style><div style="display:block;width:50%;height:1px"></div><div style="display:block;width:40px;height:1px"></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let divs = doc.elements_by_tag("div");
        let narrow = layout_document(&doc, &styles, 320.0, &font);
        let wide = layout_document(&doc, &styles, 800.0, &font);
        assert_eq!(find_node(&narrow, divs[0]).unwrap().rect.width, 160.0);
        assert_eq!(find_node(&wide, divs[0]).unwrap().rect.width, 400.0);
        assert_eq!(find_node(&narrow, divs[1]).unwrap().rect.width, 40.0);
        assert_eq!(find_node(&wide, divs[1]).unwrap().rect.width, 40.0);
    }

    #[test]
    fn row_flex_percentage_item_uses_flex_container_content_width() {
        let doc = crate::html::parse(
            r#"<div style="display:flex;width:300px"><div style="width:50%;flex-grow:0;flex-shrink:0;height:1px"></div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let divs = doc.elements_by_tag("div");
        assert_eq!(find_node(&tree, divs[1]).unwrap().rect.width, 150.0);
    }

    #[test]
    fn image_uses_intrinsic_size_and_preserves_ratio_for_one_css_dimension() {
        let doc = crate::html::parse(
            r#"<p><img src="natural.png"><img src="wide.png" style="width:60px"><img src="tall.png" style="height:30px"><img src="fixed.png" style="width:40px;height:20px"></p>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let mut images = ImageMap::new();
        for id in doc.elements_by_tag("img") {
            images.insert(
                id,
                Some(Arc::new(DecodedImage {
            density: 1.0,
                    width: 120,
                    height: 60,
                    rgba: vec![255; 120 * 60 * 4],
                })),
            );
        }
        let tree = layout_document_with_images(&doc, &styles, 400.0, &font, &images);
        let ids = doc.elements_by_tag("img");
        let natural = find_node(&tree, ids[0]).unwrap();
        let width_only = find_node(&tree, ids[1]).unwrap();
        let height_only = find_node(&tree, ids[2]).unwrap();
        let fixed = find_node(&tree, ids[3]).unwrap();
        assert_eq!((natural.rect.width, natural.rect.height), (120.0, 60.0));
        assert_eq!(
            (width_only.rect.width, width_only.rect.height),
            (60.0, 30.0)
        );
        assert_eq!(
            (height_only.rect.width, height_only.rect.height),
            (60.0, 30.0)
        );
        assert_eq!((fixed.rect.width, fixed.rect.height), (40.0, 20.0));
    }

    #[test]
    fn image_percentage_width_uses_parent_content_width() {
        let doc = crate::html::parse(
            r#"<div style="display:block;width:200px"><img src="x.png" style="width:50%"></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let id = doc.elements_by_tag("img")[0];
        let tree =
            layout_document_with_images(&doc, &styles, 400.0, &font, &test_images(id, 120, 60));
        let image = find_node(&tree, id).unwrap();
        assert_eq!((image.rect.width, image.rect.height), (100.0, 50.0));
    }

    #[test]
    fn oversized_inline_image_moves_to_a_new_line_and_alt_text_survives_failure() {
        let doc = crate::html::parse(
            r#"<p style="width:80px">before<img src="x.png" width="120" height="60">after<img src="missing.png" alt="unavailable image"></p>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let ids = doc.elements_by_tag("img");
        let tree =
            layout_document_with_images(&doc, &styles, 400.0, &font, &test_images(ids[0], 120, 60));
        let image = find_node(&tree, ids[0]).unwrap();
        let mut leaves = Vec::new();
        text_boxes(&tree, &mut leaves);
        let before = leaves
            .iter()
            .find(|leaf| leaf.text.as_deref() == Some("before"))
            .unwrap();
        let fallback = leaves
            .iter()
            .find(|leaf| {
                leaf.text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("unava"))
            })
            .unwrap();
        let all_text = leaves
            .iter()
            .filter_map(|leaf| leaf.text.as_deref())
            .collect::<String>();
        assert!(image.rect.y > before.rect.y);
        assert!(all_text.contains("unavailable"));
        assert!(fallback.rect.y > image.rect.y);
    }

    #[test]
    fn block_image_keeps_requested_size() {
        let doc =
            crate::html::parse(r#"<img src="x.png" style="display:block;width:60px;height:30px">"#);
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let id = doc.elements_by_tag("img")[0];
        let tree =
            layout_document_with_images(&doc, &styles, 400.0, &font, &test_images(id, 120, 60));
        let image = find_node(&tree, id).unwrap();
        assert_eq!((image.rect.width, image.rect.height), (60.0, 30.0));
    }

    #[test]
    fn box_sizing_width_and_height_include_padding_and_borders() {
        let doc = crate::html::parse(
            r#"<div id="border" style="box-sizing:border-box;width:100px;height:80px;padding:10px;border-width:5px;border-style:solid"></div><div id="content" style="box-sizing:content-box;width:100px;height:80px;padding:10px;border-width:5px;border-style:solid"></div><div id="minimum" style="box-sizing:border-box;width:100px;min-width:120px;padding:10px;border-width:5px;border-style:solid"></div><div id="maximum" style="box-sizing:border-box;width:160px;max-width:140px;padding:10px;border-width:5px;border-style:solid"></div><div id="floor" style="box-sizing:border-box;width:10px;padding:10px;border-width:2px;border-style:solid"></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let border = find_node(&tree, doc.elements_by_tag("div")[0]).unwrap();
        let content = find_node(&tree, doc.elements_by_tag("div")[1]).unwrap();
        let minimum = find_node(&tree, doc.elements_by_tag("div")[2]).unwrap();
        let maximum = find_node(&tree, doc.elements_by_tag("div")[3]).unwrap();
        let floor = find_node(&tree, doc.elements_by_tag("div")[4]).unwrap();
        assert_eq!((border.rect.width, border.rect.height), (100.0, 80.0));
        assert_eq!((content.rect.width, content.rect.height), (130.0, 110.0));
        assert_eq!(minimum.rect.width, 120.0);
        assert_eq!(maximum.rect.width, 140.0);
        assert_eq!(floor.rect.width, 24.0);
    }

    #[test]
    fn border_box_dimensions_work_in_flex_grid_and_native_controls() {
        let doc = crate::html::parse(
            r#"<div id="flex" style="display:flex;width:120px;height:60px;box-sizing:border-box;padding:10px;border-width:5px;border-style:solid"><div id="flex-child" style="flex:0 0 50px;height:30px;box-sizing:border-box;padding:5px;border-width:5px;border-style:solid"></div></div><div id="grid" style="display:grid;width:100px;box-sizing:border-box;padding:10px;border-width:5px;border-style:solid;grid-template-columns:100px"><div id="grid-child" style="width:50px;height:30px;box-sizing:border-box;padding:5px;border-width:5px;border-style:solid"></div></div><input id="control" style="box-sizing:border-box;width:100px;height:40px;padding:10px;border-width:5px;border-style:solid"><table id="table" style="box-sizing:border-box;width:180px;padding:10px;border-width:5px;border-style:solid"><tr><td>One</td><td>Two</td></tr></table>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let by_id = |id: &str| {
            let node = doc
                .nodes
                .iter()
                .enumerate()
                .position(|(node_id, _)| doc.attr(node_id, "id") == Some(id))
                .unwrap();
            find_node(&tree, node).unwrap()
        };
        assert_eq!(
            (by_id("flex").rect.width, by_id("flex").rect.height),
            (120.0, 60.0)
        );
        assert_eq!(
            (
                by_id("flex-child").rect.width,
                by_id("flex-child").rect.height
            ),
            (50.0, 30.0)
        );
        assert_eq!(by_id("grid").rect.width, 100.0);
        assert_eq!(by_id("grid-child").rect.width, 50.0);
        assert_eq!(by_id("table").rect.width, 180.0);
        assert_eq!(
            (by_id("control").rect.width, by_id("control").rect.height),
            (100.0, 40.0)
        );
    }

    #[test]
    fn border_box_image_width_preserves_intrinsic_aspect_ratio() {
        let doc = crate::html::parse(
            r#"<img src="box.png" style="box-sizing:border-box;width:100px;padding:10px;border-width:5px;border-style:solid">"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let id = doc.elements_by_tag("img")[0];
        let tree =
            layout_document_with_images(&doc, &styles, 300.0, &font, &test_images(id, 120, 60));
        let image = find_node(&tree, id).unwrap();
        assert_eq!((image.rect.width, image.rect.height), (100.0, 65.0));
    }

    #[test]
    fn border_box_image_attributes_include_padding_and_borders() {
        let doc = crate::html::parse(
            r#"<img src="box.png" width="100" height="50" style="box-sizing:border-box;padding:10px;border-width:5px;border-style:solid">"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let id = doc.elements_by_tag("img")[0];
        let tree =
            layout_document_with_images(&doc, &styles, 300.0, &font, &test_images(id, 120, 60));
        let image = find_node(&tree, id).unwrap();
        assert_eq!((image.rect.width, image.rect.height), (100.0, 50.0));
    }

    #[test]
    fn image_min_max_width_constraints_preserve_intrinsic_ratio() {
        let doc = crate::html::parse(
            r#"<p><img src="max.png" style="max-width:60px"><img src="min.png" style="min-width:150px"><img src="both.png" style="width:40px;min-width:70px"></p>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let ids = doc.elements_by_tag("img");
        let mut images = ImageMap::new();
        for &id in &ids {
            images.insert(
                id,
                Some(Arc::new(DecodedImage {
            density: 1.0,
                    width: 120,
                    height: 60,
                    rgba: vec![255; 120 * 60 * 4],
                })),
            );
        }
        let tree = layout_document_with_images(&doc, &styles, 500.0, &font, &images);
        let max_width = find_node(&tree, ids[0]).unwrap();
        let min_width = find_node(&tree, ids[1]).unwrap();
        let constrained_width = find_node(&tree, ids[2]).unwrap();
        assert_eq!((max_width.rect.width, max_width.rect.height), (60.0, 30.0));
        assert_eq!((min_width.rect.width, min_width.rect.height), (150.0, 75.0));
        assert_eq!(
            (constrained_width.rect.width, constrained_width.rect.height),
            (70.0, 35.0)
        );
    }

    #[test]
    fn malformed_and_extreme_widths_keep_geometry_finite_and_nonnegative() {
        let doc = crate::html::parse(
            r#"<div style="display:block;width:1e30%"><div style="display:block;width:NaN%"><div style="display:block;width:-10px;height:1px"></div></div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        fn check(node: &LayoutBox) {
            assert!(node.rect.x.is_finite() && node.rect.x >= 0.0);
            assert!(node.rect.y.is_finite() && node.rect.y >= 0.0);
            assert!(node.rect.width.is_finite() && node.rect.width >= 0.0);
            assert!(node.rect.height.is_finite() && node.rect.height >= 0.0);
            for child in &node.children {
                check(child);
            }
        }
        check(&tree);
    }

    #[test]
    fn native_controls_have_atomic_geometry_and_visible_content() {
        let doc = crate::html::parse(
            r#"<input type="text" value="hello"><input type="search" placeholder="find"><button disabled>Go</button><input type="checkbox" checked><input type="radio" disabled>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 500.0, &font);
        let inputs = doc.elements_by_tag("input");
        let button = doc.elements_by_tag("button")[0];
        let first = find_node(&tree, inputs[0]).unwrap();
        let second = find_node(&tree, inputs[1]).unwrap();
        let button = find_node(&tree, button).unwrap();
        let checkbox = find_node(&tree, inputs[2]).unwrap();
        let radio = find_node(&tree, inputs[3]).unwrap();
        assert_eq!(
            first.control,
            Some(ControlKind::TextInput { disabled: false })
        );
        assert_eq!(first.text.as_deref(), Some("hello"));
        assert_eq!(second.text.as_deref(), Some("find"));
        assert_eq!(button.control, Some(ControlKind::Button { disabled: true }));
        assert_eq!(button.text.as_deref(), Some("Go"));
        assert!(first.rect.width >= 180.0 && first.rect.height >= 22.0);
        assert!(button.rect.width >= 72.0 && button.rect.height >= 24.0);
        assert_eq!(
            checkbox.control,
            Some(ControlKind::Checkbox {
                disabled: false,
                checked: true
            })
        );
        assert_eq!(
            radio.control,
            Some(ControlKind::Radio {
                disabled: true,
                checked: false
            })
        );
        assert_eq!(checkbox.text, None);
        assert_eq!(radio.text, None);
        assert_eq!((checkbox.rect.width, checkbox.rect.height), (16.0, 16.0));
        assert_eq!((radio.rect.width, radio.rect.height), (16.0, 16.0));
    }

    #[test]
    fn native_control_disabledness_inherits_from_fieldset_except_first_legend() {
        let doc = crate::html::parse(
            r#"<fieldset disabled><legend><input id="legend"></legend><input id="outside"></fieldset>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let id = |name: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(name)).then_some(node))
                .unwrap()
        };
        let legend = find_node(&tree, id("legend")).unwrap();
        let outside = find_node(&tree, id("outside")).unwrap();

        assert_eq!(
            legend.control,
            Some(ControlKind::TextInput { disabled: false })
        );
        assert_eq!(
            outside.control,
            Some(ControlKind::TextInput { disabled: true })
        );
    }

    #[test]
    fn grid_fr_tracks_gap_and_auto_placement_form_rows() {
        let doc = crate::html::parse(
            r#"<div id="grid" style="display:grid;width:300px;grid-template-columns:repeat(3,minmax(0,1fr));gap:10px"><div style="height:20px">A</div><div style="height:20px">B</div><div style="height:20px">C</div><div style="height:20px">D</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let grid = find_node(&tree, divs[0]).unwrap();
        let first = find_node(&tree, divs[1]).unwrap();
        let second = find_node(&tree, divs[2]).unwrap();
        let third = find_node(&tree, divs[3]).unwrap();
        let fourth = find_node(&tree, divs[4]).unwrap();
        let expected_track = (300.0 - 20.0) / 3.0;
        assert!((first.rect.width - expected_track).abs() < 0.01);
        assert!((second.rect.x - first.rect.x - expected_track - 10.0).abs() < 0.01);
        assert!((third.rect.x - second.rect.x - expected_track - 10.0).abs() < 0.01);
        assert!((fourth.rect.x - first.rect.x).abs() < 0.01);
        assert!((fourth.rect.y - first.rect.y - 30.0).abs() < 0.01);
        assert!((grid.rect.height - 50.0).abs() < 0.01);
    }

    #[test]
    fn grid_explicit_line_placement_spans_columns_and_positions_rows() {
        let doc = crate::html::parse(
            r#"<div style="display:grid;width:300px;grid-template-columns:100px 1fr;grid-template-rows:40px 30px;gap:10px"><div style="grid-column:1 / 3;grid-row:1 / 2;height:20px">wide</div><div style="grid-column:2;grid-row:2">right</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let wide = find_node(&tree, divs[1]).unwrap();
        let right = find_node(&tree, divs[2]).unwrap();
        assert!((wide.rect.width - 300.0).abs() < 0.01);
        assert!((right.rect.x - wide.rect.x - 110.0).abs() < 0.01);
        assert!((right.rect.y - wide.rect.y - 50.0).abs() < 0.01);
    }

    #[test]
    fn grid_column_auto_flow_advances_down_before_adding_columns() {
        let doc = crate::html::parse(
            r#"<div style="display:grid;grid-template-rows:repeat(2,20px);grid-auto-columns:50px;grid-auto-flow:column;gap:5px"><div style="height:10px">A</div><div style="height:10px">B</div><div style="height:10px">C</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let first = find_node(&tree, divs[1]).unwrap();
        let second = find_node(&tree, divs[2]).unwrap();
        let third = find_node(&tree, divs[3]).unwrap();
        assert!(second.rect.y > first.rect.y);
        assert!(third.rect.x > first.rect.x);
        assert!((third.rect.y - first.rect.y).abs() < 0.01);
    }

    #[test]
    fn grid_track_alignment_and_item_alignment_are_applied() {
        let doc = crate::html::parse(
            r#"<div style="display:grid;width:300px;height:100px;grid-template-columns:100px;grid-template-rows:40px;justify-content:center;align-content:center;justify-items:center;align-items:center"><div style="width:40px;height:10px">x</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let grid = find_node(&tree, divs[0]).unwrap();
        let item = find_node(&tree, divs[1]).unwrap();
        assert!((item.rect.x - grid.rect.x - 130.0).abs() < 0.01);
        assert!(
            // Row is centered at 30px; the 10px-tall item is centered in the
            // 40px row (its taller text overflows): 30 + 15.
            (item.rect.y - grid.rect.y - 45.0).abs() < 0.01,
            "grid y={}, item y={}, item height={}, grid height={}",
            grid.rect.y,
            item.rect.y,
            item.rect.height,
            grid.rect.height
        );
    }

    #[test]
    fn grid_space_evenly_distributes_track_offsets_on_both_axes() {
        let doc = crate::html::parse(
            r#"<div id="grid" style="display:grid;width:100px;height:100px;grid-template-columns:20px 20px;grid-template-rows:20px 20px;justify-content:space-evenly;align-content:space-evenly"><div id="first" style="grid-column:1;grid-row:1;width:20px;height:10px">a</div><div id="second" style="grid-column:2;grid-row:2;width:20px;height:10px">b</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 300.0, &font);
        let by_id = |id: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };
        let grid = find_node(&tree, by_id("grid")).unwrap();
        let first = find_node(&tree, by_id("first")).unwrap();
        let second = find_node(&tree, by_id("second")).unwrap();
        assert!((first.rect.x - grid.rect.x - 20.0).abs() < 0.01);
        assert!((first.rect.y - grid.rect.y - 20.0).abs() < 0.01);
        assert!((second.rect.x - grid.rect.x - 60.0).abs() < 0.01);
        assert!((second.rect.y - grid.rect.y - 60.0).abs() < 0.01);
    }

    #[test]
    fn grid_definite_end_line_with_span_resolves_start_for_rows_and_columns() {
        let doc = crate::html::parse(
            r#"<div style="display:grid;width:200px;grid-template-columns:100px 100px;grid-template-rows:50px 50px"><div style="grid-column:1;grid-row:1;height:10px"></div><div style="grid-column:span 2 / 3;grid-row:1;height:10px"></div></div><div style="display:grid;width:100px;grid-template-columns:100px;grid-template-rows:50px 50px"><div style="grid-row:1;grid-column:1;height:10px"></div><div style="grid-row:span 2 / 3;grid-column:1"></div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let first_column_item = find_node(&tree, divs[1]).unwrap();
        let end_placed_column_item = find_node(&tree, divs[2]).unwrap();
        let first_row_item = find_node(&tree, divs[4]).unwrap();
        let end_placed_row_item = find_node(&tree, divs[5]).unwrap();
        assert!((first_column_item.rect.x - end_placed_column_item.rect.x).abs() < 0.01);
        assert!(end_placed_column_item.rect.width > first_column_item.rect.width);
        assert!((first_row_item.rect.y - end_placed_row_item.rect.y).abs() < 0.01);
        assert!(end_placed_row_item.rect.height > first_row_item.rect.height);
    }

    #[test]
    fn grid_center_and_end_align_auto_width_text_items() {
        let doc = crate::html::parse(
            r#"<div style="display:grid;width:200px;grid-template-columns:200px;justify-items:center"><div>short text</div></div><div style="display:grid;width:200px;grid-template-columns:200px;justify-items:end"><div>short text</div></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let divs = doc.elements_by_tag("div");
        let center_grid = find_node(&tree, divs[0]).unwrap();
        let centered = find_node(&tree, divs[1]).unwrap();
        let end_grid = find_node(&tree, divs[2]).unwrap();
        let ended = find_node(&tree, divs[3]).unwrap();
        assert!(centered.rect.width < 200.0);
        assert!(ended.rect.width < 200.0);
        assert!(
            (centered.rect.x - center_grid.rect.x - (200.0 - centered.rect.width) * 0.5).abs()
                < 0.01
        );
        assert!((ended.rect.x - end_grid.rect.x - (200.0 - ended.rect.width)).abs() < 0.01);
    }

    #[test]
    fn grid_drops_auto_items_after_the_implicit_track_bound_without_overlapping() {
        let mut markup = String::from(
            "<div style=\"display:grid;grid-template-columns:10px;grid-auto-rows:10px\">",
        );
        for _ in 0..=MAX_GRID_TRACKS {
            markup.push_str("<span>x</span>");
        }
        markup.push_str("</div>");
        let doc = crate::html::parse(&markup);
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let items = doc.elements_by_tag("span");
        assert_eq!(items.len(), MAX_GRID_TRACKS + 1);
        assert!(find_node(&tree, items[0]).is_some());
        assert!(find_node(&tree, items[MAX_GRID_TRACKS]).is_none());
    }

    #[test]
    fn grid_end_line_numbers_clamp_before_bounded_track_arithmetic() {
        let placement = GridPlacement {
            start: None,
            end: Some(i32::MAX),
            span: 1,
        };
        assert_eq!(
            grid_axis_placement(&placement, 0),
            (Some(MAX_GRID_TRACKS - 1), 1)
        );

        let doc = crate::html::parse(
            r#"<div style="display:grid;grid-template-columns:10px;grid-template-rows:10px"><span style="grid-row-end:2147483647;grid-column-end:2147483647">x</span></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 100.0, &font);
        let span = doc.elements_by_tag("span")[0];
        assert!(find_node(&tree, span).is_some());
    }

    #[test]
    fn responsive_width_constraints_center_blocks_and_apply_to_layout_containers() {
        let doc = crate::html::parse(
            r#"<div id="limited" style="width:90%;max-width:200px;margin:0 auto;height:10px"></div><div id="min-wins" style="width:20px;min-width:80px;max-width:50px;height:10px"></div><div id="flex" style="display:flex;width:90%;max-width:180px;height:20px"><span style="width:10px">x</span></div><div id="grid" style="display:grid;width:90%;max-width:160px;grid-template-columns:1fr;height:20px"><span>g</span></div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 600.0, &font);
        let node_by_id = |id: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };
        let body = find_node(&tree, doc.elements_by_tag("body")[0]).unwrap();
        let limited = find_node(&tree, node_by_id("limited")).unwrap();
        let min_wins = find_node(&tree, node_by_id("min-wins")).unwrap();
        let flex = find_node(&tree, node_by_id("flex")).unwrap();
        let grid = find_node(&tree, node_by_id("grid")).unwrap();

        assert!((limited.rect.width - 200.0).abs() < 0.01);
        assert!(
            (limited.rect.x - body.rect.x - (body.rect.width - limited.rect.width) * 0.5).abs()
                < 0.01
        );
        assert!((min_wins.rect.width - 80.0).abs() < 0.01);
        assert!((flex.rect.width - 180.0).abs() < 0.01);
        assert!((grid.rect.width - 160.0).abs() < 0.01);
    }

    #[test]
    fn relative_position_offsets_visual_subtree_without_changing_flow() {
        let base_doc = crate::html::parse(
            r#"<div id="outer" style="width:200px;height:100px">
                <div id="before" style="height:10px"></div>
                <div id="target" style="height:20px"><span id="child">x</span></div>
                <div id="after" style="height:10px"></div>
            </div>"#,
        );
        let positioned_doc = crate::html::parse(
            r#"<div id="outer" style="width:200px;height:100px">
                <div id="before" style="height:10px"></div>
                <div id="target" style="height:20px;position:relative;top:12px;bottom:40px;left:15px;right:50px"><span id="child">x</span></div>
                <div id="after" style="height:10px"></div>
            </div>"#,
        );
        let font = crate::paint::load_default_font().unwrap();
        let base_tree = layout_document(
            &base_doc,
            &crate::css::compute_styles(&base_doc),
            400.0,
            &font,
        );
        let positioned_tree = layout_document(
            &positioned_doc,
            &crate::css::compute_styles(&positioned_doc),
            400.0,
            &font,
        );
        let id = |doc: &Document, name: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(name)).then_some(node))
                .unwrap()
        };
        let base_target = find_node(&base_tree, id(&base_doc, "target")).unwrap();
        let target = find_node(&positioned_tree, id(&positioned_doc, "target")).unwrap();
        let base_child = find_node(&base_tree, id(&base_doc, "child")).unwrap();
        let child = find_node(&positioned_tree, id(&positioned_doc, "child")).unwrap();
        let base_after = find_node(&base_tree, id(&base_doc, "after")).unwrap();
        let after = find_node(&positioned_tree, id(&positioned_doc, "after")).unwrap();

        assert_eq!(target.rect.x, base_target.rect.x + 15.0);
        assert_eq!(target.rect.y, base_target.rect.y + 12.0);
        assert_eq!(child.rect.x, base_child.rect.x + 15.0);
        assert_eq!(child.rect.y, base_child.rect.y + 12.0);
        assert_eq!(target.rect.width, base_target.rect.width);
        assert_eq!(target.rect.height, base_target.rect.height);
        assert_eq!(after.rect.x, base_after.rect.x);
        assert_eq!(after.rect.y, base_after.rect.y);
        assert_eq!(positioned_tree.rect.height, base_tree.rect.height);
    }

    #[test]
    fn relative_position_percentages_and_end_insets_resolve_against_parent_box() {
        let doc = crate::html::parse(
            r#"<div id="outer" style="width:200px;height:100px">
                <div id="percent" style="height:10px;position:relative;top:10%;left:25%"></div>
                <div id="end" style="height:10px;position:relative;right:5px;bottom:4px"></div>
            </div>"#,
        );
        let baseline_doc = crate::html::parse(
            r#"<div id="outer" style="width:200px;height:100px">
                <div id="percent" style="height:10px"></div>
                <div id="end" style="height:10px"></div>
            </div>"#,
        );
        let styles = crate::css::compute_styles(&doc);
        let font = crate::paint::load_default_font().unwrap();
        let tree = layout_document(&doc, &styles, 400.0, &font);
        let baseline_styles = crate::css::compute_styles(&baseline_doc);
        let baseline_tree = layout_document(&baseline_doc, &baseline_styles, 400.0, &font);
        let id = |doc: &Document, name: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(name)).then_some(node))
                .unwrap()
        };
        let percent = find_node(&tree, id(&doc, "percent")).unwrap();
        let baseline_percent = find_node(&baseline_tree, id(&baseline_doc, "percent")).unwrap();
        let end = find_node(&tree, id(&doc, "end")).unwrap();
        let baseline_end = find_node(&baseline_tree, id(&baseline_doc, "end")).unwrap();
        assert!((percent.rect.x - baseline_percent.rect.x - 50.0).abs() < 0.01);
        assert!((percent.rect.y - baseline_percent.rect.y - 10.0).abs() < 0.01);
        assert!((end.rect.x - baseline_end.rect.x + 5.0).abs() < 0.01);
        assert!((end.rect.y - baseline_end.rect.y + 4.0).abs() < 0.01);
    }

    #[test]
    fn visibility_hidden_preserves_layout_geometry() {
        let hidden_doc = crate::html::parse(
            "<div id='before' style='height:20px;visibility:hidden'>hidden</div><div id='after' style='height:10px'>after</div>",
        );
        let visible_doc = crate::html::parse(
            "<div id='before' style='height:20px;visibility:visible'>visible</div><div id='after' style='height:10px'>after</div>",
        );
        let hidden_styles = crate::css::compute_styles(&hidden_doc);
        let visible_styles = crate::css::compute_styles(&visible_doc);
        let font = crate::paint::load_default_font().unwrap();
        let hidden_tree = layout_document(&hidden_doc, &hidden_styles, 400.0, &font);
        let visible_tree = layout_document(&visible_doc, &visible_styles, 400.0, &font);
        let node_by_id = |doc: &Document, id: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };
        let hidden_before = find_node(&hidden_tree, node_by_id(&hidden_doc, "before")).unwrap();
        let visible_before = find_node(&visible_tree, node_by_id(&visible_doc, "before")).unwrap();
        let hidden_after = find_node(&hidden_tree, node_by_id(&hidden_doc, "after")).unwrap();
        let visible_after = find_node(&visible_tree, node_by_id(&visible_doc, "after")).unwrap();

        assert_eq!(
            hidden_before.style.visibility,
            crate::model::Visibility::Hidden
        );
        assert_eq!(hidden_before.rect.height, visible_before.rect.height);
        assert_eq!(hidden_after.rect.y, visible_after.rect.y);
    }
}

/// Lay out a document using a small, deterministic block/inline flow algorithm.
#[cfg_attr(not(test), allow(dead_code))]
pub fn layout_document(
    doc: &Document,
    styles: &[ComputedStyle],
    viewport_width: f32,
    font: &FontBook,
) -> LayoutBox {
    layout_document_with_images(doc, styles, viewport_width, font, &ImageMap::new())
}

/// A copy of the document with every `display: contents` element replaced
/// by its children (node ids, and so styles, are unchanged), or None when
/// no element uses it.
fn flatten_display_contents(doc: &Document, styles: &[ComputedStyle]) -> Option<Document> {
    let is_contents = |id: NodeId| {
        styles.get(id).is_some_and(|s| s.display_contents)
            && matches!(doc.nodes.get(id).map(|n| &n.kind), Some(NodeKind::Element { .. }))
    };
    if !(0..doc.nodes.len()).any(is_contents) {
        return None;
    }
    let mut flat = doc.clone();
    // Children lists are rebuilt from the original tree, so nested contents
    // elements splice recursively.
    fn expanded(doc: &Document, id: NodeId, is_contents: &dyn Fn(NodeId) -> bool, out: &mut Vec<NodeId>, depth: usize) {
        for &child in &doc.nodes[id].children {
            if depth < 64 && is_contents(child) {
                expanded(doc, child, is_contents, out, depth + 1);
            } else {
                out.push(child);
            }
        }
    }
    for id in 0..doc.nodes.len() {
        if is_contents(id) {
            continue;
        }
        if doc.nodes[id].children.iter().any(|&c| is_contents(c)) {
            let mut children = Vec::new();
            expanded(doc, id, &is_contents, &mut children, 0);
            for &child in &children {
                flat.nodes[child].parent = Some(id);
            }
            flat.nodes[id].children = children;
        }
    }
    Some(flat)
}

/// Text directly inside a flex or grid container forms an anonymous item.
/// Returns a copy of the document where each such run is wrapped in a new
/// anonymous block element (ids past the original nodes, with the text's
/// inherited style, blockified), or None when there is nothing to wrap.
/// The text nodes keep their ids.
fn wrap_flex_grid_text(doc: &Document, styles: &[ComputedStyle]) -> Option<(Document, Vec<ComputedStyle>)> {
    let is_container = |id: NodeId| {
        matches!(doc.nodes.get(id).map(|n| &n.kind), Some(NodeKind::Element { .. }))
            && styles.get(id).is_some_and(|s| {
                matches!(s.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
            })
    };
    let is_text_run = |id: NodeId| {
        matches!(doc.nodes.get(id).map(|n| &n.kind), Some(NodeKind::Text(text)) if !text.trim().is_empty())
    };
    let targets: Vec<NodeId> = (0..doc.nodes.len())
        .filter(|&id| is_container(id) && doc.nodes[id].children.iter().any(|&c| is_text_run(c)))
        .collect();
    if targets.is_empty() {
        return None;
    }
    let mut flat = doc.clone();
    let mut new_styles = styles.to_vec();
    new_styles.resize(doc.nodes.len(), ComputedStyle::initial());
    for container in targets {
        let children = doc.nodes[container].children.clone();
        let mut rebuilt = Vec::with_capacity(children.len());
        for child in children {
            if !is_text_run(child) {
                rebuilt.push(child);
                continue;
            }
            let wrapper = flat.create(NodeKind::Element { tag: "kiln-anonymous".into() }, Vec::new());
            let mut style = new_styles.get(child).cloned().unwrap_or_else(ComputedStyle::initial);
            style.display = Display::Block;
            new_styles.resize(wrapper, ComputedStyle::initial());
            new_styles.push(style);
            flat.nodes[wrapper].parent = Some(container);
            flat.nodes[wrapper].children = vec![child];
            flat.nodes[child].parent = Some(wrapper);
            rebuilt.push(wrapper);
        }
        flat.nodes[container].children = rebuilt;
    }
    Some((flat, new_styles))
}

/// Lay out a document, treating supported `<img>` nodes as atomic replaced boxes.
pub fn layout_document_with_images(
    doc: &Document,
    styles: &[ComputedStyle],
    viewport_width: f32,
    font: &FontBook,
    images: &ImageMap,
) -> LayoutBox {
    MEASURE_CACHE.with(|cache| cache.borrow_mut().clear());
    let flattened = flatten_display_contents(doc, styles);
    let doc = flattened.as_ref().unwrap_or(doc);
    let anonymous = wrap_flex_grid_text(doc, styles);
    let (doc, styles) = match &anonymous {
        Some((doc, styles)) => (doc, styles.as_slice()),
        None => (doc, styles),
    };
    let width = viewport_width.max(0.0);
    let page_margin = 0.0;
    let root_style = styles
        .get(doc.root)
        .cloned()
        .unwrap_or_else(ComputedStyle::initial);
    let content_width = (width - page_margin * 2.0).max(0.0);
    let mut flow = Flow {
        doc,
        styles,
        images,
        font,
        x: page_margin,
        y: page_margin,
        line_start: page_margin,
        right: page_margin + content_width,
        line_height: 0.0,
        pending_collapsible_space: false,
        floats: Vec::new(),
        base_start: page_margin,
        base_right: page_margin + content_width,
    };
    let mut children = Vec::new();
    for child in doc
        .nodes
        .get(doc.root)
        .map(|n| n.children.clone())
        .unwrap_or_default()
    {
        if flow.style(child).display == Display::None {
            continue;
        }
        if is_out_of_flow(flow.style(child).position) {
            children.push(flow.out_of_flow_node(child, None, content_width));
            continue;
        }
        let block = flow.is_block_level(child);
        if block {
            flow.finish_line();
            let b = flow.block_node(child, None, content_width);
            flow.y = b.rect.y + b.rect.height + flow.style(child).margin[2].max(0.0);
            flow.x = page_margin;
            children.push(b);
        } else {
            children.push(flow.inline_node(child, None, &root_style));
        }
    }
    flow.finish_line();
    let height = (flow.y + page_margin).max(page_margin * 2.0);
    let mut root = LayoutBox {
        node: doc.root,
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        },
        style: root_style,
        text: None,
        control: None,
        link: None,
        children,
    };
    // The initial containing block has the viewport's dimensions, not the
    // document's, so `top: 24%` on an absolute element means 24% of the
    // window height.
    let viewport_height = crate::css::viewport_size().1;
    let viewport = Rect {
        x: 0.0,
        y: 0.0,
        width,
        height: if viewport_height.is_finite() && viewport_height > 0.0 {
            viewport_height
        } else {
            height
        },
    };
    apply_positions(&mut root, viewport, viewport, viewport);
    root
}

fn inline_has_box_decoration(style: &ComputedStyle) -> bool {
    style.background.is_some()
        || style.background_gradient.is_some()
        || style.border_width.iter().any(|w| *w > 0.0)
        || style.padding.iter().any(|p| *p > 0.0)
}

fn collect_inline_leaves(node: &LayoutBox, out: &mut Vec<Rect>) {
    let atomic = node.text.is_some()
        || node.control.is_some()
        || matches!(node.style.display, Display::InlineBlock | Display::InlineFlex)
        || (node.children.is_empty() && node.rect.width > 0.0);
    if atomic && node.style.float == Float::None {
        out.push(node.rect);
        return;
    }
    for child in &node.children {
        if !is_out_of_flow(child.style.position) && child.style.float == Float::None {
            collect_inline_leaves(child, out);
        }
    }
}

/// Size a decorated inline box to its content plus padding and border. An inline
/// box that wraps across lines has no single rectangle, so its background and
/// border are dropped rather than painted over the lines it spans.
fn fit_inline_box(node: &mut LayoutBox, start_x: f32, start_y: f32, line_height: f32) {
    let style = &node.style;
    let pad_l = style.padding[3].max(0.0) + style.border_width[3].max(0.0);
    let pad_r = style.padding[1].max(0.0) + style.border_width[1].max(0.0);
    let pad_t = style.padding[0].max(0.0) + style.border_width[0].max(0.0);
    let pad_b = style.padding[2].max(0.0) + style.border_width[2].max(0.0);
    let mut leaves = Vec::new();
    for child in &node.children {
        collect_inline_leaves(child, &mut leaves);
    }
    if leaves.is_empty() {
        let x = start_x + style.margin[3].max(0.0);
        node.rect = Rect { x, y: start_y - pad_t, width: pad_l + pad_r, height: line_height + pad_t + pad_b };
        return;
    }
    let first_y = leaves[0].y;
    let single_line = leaves.iter().all(|r| (r.y - first_y).abs() < 0.5);
    let min_x = leaves.iter().map(|r| r.x).fold(f32::INFINITY, f32::min);
    let max_x = leaves.iter().map(|r| r.x + r.width).fold(f32::NEG_INFINITY, f32::max);
    let min_y = leaves.iter().map(|r| r.y).fold(f32::INFINITY, f32::min);
    let max_y = leaves.iter().map(|r| r.y + r.height).fold(f32::NEG_INFINITY, f32::max);
    if single_line {
        node.rect = Rect {
            x: min_x - pad_l,
            y: min_y - pad_t,
            width: (max_x - min_x) + pad_l + pad_r,
            height: (max_y - min_y) + pad_t + pad_b,
        };
    } else {
        node.rect = Rect { x: min_x, y: min_y, width: (max_x - min_x).max(0.0), height: (max_y - min_y).max(0.0) };
        node.style.background = None;
        node.style.background_gradient = None;
        node.style.border_width = [0.0; 4];
    }
}

fn html_dimension(doc: &Document, id: NodeId, name: &str) -> Option<f32> {
    let value = doc.attr(id, name)?.trim().parse::<u32>().ok()?;
    Some((value as f32).min(MAX_GEOMETRY))
}

#[allow(dead_code)]
fn _text_align_is_supported(_align: TextAlign) {}
