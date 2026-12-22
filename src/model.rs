use std::fmt;

pub type NodeId = usize;
pub const MAX_NATIVE_CONTROL_VALUE_BYTES: usize = 4096;
pub const MAX_SELECT_OPTIONS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Element { tag: String },
    Text(String),
    Comment(String),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub attrs: Vec<(String, String)>,
    /// Live value for controls whose current value is not represented by an HTML attribute.
    pub live_value: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub nodes: Vec<Node>,
    pub root: NodeId,
    pub focused_element: Option<NodeId>,
}

impl Document {
    pub fn new() -> Self {
        Self {
            nodes: vec![Node {
                kind: NodeKind::Document,
                parent: None,
                children: Vec::new(),
                attrs: Vec::new(),
                live_value: None,
            }],
            root: 0,
            focused_element: None,
        }
    }

    pub fn create(&mut self, kind: NodeKind, attrs: Vec<(String, String)>) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(Node {
            kind,
            parent: None,
            children: Vec::new(),
            attrs,
            live_value: None,
        });
        id
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        if parent >= self.nodes.len() || child >= self.nodes.len() || parent == child {
            return;
        }
        let mut ancestor = Some(parent);
        for _ in 0..=self.nodes.len() {
            let Some(id) = ancestor else {
                break;
            };
            if id == child {
                return;
            }
            ancestor = self.nodes.get(id).and_then(|node| node.parent);
        }
        if ancestor.is_some() {
            return;
        }
        if let Some(old_parent) = self.nodes[child].parent {
            let Some(node) = self.nodes.get_mut(old_parent) else {
                return;
            };
            node.children.retain(|&id| id != child);
        }
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
    }

    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { tag } => Some(tag),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.nodes
            .get(id)?
            .attrs
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Update the focused element if it is an element in this document.
    pub fn set_focused_element(&mut self, id: Option<NodeId>) -> bool {
        let focused_element = id.filter(|&candidate| self.tag_name(candidate).is_some());
        if self.focused_element == focused_element {
            return false;
        }
        self.focused_element = focused_element;
        true
    }

    /// Return the current value exposed by the small native form-control model.
    pub fn control_value(&self, id: NodeId) -> String {
        match self.tag_name(id) {
            Some("textarea") => self.nodes[id]
                .live_value
                .clone()
                .unwrap_or_else(|| self.text_content(id)),
            Some("select") => {
                let options = self.option_nodes(id);
                let selected = options
                    .iter()
                    .copied()
                    .find(|&option| self.attr(option, "selected").is_some());
                selected
                    .or_else(|| {
                        (self.attr(id, "multiple").is_none())
                            .then(|| options.first().copied())
                            .flatten()
                    })
                    .map(|option| self.option_value(option))
                    .unwrap_or_default()
            }
            _ => self.attr(id, "value").unwrap_or_default().to_string(),
        }
    }

    /// Set a live control value without inventing content attributes for textarea/select.
    pub fn set_control_value(&mut self, id: NodeId, value: String) -> bool {
        if value.len() > MAX_NATIVE_CONTROL_VALUE_BYTES {
            return false;
        }
        match self.tag_name(id) {
            Some("textarea") => {
                let Some(node) = self.nodes.get_mut(id) else {
                    return false;
                };
                node.live_value = Some(value);
                true
            }
            Some("select") => {
                let options = self.option_nodes(id);
                let selected = options
                    .iter()
                    .copied()
                    .find(|&option| self.option_value(option) == value);
                for option in options {
                    self.set_boolean_attribute(option, "selected", Some(option) == selected);
                }
                true
            }
            _ => {
                let Some(node) = self.nodes.get_mut(id) else {
                    return false;
                };
                if let Some((_, old)) = node
                    .attrs
                    .iter_mut()
                    .find(|(name, _)| name.eq_ignore_ascii_case("value"))
                {
                    *old = value;
                } else {
                    node.attrs.push(("value".into(), value));
                }
                true
            }
        }
    }

    pub fn option_value(&self, option: NodeId) -> String {
        self.attr(option, "value")
            .map(str::to_owned)
            .unwrap_or_else(|| self.text_content(option).trim().to_string())
    }

    pub fn option_nodes(&self, select: NodeId) -> Vec<NodeId> {
        let mut result = Vec::new();
        let mut stack = self
            .nodes
            .get(select)
            .map(|node| node.children.iter().rev().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut visited = vec![false; self.nodes.len()];
        while let Some(id) = stack.pop() {
            if id >= self.nodes.len() || visited[id] {
                continue;
            }
            visited[id] = true;
            if self.tag_name(id) == Some("option") {
                if result.len() < MAX_SELECT_OPTIONS {
                    result.push(id);
                }
                continue;
            }
            for &child in self.nodes[id].children.iter().rev() {
                stack.push(child);
            }
        }
        result
    }

    pub fn step_select(&mut self, select: NodeId, forward: bool) -> bool {
        if self.tag_name(select) != Some("select") || self.attr(select, "multiple").is_some() {
            return false;
        }
        let enabled = self
            .option_nodes(select)
            .into_iter()
            .filter(|&option| !self.option_is_disabled(option))
            .collect::<Vec<_>>();
        if enabled.is_empty() {
            return false;
        }
        let current = enabled
            .iter()
            .position(|&option| self.attr(option, "selected").is_some())
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % enabled.len()
        } else {
            current.checked_sub(1).unwrap_or(enabled.len() - 1)
        };
        let selected = enabled[next];
        let options = self.option_nodes(select);
        for option in options {
            self.set_boolean_attribute(option, "selected", option == selected);
        }
        true
    }

    fn option_is_disabled(&self, option: NodeId) -> bool {
        if self.attr(option, "disabled").is_some() {
            return true;
        }
        let mut parent = self.nodes.get(option).and_then(|node| node.parent);
        for _ in 0..=self.nodes.len() {
            let Some(id) = parent else {
                return false;
            };
            if self.tag_name(id) == Some("select") {
                return false;
            }
            if self.tag_name(id) == Some("optgroup") && self.attr(id, "disabled").is_some() {
                return true;
            }
            parent = self.nodes.get(id).and_then(|node| node.parent);
        }
        true
    }

    /// Return whether a supported form control or fieldset is disabled, including
    /// propagation from disabled fieldsets outside their first legend child.
    pub fn is_disabled_form_control(&self, id: NodeId) -> bool {
        let Some(tag) = self.tag_name(id) else {
            return false;
        };
        if !matches!(tag, "input" | "button" | "select" | "textarea" | "fieldset") {
            return false;
        }
        if self.attr(id, "disabled").is_some() {
            return true;
        }

        let mut child_on_path = id;
        let mut ancestor = self.nodes.get(id).and_then(|node| node.parent);
        for _ in 0..=self.nodes.len() {
            let Some(fieldset) = ancestor else {
                return false;
            };
            if self.tag_name(fieldset) == Some("fieldset")
                && self.attr(fieldset, "disabled").is_some()
            {
                let first_legend = self.nodes.get(fieldset).and_then(|node| {
                    node.children
                        .iter()
                        .copied()
                        .find(|&child| self.tag_name(child) == Some("legend"))
                });
                if first_legend != Some(child_on_path) {
                    return true;
                }
            }
            child_on_path = fieldset;
            ancestor = self.nodes.get(fieldset).and_then(|node| node.parent);
        }
        true
    }

    fn set_boolean_attribute(&mut self, id: NodeId, name: &str, present: bool) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        if present {
            if !node
                .attrs
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case(name))
            {
                node.attrs.push((name.into(), String::new()));
            }
        } else {
            node.attrs
                .retain(|(key, _)| !key.eq_ignore_ascii_case(name));
        }
    }

    pub fn elements_by_tag(&self, name: &str) -> Vec<NodeId> {
        self.nodes
            .iter()
            .enumerate()
            .filter_map(|(id, node)| match &node.kind {
                NodeKind::Element { tag } if tag.eq_ignore_ascii_case(name) => Some(id),
                _ => None,
            })
            .collect()
    }

    /// Text that renders: like `text_content`, but skipping the contents of
    /// `<style>`, `<script>`, `<template>` and `<noscript>`.
    pub fn rendered_text(&self, id: NodeId) -> String {
        fn walk(doc: &Document, id: NodeId, out: &mut String, depth: usize) {
            let Some(node) = doc.nodes.get(id) else { return };
            match &node.kind {
                NodeKind::Text(text) => out.push_str(text),
                NodeKind::Element { tag }
                    if ["style", "script", "template", "noscript"]
                        .iter()
                        .any(|t| tag.eq_ignore_ascii_case(t)) => {}
                _ if depth > 256 => {}
                _ => {
                    for &child in &node.children {
                        walk(doc, child, out, depth + 1);
                    }
                }
            }
        }
        let mut out = String::new();
        walk(self, id, &mut out, 0);
        out
    }

    pub fn text_content(&self, id: NodeId) -> String {
        fn walk(doc: &Document, id: NodeId, out: &mut String) {
            let Some(node) = doc.nodes.get(id) else {
                return;
            };
            if let NodeKind::Text(text) = &node.kind {
                out.push_str(text);
            }
            for &child in &node.children {
                walk(doc, child, out);
            }
        }
        let mut result = String::new();
        walk(self, id, &mut result);
        result
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    /// Atomic inline-level box whose contents use block layout.
    InlineBlock,
    /// Atomic inline-level box whose contents use flex layout.
    InlineFlex,
    Flex,
    Grid,
    InlineGrid,
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GridTrackBreadth {
    Fixed(f32),
    Percent(f32),
    Fraction(f32),
    Auto,
    MinContent,
    MaxContent,
    MinMax(Box<GridTrackBreadth>, Box<GridTrackBreadth>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridAutoRepeat {
    pub index: usize,
    pub tracks: Vec<GridTrackBreadth>,
    pub fit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridPlacement {
    pub start: Option<i32>,
    pub end: Option<i32>,
    pub span: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridAutoFlow {
    Row,
    Column,
    RowDense,
    ColumnDense,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    Center,
    FlexEnd,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignItems {
    Stretch,
    FlexStart,
    Center,
    FlexEnd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignContent {
    Stretch,
    FlexStart,
    Center,
    FlexEnd,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextIndent {
    Length(f32),
    /// A finite fraction of the containing block's inline size.
    Percent(f32),
}

/// The computed `line-height`: unitless numbers stay relative, while lengths and percentages resolve to fixed pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Number(f32),
    Length(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Clip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
    Collapse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerEvents {
    Auto,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Float {
    None,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InsetValue {
    Auto,
    Length(f32),
    /// A fraction of the containing block's corresponding physical axis.
    Percent(f32),
    /// `calc()` mixing both: `px + fraction * reference`.
    Calc { px: f32, fraction: f32 },
}

/// The deliberately small subset of CSS width values supported by layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Width {
    Auto,
    Px(f32),
    /// A finite, non-negative fraction (for example, `50%` is `0.5`).
    Percent(f32),
    /// `calc()` mixing both: `px + fraction * containing width`.
    Calc { px: f32, fraction: f32 },
}

impl Width {
    /// Whether the value depends on the containing block's width.
    pub fn is_relative(self) -> bool {
        matches!(self, Self::Percent(_) | Self::Calc { .. })
    }

    pub fn px(value: f32) -> Option<Self> {
        value
            .is_finite()
            .then_some(value)
            .filter(|v| *v >= 0.0)
            .map(Self::Px)
    }

    pub fn percent(value: f32) -> Option<Self> {
        value
            .is_finite()
            .then_some(value)
            .filter(|v| *v >= 0.0)
            .map(Self::Percent)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFit {
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ObjectPositionValue {
    Percent(f32),
    LengthPx(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectPosition {
    pub x: ObjectPositionValue,
    pub y: ObjectPositionValue,
}

impl ObjectPosition {
    pub const CENTER: Self = Self {
        x: ObjectPositionValue::Percent(0.5),
        y: ObjectPositionValue::Percent(0.5),
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BackgroundLength {
    Auto,
    Px(f32),
    /// Fraction of the background positioning area (0.5 = 50%).
    Percent(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BackgroundSize {
    Auto,
    Cover,
    Contain,
    Explicit(BackgroundLength, BackgroundLength),
}

#[derive(Clone, Debug, PartialEq)]
pub struct GradientStop {
    pub color: u32,
    pub position: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradient {
    /// CSS angle in radians; zero points upward and positive values rotate clockwise.
    pub angle: f32,
    pub stops: Vec<GradientStop>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    BreakSpaces,
    PreLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextDecoration(u8);

impl TextDecoration {
    pub const NONE: Self = Self(0);
    pub const UNDERLINE: Self = Self(1);
    pub const OVERLINE: Self = Self(2);
    pub const LINE_THROUGH: Self = Self(4);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, line: Self) -> bool {
        self.0 & line.0 == line.0
    }

    pub const fn is_none(self) -> bool {
        self.0 == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Capitalize,
    Uppercase,
    Lowercase,
    /// Text set in a ligature icon font (Material Icons/Symbols), which
    /// Kiln cannot shape: the ligature names would show as words.
    IconLigatures,
}

impl TextTransform {
    pub fn apply(self, text: &str) -> String {
        match self {
            Self::None => text.to_string(),
            Self::IconLigatures => String::new(),
            Self::Uppercase => text.to_uppercase(),
            Self::Lowercase => text.to_lowercase(),
            Self::Capitalize => {
                let mut at_word_start = true;
                let mut transformed = String::with_capacity(text.len());
                for ch in text.chars() {
                    if ch.is_alphanumeric() {
                        if at_word_start {
                            transformed.extend(ch.to_uppercase());
                        } else {
                            transformed.push(ch);
                        }
                        at_word_start = false;
                    } else {
                        transformed.push(ch);
                        at_word_start = true;
                    }
                }
                transformed
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontStyle {
    Normal,
    Italic,
    Oblique,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFamily {
    SansSerif,
    Serif,
    Monospace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Dotted,
    Dashed,
    Solid,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RadiusValue {
    Length(f32),
    /// A fraction of the corresponding border-box axis (for example, `50%` is `0.5`).
    Percent(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornerRadius {
    pub horizontal: RadiusValue,
    pub vertical: RadiusValue,
}

impl CornerRadius {
    pub const ZERO: Self = Self {
        horizontal: RadiusValue::Length(0.0),
        vertical: RadiusValue::Length(0.0),
    };

    pub const fn new(horizontal: RadiusValue, vertical: RadiusValue) -> Self {
        Self {
            horizontal,
            vertical,
        }
    }

    pub const fn circular(value: RadiusValue) -> Self {
        Self::new(value, value)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub display: Display,
    pub position: Position,
    /// Physical top, right, bottom, and left insets.
    pub inset: [InsetValue; 4],
    pub box_sizing: BoxSizing,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    /// `None` represents the supported `auto` value.
    /// `None` is `auto` (use width / content size).
    pub flex_basis: Option<Width>,
    pub row_gap: f32,
    pub column_gap: f32,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_content: AlignContent,
    pub grid_template_columns: Vec<GridTrackBreadth>,
    pub grid_template_rows: Vec<GridTrackBreadth>,
    /// `repeat(auto-fill|auto-fit, ...)` in grid-template-columns: tracks
    /// inserted at `index`, repeated as many times as fit.
    pub grid_auto_repeat: Option<GridAutoRepeat>,
    /// Named lines of grid-template-columns / -rows (name, 1-based line).
    pub grid_column_line_names: Vec<(String, i32)>,
    pub grid_row_line_names: Vec<(String, i32)>,
    /// Rows of `grid-template-areas` names ("." for an empty cell).
    pub grid_template_areas: Vec<Vec<String>>,
    /// The item's `grid-area` name, placed by the container's template areas.
    pub grid_area: Option<String>,
    pub grid_auto_columns: GridTrackBreadth,
    pub grid_auto_rows: GridTrackBreadth,
    pub grid_auto_flow: GridAutoFlow,
    pub grid_column: GridPlacement,
    pub grid_row: GridPlacement,
    pub justify_items: AlignItems,
    /// Opaque RGB is `0x00RRGGBB`; translucent CSS colors encode alpha+1 in the high byte.
    pub color: u32,
    pub background: Option<u32>,
    pub background_gradient: Option<LinearGradient>,
    /// `url(...)` of the background image layer, absolutized where possible.
    pub background_image: Option<String>,
    pub background_size: BackgroundSize,
    pub background_position: ObjectPosition,
    /// (repeat-x, repeat-y)
    pub background_repeat: (bool, bool),
    /// `mask-image: url(...)`; the element's background shows through the
    /// mask's alpha (commonly used for single-color icons).
    pub mask_image: Option<String>,
    /// `clip: rect(...)` on a positioned element that leaves at most one
    /// pixel visible (the common "visually hidden" pattern).
    pub clipped_away: bool,
    /// `display: contents`: the element generates no box; its children
    /// are laid out as children of its parent. (`display` reads Inline.)
    pub display_contents: bool,
    /// Gap between table cells (`border-spacing`, first value; inherited).
    pub border_spacing: f32,
    /// `border-collapse: collapse` (inherited): no spacing between cells.
    pub border_collapse: bool,
    /// Vertical alignment; Kiln uses it for table cells.
    pub vertical_align: VerticalAlign,
    /// `aspect-ratio` as width / height, when set to a ratio.
    pub aspect_ratio: Option<f32>,
    /// `height: N%` as a fraction; resolved only where the containing
    /// block's height is known (absolutely positioned boxes).
    pub height_percent: Option<f32>,
    /// `z-index` (None = auto).
    pub z_index: Option<i32>,
    /// Flex/grid `order`.
    pub order: i32,
    /// Net translation from `transform` / `translate`:
    /// [x px, x fraction of own width, y px, y fraction of own height].
    pub translate: [f32; 4],
    pub mask_size: BackgroundSize,
    pub mask_position: ObjectPosition,
    pub mask_repeat: (bool, bool),
    /// Paint opacity for this element and its rendered subtree; it is not inherited.
    pub opacity: f32,
    pub object_fit: ObjectFit,
    pub object_position: ObjectPosition,
    pub font_size: f32,
    pub font_family: FontFamily,
    pub font_weight: u16,
    pub font_style: FontStyle,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub line_height: LineHeight,
    /// Top, right, bottom, left in CSS pixels.
    pub margin: [f32; 4],
    /// Whether each margin side was specified as `auto`.
    pub margin_auto: [bool; 4],
    /// Top, right, bottom, left in CSS pixels.
    pub padding: [f32; 4],
    /// Top, right, bottom, left in CSS pixels.
    pub border_width: [f32; 4],
    /// Top, right, bottom, left border line styles.
    pub border_style: [BorderStyle; 4],
    /// Whether author CSS supplied a border property; used to override native-control borders.
    pub border_explicit: bool,
    /// Horizontal/vertical corner radii, ordered top-left, top-right, bottom-right, bottom-left.
    /// Percentages remain unresolved until the final border-box dimensions are known.
    pub border_radius: [CornerRadius; 4],
    /// Top, right, bottom, left border colors in the same packed form as `color`.
    pub border_color: [u32; 4],
    pub width: Width,
    pub min_width: Width,
    pub max_width: Option<Width>,
    pub visibility: Visibility,
    pub pointer_events: PointerEvents,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub height: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
    pub float: Float,
    pub clear: Clear,
    pub text_align: TextAlign,
    pub text_indent: TextIndent,
    pub white_space: WhiteSpace,
    pub text_transform: TextTransform,
    pub text_decoration: TextDecoration,
    /// Decoration propagated from this box or an ancestor; `none` on a child does not cancel it.
    pub propagated_text_decoration: TextDecoration,
}

impl ComputedStyle {
    pub fn initial() -> Self {
        Self {
            display: Display::Inline,
            position: Position::Static,
            inset: [InsetValue::Auto; 4],
            box_sizing: BoxSizing::ContentBox,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: None,
            row_gap: 0.0,
            column_gap: 0.0,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            align_content: AlignContent::Stretch,
            grid_template_columns: Vec::new(),
            grid_template_rows: Vec::new(),
            grid_auto_repeat: None,
            grid_column_line_names: Vec::new(),
            grid_row_line_names: Vec::new(),
            grid_template_areas: Vec::new(),
            grid_area: None,
            grid_auto_columns: GridTrackBreadth::Auto,
            grid_auto_rows: GridTrackBreadth::Auto,
            grid_auto_flow: GridAutoFlow::Row,
            grid_column: GridPlacement {
                start: None,
                end: None,
                span: 1,
            },
            grid_row: GridPlacement {
                start: None,
                end: None,
                span: 1,
            },
            justify_items: AlignItems::Stretch,
            color: 0x000000,
            background: None,
            background_gradient: None,
            background_image: None,
            background_size: BackgroundSize::Auto,
            background_position: ObjectPosition {
                x: ObjectPositionValue::Percent(0.0),
                y: ObjectPositionValue::Percent(0.0),
            },
            background_repeat: (true, true),
            mask_image: None,
            clipped_away: false,
            display_contents: false,
            border_spacing: 0.0,
            border_collapse: false,
            vertical_align: VerticalAlign::Baseline,
            aspect_ratio: None,
            height_percent: None,
            z_index: None,
            order: 0,
            translate: [0.0; 4],
            mask_size: BackgroundSize::Auto,
            mask_position: ObjectPosition {
                x: ObjectPositionValue::Percent(0.0),
                y: ObjectPositionValue::Percent(0.0),
            },
            mask_repeat: (true, true),
            opacity: 1.0,
            object_fit: ObjectFit::Fill,
            object_position: ObjectPosition::CENTER,
            font_size: 16.0,
            font_family: FontFamily::SansSerif,
            font_weight: 400,
            font_style: FontStyle::Normal,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            line_height: LineHeight::Number(1.25),
            margin: [0.0; 4],
            margin_auto: [false; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_style: [BorderStyle::None; 4],
            border_explicit: false,
            border_radius: [CornerRadius::ZERO; 4],
            border_color: [0x000000; 4],
            width: Width::Auto,
            min_width: Width::Px(0.0),
            max_width: None,
            visibility: Visibility::Visible,
            pointer_events: PointerEvents::Auto,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            height: None,
            min_height: None,
            max_height: None,
            float: Float::None,
            clear: Clear::None,
            text_align: TextAlign::Left,
            text_indent: TextIndent::Length(0.0),
            white_space: WhiteSpace::Normal,
            text_transform: TextTransform::None,
            text_decoration: TextDecoration::NONE,
            propagated_text_decoration: TextDecoration::NONE,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Pixels are packed as 0x00RRGGBB for minifb's default RGB output.
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn new(width: usize, height: usize, color: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![color & 0x00FF_FFFF; width.saturating_mul(height)],
        }
    }
}

impl fmt::Display for NodeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeKind::Document => write!(f, "#document"),
            NodeKind::Element { tag } => write!(f, "{tag}"),
            NodeKind::Text(text) => write!(f, "#text({})", text.escape_debug()),
            NodeKind::Comment(text) => write!(f, "#comment({})", text.escape_debug()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Document, NodeKind};

    #[test]
    fn append_rejects_ancestor_cycles_without_mutating_the_tree() {
        let mut document = Document::new();
        let parent = document.create(
            NodeKind::Element {
                tag: "parent".into(),
            },
            Vec::new(),
        );
        let child = document.create(
            NodeKind::Element {
                tag: "child".into(),
            },
            Vec::new(),
        );
        let text = document.create(NodeKind::Text("safe".into()), Vec::new());
        document.append(document.root, parent);
        document.append(parent, child);
        document.append(child, text);

        document.append(child, parent);

        assert_eq!(document.nodes[parent].parent, Some(document.root));
        assert_eq!(document.nodes[child].parent, Some(parent));
        assert_eq!(document.nodes[parent].children, vec![child]);
        assert_eq!(document.nodes[child].children, vec![text]);
        assert_eq!(document.text_content(document.root), "safe");
    }
}
