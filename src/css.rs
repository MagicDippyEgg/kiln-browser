// A deliberately small CSS engine for the original renderer.
//
// Supported selectors are type, universal, `#id`, `.class`, attribute selectors,
// structural/filtered nth and relational pseudo-classes, combinators, and comma lists.
// This is not a full CSS parser: namespaces, variables, most media
// features, calc(), percentages needing layout, and malformed constructs are ignored
// locally rather than causing a failure.

use crate::model::{
    AlignContent, AlignItems, BackgroundLength, BackgroundSize, BorderStyle, BoxSizing,
    ComputedStyle, CornerRadius, Display, VerticalAlign, GridAutoRepeat,
    Document, FlexDirection, FlexWrap, FontFamily, FontStyle, GradientStop, GridAutoFlow,
    GridPlacement, GridTrackBreadth, InsetValue, JustifyContent, LineHeight, LinearGradient,
    Clear, Float, NodeId, NodeKind, ObjectFit, ObjectPosition, ObjectPositionValue, Overflow,
    PointerEvents,
    Position, RadiusValue, TextAlign, TextDecoration, TextIndent, TextTransform, Visibility,
    WhiteSpace, Width,
};

#[derive(Clone, Debug)]
struct Declaration {
    name: String,
    value: String,
    important: bool,
}
#[derive(Clone, Debug)]
struct Rule {
    selector: Selector,
    declarations: Vec<Declaration>,
    order: usize,
    /// `Some(n)`: only elements of tree n match (0 is the document, others
    /// are shadow trees). `None`: unrestricted (UA rules, and shadow rules
    /// rewritten from `:host` / `::slotted()` that target other trees).
    scope: Option<u32>,
}
#[derive(Clone, Debug)]
struct Selector {
    parts: Vec<SimpleSelector>,
    combinators: Vec<Combinator>,
    specificity: (u32, u32, u32),
}
const MAX_HAS_ARGUMENT_BYTES: usize = 1024;
const MAX_HAS_RELATIVE_SELECTORS: usize = 8;
const MAX_HAS_SEARCH_NODES: usize = 256;
const MAX_HAS_PSEUDOS_PER_SELECTOR: usize = 4;
const MAX_STYLESHEET_SELECTOR_BYTES: usize = 16 * 1024;
const MAX_STYLESHEET_SELECTOR_ALTERNATIVES: usize = 64;
const MAX_NTH_FILTER_BYTES: usize = 1024;
const MAX_NTH_FILTER_SELECTORS: usize = 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
    NextSibling,
    GeneralSibling,
}
#[derive(Clone, Debug)]
struct RelativeSelector {
    leading_combinator: Combinator,
    selector: SimpleSelector,
}
#[derive(Clone, Debug, Default)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<AttributeSelector>,
    pseudos: Vec<PseudoClass>,
    universal: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttributeOperator {
    Present,
    Exact,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}
#[derive(Clone, Debug)]
struct AttributeSelector {
    name: String,
    operator: AttributeOperator,
    value: Option<String>,
    case_insensitive: Option<bool>,
}
#[derive(Clone, Debug)]
enum PseudoClass {
    Root,
    Scope,
    Focus,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    Empty,
    Checked,
    Default,
    Disabled,
    Link,
    AnyLink,
    Required,
    Optional,
    Valid,
    Invalid,
    InRange,
    OutOfRange,
    Enabled,
    NthChild {
        a: i64,
        b: i64,
    },
    NthChildOf {
        a: i64,
        b: i64,
        selectors: Vec<SimpleSelector>,
    },
    NthOfType {
        a: i64,
        b: i64,
    },
    NthLastChild {
        a: i64,
        b: i64,
    },
    NthLastChildOf {
        a: i64,
        b: i64,
        selectors: Vec<SimpleSelector>,
    },
    NthLastOfType {
        a: i64,
        b: i64,
    },
    Not(Box<SimpleSelector>),
    Is(Vec<SimpleSelector>),
    Where(Vec<SimpleSelector>),
    Has(Vec<RelativeSelector>),
    NestedHas,
    /// Dynamic or unsupported-state pseudo-classes that never match in a
    /// static render (`:hover`, `:active`, `:focus-within`, ...), so that
    /// `:not(:hover)` holds and rules needing the state stay inactive.
    Never,
    /// State pseudo-classes that always hold for Kiln's rendering
    /// (`:defined`: custom elements are treated as defined).
    Always,
}
#[derive(Clone, Debug)]
struct Winner {
    value: String,
    important: bool,
    inline_style: bool,
    specificity: (u32, u32, u32),
    order: usize,
    /// When this declaration was recorded; the cascade records them in
    /// source order, so this breaks ties between declarations of one rule.
    seq: u64,
}

thread_local! {
    static WINNER_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn next_winner_seq() -> u64 {
    WINNER_SEQ.with(|seq| {
        let next = seq.get().wrapping_add(1);
        seq.set(next);
        next
    })
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn compute_styles(doc: &Document) -> Vec<ComputedStyle> {
    compute_styles_for_viewport(doc, 800.0)
}

pub fn compute_styles_for_viewport(doc: &Document, viewport_width: f32) -> Vec<ComputedStyle> {
    let mut rules = ua_rules();
    // Presentational attribute hints sit between the UA sheet and author
    // styles (HTML §15.1).
    let hint_order = rules.len();
    let mut order = rules.len() + 1;
    let mut custom_properties: Vec<Option<std::rc::Rc<VarScope>>> = vec![None; doc.nodes.len()];
    let viewport_width = if viewport_width.is_finite() {
        viewport_width.max(0.0)
    } else {
        0.0
    };
    let trace_started = std::time::Instant::now();
    collect_stylesheets(doc, doc.root, &mut order, &mut rules, viewport_width);
    let parse_ms = trace_started.elapsed().as_secs_f64() * 1000.0;
    let index = RuleIndex::new(&rules);
    let index_ms = trace_started.elapsed().as_secs_f64() * 1000.0 - parse_ms;
    let mut candidates: Vec<usize> = Vec::new();
    let mut out = vec![ComputedStyle::initial(); doc.nodes.len()];
    for id in 0..doc.nodes.len() {
        let parent = doc.nodes[id].parent;
        let inherited = parent.and_then(|p| out.get(p).cloned());
        if matches!(doc.nodes[id].kind, NodeKind::Text(_) | NodeKind::Comment(_)) {
            out[id] = inherited_style(inherited.as_ref());
            continue;
        }
        if !matches!(doc.nodes[id].kind, NodeKind::Element { .. }) {
            continue;
        }
        let mut style = inherited_style(inherited.as_ref());
        let mut winners: std::collections::HashMap<String, Winner> =
            std::collections::HashMap::new();
        for (name, value) in presentational_hints(doc, id) {
            consider(&mut winners, &name, &value, false, false, (0, 0, 0), hint_order);
        }
        let element_scope = element_shadow_scope(doc, id);
        index.candidates(doc, id, &mut candidates);
        for rule in candidates.iter().map(|&i| &rules[i]) {
            if rule.scope.is_some_and(|scope| scope != element_scope) {
                continue;
            }
            if matches_selector(doc, id, &rule.selector) {
                for d in &rule.declarations {
                    consider(
                        &mut winners,
                        &d.name,
                        &d.value,
                        d.important,
                        false,
                        rule.selector.specificity,
                        rule.order,
                    );
                }
            }
        }
        if let Some(inline) = doc.attr(id, "style") {
            for d in parse_declarations(inline) {
                consider(
                    &mut winners,
                    &d.name,
                    &d.value,
                    d.important,
                    true,
                    (1_000, 0, 0),
                    usize::MAX,
                );
            }
        }
        if let Some(needle) = debug_style_needle() {
            let parent_id = doc.nodes[id].parent.and_then(|p| doc.attr(p, "id")).unwrap_or("");
            let parent_tag = doc.nodes[id].parent.and_then(|p| doc.tag_name(p)).unwrap_or("");
            let label = format!(
                "{} {}#{}>{}.{}",
                parent_tag,
                parent_id,
                doc.attr(id, "id").unwrap_or(""),
                doc.tag_name(id).unwrap_or(""),
                doc.attr(id, "class").unwrap_or("")
            );
            if label.contains(needle.as_str()) {
                let mut names: Vec<_> = winners.iter().filter(|(n, _)| !n.starts_with("--")).collect();
                names.sort_by(|a, b| a.0.cmp(b.0));
                eprintln!("[style] <{}> class={:?}", doc.tag_name(id).unwrap_or("?"), doc.attr(id, "class"));
                for (name, w) in names {
                    eprintln!("[style]   {name}: {} (important={}, spec={:?}, order={})", w.value, w.important, w.specificity, w.order);
                }
            }
        }
        let local_custom = winners
            .iter()
            .filter(|(name, _)| name.starts_with("--"))
            .map(|(name, winner)| (name.clone(), winner.clone()))
            .collect::<std::collections::HashMap<_, _>>();
        let parent_custom = parent
            .and_then(|parent| custom_properties.get(parent))
            .and_then(Option::as_ref);
        let custom = compute_custom_properties(parent_custom, &local_custom);
        custom_properties[id] = custom.clone();

        let mut resolved_winners = std::collections::HashMap::new();
        // Resolve in cascade order so that, within one rule, a later longhand
        // beats an earlier shorthand (e.g. `background: var(--x)` then
        // `background-size`).
        let mut ordered_winners = winners.iter().collect::<Vec<_>>();
        ordered_winners.sort_unstable_by_key(|(_, winner)| (winner.order, winner.seq));
        for (name, winner) in ordered_winners {
            if name.starts_with("--") {
                continue;
            }
            let has_var = contains_var_function(&winner.value);
            // Stylesheet and inline declarations were validated and expanded
            // when parsed; only var()-substituted values and presentational
            // hints (which may be shorthands) need parsing again.
            if !has_var && winner.order != hint_order {
                consider(
                    &mut resolved_winners,
                    name,
                    &winner.value,
                    winner.important,
                    winner.inline_style,
                    winner.specificity,
                    winner.order,
                );
                continue;
            }
            let value = if has_var {
                // With no custom properties in scope, var() fallbacks
                // still apply.
                let empty = VarScope::default();
                let properties = custom.as_deref().unwrap_or(&empty);
                let mut budget = MAX_VAR_RESOLUTION_WORK;
                let Some(value) =
                    resolve_var_value(&winner.value, properties, &mut Vec::new(), &mut budget)
                else {
                    continue;
                };
                value
            } else {
                winner.value.clone()
            };
            let important = if winner.important { " !important" } else { "" };
            let expanded = parse_declarations(&format!("{name}: {value}{important}"));
            for declaration in expanded {
                consider(
                    &mut resolved_winners,
                    &declaration.name,
                    &declaration.value,
                    declaration.important,
                    winner.inline_style,
                    winner.specificity,
                    winner.order,
                );
            }
        }
        apply_winners(&mut style, &resolved_winners, inherited.as_ref());
        if doc.tag_name(id) == Some("template") || hidden_by_closed_details(doc, id) {
            style.display = Display::None;
        }
        let inherited_decoration = inherited.as_ref().map_or(TextDecoration::NONE, |parent| {
            parent.propagated_text_decoration
        });
        style.propagated_text_decoration = style.text_decoration.union(inherited_decoration);
        if style.opacity == 0.0 && inline_opacity_is_entrance_animation(doc, id, &winners, &style) {
            style.opacity = 1.0;
        }
        out[id] = style;
    }
    // CSS Overflow 3 §3.3: overflow on the root element (or, when that is
    // visible, on body) applies to the viewport, not to the element's box.
    // Kiln's viewport always scrolls, so neither element clips its content.
    for tag in ["html", "body"] {
        if let Some(&id) = doc.elements_by_tag(tag).first() {
            if let Some(style) = out.get_mut(id) {
                style.overflow_x = Overflow::Visible;
                style.overflow_y = Overflow::Visible;
            }
        }
    }
    if std::env::var_os("KILN_TRACE").is_some() {
        eprintln!(
            "[trace]   styles: parse {:.0} ms, index {:.0} ms, cascade {:.0} ms, {} rules, {} nodes",
            parse_ms,
            index_ms,
            trace_started.elapsed().as_secs_f64() * 1000.0 - parse_ms - index_ms,
            rules.len(),
            doc.nodes.len()
        );
    }
    out
}

const MAX_CUSTOM_PROPERTY_NAME_BYTES: usize = 128;
const MAX_CUSTOM_PROPERTIES_PER_ELEMENT: usize = 16 * 1024;
/// Longest chain of custom properties referring to one another that the
/// cycle check follows (bounds its recursion).
const MAX_CUSTOM_PROPERTY_REFERENCE_DEPTH: usize = 128;
const MAX_CUSTOM_PROPERTY_VALUE_BYTES: usize = 64 * 1024;
const MAX_VAR_RESOLUTION_WORK: usize = 256 * 1024;
const MAX_VAR_RESOLUTION_DEPTH: usize = 64;

fn is_custom_property_name(name: &str) -> bool {
    if !name.starts_with("--") || name.len() <= 2 || name.len() > MAX_CUSTOM_PROPERTY_NAME_BYTES {
        return false;
    }
    name[2..]
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') || !ch.is_ascii())
}

/// Computed custom properties as a persistent chain: each scope holds only
/// the names its element changed (None = removed) over its parent's scope,
/// so elements that set a few variables never copy the inherited set.
#[derive(Default)]
struct VarScope {
    vars: std::collections::HashMap<String, Option<std::sync::Arc<str>>>,
    parent: Option<std::rc::Rc<VarScope>>,
    depth: usize,
}

/// Chains deeper than this are flattened so lookups stay cheap.
const MAX_VAR_SCOPE_DEPTH: usize = 12;

impl VarScope {
    fn get(&self, name: &str) -> Option<&str> {
        let mut scope = self;
        loop {
            if let Some(value) = scope.vars.get(name) {
                return value.as_deref();
            }
            scope = scope.parent.as_deref()?;
        }
    }

    fn child(
        parent: Option<std::rc::Rc<VarScope>>,
        vars: std::collections::HashMap<String, Option<std::sync::Arc<str>>>,
    ) -> VarScope {
        let depth = parent.as_ref().map_or(0, |p| p.depth + 1);
        if depth <= MAX_VAR_SCOPE_DEPTH {
            return VarScope { vars, parent, depth };
        }
        // Flatten: nearest scope wins, removed names are dropped.
        let mut flat = std::collections::HashMap::new();
        let mut scope = parent.as_deref();
        while let Some(current) = scope {
            for (name, value) in &current.vars {
                flat.entry(name.clone()).or_insert_with(|| value.clone());
            }
            scope = current.parent.as_deref();
        }
        flat.retain(|_, value| value.is_some());
        flat.extend(vars);
        VarScope { vars: flat, parent: None, depth: 0 }
    }
}

impl VarLookup for VarScope {
    fn lookup(&self, name: &str) -> Option<&str> {
        self.get(name)
    }
}

fn compute_custom_properties(
    parent: Option<&std::rc::Rc<VarScope>>,
    local: &std::collections::HashMap<String, Winner>,
) -> Option<std::rc::Rc<VarScope>> {
    if local.is_empty() {
        return parent.cloned();
    }

    // `raw` is a layered view: this element's own values (None = removed)
    // over the parent's computed scope, which is never copied.
    let mut overrides: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    let mut local_values = std::collections::HashMap::new();
    let mut reset = std::collections::HashSet::new();
    for (name, winner) in local {
        match winner.value.trim().to_ascii_lowercase().as_str() {
            "initial" => {
                overrides.insert(name.clone(), None);
                reset.insert(name.clone());
            }
            "inherit" | "unset" => {}
            _ if winner.value.len() <= MAX_CUSTOM_PROPERTY_VALUE_BYTES => {
                overrides.insert(name.clone(), Some(winner.value.clone()));
                local_values.insert(name.clone(), winner.value.clone());
            }
            _ => {
                overrides.insert(name.clone(), None);
            }
        }
    }

    let cycles = find_custom_property_cycles(&local_values);
    for name in &cycles {
        overrides.insert(name.clone(), None);
    }
    let raw = LayeredVars {
        overrides: &overrides,
        parent: parent.map(|p| &**p),
    };
    let mut changes: std::collections::HashMap<String, Option<std::sync::Arc<str>>> =
        std::collections::HashMap::new();
    for name in reset {
        changes.insert(name, None);
    }
    for (name, value) in &local_values {
        if cycles.contains(name) {
            changes.insert(name.clone(), None);
            continue;
        }
        let mut budget = MAX_VAR_RESOLUTION_WORK;
        let resolved = resolve_var_value(value, &raw, &mut vec![name.clone()], &mut budget);
        let resolved = resolved
            .filter(|value| value.len() <= MAX_CUSTOM_PROPERTY_VALUE_BYTES)
            .map(|value| std::sync::Arc::<str>::from(value));
        changes.insert(name.clone(), resolved);
    }
    // Rules like `*, ::before { --x: 0 }` re-set inherited values on every
    // element; share the parent's scope when nothing actually changed.
    let parent_value = |name: &str| parent.and_then(|p| p.get(name));
    if changes.iter().all(|(name, value)| parent_value(name) == value.as_deref()) {
        return parent.cloned();
    }
    Some(std::rc::Rc::new(VarScope::child(parent.cloned(), changes)))
}

fn find_custom_property_cycles(
    local: &std::collections::HashMap<String, String>,
) -> std::collections::HashSet<String> {
    fn visit(
        name: &str,
        local: &std::collections::HashMap<String, String>,
        states: &mut std::collections::HashMap<String, u8>,
        stack: &mut Vec<String>,
        cycles: &mut std::collections::HashSet<String>,
    ) {
        if stack.len() >= MAX_CUSTOM_PROPERTY_REFERENCE_DEPTH {
            return;
        }
        states.insert(name.to_string(), 1);
        stack.push(name.to_string());
        if let Some(value) = local.get(name) {
            let mut dependencies = Vec::new();
            if collect_var_references(value, &mut dependencies) {
                for dependency in dependencies {
                    if !local.contains_key(&dependency) {
                        continue;
                    }
                    match states.get(&dependency).copied() {
                        Some(1) => {
                            if let Some(index) = stack.iter().position(|entry| entry == &dependency)
                            {
                                cycles.extend(stack[index..].iter().cloned());
                            }
                        }
                        Some(2) => {}
                        _ => visit(&dependency, local, states, stack, cycles),
                    }
                }
            }
        }
        stack.pop();
        states.insert(name.to_string(), 2);
    }

    let mut states = std::collections::HashMap::new();
    let mut stack = Vec::new();
    let mut cycles = std::collections::HashSet::new();
    for name in local.keys() {
        if !states.contains_key(name) {
            visit(name, local, &mut states, &mut stack, &mut cycles);
        }
    }
    cycles
}

fn collect_var_references(value: &str, out: &mut Vec<String>) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    let mut quote = 0u8;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quote = 0;
            }
            index += 1;
            continue;
        }
        if byte == b'\\' {
            index = (index + 2).min(bytes.len());
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = byte;
            index += 1;
            continue;
        }
        if starts_var_function(value, index) {
            let Some((end, name, fallback)) = parse_var_call(value, index) else {
                return false;
            };
            out.push(name.to_string());
            if let Some(fallback) = fallback {
                if !collect_var_references(fallback, out) {
                    return false;
                }
            }
            index = end;
        } else {
            index += value[index..].chars().next().map_or(1, char::len_utf8);
        }
    }
    quote == 0
}

fn starts_var_function(value: &str, index: usize) -> bool {
    value
        .get(index..index.saturating_add(4))
        .is_some_and(|token| token.eq_ignore_ascii_case("var("))
        && (index == 0 || !is_css_name_byte(value.as_bytes()[index - 1]))
}

fn is_css_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') || byte >= 0x80
}

fn parse_var_call(value: &str, start: usize) -> Option<(usize, &str, Option<&str>)> {
    if !starts_var_function(value, start) {
        return None;
    }
    let bytes = value.as_bytes();
    let mut depth = 1usize;
    let mut quote = 0u8;
    let mut escaped = false;
    let mut index = start + 4;
    while index < bytes.len() {
        let byte = bytes[index];
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quote = 0;
            }
        } else {
            match byte {
                b'\'' | b'"' => quote = byte,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        let inner = &value[start + 4..index];
                        let comma = first_top_level_comma(inner);
                        let (name, fallback) = match comma {
                            Some(comma) => (&inner[..comma], Some(&inner[comma + 1..])),
                            None => (inner, None),
                        };
                        let name = name.trim();
                        if !is_custom_property_name(name) {
                            return None;
                        }
                        return Some((index + 1, name, fallback));
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

fn first_top_level_comma(value: &str) -> Option<usize> {
    let bytes = value.as_bytes();
    let mut depth = 0usize;
    let mut quote = 0u8;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate() {
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quote = 0;
            }
        } else {
            match byte {
                b'\'' | b'"' => quote = byte,
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => return Some(index),
                _ => {}
            }
        }
    }
    None
}

fn has_valid_var_functions(value: &str) -> Option<bool> {
    let bytes = value.as_bytes();
    let mut index = 0;
    let mut quote = 0u8;
    let mut escaped = false;
    let mut found = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quote = 0;
            }
            index += 1;
            continue;
        }
        if byte == b'\\' {
            index = (index + 2).min(bytes.len());
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = byte;
            index += 1;
            continue;
        }
        if starts_var_function(value, index) {
            let (end, _, fallback) = parse_var_call(value, index)?;
            if fallback.is_some_and(|fallback| has_valid_var_functions(fallback).is_none()) {
                return None;
            }
            found = true;
            index = end;
        } else {
            index += value[index..].chars().next().map_or(1, char::len_utf8);
        }
    }
    (quote == 0).then_some(found)
}

fn contains_var_function(value: &str) -> bool {
    has_valid_var_functions(value) == Some(true)
}

/// Something custom properties can be looked up in.
trait VarLookup {
    fn lookup(&self, name: &str) -> Option<&str>;
}

impl<V: AsRef<str>> VarLookup for std::collections::HashMap<String, V> {
    fn lookup(&self, name: &str) -> Option<&str> {
        self.get(name).map(AsRef::as_ref)
    }
}

/// An element's own custom property values layered over its parent's.
struct LayeredVars<'a> {
    overrides: &'a std::collections::HashMap<String, Option<String>>,
    parent: Option<&'a VarScope>,
}

impl VarLookup for LayeredVars<'_> {
    fn lookup(&self, name: &str) -> Option<&str> {
        match self.overrides.get(name) {
            Some(value) => value.as_deref(),
            None => self.parent.and_then(|p| p.get(name)),
        }
    }
}

fn resolve_var_value<L: VarLookup + ?Sized>(
    value: &str,
    variables: &L,
    stack: &mut Vec<String>,
    budget: &mut usize,
) -> Option<String> {
    if stack.len() > MAX_VAR_RESOLUTION_DEPTH {
        return None;
    }
    let bytes = value.as_bytes();
    let mut output = String::new();
    let mut index = 0;
    let mut quote = 0u8;
    let mut escaped = false;
    while index < bytes.len() {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        let byte = bytes[index];
        if quote != 0 {
            let char_len = value[index..].chars().next().map_or(1, char::len_utf8);
            output.push_str(&value[index..index + char_len]);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quote = 0;
            }
            index += char_len;
        } else if byte == b'\\' {
            let end = (index + 2).min(bytes.len());
            output.push_str(&value[index..end]);
            index = end;
        } else if byte == b'\'' || byte == b'"' {
            quote = byte;
            output.push(byte as char);
            index += 1;
        } else if starts_var_function(value, index) {
            let (end, name, fallback) = parse_var_call(value, index)?;
            let replacement = if let Some(variable) = variables.lookup(name) {
                if stack.iter().any(|entry| entry == name) {
                    None
                } else {
                    stack.push(name.to_string());
                    let resolved = resolve_var_value(variable, variables, stack, budget);
                    stack.pop();
                    resolved
                }
            } else {
                None
            };
            let replacement = replacement.or_else(|| {
                fallback.and_then(|fallback| resolve_var_value(fallback, variables, stack, budget))
            })?;
            output.push_str(&replacement);
            index = end;
        } else {
            let char_len = value[index..].chars().next().map_or(1, char::len_utf8);
            output.push_str(&value[index..index + char_len]);
            index += char_len;
        }
        if output.len() > MAX_CUSTOM_PROPERTY_VALUE_BYTES {
            return None;
        }
    }
    (quote == 0).then_some(output)
}

fn collect_stylesheets(
    doc: &Document,
    id: NodeId,
    order: &mut usize,
    rules: &mut Vec<Rule>,
    viewport_width: f32,
) {
    let Some(node) = doc.nodes.get(id) else {
        return;
    };
    if doc.tag_name(id) == Some("template") {
        return;
    }
    // Kiln runs only a small part of page scripts, so the styles a page
    // provides for script-less browsers (inside <noscript>) suit it better
    // than the script-dependent defaults. Only <style> blocks are used; the
    // rest of the <noscript> content stays unrendered.
    if matches!(&node.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("noscript")) {
        let raw = doc.text_content(id);
        for css in noscript_style_blocks(&raw) {
            for (selector, declarations) in parse_stylesheet(&css, viewport_width) {
                for sel in parse_selector_list(&selector) {
                    rules.push(Rule {
                        selector: sel,
                        declarations: declarations.clone(),
                        order: *order,
                        scope: Some(0),
                    });
                    *order += 1;
                }
            }
        }
        return;
    }
    let is_style =
        matches!(&node.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("style"));
    let media_matches = doc.attr(id, "media").map_or(true, |query| {
        media_query_list_matches(query, viewport_width)
    });
    if is_style && media_matches {
        let text = node
            .children
            .iter()
            .map(|&child| doc.text_content(child))
            .collect::<String>();
        let style_scope = element_shadow_scope(doc, id);
        for (selector, declarations) in parse_stylesheet(&text, viewport_width) {
            for piece in split_top(&selector, ',') {
                let (text, scope) = if style_scope == 0 {
                    (piece, Some(0))
                } else {
                    scope_shadow_selector(&piece, style_scope)
                };
                for sel in parse_selector_list(&text) {
                    rules.push(Rule {
                        selector: sel,
                        declarations: declarations.clone(),
                        order: *order,
                        scope,
                    });
                    *order += 1;
                }
            }
        }
    }
    for &child in &node.children {
        collect_stylesheets(doc, child, order, rules, viewport_width);
    }
}

/// Rules bucketed by the most selective key of their rightmost compound
/// (id, then first class, then tag), so each element is matched only
/// against rules that could apply to it.
struct RuleIndex {
    by_id: std::collections::HashMap<String, Vec<usize>>,
    by_class: std::collections::HashMap<String, Vec<usize>>,
    by_tag: std::collections::HashMap<String, Vec<usize>>,
    by_attr: std::collections::HashMap<String, Vec<usize>>,
    universal: Vec<usize>,
}

/// Whether a compound can never match in a static render (it requires a
/// dynamic state like `:hover`, or has an empty `:is()`).
fn compound_never_matches(compound: &SimpleSelector) -> bool {
    compound.pseudos.iter().any(|pseudo| match pseudo {
        PseudoClass::Never => true,
        PseudoClass::Is(list) => list.is_empty() || list.iter().all(compound_never_matches),
        _ => false,
    })
}

impl RuleIndex {
    fn new(rules: &[Rule]) -> Self {
        let mut index = Self {
            by_id: Default::default(),
            by_class: Default::default(),
            by_tag: Default::default(),
            by_attr: Default::default(),
            universal: Vec::new(),
        };
        for (i, rule) in rules.iter().enumerate() {
            if rule.selector.parts.iter().any(compound_never_matches) {
                continue;
            }
            let Some(subject) = rule.selector.parts.last() else {
                index.universal.push(i);
                continue;
            };
            // Keys are lowercase: the matcher compares ids and classes
            // ASCII case-insensitively.
            if let Some(id) = &subject.id {
                index.by_id.entry(id.to_ascii_lowercase()).or_default().push(i);
            } else if let Some(class) = subject.classes.first() {
                index.by_class.entry(class.to_ascii_lowercase()).or_default().push(i);
            } else if let Some(tag) = &subject.tag {
                index.by_tag.entry(tag.to_ascii_lowercase()).or_default().push(i);
            } else if let Some(attr) = subject.attrs.first() {
                index.by_attr.entry(attr.name.to_ascii_lowercase()).or_default().push(i);
            } else {
                index.universal.push(i);
            }
        }
        index
    }

    /// Indices (ascending) of the rules that might match element `id`.
    fn candidates(&self, doc: &Document, id: NodeId, out: &mut Vec<usize>) {
        out.clear();
        out.extend_from_slice(&self.universal);
        if let Some(tag) = doc.tag_name(id) {
            if let Some(list) = self.by_tag.get(&tag.to_ascii_lowercase()) {
                out.extend_from_slice(list);
            }
        }
        if let Some(element_id) = doc.attr(id, "id") {
            if let Some(list) = self.by_id.get(&element_id.to_ascii_lowercase()) {
                out.extend_from_slice(list);
            }
        }
        if let Some(classes) = doc.attr(id, "class") {
            for class in classes.split_whitespace() {
                if let Some(list) = self.by_class.get(&class.to_ascii_lowercase()) {
                    out.extend_from_slice(list);
                }
            }
        }
        if !self.by_attr.is_empty() {
            if let Some(node) = doc.nodes.get(id) {
                for (name, _) in &node.attrs {
                    if let Some(list) = self.by_attr.get(&name.to_ascii_lowercase()) {
                        out.extend_from_slice(list);
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}

/// Server-rendered animation libraries emit `style="opacity:0"` on content
/// that their scripts fade in; Kiln does not run those scripts, so the
/// content would stay invisible. An in-flow element with text whose zero
/// opacity comes from its inline style is treated as fully visible.
fn inline_opacity_is_entrance_animation(
    doc: &Document,
    id: NodeId,
    winners: &std::collections::HashMap<String, Winner>,
    style: &ComputedStyle,
) -> bool {
    winners.get("opacity").is_some_and(|winner| winner.inline_style)
        && !matches!(style.position, Position::Absolute | Position::Fixed)
        && style.visibility == Visibility::Visible
        && style.display != Display::None
        && !doc.rendered_text(id).trim().is_empty()
}

/// The contents of each `<style>` element in raw `<noscript>` markup.
fn noscript_style_blocks(raw: &str) -> Vec<String> {
    let lower = raw.to_ascii_lowercase();
    let mut blocks = Vec::new();
    let mut from = 0;
    while let Some(start) = lower[from..].find("<style") {
        let open = from + start;
        let Some(open_end) = lower[open..].find('>').map(|i| open + i + 1) else { break };
        let Some(close) = lower[open_end..].find("</style").map(|i| open_end + i) else { break };
        blocks.push(raw[open_end..close].to_string());
        from = close + 7;
        if blocks.len() >= 16 {
            break;
        }
    }
    blocks
}

/// CSS equivalents of presentational HTML attributes (bgcolor, align,
/// valign, width, cellpadding, <font color>, ...).
fn presentational_hints(doc: &Document, id: NodeId) -> Vec<(String, String)> {
    let Some(tag) = doc.tag_name(id) else { return Vec::new() };
    let tag = tag.to_ascii_lowercase();
    let node = &doc.nodes[id];
    if node.attrs.is_empty() && !matches!(tag.as_str(), "td" | "th") {
        return Vec::new();
    }
    let mut hints = Vec::new();
    let attr = |name: &str| doc.attr(id, name).map(str::trim).filter(|v| !v.is_empty());
    let length = |value: &str| -> Option<String> {
        if let Some(percent) = value.strip_suffix('%') {
            percent.trim().parse::<f32>().ok().map(|p| format!("{p}%"))
        } else {
            value.parse::<f32>().ok().filter(|v| *v >= 0.0).map(|v| format!("{v}px"))
        }
    };
    let color = |value: &str| -> String {
        // Legacy color attributes allow hex digits without the '#'.
        if value.len() == 6 && value.chars().all(|c| c.is_ascii_hexdigit()) {
            format!("#{value}")
        } else {
            value.to_string()
        }
    };
    if let Some(bg) = attr("bgcolor") {
        hints.push(("background-color".into(), color(bg)));
    }
    if let Some(bg) = attr("background").filter(|_| matches!(tag.as_str(), "body" | "table" | "td" | "th")) {
        hints.push(("background-image".into(), format!("url(\"{bg}\")")));
    }
    match tag.as_str() {
        // SVG width/height are presentation attributes: author CSS (even
        // `width: auto`) overrides them.
        "svg" => {
            for name in ["width", "height"] {
                if let Some(value) = attr(name).map(|v| v.trim_end_matches("px")).and_then(length) {
                    hints.push((name.into(), value));
                }
            }
        }
        "body" => {
            if let Some(text) = attr("text") {
                hints.push(("color".into(), color(text)));
            }
        }
        "font" => {
            if let Some(c) = attr("color") {
                hints.push(("color".into(), color(c)));
            }
            if let Some(size) = attr("size") {
                let level = if let Some(rel) = size.strip_prefix('+') {
                    rel.parse::<i32>().ok().map(|n| 3 + n)
                } else if let Some(rel) = size.strip_prefix('-') {
                    rel.parse::<i32>().ok().map(|n| 3 - n)
                } else {
                    size.parse::<i32>().ok()
                };
                if let Some(level) = level {
                    let px = [10, 13, 16, 18, 24, 32, 48][(level.clamp(1, 7) - 1) as usize];
                    hints.push(("font-size".into(), format!("{px}px")));
                }
            }
        }
        "table" => {
            if let Some(align) = attr("align") {
                match align.to_ascii_lowercase().as_str() {
                    "center" => {
                        hints.push(("margin-left".into(), "auto".into()));
                        hints.push(("margin-right".into(), "auto".into()));
                    }
                    "left" | "right" => hints.push(("float".into(), align.to_ascii_lowercase())),
                    _ => {}
                }
            }
            if let Some(spacing) = attr("cellspacing").and_then(length) {
                hints.push(("border-spacing".into(), spacing));
            }
            if let Some(border) = attr("border").and_then(|b| b.parse::<f32>().ok()).filter(|b| *b > 0.0) {
                hints.push(("border".into(), format!("{border}px outset #808080")));
            }
            if let Some(height) = attr("height").and_then(length) {
                hints.push(("height".into(), height));
            }
        }
        "td" | "th" | "tr" | "tbody" | "thead" | "tfoot" => {
            if let Some(align) = attr("align") {
                hints.push(("text-align".into(), align.to_ascii_lowercase()));
            }
            if let Some(valign) = attr("valign") {
                hints.push(("vertical-align".into(), valign.to_ascii_lowercase()));
            }
            if matches!(tag.as_str(), "td" | "th") {
                if let Some(width) = attr("width").and_then(length) {
                    hints.push(("width".into(), width));
                }
                if let Some(height) = attr("height").and_then(length) {
                    hints.push(("height".into(), height));
                }
                if attr("nowrap").is_some() || doc.attr(id, "nowrap").is_some() {
                    hints.push(("white-space".into(), "nowrap".into()));
                }
                // cellpadding / border come from the nearest table.
                let mut ancestor = node.parent;
                for _ in 0..8 {
                    let Some(a) = ancestor else { break };
                    if doc.tag_name(a).is_some_and(|t| t.eq_ignore_ascii_case("table")) {
                        if let Some(padding) = doc.attr(a, "cellpadding").and_then(|p| length(p.trim())) {
                            hints.push(("padding".into(), padding));
                        }
                        if doc
                            .attr(a, "border")
                            .and_then(|b| b.trim().parse::<f32>().ok())
                            .is_some_and(|b| b > 0.0)
                        {
                            hints.push(("border".into(), "1px inset #808080".into()));
                        }
                        break;
                    }
                    ancestor = doc.nodes[a].parent;
                }
            }
        }
        "img" | "object" => {
            if let Some(align) = attr("align") {
                let align = align.to_ascii_lowercase();
                if align == "left" || align == "right" {
                    hints.push(("float".into(), align));
                }
            }
        }
        "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            if let Some(align) = attr("align") {
                hints.push(("text-align".into(), align.to_ascii_lowercase()));
            }
        }
        "hr" => {
            if let Some(width) = attr("width").and_then(length) {
                hints.push(("width".into(), width));
            }
        }
        _ => {}
    }
    hints
}

/// A translation length: px plus a fraction of the box's own size.
fn parse_translate_length(value: &str, em: f32) -> Option<(f32, f32)> {
    let value = value.trim();
    if is_math_function(value) {
        return eval_math(value, em, 16.0).map(|v| (v.px, v.fraction));
    }
    if let Some(percent) = value.strip_suffix('%') {
        return percent.trim().parse::<f32>().ok().filter(|p| p.is_finite()).map(|p| (0.0, p / 100.0));
    }
    if value == "0" {
        return Some((0.0, 0.0));
    }
    parse_length(value, em, 16.0).filter(|v| v.is_finite()).map(|v| (v, 0.0))
}

/// Reads the translation of a transform list, ignoring rotation and
/// non-zero scales (which Kiln does not render). Returns the translation
/// and whether a zero scale collapses the box.
fn parse_transform(value: &str, em: f32) -> ([f32; 4], bool) {
    let mut out = [0.0f32; 4];
    let mut collapsed = false;
    let mut rest = value.trim();
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let Some(close) = matching_paren(rest, open) else { break };
        let args: Vec<String> = split_top(&rest[open + 1..close], ',').into_iter().map(|a| a.trim().to_string()).collect();
        let length = |i: usize| args.get(i).and_then(|a| parse_translate_length(a, em));
        let number = |i: usize| args.get(i).and_then(|a| a.parse::<f32>().ok());
        match name.as_str() {
            "translate" | "translate3d" => {
                if let Some((px, f)) = length(0) {
                    out[0] += px;
                    out[1] += f;
                }
                if let Some((px, f)) = length(1) {
                    out[2] += px;
                    out[3] += f;
                }
            }
            "translatex" => {
                if let Some((px, f)) = length(0) {
                    out[0] += px;
                    out[1] += f;
                }
            }
            "translatey" => {
                if let Some((px, f)) = length(0) {
                    out[2] += px;
                    out[3] += f;
                }
            }
            "scale" | "scale3d" | "scalex" | "scaley" => {
                if (0..args.len().min(2)).any(|i| number(i) == Some(0.0)) {
                    collapsed = true;
                }
            }
            "matrix" => {
                if args.len() == 6 {
                    if number(0) == Some(0.0) && number(3) == Some(0.0) && number(1) == Some(0.0) {
                        collapsed = true;
                    }
                    if let (Some(x), Some(y)) = (number(4), number(5)) {
                        out[0] += x;
                        out[2] += y;
                    }
                }
            }
            _ => {}
        }
        rest = rest[close + 1..].trim_start();
    }
    (out, collapsed)
}

/// `aspect-ratio`: `16 / 9`, `1.5`, or `auto 4/3` (the ratio is used).
fn parse_aspect_ratio(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    let value = value.strip_prefix("auto").unwrap_or(&value).trim();
    let value = value.strip_suffix("auto").unwrap_or(value).trim();
    if value.is_empty() {
        return None;
    }
    let ratio = match value.split_once('/') {
        Some((w, h)) => w.trim().parse::<f32>().ok()? / h.trim().parse::<f32>().ok()?,
        None => value.parse::<f32>().ok()?,
    };
    (ratio.is_finite() && ratio > 0.0).then_some(ratio)
}

/// The shadow tree an element belongs to (0 for the document tree).
fn element_shadow_scope(doc: &Document, id: NodeId) -> u32 {
    doc.attr(id, crate::html::SHADOW_SCOPE_ATTR)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Rewrite a selector from shadow tree `scope`'s stylesheet. `:host` and
/// `::slotted()` become attribute selectors on the host / slotted elements
/// (and the rule may then match outside the tree); other selectors are
/// confined to the tree.
fn scope_shadow_selector(selector: &str, scope: u32) -> (String, Option<u32>) {
    let mut text = selector.trim().to_string();
    let mut crosses = false;
    let host_attr = format!("[{}=\"{scope}\"]", crate::html::SHADOW_HOST_ATTR);
    let slotted_attr = format!("[{}=\"{scope}\"]", crate::html::SHADOW_SLOTTED_ATTR);
    for prefix in [":host-context(", ":host("] {
        while let Some(start) = text.find(prefix) {
            let inner_start = start + prefix.len();
            let Some(close) = matching_paren(&text, inner_start - 1) else { break };
            let inner = text[inner_start..close].to_string();
            let replacement = if prefix == ":host(" {
                format!("{host_attr}{inner}")
            } else {
                host_attr.clone()
            };
            text.replace_range(start..close + 1, &replacement);
            crosses = true;
        }
    }
    if text.contains(":host") {
        text = text.replace(":host", &host_attr);
        crosses = true;
    }
    while let Some(start) = text.find("::slotted(") {
        let inner_start = start + "::slotted(".len();
        let Some(close) = matching_paren(&text, inner_start - 1) else { break };
        let inner = text[inner_start..close].trim().to_string();
        // Drop the compound the pseudo-element hangs off (usually `slot`).
        let compound_start = text[..start]
            .rfind(|c: char| c.is_whitespace() || c == '>' || c == '+' || c == '~')
            .map_or(0, |i| i + 1);
        let inner = if inner == "*" { String::new() } else { inner };
        text.replace_range(compound_start..close + 1, &format!("{inner}{slotted_attr}"));
        crosses = true;
    }
    (text, if crosses { None } else { Some(scope) })
}

fn matching_paren(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in text.char_indices().skip_while(|(i, _)| *i < open) {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn inherited_style(parent: Option<&ComputedStyle>) -> ComputedStyle {
    let mut s = ComputedStyle::initial();
    if let Some(p) = parent {
        s.color = p.color;
        s.font_size = p.font_size;
        s.font_family = p.font_family;
        s.font_weight = p.font_weight;
        s.font_style = p.font_style;
        s.letter_spacing = p.letter_spacing;
        s.word_spacing = p.word_spacing;
        s.line_height = p.line_height;
        s.text_align = p.text_align;
        s.text_indent = p.text_indent;
        s.visibility = p.visibility;
        s.pointer_events = p.pointer_events;
        s.white_space = p.white_space;
        s.text_transform = p.text_transform;
        s.propagated_text_decoration = p.propagated_text_decoration;
        s.border_spacing = p.border_spacing;
        s.border_collapse = p.border_collapse;
    }
    s
}
fn consider(
    map: &mut std::collections::HashMap<String, Winner>,
    name: &str,
    value: &str,
    important: bool,
    inline_style: bool,
    specificity: (u32, u32, u32),
    order: usize,
) {
    let raw_name = name.trim();
    let raw_key = if raw_name.starts_with("--") {
        raw_name.to_string()
    } else {
        raw_name.to_ascii_lowercase()
    };
    let key = if raw_key == "text-decoration" {
        "text-decoration-line".to_string()
    } else {
        raw_key
    };
    let is_custom = key.starts_with("--");
    let has_vars = has_valid_var_functions(value);
    if key.is_empty()
        || (is_custom && !is_custom_property_name(&key))
        || (is_custom
            && (value.len() > MAX_CUSTOM_PROPERTY_VALUE_BYTES
                || (!map.contains_key(&key)
                    && map.len() >= MAX_CUSTOM_PROPERTIES_PER_ELEMENT
                    && map
                        .keys()
                        .filter(|existing| existing.starts_with("--"))
                        .count()
                        >= MAX_CUSTOM_PROPERTIES_PER_ELEMENT)))
        || (!is_custom && has_vars != Some(true) && !is_valid_declaration(&key, value))
    {
        return;
    }
    if key == "inset" && has_vars != Some(true) {
        let Some(values) = expand_inset_shorthand(value) else {
            return;
        };
        for (name, expanded_value) in ["top", "right", "bottom", "left"].into_iter().zip(values) {
            consider(
                map,
                name,
                &expanded_value,
                important,
                inline_style,
                specificity,
                order,
            );
        }
        return;
    }
    if key == "border-radius" && has_vars != Some(true) {
        let Some(values) = expand_border_radius_shorthand(value) else {
            return;
        };
        for (name, expanded_value) in [
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-right-radius",
            "border-bottom-left-radius",
        ]
        .into_iter()
        .zip(values)
        {
            consider(
                map,
                name,
                &expanded_value,
                important,
                inline_style,
                specificity,
                order,
            );
        }
        return;
    }
    let replace = map.get(&key).map_or(true, |w| {
        (important, inline_style, order >= ua_rule_count(), specificity, order)
            >= (w.important, w.inline_style, w.order >= ua_rule_count(), w.specificity, w.order)
    });
    if replace {
        map.insert(
            key,
            Winner {
                value: value.trim().to_string(),
                important,
                inline_style,
                specificity,
                order,
                seq: next_winner_seq(),
            },
        );
    }
}

fn is_valid_declaration(name: &str, value: &str) -> bool {
    // CSS-wide keywords are valid for every property. Inherited properties
    // already start from the parent's value; the rest keep their initial
    // value, so `unset`/`initial` (and usually `inherit`) need no parsing.
    if matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) {
        return true;
    }
    let finite_nonnegative_length = |value: &str| {
        parse_length(value, 16.0, 16.0).is_some_and(|length| length.is_finite() && length >= 0.0)
    };
    let nonnegative_flex_length = |value: &str| {
        parse_flex_length(value, 16.0, 16.0)
            .is_some_and(|length| length.is_finite() && length >= 0.0)
    };
    match name {
        "display" => parse_display(value).is_some(),
        "position" => {
            parse_position(value).is_some()
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "initial" | "inherit" | "unset"
                )
        }
        "inset" => expand_inset_shorthand(value).is_some(),
        "top" | "right" | "bottom" | "left" => {
            parse_inset_value(value, 16.0).is_some()
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "initial" | "inherit" | "unset"
                )
        }
        "visibility" => resolve_visibility(value, None).is_some(),
        "pointer-events" => resolve_pointer_events(value, None).is_some(),
        "box-sizing" => parse_box_sizing(value).is_some(),
        "border-radius" => {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "initial" | "inherit" | "unset"
            ) || parse_border_radius(value, 16.0).is_some()
        }
        "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-right-radius"
        | "border-bottom-left-radius" => {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "initial" | "inherit" | "unset"
            ) || parse_corner_radius(value, 16.0).is_some()
        }
        "flex-direction" => parse_flex_direction(value).is_some(),
        "flex-wrap" => parse_flex_wrap(value).is_some(),
        "flex-grow" | "flex-shrink" => parse_nonnegative_number(value).is_some(),
        "flex-basis" => parse_flex_basis(value, 16.0).is_some(),
        "justify-content" => parse_justify_content(value).is_some(),
        "align-items" | "justify-items" => parse_align_items(value).is_some(),
        "align-content" => parse_align_content(value).is_some(),
        "grid-template-columns" => parse_grid_track_list_with_auto_repeat(value, 16.0).is_some(),
        "grid-template-rows" => {
            parse_grid_track_list(value, 16.0).is_some()
        }
        "grid-auto-columns" | "grid-auto-rows" => parse_grid_track(value, 16.0).is_some(),
        "grid-template" => parse_grid_template_shorthand(value, 16.0).is_some(),
        "grid-template-areas" => parse_grid_template_areas(value).is_some(),
        "grid-area" => {
            parse_grid_area_name(value).is_some()
                || (split_top(value, '/').len() <= 4
                    && split_top(value, '/').iter().all(|part| {
                        parse_grid_line_named(part, &GridLineNames::NONE, false).is_some()
                    }))
        }
        "grid-auto-flow" => parse_grid_auto_flow(value).is_some(),
        "grid-column" | "grid-row" => {
            parse_grid_placement_named(value, &GridLineNames::NONE).is_some()
        }
        "grid-column-start" | "grid-column-end" | "grid-row-start" | "grid-row-end" => {
            parse_grid_line_named(value, &GridLineNames::NONE, false).is_some()
        }
        "gap" => {
            let tokens = value.split_ws_top_iter().collect::<Vec<_>>();
            (1..=2).contains(&tokens.len())
                && tokens.iter().all(|token| nonnegative_flex_length(token))
        }
        "row-gap" | "column-gap" => nonnegative_flex_length(value),
        "color" => is_css_color_value(value),
        "background-color" => {
            is_css_color_value(value)
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "initial" | "inherit" | "unset"
                )
        }
        "background-size" | "background-position" | "background-repeat" | "background-attachment"
        | "background-origin" | "background-clip" => true,
        "mask-image" | "mask-size" | "mask-position" | "mask-repeat" | "mask" | "clip" => true,
        "background" => {
            is_css_color_value(value)
                || parse_linear_gradient(value, 0x000000).is_some()
                || parse_background_shorthand(value).is_some()
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "none" | "initial" | "inherit" | "unset"
                )
        }
        "background-image" => {
            parse_linear_gradient(value, 0x000000).is_some()
                || first_background_layer_image(value).is_some()
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "none" | "initial" | "inherit" | "unset"
                )
        }
        "opacity" => {
            parse_opacity_value(value).is_some()
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "initial" | "inherit" | "unset"
                )
        }
        "object-fit" => {
            parse_object_fit(value).is_some()
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "initial" | "inherit" | "unset"
                )
        }
        "object-position" => {
            parse_object_position(value, 16.0, 16.0).is_some()
                || matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "initial" | "inherit" | "unset"
                )
        }
        "border-color" => expand_quad_values(value)
            .is_some_and(|values| values.iter().all(|value| is_border_color(value))),
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" => {
            is_border_color(value)
        }
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            parse_border_style(value).is_some()
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            parse_border_width(value, 16.0).is_some_and(|width| width.is_finite() && width >= 0.0)
        }
        "border-style" => expand_quad_values(value).is_some_and(|values| {
            values
                .iter()
                .all(|value| parse_border_style(value).is_some())
        }),
        // Any family list is valid; unknown families fall back at use time.
        "font-family" => value.split(',').all(|family| !family.trim().is_empty()),
        "font-size" => parse_font_size(value, None).is_some(),
        "font-weight" => parse_weight(value).is_some(),
        "font-style" => parse_font_style(value).is_some(),
        "letter-spacing" | "word-spacing" => parse_spacing(value, 16.0).is_some(),
        "line-height" => parse_line_height(value, 16.0).is_some(),
        "text-align" => parse_align(value).is_some(),
        "text-indent" => parse_text_indent(value, 16.0, None).is_some(),
        "text-decoration" | "text-decoration-line" => parse_text_decoration(value).is_some(),
        "text-transform" => parse_text_transform(value).is_some(),
        "white-space" => parse_white_space(value).is_some(),
        "width" => parse_width(value, 16.0).is_some(),
        "min-width" => parse_width(value, 16.0).is_some_and(|width| !matches!(width, Width::Auto)),
        "max-width" => {
            value.trim().eq_ignore_ascii_case("none")
                || parse_width(value, 16.0).is_some_and(|width| !matches!(width, Width::Auto))
        }
        "height" => value.trim().eq_ignore_ascii_case("auto") || finite_nonnegative_length(value),
        "min-height" | "max-height" => {
            matches!(value.trim().to_ascii_lowercase().as_str(), "auto" | "none")
                || finite_nonnegative_length(value)
        }
        "float" => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "none" | "left" | "right" | "inline-start" | "inline-end"
        ),
        "clear" => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "none" | "left" | "right" | "both" | "inline-start" | "inline-end"
        ),
        "overflow-x" | "overflow-y" => parse_overflow(value).is_some(),
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            parse_margin_side(value, 16.0).is_some()
        }
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            finite_nonnegative_length(value)
        }
        _ => true,
    }
}

/// `inherit` on non-inherited properties: copy the parent's computed value.
/// (Inherited properties already start from the parent's values.)
fn apply_explicit_inherit(
    style: &mut ComputedStyle,
    w: &std::collections::HashMap<String, Winner>,
    parent: Option<&ComputedStyle>,
) {
    let Some(parent) = parent else { return };
    let inherits = |name: &str| get(w, name).is_some_and(|v| v.trim().eq_ignore_ascii_case("inherit"));
    if inherits("display") {
        style.display = parent.display;
        style.display_contents = parent.display_contents;
    }
    macro_rules! copy {
        ($($name:literal => $($field:ident).+),* $(,)?) => {
            $(if inherits($name) { style.$($field).+ = parent.$($field).+.clone(); })*
        };
    }
    copy! {
        "box-sizing" => box_sizing,
        "flex-direction" => flex_direction,
        "flex-wrap" => flex_wrap,
        "flex-grow" => flex_grow,
        "flex-shrink" => flex_shrink,
        "flex-basis" => flex_basis,
        "row-gap" => row_gap,
        "column-gap" => column_gap,
        "justify-content" => justify_content,
        "align-items" => align_items,
        "align-content" => align_content,
        "justify-items" => justify_items,
        "grid-template-columns" => grid_template_columns,
        "grid-template-rows" => grid_template_rows,
        "grid-auto-flow" => grid_auto_flow,
        "background-color" => background,
        "background-image" => background_image,
        "width" => width,
        "min-width" => min_width,
        "max-width" => max_width,
        "height" => height,
        "min-height" => min_height,
        "max-height" => max_height,
        "overflow-x" => overflow_x,
        "overflow-y" => overflow_y,
        "z-index" => z_index,
        "order" => order,
        "vertical-align" => vertical_align,
        "aspect-ratio" => aspect_ratio,
    }
    // Shorthands set to `inherit` copy all of their longhands.
    if inherits("gap") || inherits("grid-gap") {
        style.row_gap = parent.row_gap;
        style.column_gap = parent.column_gap;
    }
    if inherits("flex") {
        style.flex_grow = parent.flex_grow;
        style.flex_shrink = parent.flex_shrink;
        style.flex_basis = parent.flex_basis;
    }
    if inherits("overflow") {
        style.overflow_x = parent.overflow_x;
        style.overflow_y = parent.overflow_y;
    }
    if inherits("margin") {
        style.margin = parent.margin;
        style.margin_auto = parent.margin_auto;
    }
    if inherits("padding") {
        style.padding = parent.padding;
    }
    for (side, name) in ["margin-top", "margin-right", "margin-bottom", "margin-left"].iter().enumerate() {
        if inherits(name) {
            style.margin[side] = parent.margin[side];
            style.margin_auto[side] = parent.margin_auto[side];
        }
    }
    for (side, name) in ["padding-top", "padding-right", "padding-bottom", "padding-left"].iter().enumerate() {
        if inherits(name) {
            style.padding[side] = parent.padding[side];
        }
    }
}

fn apply_winners(
    style: &mut ComputedStyle,
    w: &std::collections::HashMap<String, Winner>,
    parent: Option<&ComputedStyle>,
) {
    style.border_width = [3.0; 4];
    if let Some(x) = get(w, "display") {
        if let Some(v) = parse_display(x) {
            style.display = v;
            style.display_contents = x.trim().eq_ignore_ascii_case("contents");
        }
    }
    if let Some(x) = get(w, "position") {
        style.position = match x.trim().to_ascii_lowercase().as_str() {
            "initial" | "unset" => Position::Static,
            "inherit" => parent.map_or(Position::Static, |parent| parent.position),
            _ => parse_position(x).unwrap_or(Position::Static),
        };
    }
    if let Some(x) = get(w, "border-spacing") {
        let first = x.split_ws_top_iter().next().unwrap_or("");
        match first.to_ascii_lowercase().as_str() {
            "inherit" | "unset" => style.border_spacing = parent.map_or(0.0, |p| p.border_spacing),
            "initial" => style.border_spacing = 0.0,
            _ => {
                if let Some(v) = parse_length(first, style.font_size, 16.0) {
                    style.border_spacing = v.max(0.0);
                }
            }
        }
    }
    if let Some(x) = get(w, "border-collapse") {
        match x.trim().to_ascii_lowercase().as_str() {
            "collapse" => style.border_collapse = true,
            "separate" | "initial" => style.border_collapse = false,
            "inherit" | "unset" => style.border_collapse = parent.is_some_and(|p| p.border_collapse),
            _ => {}
        }
    }
    if let Some(x) = get(w, "transform") {
        let (translate, collapsed) = parse_transform(x, style.font_size);
        style.translate = translate;
        if collapsed {
            // scale(0) and similar make the box invisible.
            style.opacity = 0.0;
        }
    }
    if let Some(x) = get(w, "translate") {
        let parts = split_ws_top(x);
        if !x.trim().eq_ignore_ascii_case("none") {
            let first = parts.first().and_then(|v| parse_translate_length(v, style.font_size));
            let second = parts.get(1).and_then(|v| parse_translate_length(v, style.font_size));
            if let Some((px, fraction)) = first {
                style.translate[0] += px;
                style.translate[1] += fraction;
            }
            if let Some((px, fraction)) = second {
                style.translate[2] += px;
                style.translate[3] += fraction;
            }
        }
    }
    if let Some(x) = get(w, "scale") {
        let collapsed = split_ws_top(x).iter().any(|v| v.trim().parse::<f32>().is_ok_and(|n| n == 0.0));
        if collapsed {
            style.opacity = 0.0;
        }
    }
    if let Some(x) = get(w, "z-index") {
        let x = x.trim();
        style.z_index = if is_math_function(x) {
            eval_math(x, style.font_size, 16.0).map(|v| v.px.round() as i32)
        } else {
            x.parse::<i32>().ok()
        };
    }
    if let Some(x) = get(w, "aspect-ratio") {
        style.aspect_ratio = parse_aspect_ratio(x);
    }
    if let Some(x) = get(w, "order") {
        let x = x.trim();
        style.order = if is_math_function(x) {
            eval_math(x, style.font_size, 16.0).map_or(0, |v| v.px.round() as i32)
        } else {
            x.parse::<i32>().unwrap_or(0)
        };
    }
    if let Some(x) = get(w, "vertical-align") {
        style.vertical_align = match x.trim().to_ascii_lowercase().as_str() {
            "top" | "text-top" => VerticalAlign::Top,
            "middle" => VerticalAlign::Middle,
            "bottom" | "text-bottom" => VerticalAlign::Bottom,
            _ => VerticalAlign::Baseline,
        };
    }
    if let Some(x) = get(w, "visibility") {
        if let Some(v) = resolve_visibility(x, parent) {
            style.visibility = v;
        }
    }
    if let Some(x) = get(w, "pointer-events") {
        if let Some(v) = resolve_pointer_events(x, parent) {
            style.pointer_events = v;
        }
    }
    if let Some(x) = get(w, "opacity") {
        style.opacity = match x.trim().to_ascii_lowercase().as_str() {
            "initial" | "unset" => 1.0,
            "inherit" => parent.map_or(1.0, |parent| parent.opacity),
            _ => parse_opacity_value(x).unwrap_or(1.0),
        };
    }
    if let Some(x) = get(w, "object-fit") {
        style.object_fit = match x.trim().to_ascii_lowercase().as_str() {
            "initial" | "unset" => ObjectFit::Fill,
            "inherit" => parent.map_or(ObjectFit::Fill, |parent| parent.object_fit),
            _ => parse_object_fit(x).unwrap_or(ObjectFit::Fill),
        };
    }
    if let Some(x) = get(w, "box-sizing") {
        if let Some(v) = parse_box_sizing(x) {
            style.box_sizing = v;
        }
    }
    if let Some(x) = get(w, "flex-direction") {
        if let Some(v) = parse_flex_direction(x) {
            style.flex_direction = v;
        }
    }
    if let Some(x) = get(w, "flex-wrap") {
        if let Some(v) = parse_flex_wrap(x) {
            style.flex_wrap = v;
        }
    }
    if let Some(x) = get(w, "flex-grow") {
        if let Some(v) = parse_nonnegative_number(x) {
            style.flex_grow = v;
        }
    }
    if let Some(x) = get(w, "flex-shrink") {
        if let Some(v) = parse_nonnegative_number(x) {
            style.flex_shrink = v;
        }
    }
    if let Some(x) = get(w, "flex-basis") {
        if let Some(basis) = parse_flex_basis(x, style.font_size) {
            style.flex_basis = basis;
        }
    }
    if let Some(x) = get(w, "justify-content") {
        if let Some(v) = parse_justify_content(x) {
            style.justify_content = v;
        }
    }
    if let Some(x) = get(w, "align-items") {
        if let Some(v) = parse_align_items(x) {
            style.align_items = v;
        }
    }
    if let Some(x) = get(w, "align-content") {
        if let Some(v) = parse_align_content(x) {
            style.align_content = v;
        }
    }
    if let Some(x) = get(w, "grid-template") {
        if let Some((rows, columns, areas)) = parse_grid_template_shorthand(x, style.font_size) {
            style.grid_template_rows = rows;
            style.grid_template_columns = columns;
            style.grid_template_areas = areas;
        }
    }
    if let Some(x) = get(w, "grid-template-areas") {
        if let Some(v) = parse_grid_template_areas(x) {
            style.grid_template_areas = v;
        }
    }
    if let Some(x) = get(w, "grid-area") {
        if let Some(v) = parse_grid_area_name(x) {
            style.grid_area = v;
        }
    }
    if let Some(x) = get(w, "grid-template-columns") {
        if let Some((v, auto_repeat)) = parse_grid_track_list_with_auto_repeat(x, style.font_size) {
            style.grid_template_columns = v;
            style.grid_auto_repeat = auto_repeat;
            style.grid_column_line_names = grid_line_names(x);
        }
    }
    if let Some(x) = get(w, "grid-template-rows") {
        if let Some(v) = parse_grid_track_list(x, style.font_size) {
            style.grid_template_rows = v;
            style.grid_row_line_names = grid_line_names(x);
        }
    }
    if let Some(x) = get(w, "grid-auto-columns") {
        if let Some(v) = parse_grid_track(x, style.font_size) {
            style.grid_auto_columns = v;
        }
    }
    if let Some(x) = get(w, "grid-auto-rows") {
        if let Some(v) = parse_grid_track(x, style.font_size) {
            style.grid_auto_rows = v;
        }
    }
    if let Some(x) = get(w, "grid-auto-flow") {
        if let Some(v) = parse_grid_auto_flow(x) {
            style.grid_auto_flow = v;
        }
    }
    // Line names come from the parent grid container (plus the implicit
    // `<area>-start` / `<area>-end` lines of its template areas).
    let empty_names: Vec<(String, i32)> = Vec::new();
    let empty_areas: Vec<Vec<String>> = Vec::new();
    let (column_names, row_names, parent_areas) = match parent {
        Some(p) => (&p.grid_column_line_names, &p.grid_row_line_names, &p.grid_template_areas),
        None => (&empty_names, &empty_names, &empty_areas),
    };
    let column_lines = GridLineNames { names: column_names, areas: parent_areas, columns: true };
    let row_lines = GridLineNames { names: row_names, areas: parent_areas, columns: false };
    if let Some(x) = get(w, "grid-area").filter(|x| x.contains('/')) {
        // row-start / column-start / row-end / column-end
        let parts = split_top(x, '/');
        if parts.len() <= 4 {
            let row = match parts.get(2) {
                Some(end) => format!("{} / {}", parts[0].trim(), end.trim()),
                None => parts[0].trim().to_string(),
            };
            if let Some(v) = parse_grid_placement_named(&row, &row_lines) {
                style.grid_row = v;
            }
            if let Some(start) = parts.get(1) {
                let column = match parts.get(3) {
                    Some(end) => format!("{} / {}", start.trim(), end.trim()),
                    None => start.trim().to_string(),
                };
                if let Some(v) = parse_grid_placement_named(&column, &column_lines) {
                    style.grid_column = v;
                }
            }
        }
    }
    if let Some(x) = get(w, "grid-column") {
        if let Some(v) = parse_grid_placement_named(x, &column_lines) {
            style.grid_column = v;
        }
    }
    if let Some(x) = get(w, "grid-row") {
        if let Some(v) = parse_grid_placement_named(x, &row_lines) {
            style.grid_row = v;
        }
    }
    for (name, dst) in [
        ("grid-column-start", &mut style.grid_column.start),
        ("grid-column-end", &mut style.grid_column.end),
        ("grid-row-start", &mut style.grid_row.start),
        ("grid-row-end", &mut style.grid_row.end),
    ] {
        if let Some(x) = get(w, name) {
            let lines = if name.starts_with("grid-column") { &column_lines } else { &row_lines };
            let end_side = name.ends_with("-end");
            if let Some((line, span)) = parse_grid_line_named(x, lines, end_side) {
                *dst = line;
                if let Some(span) = span {
                    if name.starts_with("grid-column") {
                        style.grid_column.span = span;
                    } else {
                        style.grid_row.span = span;
                    }
                }
            }
        }
    }
    if let Some(x) = get(w, "justify-items") {
        if let Some(v) = parse_align_items(x) {
            style.justify_items = v;
        }
    }
    if let Some(x) = get(w, "gap") {
        let tokens: Vec<&str> = x.split_ws_top_iter().collect();
        if (1..=2).contains(&tokens.len()) {
            let values: Option<Vec<f32>> = tokens
                .iter()
                .map(|v| parse_flex_length(v, style.font_size, 16.0).map(|v| v.max(0.0)))
                .collect();
            if let Some(values) = values {
                if values.len() == 1 {
                    style.row_gap = values[0];
                    style.column_gap = values[0];
                } else {
                    style.row_gap = values[0];
                    style.column_gap = values[1];
                }
            }
        }
    }
    if let Some(x) = get(w, "row-gap") {
        if let Some(v) = parse_flex_length(x, style.font_size, 16.0) {
            style.row_gap = v.max(0.0);
        }
    }
    if let Some(x) = get(w, "column-gap") {
        if let Some(v) = parse_flex_length(x, style.font_size, 16.0) {
            style.column_gap = v.max(0.0);
        }
    }
    if let Some(x) = get(w, "color") {
        if x.trim().eq_ignore_ascii_case("initial") {
            style.color = 0;
        } else if !x.trim().eq_ignore_ascii_case("currentcolor") {
            if let Some(v) = parse_color(x) {
                style.color = v;
            }
        }
    }
    if let Some(x) = get(w, "background-color") {
        match x.trim().to_ascii_lowercase().as_str() {
            "initial" | "unset" => style.background = Some(encode_css_color(0, 0)),
            "inherit" => style.background = parent.and_then(|parent| parent.background),
            _ => {
                if let Some(v) = parse_color_or_current(x, style.color) {
                    style.background = Some(v);
                }
            }
        }
    }
    if let Some(x) = get(w, "background-image") {
        match x.trim().to_ascii_lowercase().as_str() {
            "none" | "initial" | "unset" => {
                style.background_gradient = None;
                style.background_image = None;
            }
            "inherit" => {
                style.background_gradient = parent.and_then(|parent| parent.background_gradient.clone());
                style.background_image = parent.and_then(|parent| parent.background_image.clone());
            }
            _ => {
                let layer = first_background_layer(x);
                style.background_gradient = parse_linear_gradient(&layer, style.color);
                style.background_image = first_background_layer_image(x);
            }
        }
    }
    // Masks: `-webkit-` prefixed names are normalized to the standard ones
    // when declarations are parsed.
    if let Some(x) = get(w, "mask") {
        if let Some(parts) = parse_background_shorthand(x) {
            style.mask_image = parts.image.as_deref().and_then(css_url_token);
            if let Some(v) = parts.position.as_deref().and_then(|v| parse_background_position(v, style.font_size)) {
                style.mask_position = v;
            }
            if let Some(v) = parts.size.as_deref().and_then(|v| parse_background_size(v, style.font_size)) {
                style.mask_size = v;
            }
            if let Some(v) = parts.repeat.as_deref().and_then(parse_background_repeat) {
                style.mask_repeat = v;
            }
        }
    }
    if let Some(x) = get(w, "clip") {
        style.clipped_away = clip_rect_hides(x);
    }
    if let Some(x) = get(w, "mask-image") {
        style.mask_image = first_background_layer_image(x);
    }
    if let Some(x) = get(w, "mask-size") {
        if let Some(v) = parse_background_size(&first_background_layer(x), style.font_size) {
            style.mask_size = v;
        }
    }
    if let Some(x) = get(w, "mask-position") {
        if let Some(v) = parse_background_position(&first_background_layer(x), style.font_size) {
            style.mask_position = v;
        }
    }
    if let Some(x) = get(w, "mask-repeat") {
        if let Some(v) = parse_background_repeat(&first_background_layer(x)) {
            style.mask_repeat = v;
        }
    }
    if let Some(x) = get(w, "background-size") {
        if let Some(v) = parse_background_size(&first_background_layer(x), style.font_size) {
            style.background_size = v;
        }
    }
    if let Some(x) = get(w, "background-position") {
        if let Some(v) = parse_background_position(&first_background_layer(x), style.font_size) {
            style.background_position = v;
        }
    }
    if let Some(x) = get(w, "background-repeat") {
        if let Some(v) = parse_background_repeat(&first_background_layer(x)) {
            style.background_repeat = v;
        }
    }
    if let Some(x) = get(w, "font-size") {
        if let Some(v) = parse_font_size(x, parent) {
            style.font_size = v;
        }
    }
    if let Some(x) = get(w, "font-family") {
        style.font_family = match x.trim().to_ascii_lowercase().as_str() {
            "initial" => FontFamily::SansSerif,
            "inherit" | "unset" => {
                parent.map_or(FontFamily::SansSerif, |parent| parent.font_family)
            }
            _ => parse_font_family(x).unwrap_or(FontFamily::SansSerif),
        };
    }
    for (index, name) in ["top", "right", "bottom", "left"].into_iter().enumerate() {
        if let Some(value) = get(w, name) {
            style.inset[index] = match value.trim().to_ascii_lowercase().as_str() {
                "initial" | "unset" => InsetValue::Auto,
                "inherit" => parent.map_or(InsetValue::Auto, |parent| parent.inset[index]),
                _ => parse_inset_value(value, style.font_size).unwrap_or(InsetValue::Auto),
            };
        }
    }
    for (index, corner) in ["top-left", "top-right", "bottom-right", "bottom-left"]
        .into_iter()
        .enumerate()
    {
        if let Some(x) = get(w, &format!("border-{corner}-radius")) {
            style.border_radius[index] = match x.trim().to_ascii_lowercase().as_str() {
                "initial" | "unset" => CornerRadius::ZERO,
                "inherit" => {
                    parent.map_or(CornerRadius::ZERO, |parent| parent.border_radius[index])
                }
                _ => parse_corner_radius(x, style.font_size).unwrap_or(CornerRadius::ZERO),
            };
        }
    }
    if let Some(x) = get(w, "grid-template-columns") {
        if let Some(v) = parse_grid_track_list(x, style.font_size) {
            style.grid_template_columns = v;
        }
    }
    if let Some(x) = get(w, "grid-template-rows") {
        if let Some(v) = parse_grid_track_list(x, style.font_size) {
            style.grid_template_rows = v;
        }
    }
    if let Some(x) = get(w, "grid-auto-columns") {
        if let Some(v) = parse_grid_track(x, style.font_size) {
            style.grid_auto_columns = v;
        }
    }
    if let Some(x) = get(w, "grid-auto-rows") {
        if let Some(v) = parse_grid_track(x, style.font_size) {
            style.grid_auto_rows = v;
        }
    }
    if let Some(x) = get(w, "font-weight") {
        if let Some(v) = parse_weight(x) {
            style.font_weight = v;
        }
    }
    if let Some(x) = get(w, "font-style") {
        if let Some(v) = parse_font_style(x) {
            style.font_style = v;
        }
    }
    if let Some(x) = get(w, "letter-spacing") {
        if let Some(v) = parse_spacing(x, style.font_size) {
            style.letter_spacing = v;
        }
    }
    if let Some(x) = get(w, "word-spacing") {
        if let Some(v) = parse_spacing(x, style.font_size) {
            style.word_spacing = v;
        }
    }
    if let Some(x) = get(w, "line-height") {
        if let Some(v) = parse_line_height(x, style.font_size) {
            style.line_height = v;
        }
    }
    if let Some(x) = get(w, "text-align") {
        if let Some(v) = parse_align(x) {
            style.text_align = v;
        }
    }
    if let Some(x) = get(w, "text-indent") {
        if let Some(v) = parse_text_indent(x, style.font_size, parent) {
            style.text_indent = v;
        }
    }
    if let Some(x) = get(w, "white-space") {
        if let Some(v) = parse_white_space(x) {
            style.white_space = v;
        }
    }
    if let Some(x) = get(w, "text-transform") {
        if let Some(v) = parse_text_transform(x) {
            style.text_transform = v;
        }
    }
    if let Some(x) = get(w, "font-family") {
        let first = x.split(',').next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
        if first.starts_with("material icons") || first.starts_with("material symbols") {
            style.text_transform = TextTransform::IconLigatures;
        } else if style.text_transform == TextTransform::IconLigatures {
            style.text_transform = TextTransform::None;
        }
    }
    if let Some(x) = get(w, "text-decoration-line") {
        if let Some(v) = parse_text_decoration(x) {
            style.text_decoration = v;
        }
    }
    let element_font_size = style.font_size;
    apply_margin(
        w,
        &mut style.margin,
        &mut style.margin_auto,
        element_font_size,
    );
    apply_box(w, "padding", &mut style.padding, element_font_size);
    if let Some(x) = get(w, "width") {
        if let Some(v) = parse_width(x, style.font_size) {
            style.width = v;
        }
    }
    if let Some(x) = get(w, "overflow-x") {
        if let Some(v) = parse_overflow(x) {
            style.overflow_x = v;
        }
    }
    if let Some(x) = get(w, "overflow-y") {
        if let Some(v) = parse_overflow(x) {
            style.overflow_y = v;
        }
    }
    if let Some(x) = get(w, "min-width") {
        if let Some(v) = parse_width(x, style.font_size) {
            if !matches!(v, Width::Auto) {
                style.min_width = v;
            }
        }
    }
    if let Some(x) = get(w, "max-width") {
        style.max_width = if x.eq_ignore_ascii_case("none") {
            None
        } else {
            parse_width(x, style.font_size).filter(|v| !matches!(v, Width::Auto))
        };
    }
    if let Some(x) = get(w, "height") {
        // Percentage heights need a definite containing-block height, which this
        // engine does not track, so they behave as `auto`.
        style.height_percent = x
            .trim()
            .strip_suffix('%')
            .and_then(|p| p.trim().parse::<f32>().ok())
            .filter(|p| p.is_finite() && *p >= 0.0)
            .map(|p| p / 100.0);
        style.height = if x.trim().ends_with('%') {
            None
        } else {
            parse_length(x, style.font_size, 16.0)
        };
    }
    if let Some(x) = get(w, "min-height") {
        style.min_height = if x.trim().ends_with('%') {
            None
        } else {
            parse_length(x, style.font_size, 16.0)
        };
    }
    if let Some(x) = get(w, "max-height") {
        style.max_height = if x.trim().ends_with('%') {
            None
        } else {
            parse_length(x, style.font_size, 16.0)
        };
    }
    if let Some(x) = get(w, "float") {
        style.float = match x.trim().to_ascii_lowercase().as_str() {
            "left" | "inline-start" => Float::Left,
            "right" | "inline-end" => Float::Right,
            _ => Float::None,
        };
    }
    if let Some(x) = get(w, "clear") {
        style.clear = match x.trim().to_ascii_lowercase().as_str() {
            "left" | "inline-start" => Clear::Left,
            "right" | "inline-end" => Clear::Right,
            "both" => Clear::Both,
            _ => Clear::None,
        };
    }
    if let Some(x) = get(w, "border-width") {
        apply_border_box_value(x, &mut style.border_width, style.font_size);
    }
    style.border_explicit = w
        .keys()
        .any(|name| name.starts_with("border-") && !is_border_radius_property(name));
    for (i, n) in ["top", "right", "bottom", "left"].iter().enumerate() {
        if let Some(x) = get(w, &format!("margin-{n}")) {
            if let Some(v) = parse_length(x, style.font_size, 16.0) {
                style.margin[i] = v;
            }
        }
        if let Some(x) = get(w, &format!("padding-{n}")) {
            if let Some(v) = parse_length(x, style.font_size, 16.0) {
                style.padding[i] = v;
            }
        }
        if let Some(x) = get(w, &format!("border-{n}-width")) {
            if let Some(v) = parse_border_width(x, style.font_size) {
                style.border_width[i] = v;
            }
        }
        style.border_color[i] = get(w, &format!("border-{n}-color"))
            .and_then(|value| parse_border_color(value, style.color))
            .unwrap_or(style.color);
        if let Some(x) = get(w, &format!("border-{n}-style")) {
            if let Some(value) = parse_border_style(x) {
                style.border_style[i] = value;
            }
        }
        if style.border_style[i] == BorderStyle::None {
            style.border_width[i] = 0.0;
        } else if get(w, &format!("border-{n}-width")).is_none() {
            style.border_width[i] = 3.0;
        }
    }
    if let Some(value) = get(w, "object-position") {
        style.object_position = match value.trim().to_ascii_lowercase().as_str() {
            "initial" | "unset" => ObjectPosition::CENTER,
            "inherit" => parent.map_or(ObjectPosition::CENTER, |parent| parent.object_position),
            _ => parse_object_position(value, style.font_size, 16.0)
                .unwrap_or(ObjectPosition::CENTER),
        };
    }
    apply_explicit_inherit(style, w, parent);
}
fn get<'a>(w: &'a std::collections::HashMap<String, Winner>, n: &str) -> Option<&'a str> {
    w.get(n).map(|x| x.value.as_str())
}
fn apply_box(
    w: &std::collections::HashMap<String, Winner>,
    name: &str,
    dst: &mut [f32; 4],
    base: f32,
) {
    if let Some(x) = get(w, name) {
        apply_box_value(x, dst, base);
    }
    for (i, n) in ["top", "right", "bottom", "left"].iter().enumerate() {
        if let Some(x) = get(w, &format!("{name}-{n}")) {
            if let Some(v) = parse_length(x, base, base) {
                dst[i] = v;
            }
        }
    }
}

fn apply_margin(
    w: &std::collections::HashMap<String, Winner>,
    dst: &mut [f32; 4],
    auto: &mut [bool; 4],
    base: f32,
) {
    if let Some(value) = get(w, "margin") {
        apply_margin_value(value, dst, auto, base);
    }
    for (index, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
        if let Some(value) = get(w, &format!("margin-{side}")) {
            if let Some(value) = parse_margin_side(value, base) {
                match value {
                    Some(length) => {
                        dst[index] = length;
                        auto[index] = false;
                    }
                    None => {
                        dst[index] = 0.0;
                        auto[index] = true;
                    }
                }
            }
        }
    }
}

fn apply_margin_value(value: &str, dst: &mut [f32; 4], auto: &mut [bool; 4], base: f32) {
    let Some(values) = parse_box_values(value, base, true) else {
        return;
    };
    let expanded = match values.as_slice() {
        [all] => [*all, *all, *all, *all],
        [vertical, horizontal] => [*vertical, *horizontal, *vertical, *horizontal],
        [top, horizontal, bottom] => [*top, *horizontal, *bottom, *horizontal],
        [top, right, bottom, left] => [*top, *right, *bottom, *left],
        _ => return,
    };
    for (index, value) in expanded.into_iter().enumerate() {
        if let Some(length) = value {
            dst[index] = length;
            auto[index] = false;
        } else {
            dst[index] = 0.0;
            auto[index] = true;
        }
    }
}

fn parse_margin_side(value: &str, base: f32) -> Option<Option<f32>> {
    if value.trim().eq_ignore_ascii_case("auto") {
        Some(None)
    } else {
        parse_length(value, base, base)
            .filter(|value| value.is_finite())
            .map(Some)
    }
}

fn parse_box_values(value: &str, base: f32, allow_auto: bool) -> Option<Vec<Option<f32>>> {
    let tokens = value.split_ws_top_iter().collect::<Vec<_>>();
    if !(1..=4).contains(&tokens.len()) {
        return None;
    }
    tokens
        .into_iter()
        .map(|token| {
            if allow_auto && token.eq_ignore_ascii_case("auto") {
                Some(None)
            } else {
                parse_length(token, base, base)
                    .filter(|value| value.is_finite())
                    .map(Some)
            }
        })
        .collect()
}

fn apply_box_value(x: &str, dst: &mut [f32; 4], base: f32) {
    let Some(a) = x
        .split_ws_top_iter()
        .map(|value| {
            parse_length(value, base, base).filter(|length| length.is_finite() && *length >= 0.0)
        })
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    if !(1..=4).contains(&a.len()) {
        return;
    }
    if a.len() == 1 {
        dst.fill(a[0]);
    } else if a.len() == 2 {
        dst[0] = a[0];
        dst[2] = a[0];
        dst[1] = a[1];
        dst[3] = a[1];
    } else if a.len() == 3 {
        dst[0] = a[0];
        dst[1] = a[1];
        dst[2] = a[2];
        dst[3] = a[1];
    } else if a.len() == 4 {
        dst.copy_from_slice(&a);
    }
}

/// A closed `<details>` renders only its first `<summary>`; author styles
/// cannot reveal the rest (browsers hide it in the element's shadow tree).
fn hidden_by_closed_details(doc: &Document, id: NodeId) -> bool {
    let Some(parent) = doc.nodes[id].parent else { return false };
    if !doc.tag_name(parent).is_some_and(|tag| tag.eq_ignore_ascii_case("details"))
        || doc.attr(parent, "open").is_some()
    {
        return false;
    }
    let first_summary = doc.nodes[parent]
        .children
        .iter()
        .copied()
        .find(|&child| doc.tag_name(child).is_some_and(|tag| tag.eq_ignore_ascii_case("summary")));
    first_summary != Some(id)
}

/// `KILN_DEBUG_STYLE=<substring>` prints the cascade winners of elements
/// whose label `parent-tag parent-id#id>tag.classes` contains it.
fn debug_style_needle() -> Option<&'static String> {
    static NEEDLE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NEEDLE
        .get_or_init(|| std::env::var("KILN_DEBUG_STYLE").ok().filter(|v| !v.is_empty()))
        .as_ref()
}

/// Number of UA rules: cascade orders below this belong to the UA origin,
/// which loses to author styles (and presentational hints) regardless of
/// specificity.
fn ua_rule_count() -> usize {
    static COUNT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *COUNT.get_or_init(|| ua_rules().len())
}

fn ua_rules() -> Vec<Rule> {
    let mut o = 0;
    let mut v = Vec::new();
    for (s, d) in [
        ("html", "display:block"),
        ("body", "display:block;margin:8px"),
        (
            "address,article,aside,blockquote,details,div,dl,fieldset,figcaption,figure,footer,form,hgroup,header,hr,main,nav,section,summary",
            "display:block",
        ),
        ("dialog", "display:none"),
        ("dialog[open]", "display:block"),
        ("p", "display:block;margin:1em 0"),
        (
            "h1",
            "display:block;font-size:2em;font-weight:700;margin:.67em 0",
        ),
        (
            "h2",
            "display:block;font-size:1.5em;font-weight:700;margin:.83em 0",
        ),
        (
            "h3",
            "display:block;font-size:1.17em;font-weight:700;margin:1em 0",
        ),
        (
            "h4,h5,h6",
            "display:block;font-size:1em;font-weight:700;margin:1.33em 0",
        ),
        ("ul,ol", "display:block;margin:1em 0;padding-left:40px"),
        ("li", "display:block"),
        ("dt", "display:block"),
        ("dd", "display:block;margin-left:40px"),
        ("a", "color:#0000ee;text-decoration:underline"),
        ("b,strong,th", "font-weight:700"),
        ("table", "display:table;border-spacing:2px"),
        ("td,th", "padding:1px;vertical-align:middle"),
        ("th", "text-align:center"),
        ("center", "display:block;text-align:center"),
        // <center> centers block-level tables (like -webkit-center), but
        // legacy tables do not inherit its text alignment.
        ("center>table", "margin-left:auto;margin-right:auto"),
        ("center table", "text-align:left"),
        ("i,em,cite,dfn,var", "font-style:italic"),
        ("pre,listing,code", "font-family:monospace"),
        (
            "pre,listing",
            "display:block;margin:1em 0;white-space:pre",
        ),
        ("script,style,head,template,noscript", "display:none"),
        (
            "area,base,basefont,datalist,link,meta,noembed,noframes,param,rp,title",
            "display:none",
        ),
        ("[hidden],input[type=hidden i],audio:not([controls])", "display:none"),
        // Popovers start closed; closed <details> shows only its summary.
        ("[popover]", "display:none"),
        ("details:not([open])>:not(summary)", "display:none"),
        ("blockquote,figure", "margin:1em 40px"),
        ("dl", "margin:1em 0"),
        ("ul ul,ol ol,ul ol,ol ul", "margin-top:0;margin-bottom:0"),
        ("address", "font-style:italic"),
        ("small,sub,sup", "font-size:.83em"),
        ("big", "font-size:1.2em"),
        ("u,ins", "text-decoration:underline"),
        ("s,strike,del", "text-decoration:line-through"),
        ("mark", "background-color:#ff0;color:#000"),
        ("kbd,samp,tt", "font-family:monospace"),
        ("legend,caption", "display:block"),
        ("caption", "text-align:center"),
    ] {
        for ss in parse_selector_list(s) {
            v.push(Rule {
                selector: ss,
                declarations: parse_declarations(d),
                order: o,
                scope: None,
            });
            o += 1;
        }
    }
    v
}
fn parse_stylesheet(s: &str, viewport_width: f32) -> Vec<(String, Vec<Declaration>)> {
    let mut out = Vec::new();
    let mut text = s.replace("/*", "\u{0}");
    while let Some(a) = text.find('\u{0}') {
        if let Some(b) = text[a + 1..].find("*/") {
            text.replace_range(a..a + b + 3, "");
        } else {
            break;
        }
    }
    parse_rule_list(&text, viewport_width, true, &mut out);
    out
}

fn parse_rule_list(
    source: &str,
    viewport_width: f32,
    parent_matches: bool,
    out: &mut Vec<(String, Vec<Declaration>)>,
) {
    let mut cursor = 0;
    while cursor < source.len() {
        while cursor < source.len()
            && (source.as_bytes()[cursor].is_ascii_whitespace()
                || source.as_bytes()[cursor] == b';')
        {
            cursor += 1;
        }
        let Some((delimiter, kind)) = next_css_delimiter(source, cursor) else {
            break;
        };
        match kind {
            b';' => cursor = delimiter + 1,
            b'}' => break,
            b'{' => {
                let prelude = source[cursor..delimiter].trim();
                let Some(close) = matching_css_brace(source, delimiter) else {
                    break;
                };
                let body = &source[delimiter + 1..close];
                if prelude
                    .as_bytes()
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"@media"))
                {
                    let query = prelude[6..].trim();
                    if parent_matches && media_query_list_matches(query, viewport_width) {
                        parse_rule_list(body, viewport_width, true, out);
                    }
                } else if grouping_rule_applies(prelude) {
                    // @layer / @supports / @container / @scope: keep their rules.
                    // Layer ordering is approximated by source order.
                    if parent_matches {
                        parse_rule_list(body, viewport_width, true, out);
                    }
                } else if parent_matches && !prelude.starts_with('@') && !prelude.is_empty() {
                    parse_style_rule_body(prelude, body, viewport_width, out, 0);
                }
                cursor = close + 1;
            }
            _ => break,
        }
    }
}

/// A style rule's body: its declarations plus any nested rules (CSS
/// Nesting), which are flattened with `&` replaced by the parent selector.
fn parse_style_rule_body(
    selector: &str,
    body: &str,
    viewport_width: f32,
    out: &mut Vec<(String, Vec<Declaration>)>,
    depth: usize,
) {
    const MAX_NESTING_DEPTH: usize = 16;
    if !body.contains('{') || depth >= MAX_NESTING_DEPTH {
        let declarations = parse_declarations(body);
        if !declarations.is_empty() {
            out.push((selector.to_string(), declarations));
        }
        return;
    }
    let mut declarations_text = String::new();
    let mut nested = Vec::new();
    let mut cursor = 0;
    let mut segment_start = 0;
    while cursor < body.len() {
        let Some((delimiter, kind)) = next_css_delimiter(body, cursor) else {
            break;
        };
        match kind {
            b';' => {
                declarations_text.push_str(&body[segment_start..=delimiter]);
                cursor = delimiter + 1;
                segment_start = cursor;
            }
            b'{' => {
                let Some(close) = matching_css_brace(body, delimiter) else {
                    break;
                };
                let prelude = body[segment_start..delimiter].trim().to_string();
                nested.push((prelude, &body[delimiter + 1..close]));
                cursor = close + 1;
                segment_start = cursor;
            }
            _ => {
                cursor = delimiter + 1;
            }
        }
    }
    if segment_start < body.len() {
        declarations_text.push_str(&body[segment_start..]);
    }
    let declarations = parse_declarations(&declarations_text);
    if !declarations.is_empty() {
        out.push((selector.to_string(), declarations));
    }
    for (prelude, nested_body) in nested {
        let lower = prelude.to_ascii_lowercase();
        if let Some(query) = lower.strip_prefix("@media") {
            if media_query_list_matches(query.trim(), viewport_width) {
                parse_style_rule_body(selector, nested_body, viewport_width, out, depth + 1);
            }
        } else if prelude.starts_with('@') {
            if grouping_rule_applies(&prelude) {
                parse_style_rule_body(selector, nested_body, viewport_width, out, depth + 1);
            }
        } else if let Some(combined) = nest_selector(selector, &prelude) {
            parse_style_rule_body(&combined, nested_body, viewport_width, out, depth + 1);
        }
    }
}

/// Resolves a nested selector against its parent: `&` becomes the parent;
/// a selector without `&` is a descendant (or uses its leading combinator).
fn nest_selector(parent: &str, nested: &str) -> Option<String> {
    const MAX_ALTERNATIVES: usize = 64;
    let parents = split_top(parent, ',');
    let children = split_top(nested, ',');
    if parents.len() * children.len() > MAX_ALTERNATIVES {
        return None;
    }
    let mut combined = Vec::new();
    for child in &children {
        let child = child.trim();
        if child.is_empty() {
            return None;
        }
        for parent in &parents {
            let parent = parent.trim();
            combined.push(if child.contains('&') {
                child.replace('&', parent)
            } else {
                format!("{parent} {child}")
            });
        }
    }
    Some(combined.join(", "))
}

/// Whether a conditional/grouping at-rule's contents should be used.
fn grouping_rule_applies(prelude: &str) -> bool {
    let lower = prelude.to_ascii_lowercase();
    if lower.starts_with("@layer") || lower.starts_with("@container") || lower.starts_with("@scope") {
        return true;
    }
    if let Some(condition) = lower.strip_prefix("@supports") {
        return supports_condition_holds(condition.trim());
    }
    false
}

/// A small `@supports` evaluator: negations of features Kiln lacks are true,
/// selector() tests and declarations Kiln understands are true.
fn supports_condition_holds(condition: &str) -> bool {
    let condition = condition.trim();
    if let Some(rest) = condition.strip_prefix("not") {
        return !supports_condition_holds(rest);
    }
    if condition.contains(" or ") {
        return condition.split(" or ").any(supports_condition_holds);
    }
    if condition.contains(" and ") {
        return condition.split(" and ").all(supports_condition_holds);
    }
    let inner = condition.trim_start_matches('(').trim_end_matches(')').trim();
    if inner.starts_with("selector(") {
        return true;
    }
    match inner.split_once(':') {
        Some((property, value)) => {
            let property = property.trim();
            let value = value.trim();
            // Features Kiln cannot render: report them unsupported so sites
            // use their fallbacks.
            !matches!(
                property,
                "backdrop-filter" | "-webkit-backdrop-filter" | "container-type" | "anchor-name"
                    | "position-anchor" | "view-transition-name" | "text-wrap"
            ) && !(property == "display" && (value == "contents" || value == "subgrid"))
                && !value.starts_with("color-mix(")
                && !value.starts_with("oklch(")
                && !value.starts_with("lab(")
        }
        None => true,
    }
}

fn next_css_delimiter(source: &str, start: usize) -> Option<(usize, u8)> {
    let bytes = source.as_bytes();
    let (mut parens, mut brackets) = (0usize, 0usize);
    let mut quote = 0u8;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate().skip(start) {
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote || byte == b'\n' {
                // An unescaped newline ends a bad string, so a stray quote
                // cannot swallow the rest of the stylesheet.
                quote = 0;
            }
            continue;
        }
        // An escape outside strings (Tailwind's `.w-\[2px\]`) makes the next
        // character part of an identifier, not a bracket or brace.
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' => escaped = true,
            b'\'' | b'"' => quote = byte,
            b'(' => parens += 1,
            b')' => parens = parens.saturating_sub(1),
            b'[' => brackets += 1,
            b']' => brackets = brackets.saturating_sub(1),
            b'{' | b'}' | b';' if parens == 0 && brackets == 0 => {
                return Some((index, byte));
            }
            _ => {}
        }
    }
    None
}

fn matching_css_brace(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let (mut depth, mut quote, mut escaped) = (1usize, 0u8, false);
    for (index, &byte) in bytes.iter().enumerate().skip(open + 1) {
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote || byte == b'\n' {
                // An unescaped newline ends a bad string, so a stray quote
                // cannot swallow the rest of the stylesheet.
                quote = 0;
            }
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' => escaped = true,
            b'\'' | b'"' => quote = byte,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

pub fn media_query_list_matches(query_list: &str, viewport_width: f32) -> bool {
    split_top(query_list, ',')
        .iter()
        .any(|query| media_query_matches(query, viewport_width))
}

fn media_query_matches(query: &str, viewport_width: f32) -> bool {
    let mut query = query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return false;
    }
    if let Some(rest) = query.strip_prefix("only ") {
        query = rest.trim().to_string();
    }
    let negated = if let Some(rest) = query.strip_prefix("not ") {
        query = rest.trim().to_string();
        true
    } else {
        false
    };
    let parts = split_media_and(&query);
    if parts.iter().any(|part| part.is_empty()) {
        return false;
    }
    let mut conditions = parts.as_slice();
    let mut media_type_matches = true;
    if !parts[0].starts_with('(') {
        media_type_matches = matches!(parts[0], "all" | "screen");
        conditions = &parts[1..];
    }
    let conditions_match = media_type_matches
        && conditions
            .iter()
            .all(|condition| media_condition_matches(condition, viewport_width));
    conditions_match != negated
}

fn split_media_and(query: &str) -> Vec<&str> {
    let bytes = query.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0
            && index > 0
            && bytes[index..].starts_with(b"and")
            && (bytes[index - 1].is_ascii_whitespace() || bytes[index - 1] == b')')
            && bytes
                .get(index + 3)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'(')
        {
            parts.push(query[start..index].trim());
            index += 3;
            start = index;
        }
        index += 1;
    }
    parts.push(query[start..].trim());
    parts
}

/// Kiln has no real viewport height in style computation; media queries
/// assume a typical desktop window.
const ASSUMED_VIEWPORT_HEIGHT: f32 = 800.0;

fn media_condition_matches(condition: &str, viewport_width: f32) -> bool {
    let condition = condition.trim();
    if let Some(rest) = condition.strip_prefix("not ") {
        return !media_condition_matches(rest, viewport_width);
    }
    // `(a) or (b)` at the top level.
    let alternatives = split_media_keyword(condition, "or");
    if alternatives.len() > 1 {
        return alternatives.iter().any(|alt| media_condition_matches(alt, viewport_width));
    }
    let Some(inner) = condition
        .strip_prefix('(')
        .and_then(|x| x.strip_suffix(')'))
    else {
        return false;
    };
    let inner = inner.trim();
    // Nested condition: `((a) and (b))`, `(not (a))`.
    if inner.starts_with('(') || inner.starts_with("not ") {
        return split_media_and(inner)
            .iter()
            .all(|part| media_condition_matches(part, viewport_width));
    }
    if let Some(result) = media_keyword_feature(inner, viewport_width) {
        return result;
    }
    if inner.contains('<') || inner.contains('>') || inner.contains('=') {
        return media_range_matches(inner, viewport_width);
    }
    let Some((feature, value)) = inner.split_once(':') else {
        return false;
    };
    let feature = feature.trim();
    if matches!(feature, "min-height" | "max-height" | "height") {
        let Some(value) = parse_media_length(value) else { return false };
        return match feature {
            "min-height" => ASSUMED_VIEWPORT_HEIGHT >= value,
            "max-height" => ASSUMED_VIEWPORT_HEIGHT <= value,
            _ => (ASSUMED_VIEWPORT_HEIGHT - value).abs() < 0.001,
        };
    }
    let Some(value) = parse_media_length(value) else {
        return false;
    };
    match feature.trim() {
        "min-width" => viewport_width >= value,
        "max-width" => viewport_width <= value,
        "width" => (viewport_width - value).abs() < 0.001,
        _ => false,
    }
}

/// Splits a media condition on a top-level keyword (` or `).
fn split_media_keyword<'a>(condition: &'a str, keyword: &str) -> Vec<&'a str> {
    let bytes = condition.as_bytes();
    let needle = format!(" {keyword} ");
    let mut parts = Vec::new();
    let (mut depth, mut start, mut index) = (0usize, 0usize, 0usize);
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && condition[index..].starts_with(&needle) {
            parts.push(condition[start..index].trim());
            index += needle.len();
            start = index;
            continue;
        }
        index += 1;
    }
    parts.push(condition[start..].trim());
    parts
}

/// Non-width media features, answered for a desktop screen with a mouse,
/// light colour scheme, standard motion and contrast, at 1x density.
fn media_keyword_feature(inner: &str, viewport_width: f32) -> Option<bool> {
    let (feature, value) = match inner.split_once(':') {
        Some((f, v)) => (f.trim(), Some(v.trim())),
        None => (inner.trim(), None),
    };
    let ratio = |text: &str| -> Option<f32> {
        let (w, h) = text.split_once('/').unwrap_or((text, "1"));
        let (w, h) = (w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?);
        (h > 0.0).then_some(w / h)
    };
    let dppx = |text: &str| -> Option<f32> {
        let text = text.trim();
        if let Some(n) = text.strip_suffix("dppx").or_else(|| text.strip_suffix('x')) {
            n.trim().parse().ok()
        } else if let Some(n) = text.strip_suffix("dpi") {
            n.trim().parse::<f32>().ok().map(|v| v / 96.0)
        } else if let Some(n) = text.strip_suffix("dpcm") {
            n.trim().parse::<f32>().ok().map(|v| v * 2.54 / 96.0)
        } else {
            text.parse().ok()
        }
    };
    let aspect = viewport_width / ASSUMED_VIEWPORT_HEIGHT;
    Some(match (feature, value) {
        ("hover" | "any-hover", None) => true,
        ("hover" | "any-hover", Some(v)) => v == "hover",
        ("pointer" | "any-pointer", None) => true,
        ("pointer" | "any-pointer", Some(v)) => v == "fine",
        ("color", _) | ("color-gamut", Some("srgb")) => true,
        ("monochrome" | "grid", None) => false,
        ("monochrome", Some(v)) => v == "0",
        ("prefers-color-scheme", Some(v)) => v == "light",
        ("prefers-reduced-motion" | "prefers-reduced-transparency" | "prefers-reduced-data", Some(v)) => {
            v == "no-preference"
        }
        ("prefers-contrast", Some(v)) => v == "no-preference",
        ("forced-colors", Some(v)) | ("inverted-colors", Some(v)) => v == "none",
        ("display-mode", Some(v)) => v == "browser",
        ("scripting", Some(v)) => v == "enabled",
        ("update", Some(v)) => v == "fast",
        ("overflow-block" | "overflow-inline", Some(v)) => v == "scroll",
        ("orientation", Some(v)) => {
            (v == "landscape") == (viewport_width >= ASSUMED_VIEWPORT_HEIGHT)
        }
        ("min-aspect-ratio", Some(v)) => aspect >= ratio(v)?,
        ("max-aspect-ratio", Some(v)) => aspect <= ratio(v)?,
        ("aspect-ratio", Some(v)) => (aspect - ratio(v)?).abs() < 0.01,
        ("-webkit-min-device-pixel-ratio" | "min--moz-device-pixel-ratio", Some(v)) => 1.0 >= v.parse::<f32>().ok()?,
        ("-webkit-max-device-pixel-ratio" | "max--moz-device-pixel-ratio", Some(v)) => 1.0 <= v.parse::<f32>().ok()?,
        ("min-resolution", Some(v)) => 1.0 >= dppx(v)?,
        ("max-resolution", Some(v)) => 1.0 <= dppx(v)?,
        ("resolution", Some(v)) => (dppx(v)? - 1.0).abs() < 0.01,
        _ => return None,
    })
}

#[derive(Clone, Copy)]
enum MediaRangeValue {
    Width,
    Length(f32),
}

fn media_range_matches(expression: &str, viewport_width: f32) -> bool {
    let Some((operands, operators)) = split_media_range(expression) else {
        return false;
    };
    if operators.is_empty() || operators.len() > 2 || operands.len() != operators.len() + 1 {
        return false;
    }
    let Some(values) = operands
        .iter()
        .map(|operand| {
            if operand.trim() == "width" {
                Some(MediaRangeValue::Width)
            } else {
                parse_media_range_length(operand).map(MediaRangeValue::Length)
            }
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if values
        .iter()
        .filter(|value| matches!(**value, MediaRangeValue::Width))
        .count()
        != 1
    {
        return false;
    }
    if values.len() == 3 && !matches!(values[1], MediaRangeValue::Width) {
        return false;
    }
    let numeric = |value: MediaRangeValue| match value {
        MediaRangeValue::Width => viewport_width,
        MediaRangeValue::Length(length) => length,
    };
    operators.iter().enumerate().all(|(index, operator)| {
        media_compare(numeric(values[index]), operator, numeric(values[index + 1]))
    })
}

fn split_media_range(expression: &str) -> Option<(Vec<&str>, Vec<&str>)> {
    let bytes = expression.as_bytes();
    let mut operands = Vec::new();
    let mut operators = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        let length = match bytes[index] {
            b'<' | b'>' if bytes.get(index + 1) == Some(&b'=') => 2,
            b'<' | b'>' | b'=' => 1,
            _ => {
                index += 1;
                continue;
            }
        };
        let operand = expression[start..index].trim();
        if operand.is_empty() {
            return None;
        }
        operands.push(operand);
        operators.push(&expression[index..index + length]);
        index += length;
        start = index;
    }
    let operand = expression[start..].trim();
    if operand.is_empty() {
        return None;
    }
    operands.push(operand);
    Some((operands, operators))
}

fn media_compare(left: f32, operator: &str, right: f32) -> bool {
    match operator {
        "<" => left < right,
        "<=" => left <= right,
        ">" => left > right,
        ">=" => left >= right,
        "=" => (left - right).abs() < 0.001,
        _ => false,
    }
}

fn parse_media_length(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    let number = if let Some(number) = value.strip_suffix("px") {
        number.trim().parse::<f32>().ok()?
    } else if let Some(number) = value.strip_suffix("rem") {
        number.trim().parse::<f32>().ok()? * 16.0
    } else if let Some(number) = value.strip_suffix("em") {
        number.trim().parse::<f32>().ok()? * 16.0
    } else {
        let number = value.parse::<f32>().ok()?;
        if number != 0.0 {
            return None;
        }
        0.0
    };
    (number.is_finite() && number >= 0.0).then_some(number)
}

fn parse_media_range_length(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    let number = if let Some(number) = value.strip_suffix("px") {
        number.trim().parse::<f32>().ok()?
    } else if let Some(number) = value.strip_suffix("rem") {
        number.trim().parse::<f32>().ok()? * 16.0
    } else if let Some(number) = value.strip_suffix("em") {
        number.trim().parse::<f32>().ok()? * 16.0
    } else {
        let number = value.parse::<f32>().ok()?;
        if number != 0.0 {
            return None;
        }
        0.0
    };
    number.is_finite().then_some(number)
}

fn split_css_declarations(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut declarations = Vec::new();
    let mut start = 0;
    let (mut parens, mut brackets, mut braces) = (0usize, 0usize, 0usize);
    let (mut quote, mut escaped) = (0u8, false);
    for (index, &byte) in bytes.iter().enumerate() {
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quote = 0;
            }
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if byte == b'\\' {
            escaped = true;
            continue;
        }
        match byte {
            b'\'' | b'"' => quote = byte,
            b'(' => parens += 1,
            b')' => parens = parens.saturating_sub(1),
            b'[' => brackets += 1,
            b']' => brackets = brackets.saturating_sub(1),
            b'{' => braces += 1,
            b'}' => braces = braces.saturating_sub(1),
            b';' if parens == 0 && brackets == 0 && braces == 0 => {
                declarations.push(&source[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    declarations.push(&source[start..]);
    declarations
}

/// Physical name for a logical longhand (horizontal, left-to-right writing).
fn physical_property_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "inline-size" => "width",
        "block-size" => "height",
        "min-inline-size" => "min-width",
        "max-inline-size" => "max-width",
        "min-block-size" => "min-height",
        "max-block-size" => "max-height",
        "margin-inline-start" => "margin-left",
        "margin-inline-end" => "margin-right",
        "margin-block-start" => "margin-top",
        "margin-block-end" => "margin-bottom",
        "padding-inline-start" => "padding-left",
        "padding-inline-end" => "padding-right",
        "padding-block-start" => "padding-top",
        "padding-block-end" => "padding-bottom",
        "inset-inline-start" => "left",
        "inset-inline-end" => "right",
        "inset-block-start" => "top",
        "inset-block-end" => "bottom",
        "border-inline-start" => "border-left",
        "border-inline-end" => "border-right",
        "border-block-start" => "border-top",
        "border-block-end" => "border-bottom",
        "border-inline-start-width" => "border-left-width",
        "border-inline-end-width" => "border-right-width",
        "border-block-start-width" => "border-top-width",
        "border-block-end-width" => "border-bottom-width",
        "border-inline-start-color" => "border-left-color",
        "border-inline-end-color" => "border-right-color",
        "border-block-start-color" => "border-top-color",
        "border-block-end-color" => "border-bottom-color",
        "border-start-start-radius" => "border-top-left-radius",
        "border-start-end-radius" => "border-top-right-radius",
        "border-end-start-radius" => "border-bottom-left-radius",
        "border-end-end-radius" => "border-bottom-right-radius",
        _ => return None,
    })
}

/// Expand a two-value logical shorthand (`margin-inline: 1px 2px`) into its
/// physical longhands, as `name:value` declaration strings.
fn expand_logical_shorthand(name: &str, value: &str) -> Option<Vec<String>> {
    let (start, end) = match name {
        "margin-inline" => ("margin-left", "margin-right"),
        "margin-block" => ("margin-top", "margin-bottom"),
        "padding-inline" => ("padding-left", "padding-right"),
        "padding-block" => ("padding-top", "padding-bottom"),
        "inset-inline" => ("left", "right"),
        "inset-block" => ("top", "bottom"),
        "border-inline" => ("border-left", "border-right"),
        "border-block" => ("border-top", "border-bottom"),
        "border-inline-width" => ("border-left-width", "border-right-width"),
        "border-block-width" => ("border-top-width", "border-bottom-width"),
        "border-inline-color" => ("border-left-color", "border-right-color"),
        "border-block-color" => ("border-top-color", "border-bottom-color"),
        _ => return None,
    };
    let (value, important) = strip_important(value.trim());
    let suffix = if important { " !important" } else { "" };
    // Border shorthands take one value applied to both sides.
    let parts: Vec<String> = if name.starts_with("border-inline") && !name.ends_with("-width") && !name.ends_with("-color")
        || name.starts_with("border-block") && !name.ends_with("-width") && !name.ends_with("-color")
    {
        vec![value.to_string()]
    } else {
        split_top(value, ' ').into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
    };
    let (first, second) = match parts.as_slice() {
        [one] => (one.clone(), one.clone()),
        [a, b] => (a.clone(), b.clone()),
        _ => return Some(Vec::new()),
    };
    Some(vec![format!("{start}:{first}{suffix}"), format!("{end}:{second}{suffix}")])
}

fn parse_declarations(s: &str) -> Vec<Declaration> {
    split_css_declarations(s)
        .into_iter()
        .flat_map(|x| {
            let Some((name, value)) = x.split_once(':') else {
                return vec![x.to_string()];
            };
            let lower = name.trim().to_ascii_lowercase();
            if let Some(expanded) = expand_logical_shorthand(&lower, value) {
                return expanded;
            }
            match physical_property_name(&lower) {
                Some(physical) => vec![format!("{physical}:{value}")],
                None => vec![x.to_string()],
            }
        })
        .filter_map(|x| {
            let x = x.as_str();
            let (n, v) = x.split_once(':')?;
            let raw_name = n.trim();
            let n = if raw_name.starts_with("--") {
                raw_name.to_string()
            } else {
                let lower = raw_name.to_ascii_lowercase();
                // Treat the widely used prefixed mask properties as standard.
                match lower.strip_prefix("-webkit-") {
                    Some(rest) if rest == "mask" || rest.starts_with("mask-") => rest.to_string(),
                    _ => lower,
                }
            };
            let (v, important) = strip_important(v.trim());
            if n.is_empty() || (v.is_empty() && !n.starts_with("--")) {
                return None;
            }
            if n.starts_with("--") {
                if !is_custom_property_name(&n) {
                    return None;
                }
                return Some(vec![Declaration {
                    name: n,
                    value: v.to_string(),
                    important,
                }]);
            }
            match has_valid_var_functions(v) {
                Some(true) => {
                    return Some(vec![Declaration {
                        name: n,
                        value: v.to_string(),
                        important,
                    }])
                }
                None => return None,
                Some(false) => {}
            }
            if n == "flex" {
                let (grow, shrink, basis) = parse_flex_shorthand(v)?;
                Some(vec![
                    Declaration {
                        name: "flex-grow".into(),
                        value: grow,
                        important,
                    },
                    Declaration {
                        name: "flex-shrink".into(),
                        value: shrink,
                        important,
                    },
                    Declaration {
                        name: "flex-basis".into(),
                        value: basis,
                        important,
                    },
                ])
            } else if n == "flex-flow" {
                let (direction, wrap) = parse_flex_flow(v)?;
                Some(vec![
                    Declaration {
                        name: "flex-direction".into(),
                        value: direction,
                        important,
                    },
                    Declaration {
                        name: "flex-wrap".into(),
                        value: wrap,
                        important,
                    },
                ])
            } else if n == "overflow" {
                let (x, y) = parse_overflow_shorthand(v)?;
                Some(vec![
                    Declaration {
                        name: "overflow-x".into(),
                        value: x,
                        important,
                    },
                    Declaration {
                        name: "overflow-y".into(),
                        value: y,
                        important,
                    },
                ])
            } else if n == "background" {
                let keyword = v.trim().to_ascii_lowercase();
                if keyword == "none" {
                    Some(vec![
                        Declaration {
                            name: "background-color".into(),
                            value: "transparent".into(),
                            important,
                        },
                        Declaration {
                            name: "background-image".into(),
                            value: "none".into(),
                            important,
                        },
                    ])
                } else if matches!(keyword.as_str(), "initial" | "inherit" | "unset") {
                    Some(vec![
                        Declaration {
                            name: "background-color".into(),
                            value: keyword.clone(),
                            important,
                        },
                        Declaration {
                            name: "background-image".into(),
                            value: keyword,
                            important,
                        },
                    ])
                } else if let Some(parts) = parse_background_shorthand(v)
                    .filter(|parts| parts.image.is_some() || parts.position.is_some() || parts.repeat.is_some())
                {
                    let mut out = vec![
                        Declaration {
                            name: "background-color".into(),
                            value: parts.color.unwrap_or_else(|| "transparent".into()),
                            important,
                        },
                        Declaration {
                            name: "background-image".into(),
                            value: parts.image.unwrap_or_else(|| "none".into()),
                            important,
                        },
                    ];
                    for (name, value, default) in [
                        ("background-position", parts.position, "0% 0%"),
                        ("background-size", parts.size, "auto"),
                        ("background-repeat", parts.repeat, "repeat"),
                    ] {
                        out.push(Declaration {
                            name: name.into(),
                            value: value.unwrap_or_else(|| default.into()),
                            important,
                        });
                    }
                    Some(out)
                } else if is_css_color_value(v) {
                    Some(vec![
                        Declaration {
                            name: "background-color".into(),
                            value: v.to_string(),
                            important,
                        },
                        Declaration {
                            name: "background-image".into(),
                            value: "none".into(),
                            important,
                        },
                    ])
                } else if parse_linear_gradient(v, 0x000000).is_some() {
                    Some(vec![
                        Declaration {
                            name: "background-color".into(),
                            value: "transparent".into(),
                            important,
                        },
                        Declaration {
                            name: "background-image".into(),
                            value: v.to_string(),
                            important,
                        },
                    ])
                } else {
                    return None;
                }
            } else if n == "border-style" {
                let values = expand_quad_values(v)?;
                if values
                    .iter()
                    .any(|value| parse_border_style(value).is_none())
                {
                    return None;
                }
                Some(
                    ["top", "right", "bottom", "left"]
                        .into_iter()
                        .zip(values)
                        .map(|(side, value)| Declaration {
                            name: format!("border-{side}-style"),
                            value,
                            important,
                        })
                        .collect(),
                )
            } else if n == "border-color" {
                let values = expand_quad_values(v)?;
                if values.iter().any(|value| !is_border_color(value)) {
                    return None;
                }
                Some(
                    ["top", "right", "bottom", "left"]
                        .into_iter()
                        .zip(values)
                        .map(|(side, value)| Declaration {
                            name: format!("border-{side}-color"),
                            value,
                            important,
                        })
                        .collect(),
                )
            } else if let Some(sides) = border_shorthand_sides(&n) {
                let (width, line_style, color) = parse_border_shorthand(v)?;
                Some(
                    sides
                        .into_iter()
                        .flat_map(|side| {
                            [
                                Declaration {
                                    name: format!("border-{side}-width"),
                                    value: width.clone(),
                                    important,
                                },
                                Declaration {
                                    name: format!("border-{side}-style"),
                                    value: line_style.clone(),
                                    important,
                                },
                                Declaration {
                                    name: format!("border-{side}-color"),
                                    value: color.clone(),
                                    important,
                                },
                            ]
                        })
                        .collect(),
                )
            } else if matches!(n.as_str(), "margin" | "padding" | "border-width") {
                let values = expand_box_shorthand(v, &n)?;
                Some(
                    ["top", "right", "bottom", "left"]
                        .into_iter()
                        .zip(values)
                        .map(|(side, value)| Declaration {
                            name: if n == "border-width" {
                                format!("border-{side}-width")
                            } else {
                                format!("{n}-{side}")
                            },
                            value,
                            important,
                        })
                        .collect(),
                )
            } else {
                Some(vec![Declaration {
                    name: n,
                    value: v.to_string(),
                    important,
                }])
            }
        })
        .flatten()
        .collect()
}

fn expand_quad_values(value: &str) -> Option<[String; 4]> {
    let tokens = value
        .split_ws_top_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    match tokens.as_slice() {
        [a] => Some([a.clone(), a.clone(), a.clone(), a.clone()]),
        [a, b] => Some([a.clone(), b.clone(), a.clone(), b.clone()]),
        [a, b, c] => Some([a.clone(), b.clone(), c.clone(), b.clone()]),
        [a, b, c, d] => Some([a.clone(), b.clone(), c.clone(), d.clone()]),
        _ => None,
    }
}

fn border_shorthand_sides(name: &str) -> Option<Vec<&'static str>> {
    match name {
        "border" => Some(vec!["top", "right", "bottom", "left"]),
        "border-top" => Some(vec!["top"]),
        "border-right" => Some(vec!["right"]),
        "border-bottom" => Some(vec!["bottom"]),
        "border-left" => Some(vec!["left"]),
        _ => None,
    }
}

fn parse_border_shorthand(value: &str) -> Option<(String, String, String)> {
    let mut width = None;
    let mut line_style = None;
    let mut color = None;
    for token in value.split_ws_top_iter() {
        if width.is_none() && valid_border_width_token(token) {
            width = Some(token.to_string());
        } else if line_style.is_none() && parse_border_style(token).is_some() {
            line_style = Some(token.to_ascii_lowercase());
        } else if color.is_none() && is_border_color(token) {
            color = Some(token.to_string());
        } else {
            return None;
        }
    }
    Some((
        width.unwrap_or_else(|| "medium".into()),
        line_style.unwrap_or_else(|| "none".into()),
        color.unwrap_or_else(|| "currentColor".into()),
    ))
}

fn valid_border_width_token(value: &str) -> bool {
    let token = value.trim().to_ascii_lowercase();
    if matches!(token.as_str(), "thin" | "medium" | "thick") {
        return true;
    }
    parse_border_width(&token, 16.0).is_some()
}

fn parse_border_width(value: &str, em: f32) -> Option<f32> {
    let token = value.trim().to_ascii_lowercase();
    match token.as_str() {
        "thin" => return Some(1.0),
        "medium" => return Some(3.0),
        "thick" => return Some(5.0),
        _ => {}
    }
    if token.ends_with('%') {
        return None;
    }
    let has_length_unit = ["px", "em", "rem"].iter().any(|unit| token.ends_with(unit));
    if !has_length_unit && token.parse::<f32>().ok()? != 0.0 {
        return None;
    }
    let width = parse_length(&token, em, 16.0)?;
    (width.is_finite() && width >= 0.0).then_some(width)
}

fn apply_border_box_value(value: &str, dst: &mut [f32; 4], em: f32) {
    if let Some(values) = expand_quad_values(value) {
        for (target, specified) in dst.iter_mut().zip(values) {
            if let Some(width) = parse_border_width(&specified, em) {
                *target = width;
            }
        }
    }
}

fn parse_border_style(value: &str) -> Option<BorderStyle> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" | "hidden" => Some(BorderStyle::None),
        "dotted" => Some(BorderStyle::Dotted),
        "dashed" => Some(BorderStyle::Dashed),
        "solid" => Some(BorderStyle::Solid),
        _ => None,
    }
}

fn is_css_color_value(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("currentcolor") || parse_color(value).is_some()
}

fn parse_color_or_current(value: &str, current_color: u32) -> Option<u32> {
    if value.trim().eq_ignore_ascii_case("currentcolor") {
        Some(current_color)
    } else {
        parse_color(value)
    }
}

fn is_border_color(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("currentcolor") || parse_color(value).is_some()
}

fn parse_border_color(value: &str, current_color: u32) -> Option<u32> {
    if value.trim().eq_ignore_ascii_case("currentcolor") {
        Some(current_color)
    } else {
        parse_color(value)
    }
}

fn expand_box_shorthand(value: &str, name: &str) -> Option<[String; 4]> {
    let tokens = value.split_ws_top_iter().collect::<Vec<_>>();
    if !(1..=4).contains(&tokens.len()) {
        return None;
    }
    let margin = name == "margin";
    for token in &tokens {
        let valid = if margin {
            parse_margin_side(token, 16.0).is_some()
        } else if name == "border-width" {
            parse_border_width(token, 16.0).is_some()
        } else {
            parse_length(token, 16.0, 16.0)
                .is_some_and(|length| length.is_finite() && length >= 0.0)
        };
        if !valid {
            return None;
        }
    }
    let values = match tokens.as_slice() {
        [all] => [*all, *all, *all, *all],
        [vertical, horizontal] => [*vertical, *horizontal, *vertical, *horizontal],
        [top, horizontal, bottom] => [*top, *horizontal, *bottom, *horizontal],
        [top, right, bottom, left] => [*top, *right, *bottom, *left],
        _ => return None,
    };
    Some(values.map(str::to_string))
}

fn strip_important(value: &str) -> (&str, bool) {
    if let Some((value, priority)) = value.rsplit_once('!') {
        if priority.trim().eq_ignore_ascii_case("important") {
            return (value.trim_end(), true);
        }
    }
    (value, false)
}

fn parse_flex_shorthand(value: &str) -> Option<(String, String, String)> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => return Some(("0".into(), "0".into(), "auto".into())),
        "auto" => return Some(("1".into(), "1".into(), "auto".into())),
        "initial" => return Some(("0".into(), "1".into(), "auto".into())),
        _ => {}
    }

    let mut grow = None;
    let mut shrink = None;
    let mut basis = None;
    for token in value.split_ws_top_iter() {
        if let Some(number) = parse_nonnegative_number(token) {
            if grow.is_none() {
                grow = Some(token.to_string());
            } else if shrink.is_none() {
                shrink = Some(token.to_string());
            } else if basis.is_none() && number == 0.0 {
                basis = Some(token.to_string());
            } else {
                return None;
            }
        } else if token.eq_ignore_ascii_case("auto") {
            if basis.replace("auto".to_string()).is_some() {
                return None;
            }
        } else if parse_flex_basis(token, 16.0).is_some() {
            if basis.replace(token.to_string()).is_some() {
                return None;
            }
        } else {
            return None;
        }
    }
    if grow.is_none() && shrink.is_none() && basis.is_none() {
        return None;
    }
    Some((
        grow.unwrap_or_else(|| "1".into()),
        shrink.unwrap_or_else(|| "1".into()),
        basis.unwrap_or_else(|| "0px".into()),
    ))
}

const MAX_QUERY_SELECTOR_BYTES: usize = 4096;
const MAX_QUERY_SELECTOR_ALTERNATIVES: usize = 64;
const MAX_QUERY_SELECTOR_NODES: usize = 10_000;
const MAX_QUERY_SELECTOR_MATCH_ATTEMPTS: usize = 20_000;
const MAX_QUERY_SELECTOR_RESULTS: usize = 4096;
const MAX_SELECTOR_MATCH_WORK: usize = 100_000;
const MAX_ELEMENT_SELECTOR_MATCH_DEPTH: usize = 128;

fn parse_query_selector_list(source: &str) -> Option<Vec<Selector>> {
    if source.trim().is_empty() || source.len() > MAX_QUERY_SELECTOR_BYTES {
        return None;
    }
    let alternatives = split_top(source, ',');
    if alternatives.is_empty() || alternatives.len() > MAX_QUERY_SELECTOR_ALTERNATIVES {
        return None;
    }
    alternatives
        .iter()
        .map(|alternative| parse_selector(alternative.trim()))
        .collect()
}

pub(crate) fn query_selector_first(doc: &Document, source: &str) -> Option<NodeId> {
    query_selector_first_from(doc, doc.root, document_scope_root(doc), source)
}

pub(crate) fn query_selector_first_in(
    doc: &Document,
    scope_root: NodeId,
    source: &str,
) -> Option<NodeId> {
    query_selector_first_from(doc, scope_root, scope_root, source)
}

fn query_selector_first_from(
    doc: &Document,
    traversal_root: NodeId,
    scope_root: NodeId,
    source: &str,
) -> Option<NodeId> {
    let selectors = parse_query_selector_list(source)?;
    if doc.tag_name(traversal_root) == Some("template") {
        return None;
    }
    let mut stack = doc
        .nodes
        .get(traversal_root)?
        .children
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    let mut visited = 0usize;
    let mut match_attempts = 0usize;
    let mut work_remaining = MAX_SELECTOR_MATCH_WORK;
    while let Some(id) = stack.pop() {
        visited += 1;
        if visited > MAX_QUERY_SELECTOR_NODES {
            return None;
        }
        let node = doc.nodes.get(id)?;
        if doc.tag_name(id) != Some("template") {
            stack.extend(node.children.iter().rev().copied());
        }
        if doc.tag_name(id).is_some() {
            for selector in &selectors {
                match_attempts += 1;
                if match_attempts > MAX_QUERY_SELECTOR_MATCH_ATTEMPTS {
                    return None;
                }
                match matches_selector_with_scope_bounded(
                    doc,
                    id,
                    selector,
                    scope_root,
                    &mut work_remaining,
                ) {
                    Some(true) => return Some(id),
                    Some(false) => {}
                    None => return None,
                }
            }
        }
    }
    None
}

pub(crate) fn query_selector_all(doc: &Document, source: &str) -> Option<Vec<NodeId>> {
    query_selector_all_from(doc, doc.root, document_scope_root(doc), source)
}

pub(crate) fn query_selector_all_in(
    doc: &Document,
    scope_root: NodeId,
    source: &str,
) -> Option<Vec<NodeId>> {
    query_selector_all_from(doc, scope_root, scope_root, source)
}

fn query_selector_all_from(
    doc: &Document,
    traversal_root: NodeId,
    scope_root: NodeId,
    source: &str,
) -> Option<Vec<NodeId>> {
    let selectors = parse_query_selector_list(source)?;
    if doc.tag_name(traversal_root) == Some("template") {
        return Some(Vec::new());
    }
    let mut stack = doc
        .nodes
        .get(traversal_root)?
        .children
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    let mut visited = 0usize;
    let mut match_attempts = 0usize;
    let mut work_remaining = MAX_SELECTOR_MATCH_WORK;
    let mut results = Vec::new();
    while let Some(id) = stack.pop() {
        visited += 1;
        if visited > MAX_QUERY_SELECTOR_NODES {
            return None;
        }
        let node = doc.nodes.get(id)?;
        if doc.tag_name(id) != Some("template") {
            stack.extend(node.children.iter().rev().copied());
        }
        if doc.tag_name(id).is_none() {
            continue;
        }
        let mut matched = false;
        for selector in &selectors {
            match_attempts += 1;
            if match_attempts > MAX_QUERY_SELECTOR_MATCH_ATTEMPTS {
                return None;
            }
            match matches_selector_with_scope_bounded(
                doc,
                id,
                selector,
                scope_root,
                &mut work_remaining,
            ) {
                Some(true) => {
                    matched = true;
                    break;
                }
                Some(false) => {}
                None => return None,
            }
        }
        if matched {
            if results.len() >= MAX_QUERY_SELECTOR_RESULTS {
                return None;
            }
            results.push(id);
        }
    }
    Some(results)
}

pub(crate) fn element_matches_selector(doc: &Document, id: NodeId, source: &str) -> bool {
    let Some(selectors) = parse_query_selector_list(source) else {
        return false;
    };
    if !is_element_node(doc, id) {
        return false;
    }
    let mut work_remaining = MAX_SELECTOR_MATCH_WORK;
    let mut match_attempts = 0usize;
    for selector in &selectors {
        match_attempts += 1;
        if match_attempts > MAX_QUERY_SELECTOR_MATCH_ATTEMPTS {
            return false;
        }
        match matches_selector_with_scope_bounded(doc, id, selector, id, &mut work_remaining) {
            Some(true) => return true,
            Some(false) => {}
            None => return false,
        }
    }
    false
}

pub(crate) fn closest_element(doc: &Document, id: NodeId, source: &str) -> Option<NodeId> {
    let selectors = parse_query_selector_list(source)?;
    if !is_element_node(doc, id) {
        return None;
    }
    let mut current = Some(id);
    let mut visited = 0usize;
    let mut match_attempts = 0usize;
    let mut work_remaining = MAX_SELECTOR_MATCH_WORK;
    while let Some(candidate) = current {
        visited += 1;
        if visited > MAX_QUERY_SELECTOR_NODES
            || !consume_element_selector_work(&mut work_remaining, 1)
        {
            return None;
        }
        if is_element_node(doc, candidate) {
            for selector in &selectors {
                match_attempts += 1;
                if match_attempts > MAX_QUERY_SELECTOR_MATCH_ATTEMPTS {
                    return None;
                }
                match matches_selector_with_scope_bounded(
                    doc,
                    candidate,
                    selector,
                    id,
                    &mut work_remaining,
                ) {
                    Some(true) => return Some(candidate),
                    Some(false) => {}
                    None => return None,
                }
            }
        }
        current = doc.nodes.get(candidate).and_then(|node| node.parent);
    }
    None
}

/// Escaped characters in selectors become private-use placeholders while
/// parsing, so `.md\:hidden` or `.w-\[2px\]` read as one class name.
const SELECTOR_ESCAPE_BASE: u32 = 0xF0000;

fn encode_selector_escapes(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\\') {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            out.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else if c == q {
                quote = None;
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            continue;
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        // Hex escape: up to six hex digits, then one optional whitespace.
        let mut hex = String::new();
        while hex.len() < 6 && chars.peek().is_some_and(|d| d.is_ascii_hexdigit()) {
            hex.push(chars.next().unwrap());
        }
        let decoded = if hex.is_empty() {
            match chars.next() {
                Some(n) => n,
                None => break,
            }
        } else {
            if chars.peek().is_some_and(|w| w.is_whitespace()) {
                chars.next();
            }
            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{FFFD}')
        };
        let code = decoded as u32;
        match char::from_u32(SELECTOR_ESCAPE_BASE + code).filter(|_| code < 0x10000) {
            // Identifier characters need no protection.
            _ if decoded.is_alphanumeric() || decoded == '-' || decoded == '_' => out.push(decoded),
            Some(placeholder) => out.push(placeholder),
            None => out.push(decoded),
        }
    }
    std::borrow::Cow::Owned(out)
}

fn decode_selector_escapes(text: &mut String) {
    if text.chars().any(|c| (c as u32) >= SELECTOR_ESCAPE_BASE && (c as u32) < SELECTOR_ESCAPE_BASE + 0x10000) {
        *text = text
            .chars()
            .map(|c| {
                let code = c as u32;
                if (SELECTOR_ESCAPE_BASE..SELECTOR_ESCAPE_BASE + 0x10000).contains(&code) {
                    char::from_u32(code - SELECTOR_ESCAPE_BASE).unwrap_or(c)
                } else {
                    c
                }
            })
            .collect();
    }
}

fn decode_simple_selector_escapes(simple: &mut SimpleSelector) {
    if let Some(tag) = &mut simple.tag {
        decode_selector_escapes(tag);
    }
    if let Some(id) = &mut simple.id {
        decode_selector_escapes(id);
    }
    for class in &mut simple.classes {
        decode_selector_escapes(class);
    }
    for attr in &mut simple.attrs {
        decode_selector_escapes(&mut attr.name);
        if let Some(value) = &mut attr.value {
            decode_selector_escapes(value);
        }
    }
}

fn parse_selector_list(s: &str) -> Vec<Selector> {
    if s.len() > MAX_STYLESHEET_SELECTOR_BYTES {
        return Vec::new();
    }
    let alternatives = split_top(s, ',');
    if alternatives.len() > MAX_STYLESHEET_SELECTOR_ALTERNATIVES {
        return Vec::new();
    }
    alternatives
        .into_iter()
        .filter_map(|x| parse_selector(x.trim()))
        .collect()
}
fn parse_selector(s: &str) -> Option<Selector> {
    let encoded = encode_selector_escapes(s.trim());
    let s: &str = &encoded;
    if s.is_empty() || s.len() > MAX_STYLESHEET_SELECTOR_BYTES {
        return None;
    }
    let mut parts = Vec::new();
    let mut combinators = Vec::new();
    let mut buf = String::new();
    let mut bracket = 0usize;
    let mut paren = 0usize;
    let mut pending_descendant = false;
    let mut quote = None;
    let mut escaped = false;
    for c in s.chars() {
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == active_quote {
                quote = None;
            }
            buf.push(c);
            continue;
        }
        if bracket > 0 {
            match c {
                '\'' | '"' => quote = Some(c),
                ']' => bracket -= 1,
                '[' => bracket += 1,
                _ => {}
            }
            buf.push(c);
            continue;
        }
        if c == '[' {
            bracket = 1;
            buf.push(c);
            continue;
        }
        if paren > 0 {
            if c == '(' {
                paren += 1;
            } else if c == ')' {
                paren -= 1;
            } else if c == '[' {
                bracket = 1;
            }
            buf.push(c);
            continue;
        }
        if c == '(' {
            paren = 1;
            buf.push(c);
            continue;
        }
        if c == '>' {
            if !buf.trim().is_empty() {
                parts.push(parse_simple(buf.trim())?);
                buf.clear();
            }
            if parts.is_empty() || combinators.len() + 1 != parts.len() {
                return None;
            }
            combinators.push(Combinator::Child);
            pending_descendant = false;
            continue;
        }
        if c == '+' || c == '~' {
            if !buf.trim().is_empty() {
                parts.push(parse_simple(buf.trim())?);
                buf.clear();
            }
            if parts.is_empty() || combinators.len() + 1 != parts.len() {
                return None;
            }
            combinators.push(if c == '+' {
                Combinator::NextSibling
            } else {
                Combinator::GeneralSibling
            });
            pending_descendant = false;
            continue;
        }
        if c.is_whitespace() {
            if !buf.trim().is_empty() {
                parts.push(parse_simple(buf.trim())?);
                buf.clear();
                pending_descendant = true;
            }
            continue;
        }
        if pending_descendant {
            if combinators.len() + 1 == parts.len() {
                combinators.push(Combinator::Descendant);
            }
            pending_descendant = false;
        }
        buf.push(c);
    }
    if bracket != 0 || paren != 0 {
        return None;
    }
    if !buf.trim().is_empty() {
        parts.push(parse_simple(buf.trim())?);
    }
    if parts.is_empty() || combinators.len() + 1 != parts.len() {
        return None;
    }
    if parts.iter().map(has_pseudo_count).sum::<usize>() > MAX_HAS_PSEUDOS_PER_SELECTOR {
        return None;
    }
    for part in &mut parts {
        decode_simple_selector_escapes(part);
    }
    let mut specificity = (0, 0, 0);
    for p in &parts {
        let part = simple_specificity(p);
        specificity.0 += part.0;
        specificity.1 += part.1;
        specificity.2 += part.2;
    }
    Some(Selector {
        parts,
        combinators,
        specificity,
    })
}

fn simple_specificity(simple: &SimpleSelector) -> (u32, u32, u32) {
    let mut specificity = (
        if simple.id.is_some() { 1 } else { 0 },
        (simple.classes.len() + simple.attrs.len()) as u32,
        if simple.tag.is_some() { 1 } else { 0 },
    );
    for pseudo in &simple.pseudos {
        let part = match pseudo {
            PseudoClass::Not(argument) => simple_specificity(argument),
            PseudoClass::Is(arguments) => arguments
                .iter()
                .map(simple_specificity)
                .max()
                .unwrap_or((0, 0, 0)),
            PseudoClass::Where(_) => (0, 0, 0),
            PseudoClass::Has(arguments) => arguments
                .iter()
                .map(|relative| simple_specificity(&relative.selector))
                .max()
                .unwrap_or((0, 0, 0)),
            PseudoClass::NthChildOf { selectors, .. }
            | PseudoClass::NthLastChildOf { selectors, .. } => {
                let mut specificity = selectors
                    .iter()
                    .map(simple_specificity)
                    .max()
                    .unwrap_or((0, 0, 0));
                specificity.1 += 1;
                specificity
            }
            _ => (0, 1, 0),
        };
        specificity.0 += part.0;
        specificity.1 += part.1;
        specificity.2 += part.2;
    }
    specificity
}

fn has_pseudo_count(simple: &SimpleSelector) -> usize {
    simple.pseudos.iter().fold(0usize, |count, pseudo| {
        count.saturating_add(match pseudo {
            PseudoClass::Has(_) => 1,
            PseudoClass::Not(argument) => has_pseudo_count(argument),
            PseudoClass::Is(arguments) | PseudoClass::Where(arguments) => arguments
                .iter()
                .map(has_pseudo_count)
                .fold(0usize, usize::saturating_add),
            PseudoClass::NthChildOf { selectors, .. }
            | PseudoClass::NthLastChildOf { selectors, .. } => selectors
                .iter()
                .map(has_pseudo_count)
                .fold(0usize, usize::saturating_add),
            _ => 0,
        })
    })
}

fn parse_simple(s: &str) -> Option<SimpleSelector> {
    parse_simple_depth(s, 0, false)
}

fn parse_forgiving_compound_selector_list(
    source: &str,
    pseudo_depth: usize,
    inside_has: bool,
) -> Vec<SimpleSelector> {
    split_top(source, ',')
        .into_iter()
        .filter_map(|selector| {
            let selector = selector.trim();
            if selector.is_empty() {
                None
            } else {
                parse_simple_depth(selector, pseudo_depth, inside_has)
            }
        })
        .collect()
}

fn parse_relative_compound_selector_list(
    source: &str,
    pseudo_depth: usize,
) -> Option<Vec<RelativeSelector>> {
    if source.len() > MAX_HAS_ARGUMENT_BYTES {
        return None;
    }
    let alternatives = split_top(source, ',');
    if alternatives.is_empty() || alternatives.len() > MAX_HAS_RELATIVE_SELECTORS {
        return None;
    }
    alternatives
        .into_iter()
        .map(|alternative| {
            let alternative = alternative.trim();
            let (leading_combinator, selector_source) = match alternative.as_bytes().first()? {
                b'>' => (Combinator::Child, &alternative[1..]),
                b'+' => (Combinator::NextSibling, &alternative[1..]),
                b'~' => (Combinator::GeneralSibling, &alternative[1..]),
                _ => (Combinator::Descendant, alternative),
            };
            let selector_source = selector_source.trim();
            if selector_source.is_empty() {
                return None;
            }
            let selector = parse_simple_depth(selector_source, pseudo_depth, true)?;
            if !has_argument_pseudos_are_bounded(&selector) {
                return None;
            }
            Some(RelativeSelector {
                leading_combinator,
                selector,
            })
        })
        .collect()
}

fn has_argument_pseudos_are_bounded(selector: &SimpleSelector) -> bool {
    selector.pseudos.iter().all(|pseudo| match pseudo {
        PseudoClass::Empty
        | PseudoClass::FirstChild
        | PseudoClass::LastChild
        | PseudoClass::OnlyChild
        | PseudoClass::FirstOfType
        | PseudoClass::LastOfType
        | PseudoClass::OnlyOfType
        | PseudoClass::NthChild { .. }
        | PseudoClass::NthChildOf { .. }
        | PseudoClass::NthOfType { .. }
        | PseudoClass::NthLastChild { .. }
        | PseudoClass::NthLastChildOf { .. }
        | PseudoClass::NthLastOfType { .. }
        | PseudoClass::Has(_)
        | PseudoClass::NestedHas => false,
        PseudoClass::Not(argument) => has_argument_pseudos_are_bounded(argument),
        PseudoClass::Is(arguments) | PseudoClass::Where(arguments) => {
            arguments.iter().all(has_argument_pseudos_are_bounded)
        }
        _ => true,
    })
}

fn parse_attribute_selector(source: &str) -> Option<AttributeSelector> {
    let source = source.trim();
    let (name, name_len) = ident(source);
    if name.is_empty() {
        return None;
    }
    let rest = source[name_len..].trim_start();
    if rest.is_empty() {
        return Some(AttributeSelector {
            name: name.to_ascii_lowercase(),
            operator: AttributeOperator::Present,
            value: None,
            case_insensitive: None,
        });
    }
    let (operator_token, operator) = [
        ("~=", AttributeOperator::Includes),
        ("|=", AttributeOperator::DashMatch),
        ("^=", AttributeOperator::Prefix),
        ("$=", AttributeOperator::Suffix),
        ("*=", AttributeOperator::Substring),
        ("=", AttributeOperator::Exact),
    ]
    .into_iter()
    .find(|(token, _)| rest.starts_with(token))?;
    let value_source = rest[operator_token.len()..].trim_start();
    let (value, trailing) = parse_attribute_value(value_source)?;
    let trailing_token = trailing.trim();
    let case_insensitive = if trailing_token.is_empty() {
        None
    } else {
        if !trailing.chars().next().is_some_and(is_css_whitespace) {
            return None;
        }
        match trailing_token {
            "i" | "I" => Some(true),
            "s" | "S" => Some(false),
            _ => return None,
        }
    };
    Some(AttributeSelector {
        name: name.to_ascii_lowercase(),
        operator,
        value: Some(value),
        case_insensitive,
    })
}

fn parse_attribute_value(source: &str) -> Option<(String, &str)> {
    let first = source.chars().next()?;
    if first == '\'' || first == '"' {
        let mut escaped = false;
        let mut end = None;
        for (index, character) in source.char_indices().skip(1) {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == first {
                end = Some(index);
                break;
            } else if matches!(character, '\n' | '\r' | '\u{c}') {
                return None;
            }
        }
        let end = end?;
        let value = decode_css_escapes(&source[1..end])?;
        Some((value, &source[end + 1..]))
    } else {
        let end = source
            .char_indices()
            .find(|(_, character)| is_css_whitespace(*character))
            .map_or(source.len(), |(index, _)| index);
        let token = &source[..end];
        if token.is_empty() || ident(token).1 != token.len() {
            return None;
        }
        Some((decode_css_escapes(token)?, &source[end..]))
    }
}

fn decode_css_escapes(source: &str) -> Option<String> {
    let mut output = String::with_capacity(source.len());
    let mut characters = source.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        let escaped = characters.next()?;
        if matches!(escaped, '\n' | '\r' | '\u{c}') {
            if escaped == '\r' && characters.peek() == Some(&'\n') {
                characters.next();
            }
            continue;
        }
        if escaped.is_ascii_hexdigit() {
            let mut hex = String::from(escaped);
            while hex.len() < 6
                && characters
                    .peek()
                    .is_some_and(|next| next.is_ascii_hexdigit())
            {
                hex.push(characters.next()?);
            }
            if characters
                .peek()
                .is_some_and(|next| is_css_whitespace(*next))
            {
                let whitespace = characters.next()?;
                if whitespace == '\r' && characters.peek() == Some(&'\n') {
                    characters.next();
                }
            }
            let codepoint = u32::from_str_radix(&hex, 16).ok()?;
            output.push(if codepoint == 0 {
                '\u{fffd}'
            } else {
                char::from_u32(codepoint).unwrap_or('\u{fffd}')
            });
        } else {
            output.push(escaped);
        }
    }
    Some(output)
}

fn is_css_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

fn parse_simple_depth(s: &str, pseudo_depth: usize, inside_has: bool) -> Option<SimpleSelector> {
    if pseudo_depth > 32 {
        return None;
    }
    let mut p = SimpleSelector::default();
    let mut i = 0;
    let b = s.as_bytes();
    while i < b.len() {
        match b[i] as char {
            '*' => {
                p.universal = true;
                i += 1
            }
            '#' => {
                i += 1;
                let (x, n) = ident(&s[i..]);
                if x.is_empty() {
                    return None;
                }
                p.id = Some(x.to_ascii_lowercase());
                i += n
            }
            '.' => {
                i += 1;
                let (x, n) = ident(&s[i..]);
                if x.is_empty() {
                    return None;
                }
                p.classes.push(x.to_ascii_lowercase());
                i += n
            }
            '[' => {
                let e = matching_bracket(s, i)?;
                p.attrs.push(parse_attribute_selector(&s[i + 1..e])?);
                i = e + 1
            }
            ':' => {
                i += 1;
                if b.get(i) == Some(&b':') {
                    return None;
                }
                let (name, n) = ident(&s[i..]);
                if name.is_empty() {
                    return None;
                }
                i += n;
                let name = name.to_ascii_lowercase();
                let argument = if s.as_bytes().get(i) == Some(&b'(') {
                    let e = matching_parenthesis(s, i)?;
                    let value = s[i + 1..e].trim();
                    i = e + 1;
                    Some(value)
                } else {
                    None
                };
                let pseudo = match name.as_str() {
                    "root" if argument.is_none() => PseudoClass::Root,
                    "scope" if argument.is_none() => PseudoClass::Scope,
                    "focus" if argument.is_none() => PseudoClass::Focus,
                    "hover" | "active" | "focus-within" | "focus-visible" | "visited"
                    | "target" | "target-within" | "popover-open" | "modal" | "fullscreen"
                    | "autofill" | "-webkit-autofill" | "placeholder-shown" | "playing"
                    | "paused" | "open" | "user-invalid" | "user-valid" | "indeterminate"
                    | "read-only" | "local-link" | "picture-in-picture"
                        if argument.is_none() =>
                    {
                        PseudoClass::Never
                    }
                    "defined" | "read-write" if argument.is_none() => PseudoClass::Always,
                    "first-child" if argument.is_none() => PseudoClass::FirstChild,
                    "last-child" if argument.is_none() => PseudoClass::LastChild,
                    "only-child" if argument.is_none() => PseudoClass::OnlyChild,
                    "first-of-type" if argument.is_none() => PseudoClass::FirstOfType,
                    "last-of-type" if argument.is_none() => PseudoClass::LastOfType,
                    "only-of-type" if argument.is_none() => PseudoClass::OnlyOfType,
                    "empty" if argument.is_none() => PseudoClass::Empty,
                    "checked" if argument.is_none() => PseudoClass::Checked,
                    "default" if argument.is_none() => PseudoClass::Default,
                    "disabled" if argument.is_none() => PseudoClass::Disabled,
                    "link" if argument.is_none() => PseudoClass::Link,
                    "any-link" if argument.is_none() => PseudoClass::AnyLink,
                    "required" if argument.is_none() => PseudoClass::Required,
                    "optional" if argument.is_none() => PseudoClass::Optional,
                    "valid" if argument.is_none() => PseudoClass::Valid,
                    "invalid" if argument.is_none() => PseudoClass::Invalid,
                    "in-range" if argument.is_none() => PseudoClass::InRange,
                    "out-of-range" if argument.is_none() => PseudoClass::OutOfRange,
                    "enabled" if argument.is_none() => PseudoClass::Enabled,
                    "nth-child" => parse_nth_child(argument?, pseudo_depth + 1, inside_has)?,
                    "nth-of-type" => parse_nth_of_type(argument?)?,
                    "nth-last-child" => {
                        parse_nth_last_child(argument?, pseudo_depth + 1, inside_has)?
                    }
                    "nth-last-of-type" => parse_nth_last_of_type(argument?)?,
                    "not" => {
                        let argument = argument?;
                        if argument.is_empty() {
                            return None;
                        }
                        if split_top(argument, ',').len() > 1 {
                            // :not(a, b) is :not(:is(a, b)).
                            let list: Vec<SimpleSelector> = split_top(argument, ',')
                                .iter()
                                .map(|part| parse_simple_depth(part.trim(), pseudo_depth + 1, inside_has))
                                .collect::<Option<_>>()?;
                            PseudoClass::Not(Box::new(SimpleSelector {
                                pseudos: vec![PseudoClass::Is(list)],
                                universal: true,
                                ..SimpleSelector::default()
                            }))
                        } else {
                            PseudoClass::Not(Box::new(parse_simple_depth(
                                argument,
                                pseudo_depth + 1,
                                inside_has,
                            )?))
                        }
                    }
                    "is" => PseudoClass::Is(parse_forgiving_compound_selector_list(
                        argument?,
                        pseudo_depth + 1,
                        inside_has,
                    )),
                    "where" => PseudoClass::Where(parse_forgiving_compound_selector_list(
                        argument?,
                        pseudo_depth + 1,
                        inside_has,
                    )),
                    "has" if inside_has => PseudoClass::NestedHas,
                    "has" => PseudoClass::Has(parse_relative_compound_selector_list(
                        argument?,
                        pseudo_depth + 1,
                    )?),
                    _ => return None,
                };
                p.pseudos.push(pseudo);
            }
            _ => {
                let (x, n) = ident(&s[i..]);
                if x.is_empty() {
                    return None;
                }
                p.tag = Some(x.to_ascii_lowercase());
                i += n
            }
        }
    }
    Some(p)
}

fn matching_parenthesis(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut brackets = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate().skip(open) {
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == active_quote {
                quote = None;
            }
            continue;
        }
        match byte {
            b'\'' | b'"' => quote = Some(byte),
            b'[' => brackets = brackets.checked_add(1)?,
            b']' => brackets = brackets.checked_sub(1)?,
            b'(' if brackets == 0 => depth = depth.checked_add(1)?,
            b')' if brackets == 0 => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn matching_bracket(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open) != Some(&b'[') {
        return None;
    }
    let mut quote = None;
    let mut escaped = false;
    for (index, &byte) in bytes.iter().enumerate().skip(open + 1) {
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == active_quote {
                quote = None;
            }
            continue;
        }
        match byte {
            b'\'' | b'"' => quote = Some(byte),
            b'[' => return None,
            b']' => return Some(index),
            _ => {}
        }
    }
    None
}

fn ident(s: &str) -> (String, usize) {
    let end = s
        .char_indices()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '-' || !c.is_ascii())
        .map(|(index, character)| index + character.len_utf8())
        .last()
        .unwrap_or(0);
    (s[..end].to_string(), end)
}
fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let (mut start, mut depth) = (0, 0usize);
    let mut paren = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(active_quote) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == active_quote {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '[' => depth = depth.saturating_add(1),
            ']' => depth = depth.saturating_sub(1),
            '(' if depth == 0 => paren = paren.saturating_add(1),
            ')' if depth == 0 => paren = paren.saturating_sub(1),
            _ if c == sep && depth == 0 && paren == 0 => {
                out.push(s[start..i].to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].to_string());
    out
}
fn document_scope_root(doc: &Document) -> NodeId {
    doc.nodes
        .get(doc.root)
        .and_then(|node| {
            node.children
                .iter()
                .copied()
                .find(|&child| is_element_node(doc, child))
        })
        .unwrap_or(doc.root)
}

fn matches_selector(doc: &Document, id: NodeId, sel: &Selector) -> bool {
    matches_selector_with_scope(doc, id, sel, document_scope_root(doc))
}

fn matches_selector_with_scope(
    doc: &Document,
    id: NodeId,
    sel: &Selector,
    scope_root: NodeId,
) -> bool {
    fn rec(doc: &Document, id: NodeId, sel: &Selector, i: usize, scope_root: NodeId) -> bool {
        if !matches_simple_with_scope(doc, id, &sel.parts[i], scope_root) {
            return false;
        }
        if i == 0 {
            return true;
        }
        match sel.combinators[i - 1] {
            Combinator::Child => doc
                .nodes
                .get(id)
                .and_then(|n| n.parent)
                .map_or(false, |p| rec(doc, p, sel, i - 1, scope_root)),
            Combinator::NextSibling => previous_element_sibling(doc, id)
                .is_some_and(|sibling| rec(doc, sibling, sel, i - 1, scope_root)),
            Combinator::GeneralSibling => {
                let mut sibling = previous_element_sibling(doc, id);
                while let Some(current) = sibling {
                    if rec(doc, current, sel, i - 1, scope_root) {
                        return true;
                    }
                    sibling = previous_element_sibling(doc, current);
                }
                false
            }
            Combinator::Descendant => {
                let mut p = doc.nodes.get(id).and_then(|n| n.parent);
                while let Some(x) = p {
                    if rec(doc, x, sel, i - 1, scope_root) {
                        return true;
                    }
                    p = doc.nodes.get(x).and_then(|n| n.parent)
                }
                false
            }
        }
    }
    !sel.parts.is_empty() && rec(doc, id, sel, sel.parts.len() - 1, scope_root)
}

fn consume_element_selector_work(remaining: &mut usize, amount: usize) -> bool {
    let Some(left) = remaining.checked_sub(amount) else {
        return false;
    };
    *remaining = left;
    true
}

fn element_selector_sibling_work(doc: &Document, id: NodeId) -> usize {
    doc.nodes
        .get(id)
        .and_then(|node| node.parent)
        .and_then(|parent| doc.nodes.get(parent))
        .map_or(0, |parent| parent.children.len())
}

fn element_selector_child_work(doc: &Document, id: NodeId) -> usize {
    doc.nodes.get(id).map_or(0, |node| node.children.len())
}

fn selector_syntax_work(selector: &SimpleSelector) -> usize {
    let mut cost = 1usize
        .saturating_add(selector.tag.as_ref().map_or(0, String::len))
        .saturating_add(selector.id.as_ref().map_or(0, String::len))
        .saturating_add(selector.classes.len())
        .saturating_add(selector.attrs.len());
    for pseudo in &selector.pseudos {
        cost = cost.saturating_add(match pseudo {
            PseudoClass::Not(argument) => selector_syntax_work(argument),
            PseudoClass::Is(arguments) | PseudoClass::Where(arguments) => arguments
                .iter()
                .map(selector_syntax_work)
                .fold(0usize, usize::saturating_add),
            PseudoClass::Has(arguments) => arguments
                .iter()
                .map(|relative| selector_syntax_work(&relative.selector))
                .fold(0usize, usize::saturating_add),
            PseudoClass::NthChildOf { selectors, .. }
            | PseudoClass::NthLastChildOf { selectors, .. } => selectors
                .iter()
                .map(selector_syntax_work)
                .fold(0usize, usize::saturating_add),
            _ => 1,
        });
    }
    cost
}

fn element_selector_simple_work(doc: &Document, id: NodeId, selector: &SimpleSelector) -> usize {
    let Some(node) = doc.nodes.get(id) else {
        return 1;
    };
    let attribute_key_work = node
        .attrs
        .iter()
        .map(|(name, _)| name.len().saturating_add(1))
        .fold(0usize, usize::saturating_add);
    let lookup_count = 2usize
        .saturating_add(selector.attrs.len())
        .saturating_add(selector.pseudos.len().saturating_mul(4));
    let class_value = doc.attr(id, "class").unwrap_or("");
    let mut cost = 1usize
        .saturating_add(attribute_key_work.saturating_mul(lookup_count))
        .saturating_add(class_value.len().saturating_mul(1 + selector.classes.len()))
        .saturating_add(selector.tag.as_ref().map_or(0, String::len))
        .saturating_add(selector.id.as_ref().map_or(0, String::len));
    for attribute in &selector.attrs {
        cost = cost
            .saturating_add(attribute.name.len())
            .saturating_add(attribute.value.as_ref().map_or(0, String::len))
            .saturating_add(doc.attr(id, &attribute.name).map_or(0, str::len));
    }
    for pseudo in &selector.pseudos {
        let pseudo_cost = match pseudo {
            PseudoClass::Empty => element_selector_child_work(doc, id),
            PseudoClass::FirstChild
            | PseudoClass::LastChild
            | PseudoClass::OnlyChild
            | PseudoClass::FirstOfType
            | PseudoClass::LastOfType
            | PseudoClass::OnlyOfType
            | PseudoClass::NthChild { .. }
            | PseudoClass::NthOfType { .. }
            | PseudoClass::NthLastChild { .. }
            | PseudoClass::NthLastOfType { .. } => element_selector_sibling_work(doc, id),
            PseudoClass::NthChildOf { selectors, .. }
            | PseudoClass::NthLastChildOf { selectors, .. } => {
                element_selector_sibling_work(doc, id).saturating_mul(
                    selectors
                        .iter()
                        .map(selector_syntax_work)
                        .fold(0usize, usize::saturating_add),
                )
            }
            PseudoClass::Has(arguments) => MAX_HAS_SEARCH_NODES.saturating_mul(
                arguments
                    .iter()
                    .map(|relative| selector_syntax_work(&relative.selector))
                    .fold(0usize, usize::saturating_add),
            ),
            PseudoClass::Not(argument) => element_selector_simple_work(doc, id, argument),
            PseudoClass::Is(arguments) | PseudoClass::Where(arguments) => arguments
                .iter()
                .map(|argument| element_selector_simple_work(doc, id, argument))
                .fold(0usize, usize::saturating_add),
            _ => 1,
        };
        cost = cost.saturating_add(pseudo_cost);
    }
    cost
}

fn matches_selector_with_scope_bounded(
    doc: &Document,
    id: NodeId,
    selector: &Selector,
    scope_root: NodeId,
    work_remaining: &mut usize,
) -> Option<bool> {
    fn rec(
        doc: &Document,
        id: NodeId,
        selector: &Selector,
        part_index: usize,
        scope_root: NodeId,
        work_remaining: &mut usize,
        depth: usize,
    ) -> Option<bool> {
        if depth >= MAX_ELEMENT_SELECTOR_MATCH_DEPTH
            || !consume_element_selector_work(work_remaining, 1)
            || !consume_element_selector_work(
                work_remaining,
                element_selector_simple_work(doc, id, &selector.parts[part_index]),
            )
        {
            return None;
        }
        if !matches_simple_with_scope(doc, id, &selector.parts[part_index], scope_root) {
            return Some(false);
        }
        if part_index == 0 {
            return Some(true);
        }
        match selector.combinators[part_index - 1] {
            Combinator::Child => match doc.nodes.get(id).and_then(|node| node.parent) {
                Some(parent) => rec(
                    doc,
                    parent,
                    selector,
                    part_index - 1,
                    scope_root,
                    work_remaining,
                    depth + 1,
                ),
                None => Some(false),
            },
            Combinator::NextSibling | Combinator::GeneralSibling => {
                let sibling_work = element_selector_sibling_work(doc, id);
                if !consume_element_selector_work(work_remaining, sibling_work) {
                    return None;
                }
                let siblings = element_siblings(doc, id);
                let Some(position) = siblings.iter().position(|&sibling| sibling == id) else {
                    return Some(false);
                };
                let Some(previous_position) = position.checked_sub(1) else {
                    return Some(false);
                };
                if selector.combinators[part_index - 1] == Combinator::NextSibling {
                    return rec(
                        doc,
                        siblings[previous_position],
                        selector,
                        part_index - 1,
                        scope_root,
                        work_remaining,
                        depth + 1,
                    );
                }
                for &sibling in siblings[..position].iter().rev() {
                    if !consume_element_selector_work(work_remaining, 1) {
                        return None;
                    }
                    if rec(
                        doc,
                        sibling,
                        selector,
                        part_index - 1,
                        scope_root,
                        work_remaining,
                        depth + 1,
                    )? {
                        return Some(true);
                    }
                }
                Some(false)
            }
            Combinator::Descendant => {
                let mut parent = doc.nodes.get(id).and_then(|node| node.parent);
                while let Some(ancestor) = parent {
                    if rec(
                        doc,
                        ancestor,
                        selector,
                        part_index - 1,
                        scope_root,
                        work_remaining,
                        depth + 1,
                    )? {
                        return Some(true);
                    }
                    parent = doc.nodes.get(ancestor).and_then(|node| node.parent);
                }
                Some(false)
            }
        }
    }

    if selector.parts.is_empty() {
        return Some(false);
    }
    rec(
        doc,
        id,
        selector,
        selector.parts.len() - 1,
        scope_root,
        work_remaining,
        0,
    )
}

fn matches_simple_with_scope(
    doc: &Document,
    id: NodeId,
    s: &SimpleSelector,
    scope_root: NodeId,
) -> bool {
    let Some(tag) = doc.tag_name(id) else {
        return false;
    };
    if !s.universal
        && s.tag
            .as_deref()
            .map_or(false, |x| !tag.eq_ignore_ascii_case(x))
    {
        return false;
    }
    if s.id.as_deref().map_or(false, |x| {
        doc.attr(id, "id")
            .map_or(true, |v| !v.eq_ignore_ascii_case(x))
    }) {
        return false;
    }
    if !s.classes.is_empty() {
        let class_attr = doc.attr(id, "class").unwrap_or("");
        if s.classes.iter().any(|wanted| {
            !class_attr
                .split_ascii_whitespace()
                .any(|class| class.eq_ignore_ascii_case(wanted))
        }) {
            return false;
        }
    }
    for selector in &s.attrs {
        let Some(actual) = doc.attr(id, &selector.name) else {
            return false;
        };
        if !matches_attribute_selector(selector, actual) {
            return false;
        }
    }
    if s.pseudos
        .iter()
        .any(|pseudo| !matches_pseudo(doc, id, pseudo, scope_root))
    {
        return false;
    }
    true
}

fn matches_attribute_selector(selector: &AttributeSelector, actual: &str) -> bool {
    if selector.operator == AttributeOperator::Present {
        return true;
    }
    let Some(expected) = selector.value.as_deref() else {
        return false;
    };
    let case_insensitive = selector
        .case_insensitive
        .unwrap_or_else(|| html_attribute_value_is_ascii_case_insensitive(&selector.name));
    fn lower(text: &str, case_insensitive: bool) -> std::borrow::Cow<'_, str> {
        if case_insensitive && text.bytes().any(|b| b.is_ascii_uppercase()) {
            std::borrow::Cow::Owned(text.to_ascii_lowercase())
        } else {
            std::borrow::Cow::Borrowed(text)
        }
    }
    let (actual, expected) = (lower(actual, case_insensitive), lower(expected, case_insensitive));
    let (actual, expected) = (actual.as_ref(), expected.as_ref());
    match selector.operator {
        AttributeOperator::Present => true,
        AttributeOperator::Exact => actual == expected,
        AttributeOperator::Includes => {
            !expected.is_empty() && split_css_whitespace(actual).any(|word| word == expected)
        }
        AttributeOperator::DashMatch => {
            actual == expected
                || actual
                    .strip_prefix(expected)
                    .is_some_and(|suffix| suffix.starts_with('-'))
        }
        AttributeOperator::Prefix => !expected.is_empty() && actual.starts_with(expected),
        AttributeOperator::Suffix => !expected.is_empty() && actual.ends_with(expected),
        AttributeOperator::Substring => !expected.is_empty() && actual.contains(expected),
    }
}

fn split_css_whitespace(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(is_css_whitespace)
        .filter(|part| !part.is_empty())
}

fn html_attribute_value_is_ascii_case_insensitive(name: &str) -> bool {
    matches!(
        name,
        "accept"
            | "accept-charset"
            | "align"
            | "alink"
            | "axis"
            | "bgcolor"
            | "charset"
            | "checked"
            | "clear"
            | "codetype"
            | "color"
            | "compact"
            | "declare"
            | "defer"
            | "dir"
            | "direction"
            | "disabled"
            | "enctype"
            | "face"
            | "frame"
            | "hreflang"
            | "http-equiv"
            | "lang"
            | "language"
            | "link"
            | "media"
            | "method"
            | "multiple"
            | "nohref"
            | "noresize"
            | "noshade"
            | "nowrap"
            | "readonly"
            | "rel"
            | "rev"
            | "rules"
            | "scope"
            | "scrolling"
            | "selected"
            | "shape"
            | "target"
            | "text"
            | "type"
            | "valign"
            | "valuetype"
            | "vlink"
    )
}

/// The children of `id`'s parent and `id`'s position among them.
fn sibling_slot(doc: &Document, id: NodeId) -> Option<(&[NodeId], usize)> {
    let parent = doc.nodes.get(id)?.parent?;
    let children = &doc.nodes.get(parent)?.children;
    let position = children.iter().position(|&child| child == id)?;
    Some((children, position))
}

fn is_element(doc: &Document, id: NodeId) -> bool {
    matches!(doc.nodes.get(id).map(|node| &node.kind), Some(NodeKind::Element { .. }))
}

fn previous_element_sibling(doc: &Document, id: NodeId) -> Option<NodeId> {
    let (children, position) = sibling_slot(doc, id)?;
    children[..position].iter().rev().copied().find(|&child| is_element(doc, child))
}

fn next_element_sibling(doc: &Document, id: NodeId) -> Option<NodeId> {
    let (children, position) = sibling_slot(doc, id)?;
    children[position + 1..].iter().copied().find(|&child| is_element(doc, child))
}

fn element_siblings(doc: &Document, id: NodeId) -> Vec<NodeId> {
    doc.nodes
        .get(id)
        .and_then(|node| node.parent)
        .and_then(|parent| doc.nodes.get(parent))
        .map(|parent| {
            parent
                .children
                .iter()
                .copied()
                .filter(|&child| {
                    matches!(
                        doc.nodes.get(child).map(|node| &node.kind),
                        Some(NodeKind::Element { .. })
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn consume_has_budget(remaining: &mut usize) -> bool {
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    true
}

fn is_element_node(doc: &Document, id: NodeId) -> bool {
    matches!(
        doc.nodes.get(id).map(|node| &node.kind),
        Some(NodeKind::Element { .. })
    )
}

fn has_relative_match(
    doc: &Document,
    anchor: NodeId,
    relative: &RelativeSelector,
    remaining: &mut usize,
    scope_root: NodeId,
) -> bool {
    match relative.leading_combinator {
        Combinator::Child => {
            let Some(node) = doc.nodes.get(anchor) else {
                return false;
            };
            for &child in &node.children {
                if !consume_has_budget(remaining) {
                    return false;
                }
                if is_element_node(doc, child)
                    && matches_simple_with_scope(doc, child, &relative.selector, scope_root)
                {
                    return true;
                }
            }
            false
        }
        Combinator::Descendant => {
            let mut stack = vec![(anchor, 0usize)];
            while let Some((parent, child_index)) = stack.last().copied() {
                let Some(node) = doc.nodes.get(parent) else {
                    stack.pop();
                    continue;
                };
                if child_index >= node.children.len() {
                    stack.pop();
                    continue;
                }
                let child = node.children[child_index];
                if let Some((_, next_index)) = stack.last_mut() {
                    *next_index += 1;
                }
                if !consume_has_budget(remaining) {
                    return false;
                }
                if is_element_node(doc, child) {
                    if matches_simple_with_scope(doc, child, &relative.selector, scope_root) {
                        return true;
                    }
                    stack.push((child, 0));
                }
            }
            false
        }
        Combinator::NextSibling | Combinator::GeneralSibling => {
            let adjacent = relative.leading_combinator == Combinator::NextSibling;
            let Some(parent) = doc.nodes.get(anchor).and_then(|node| node.parent) else {
                return false;
            };
            let Some(children) = doc.nodes.get(parent).map(|node| &node.children) else {
                return false;
            };
            let Some(anchor_position) = children.iter().position(|&child| child == anchor) else {
                return false;
            };
            for &sibling in children.iter().skip(anchor_position + 1) {
                if !consume_has_budget(remaining) {
                    return false;
                }
                if is_element_node(doc, sibling) {
                    if matches_simple_with_scope(doc, sibling, &relative.selector, scope_root) {
                        return true;
                    }
                    if adjacent {
                        return false;
                    }
                }
            }
            false
        }
    }
}

fn is_submit_button(doc: &Document, id: NodeId) -> bool {
    match doc.tag_name(id) {
        Some("button") => !matches!(
            doc.attr(id, "type")
                .unwrap_or("submit")
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "reset" | "button"
        ),
        Some("input") => matches!(
            crate::forms::normalized_input_type(doc, id).as_str(),
            "submit" | "image"
        ),
        _ => false,
    }
}

fn is_default_submit_button(doc: &Document, id: NodeId) -> bool {
    let Some(form) = crate::forms::form_owner(doc, id) else {
        return false;
    };
    crate::forms::controls_owned_by(doc, form)
        .into_iter()
        .find(|&control| is_submit_button(doc, control))
        == Some(id)
}

fn is_default_element(doc: &Document, id: NodeId) -> bool {
    match doc.tag_name(id) {
        Some("input") => match crate::forms::normalized_input_type(doc, id).as_str() {
            "checkbox" | "radio" => doc.attr(id, "checked").is_some(),
            "submit" | "image" => is_default_submit_button(doc, id),
            _ => false,
        },
        Some("option") => doc.attr(id, "selected").is_some(),
        Some("button") => is_default_submit_button(doc, id),
        _ => false,
    }
}

fn matches_pseudo(doc: &Document, id: NodeId, pseudo: &PseudoClass, scope_root: NodeId) -> bool {
    match pseudo {
        PseudoClass::Root => doc.nodes.get(id).and_then(|node| node.parent) == Some(doc.root),
        PseudoClass::Scope => id == scope_root,
        PseudoClass::Focus => doc.focused_element == Some(id),
        PseudoClass::Never => false,
        PseudoClass::Always => true,
        PseudoClass::Link | PseudoClass::AnyLink => {
            matches!(doc.tag_name(id), Some("a" | "area")) && doc.attr(id, "href").is_some()
        }
        PseudoClass::Default => is_default_element(doc, id),
        PseudoClass::Valid | PseudoClass::Invalid => crate::forms::control_validity(doc, id)
            .is_some_and(|valid| valid == matches!(pseudo, PseudoClass::Valid)),
        PseudoClass::InRange | PseudoClass::OutOfRange => crate::forms::number_range_state(doc, id)
            .is_some_and(|inside| inside == matches!(pseudo, PseudoClass::InRange)),
        PseudoClass::Required | PseudoClass::Optional => {
            if !supports_required_attribute(doc, id) {
                return false;
            }
            let required = doc.attr(id, "required").is_some();
            if matches!(pseudo, PseudoClass::Required) {
                required
            } else {
                !required
            }
        }
        PseudoClass::Enabled => {
            supports_disabled_attribute(doc, id) && !doc.is_disabled_form_control(id)
        }
        PseudoClass::Checked => match doc.tag_name(id) {
            Some("input") => {
                matches!(
                    doc.attr(id, "type")
                        .unwrap_or("text")
                        .to_ascii_lowercase()
                        .as_str(),
                    "checkbox" | "radio"
                ) && doc.attr(id, "checked").is_some()
            }
            Some("option") => doc.attr(id, "selected").is_some(),
            _ => false,
        },
        PseudoClass::Disabled => {
            supports_disabled_attribute(doc, id) && doc.is_disabled_form_control(id)
        }
        PseudoClass::Empty => doc.nodes.get(id).map_or(false, |node| {
            node.children.iter().all(|&child| {
                matches!(
                    doc.nodes.get(child).map(|node| &node.kind),
                    Some(NodeKind::Comment(_))
                )
            })
        }),
        PseudoClass::FirstChild | PseudoClass::LastChild | PseudoClass::OnlyChild => {
            if doc.nodes.get(id).and_then(|node| node.parent).is_none() {
                return false;
            }
            let first = previous_element_sibling(doc, id).is_none();
            let last = next_element_sibling(doc, id).is_none();
            match pseudo {
                PseudoClass::FirstChild => first,
                PseudoClass::LastChild => last,
                PseudoClass::OnlyChild => first && last,
                _ => false,
            }
        }
        PseudoClass::FirstOfType | PseudoClass::LastOfType | PseudoClass::OnlyOfType => {
            let Some(tag) = doc.tag_name(id) else {
                return false;
            };
            let siblings = element_siblings(doc, id)
                .into_iter()
                .filter(|&sibling| {
                    doc.tag_name(sibling)
                        .is_some_and(|sibling_tag| sibling_tag.eq_ignore_ascii_case(tag))
                })
                .collect::<Vec<_>>();
            let Some(position) = siblings.iter().position(|&child| child == id) else {
                return false;
            };
            match pseudo {
                PseudoClass::FirstOfType => position == 0,
                PseudoClass::LastOfType => position + 1 == siblings.len(),
                PseudoClass::OnlyOfType => siblings.len() == 1,
                _ => false,
            }
        }
        PseudoClass::NthChild { a, b } => nth_sibling_matches(doc, id, false, false, *a, *b),
        PseudoClass::NthChildOf { a, b, selectors } => {
            nth_filtered_sibling_matches(doc, id, false, *a, *b, selectors, scope_root)
        }
        PseudoClass::NthOfType { a, b } => nth_sibling_matches(doc, id, true, false, *a, *b),
        PseudoClass::NthLastChild { a, b } => nth_sibling_matches(doc, id, false, true, *a, *b),
        PseudoClass::NthLastChildOf { a, b, selectors } => {
            nth_filtered_sibling_matches(doc, id, true, *a, *b, selectors, scope_root)
        }
        PseudoClass::NthLastOfType { a, b } => nth_sibling_matches(doc, id, true, true, *a, *b),
        PseudoClass::Not(argument) => !matches_simple_with_scope(doc, id, argument, scope_root),
        PseudoClass::Is(arguments) | PseudoClass::Where(arguments) => arguments
            .iter()
            .any(|argument| matches_simple_with_scope(doc, id, argument, scope_root)),
        PseudoClass::Has(arguments) => {
            let mut remaining = MAX_HAS_SEARCH_NODES;
            arguments
                .iter()
                .any(|relative| has_relative_match(doc, id, relative, &mut remaining, scope_root))
        }
        PseudoClass::NestedHas => false,
    }
}

fn supports_required_attribute(doc: &Document, id: NodeId) -> bool {
    match doc.tag_name(id) {
        Some("select" | "textarea") => true,
        Some("input") => {
            let input_type = doc.attr(id, "type").unwrap_or("text").to_ascii_lowercase();
            !matches!(
                input_type.as_str(),
                "hidden" | "range" | "color" | "button" | "submit" | "reset" | "image"
            )
        }
        _ => false,
    }
}

fn supports_disabled_attribute(doc: &Document, id: NodeId) -> bool {
    matches!(
        doc.tag_name(id),
        Some("input" | "button" | "select" | "textarea" | "fieldset")
    )
}

fn split_nth_of_selector(argument: &str) -> Option<(&str, Option<&str>)> {
    let bytes = argument.as_bytes();
    let mut brackets = 0usize;
    let mut parentheses = 0usize;
    let mut quote = 0u8;
    let mut escaped = false;
    for index in 0..bytes.len().saturating_sub(1) {
        let byte = bytes[index];
        if quote != 0 {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quote = 0;
            }
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if byte == b'\\' {
            escaped = true;
            continue;
        }
        if matches!(byte, b'\'' | b'"') {
            quote = byte;
            continue;
        }
        match byte {
            b'[' => brackets = brackets.saturating_add(1),
            b']' => brackets = brackets.saturating_sub(1),
            b'(' if brackets == 0 => parentheses = parentheses.saturating_add(1),
            b')' if brackets == 0 => parentheses = parentheses.saturating_sub(1),
            _ => {}
        }
        if brackets == 0
            && parentheses == 0
            && index > 0
            && bytes[index].eq_ignore_ascii_case(&b'o')
            && bytes[index + 1].eq_ignore_ascii_case(&b'f')
            && is_css_whitespace(bytes[index - 1] as char)
            && bytes
                .get(index + 2)
                .is_some_and(|byte| is_css_whitespace(*byte as char))
        {
            let formula = argument[..index].trim();
            let selectors = argument[index + 2..].trim();
            if formula.is_empty() || selectors.is_empty() {
                return None;
            }
            return Some((formula, Some(selectors)));
        }
    }
    Some((argument, None))
}

fn parse_nth_filter_list(
    source: &str,
    pseudo_depth: usize,
    inside_has: bool,
) -> Option<Vec<SimpleSelector>> {
    if source.len() > MAX_NTH_FILTER_BYTES {
        return None;
    }
    let alternatives = split_top(source, ',');
    if alternatives.is_empty() || alternatives.len() > MAX_NTH_FILTER_SELECTORS {
        return None;
    }
    alternatives
        .into_iter()
        .map(|selector| {
            let selector = selector.trim();
            if selector.is_empty() {
                None
            } else {
                parse_simple_depth(selector, pseudo_depth, inside_has)
            }
        })
        .collect()
}

fn parse_nth_child(argument: &str, pseudo_depth: usize, inside_has: bool) -> Option<PseudoClass> {
    let (formula, filter) = split_nth_of_selector(argument)?;
    let (a, b) = parse_nth_formula(formula)?;
    if let Some(filter) = filter {
        Some(PseudoClass::NthChildOf {
            a,
            b,
            selectors: parse_nth_filter_list(filter, pseudo_depth, inside_has)?,
        })
    } else {
        Some(PseudoClass::NthChild { a, b })
    }
}

fn parse_nth_formula(argument: &str) -> Option<(i64, i64)> {
    let compact: String = argument.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.eq_ignore_ascii_case("odd") {
        return Some((2, 1));
    }
    if compact.eq_ignore_ascii_case("even") {
        return Some((2, 0));
    }
    if let Ok(b) = compact.parse::<i64>() {
        return Some((0, b));
    }
    let lower = compact.to_ascii_lowercase();
    let n = lower.find('n')?;
    if lower[n + 1..].contains('n') {
        return None;
    }
    let a = match &compact[..n] {
        "" | "+" => 1,
        "-" => -1,
        value => value.parse().ok()?,
    };
    let b = if compact[n + 1..].is_empty() {
        0
    } else {
        compact[n + 1..].parse().ok()?
    };
    Some((a, b))
}

fn parse_nth_of_type(argument: &str) -> Option<PseudoClass> {
    let (a, b) = parse_nth_formula(argument)?;
    Some(PseudoClass::NthOfType { a, b })
}

fn parse_nth_last_child(
    argument: &str,
    pseudo_depth: usize,
    inside_has: bool,
) -> Option<PseudoClass> {
    match parse_nth_child(argument, pseudo_depth, inside_has)? {
        PseudoClass::NthChild { a, b } => Some(PseudoClass::NthLastChild { a, b }),
        PseudoClass::NthChildOf { a, b, selectors } => {
            Some(PseudoClass::NthLastChildOf { a, b, selectors })
        }
        _ => None,
    }
}

fn parse_nth_last_of_type(argument: &str) -> Option<PseudoClass> {
    let (a, b) = parse_nth_formula(argument)?;
    Some(PseudoClass::NthLastOfType { a, b })
}

fn matches_nth_formula(index: i64, a: i64, b: i64) -> bool {
    if a == 0 {
        index == b
    } else {
        let Some(delta) = index.checked_sub(b) else {
            return false;
        };
        (delta == 0 || (delta > 0) == (a > 0)) && delta.checked_rem(a) == Some(0)
    }
}

fn nth_sibling_matches(
    doc: &Document,
    id: NodeId,
    same_type: bool,
    from_end: bool,
    a: i64,
    b: i64,
) -> bool {
    let mut siblings = element_siblings(doc, id);
    if same_type {
        let Some(tag) = doc.tag_name(id) else {
            return false;
        };
        siblings.retain(|&sibling| {
            doc.tag_name(sibling)
                .is_some_and(|sibling_tag| sibling_tag.eq_ignore_ascii_case(tag))
        });
    }
    let Some(position) = siblings.iter().position(|&child| child == id) else {
        return false;
    };
    let one_based_index = if from_end {
        siblings.len() - position
    } else {
        position + 1
    };
    let Ok(index) = i64::try_from(one_based_index) else {
        return false;
    };
    matches_nth_formula(index, a, b)
}

fn nth_filtered_sibling_matches(
    doc: &Document,
    id: NodeId,
    from_end: bool,
    a: i64,
    b: i64,
    selectors: &[SimpleSelector],
    scope_root: NodeId,
) -> bool {
    let mut siblings = element_siblings(doc, id);
    siblings.retain(|&sibling| {
        selectors
            .iter()
            .any(|selector| matches_simple_with_scope(doc, sibling, selector, scope_root))
    });
    let Some(position) = siblings.iter().position(|&child| child == id) else {
        return false;
    };
    let one_based_index = if from_end {
        siblings.len() - position
    } else {
        position + 1
    };
    let Ok(index) = i64::try_from(one_based_index) else {
        return false;
    };
    matches_nth_formula(index, a, b)
}

fn parse_display(s: &str) -> Option<Display> {
    match s.trim().to_ascii_lowercase().as_str() {
        "block" => Some(Display::Block),
        "inline" => Some(Display::Inline),
        "flex" => Some(Display::Flex),
        "grid" => Some(Display::Grid),
        "inline-grid" => Some(Display::InlineGrid),
        "inline-block" | "table-cell" | "table-caption" => Some(Display::InlineBlock),
        "inline-flex" => Some(Display::InlineFlex),
        "list-item" | "flow-root" | "table" | "inline-table" | "table-row-group"
        | "table-header-group" | "table-footer-group" | "table-row" => Some(Display::Block),
        "contents" => Some(Display::Inline),
        "none" => Some(Display::None),
        _ => None,
    }
}

fn resolve_visibility(s: &str, parent: Option<&ComputedStyle>) -> Option<Visibility> {
    match s.trim().to_ascii_lowercase().as_str() {
        "visible" | "initial" => Some(Visibility::Visible),
        "hidden" => Some(Visibility::Hidden),
        "collapse" => Some(Visibility::Collapse),
        "inherit" | "unset" => Some(parent.map_or(Visibility::Visible, |p| p.visibility)),
        _ => None,
    }
}

fn resolve_pointer_events(s: &str, parent: Option<&ComputedStyle>) -> Option<PointerEvents> {
    match s.trim().to_ascii_lowercase().as_str() {
        "auto" | "initial" => Some(PointerEvents::Auto),
        "none" => Some(PointerEvents::None),
        "inherit" | "unset" => Some(parent.map_or(PointerEvents::Auto, |p| p.pointer_events)),
        _ => None,
    }
}

fn parse_box_sizing(s: &str) -> Option<BoxSizing> {
    match s.trim().to_ascii_lowercase().as_str() {
        "content-box" => Some(BoxSizing::ContentBox),
        "border-box" => Some(BoxSizing::BorderBox),
        _ => None,
    }
}

fn parse_object_fit(s: &str) -> Option<ObjectFit> {
    match s.trim().to_ascii_lowercase().as_str() {
        "fill" => Some(ObjectFit::Fill),
        "contain" => Some(ObjectFit::Contain),
        "cover" => Some(ObjectFit::Cover),
        "none" => Some(ObjectFit::None),
        "scale-down" => Some(ObjectFit::ScaleDown),
        _ => None,
    }
}

/// True for `clip: rect(t, r, b, l)` values that leave a box of at most one
/// pixel, as screen-reader-only utility classes use.
fn clip_rect_hides(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    let Some(inner) = lower.strip_prefix("rect(").and_then(|v| v.strip_suffix(')')) else {
        return false;
    };
    let parts: Vec<f32> = inner
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(|p| if p == "auto" { None } else { parse_length(p, 16.0, 16.0) })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    match parts.as_slice() {
        [top, right, bottom, left] => (right - left) <= 1.0 && (bottom - top) <= 1.0,
        _ => false,
    }
}

/// The first comma-separated layer of a multi-layer background value.
fn first_background_layer(value: &str) -> String {
    split_top(value, ',').into_iter().next().unwrap_or_default().trim().to_string()
}

/// Extract the URL from a `url(...)` token, unquoting it.
pub(crate) fn css_url_token(token: &str) -> Option<String> {
    let token = token.trim();
    let lower = token.get(..4)?.to_ascii_lowercase();
    if lower != "url(" || !token.ends_with(')') {
        return None;
    }
    let inner = token[4..token.len() - 1].trim();
    let unquoted = inner
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(inner);
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

/// The URL of the first `url()` image among the layers (layers are painted
/// top first, and Kiln paints one image layer).
fn first_background_layer_image(value: &str) -> Option<String> {
    split_top(value, ',').into_iter().find_map(|layer| {
        split_ws_top(&layer).into_iter().find_map(css_url_token)
    })
}

#[derive(Default)]
struct BackgroundParts {
    color: Option<String>,
    image: Option<String>,
    position: Option<String>,
    size: Option<String>,
    repeat: Option<String>,
}

/// Split the `background` shorthand into longhand values. The color comes
/// from the final layer; image, position, size and repeat from the first
/// layer that has an image (or the first layer).
fn parse_background_shorthand(value: &str) -> Option<BackgroundParts> {
    let layers = split_top(value, ',');
    let mut parts = BackgroundParts::default();
    let last = layers.len().checked_sub(1)?;
    let mut chosen = false;
    for (index, layer) in layers.iter().enumerate() {
        let mut layer_parts = BackgroundParts::default();
        let mut position = Vec::new();
        let mut size = Vec::new();
        let mut after_slash = false;
        // Space out the position/size slash, but only outside url() and quotes.
        let mut normalized = String::with_capacity(layer.len() + 4);
        let (mut depth, mut quote) = (0usize, None::<char>);
        for c in layer.chars() {
            match (quote, c) {
                (Some(q), _) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '(') => depth += 1,
                (None, ')') => depth = depth.saturating_sub(1),
                (None, '/') if depth == 0 => {
                    normalized.push_str(" / ");
                    continue;
                }
                _ => {}
            }
            normalized.push(c);
        }
        for token in split_ws_top(&normalized) {
            let lower = token.to_ascii_lowercase();
            if token == "/" {
                after_slash = true;
                continue;
            }
            if css_url_token(token).is_some()
                || lower.starts_with("linear-gradient(")
                || lower.starts_with("repeating-linear-gradient(")
                || lower.starts_with("radial-gradient(")
                || lower.starts_with("repeating-radial-gradient(")
                || lower.starts_with("conic-gradient(")
                || lower.starts_with("image-set(")
                || lower.starts_with("-webkit-image-set(")
                || lower == "none"
            {
                layer_parts.image = Some(token.to_string());
            } else if matches!(lower.as_str(), "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "space" | "round") {
                let previous = layer_parts.repeat.take().map(|p| p + " ").unwrap_or_default();
                layer_parts.repeat = Some(previous + &lower);
            } else if matches!(lower.as_str(), "scroll" | "fixed" | "local" | "border-box" | "padding-box" | "content-box" | "text") {
                // attachment / origin / clip: accepted and ignored.
            } else if after_slash {
                size.push(token.to_string());
            } else if matches!(lower.as_str(), "left" | "right" | "top" | "bottom" | "center")
                || parse_length(token, 16.0, 16.0).is_some()
                || lower.ends_with('%')
                || lower == "0"
            {
                position.push(token.to_string());
            } else if index == last && is_css_color_value(token) {
                layer_parts.color = Some(token.to_string());
            } else {
                return None;
            }
        }
        if !position.is_empty() {
            layer_parts.position = Some(position.join(" "));
        }
        if !size.is_empty() {
            layer_parts.size = Some(size.join(" "));
        }
        if index == last {
            parts.color = layer_parts.color.take();
        }
        let has_url = layer_parts.image.as_deref().is_some_and(|i| css_url_token(i).is_some());
        if !chosen && (has_url || index == last) {
            chosen = true;
            parts.image = layer_parts.image;
            parts.position = layer_parts.position;
            parts.size = layer_parts.size;
            parts.repeat = layer_parts.repeat;
        }
    }
    Some(parts)
}

fn parse_background_length(token: &str, em: f32) -> Option<BackgroundLength> {
    let lower = token.trim().to_ascii_lowercase();
    if lower == "auto" {
        return Some(BackgroundLength::Auto);
    }
    if let Some(p) = lower.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| BackgroundLength::Percent(v / 100.0));
    }
    parse_length(&lower, em, 16.0).filter(|v| v.is_finite()).map(BackgroundLength::Px)
}

fn parse_background_size(value: &str, em: f32) -> Option<BackgroundSize> {
    let lower = value.trim().to_ascii_lowercase();
    match lower.as_str() {
        "cover" => return Some(BackgroundSize::Cover),
        "contain" => return Some(BackgroundSize::Contain),
        "auto" | "auto auto" | "initial" | "unset" => return Some(BackgroundSize::Auto),
        _ => {}
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    match tokens.as_slice() {
        [w] => Some(BackgroundSize::Explicit(parse_background_length(w, em)?, BackgroundLength::Auto)),
        [w, h] => Some(BackgroundSize::Explicit(parse_background_length(w, em)?, parse_background_length(h, em)?)),
        _ => None,
    }
}

/// `background-position`: 1–4 values. Edge offsets (`right 10px`) are
/// approximated relative to the named edge.
fn parse_background_position(value: &str, em: f32) -> Option<ObjectPosition> {
    let lower = value.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "initial" | "unset") {
        return Some(ObjectPosition { x: ObjectPositionValue::Percent(0.0), y: ObjectPositionValue::Percent(0.0) });
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    if tokens.len() <= 2 {
        return parse_object_position(&lower, em, 16.0);
    }
    // Four-value form: <edge> <offset> <edge> <offset>; three values are rare.
    let mut x = ObjectPositionValue::Percent(0.5);
    let mut y = ObjectPositionValue::Percent(0.5);
    let mut i = 0;
    while i < tokens.len() {
        let edge = tokens[i];
        let offset = tokens.get(i + 1).and_then(|t| parse_object_position_value(t, em, 16.0));
        let consumed = if offset.is_some() { 2 } else { 1 };
        let value = |from_end: bool| match (offset, from_end) {
            (Some(ObjectPositionValue::Percent(p)), true) => ObjectPositionValue::Percent(1.0 - p),
            (Some(ObjectPositionValue::LengthPx(px)), true) => ObjectPositionValue::LengthPx(-px),
            (Some(v), false) => v,
            (None, true) => ObjectPositionValue::Percent(1.0),
            (None, false) => ObjectPositionValue::Percent(0.0),
        };
        match edge {
            "left" => x = value(false),
            "right" => x = value(true),
            "top" => y = value(false),
            "bottom" => y = value(true),
            "center" => {}
            _ => return None,
        }
        i += consumed;
    }
    Some(ObjectPosition { x, y })
}

fn parse_background_repeat(value: &str) -> Option<(bool, bool)> {
    let lower = value.trim().to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let one = |t: &str| match t {
        "repeat" | "space" | "round" => Some(true),
        "no-repeat" => Some(false),
        _ => None,
    };
    match tokens.as_slice() {
        ["repeat-x"] => Some((true, false)),
        ["repeat-y"] => Some((false, true)),
        ["initial"] | ["unset"] => Some((true, true)),
        [t] => one(t).map(|r| (r, r)),
        [a, b] => Some((one(a)?, one(b)?)),
        _ => None,
    }
}

/// Rewrite every relative `url(...)` in a stylesheet to an absolute URL, so
/// the sheet can be inlined into the document without changing its meaning.
/// The index of the `)` closing a `url(` whose contents start `inner`,
/// skipping a quoted argument (data: SVGs often contain parentheses).
fn url_token_end(inner: &str) -> Option<usize> {
    let bytes = inner.as_bytes();
    let mut index = 0;
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    if let Some(&quote) = bytes.get(index).filter(|b| **b == b'"' || **b == b'\'') {
        index += 1;
        while index < bytes.len() && bytes[index] != quote {
            index += if bytes[index] == b'\\' { 2 } else { 1 };
        }
        index += 1;
    }
    inner.get(index.min(inner.len())..)?.find(')').map(|end| index + end)
}

pub(crate) fn absolutize_css_urls(css: &str, base: &url::Url) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    loop {
        let Some(start) = rest.find("url(").or_else(|| rest.find("URL(")) else {
            out.push_str(rest);
            break;
        };
        let Some(end_rel) = url_token_end(&rest[start + 4..]) else {
            out.push_str(rest);
            break;
        };
        let end = start + 4 + end_rel + 1;
        out.push_str(&rest[..start]);
        let token = &rest[start..end];
        match css_url_token(token) {
            Some(target) if !target.starts_with("data:") && !target.starts_with('#') => {
                match base.join(&target) {
                    Ok(absolute) => {
                        out.push_str("url(\"");
                        out.push_str(&absolute.as_str().replace('"', "%22"));
                        out.push_str("\")");
                    }
                    Err(_) => out.push_str(token),
                }
            }
            _ => out.push_str(token),
        }
        rest = &rest[end..];
    }
    out
}

fn parse_object_position(s: &str, em: f32, rem: f32) -> Option<ObjectPosition> {
    let values = s.split_ws_top_iter().collect::<Vec<_>>();
    if !(1..=2).contains(&values.len()) {
        return None;
    }
    if values.len() == 1 {
        return match values[0].to_ascii_lowercase().as_str() {
            "left" => Some(ObjectPosition {
                x: ObjectPositionValue::Percent(0.0),
                y: ObjectPosition::CENTER.y,
            }),
            "right" => Some(ObjectPosition {
                x: ObjectPositionValue::Percent(1.0),
                y: ObjectPosition::CENTER.y,
            }),
            "top" => Some(ObjectPosition {
                x: ObjectPosition::CENTER.x,
                y: ObjectPositionValue::Percent(0.0),
            }),
            "bottom" => Some(ObjectPosition {
                x: ObjectPosition::CENTER.x,
                y: ObjectPositionValue::Percent(1.0),
            }),
            "center" => Some(ObjectPosition::CENTER),
            _ => Some(ObjectPosition {
                x: parse_object_position_value(values[0], em, rem)?,
                y: ObjectPosition::CENTER.y,
            }),
        };
    }

    let mut x = None;
    let mut y = None;
    for value in values {
        match value.to_ascii_lowercase().as_str() {
            "left" => set_position_axis(&mut x, ObjectPositionValue::Percent(0.0))?,
            "right" => set_position_axis(&mut x, ObjectPositionValue::Percent(1.0))?,
            "top" => set_position_axis(&mut y, ObjectPositionValue::Percent(0.0))?,
            "bottom" => set_position_axis(&mut y, ObjectPositionValue::Percent(1.0))?,
            "center" => {
                if x.is_none() {
                    x = Some(ObjectPosition::CENTER.x);
                } else if y.is_none() {
                    y = Some(ObjectPosition::CENTER.y);
                } else {
                    return None;
                }
            }
            _ => {
                let value = parse_object_position_value(value, em, rem)?;
                if x.is_none() {
                    x = Some(value);
                } else if y.is_none() {
                    y = Some(value);
                } else {
                    return None;
                }
            }
        }
    }
    Some(ObjectPosition {
        x: x.unwrap_or(ObjectPosition::CENTER.x),
        y: y.unwrap_or(ObjectPosition::CENTER.y),
    })
}

fn set_position_axis(
    axis: &mut Option<ObjectPositionValue>,
    value: ObjectPositionValue,
) -> Option<()> {
    if axis.is_some() {
        None
    } else {
        *axis = Some(value);
        Some(())
    }
}

fn parse_object_position_value(value: &str, em: f32, rem: f32) -> Option<ObjectPositionValue> {
    let value = value.trim().to_ascii_lowercase();
    if let Some(percent) = value.strip_suffix('%') {
        let percent = percent.trim().parse::<f32>().ok()? / 100.0;
        return percent
            .is_finite()
            .then_some(ObjectPositionValue::Percent(percent));
    }
    if value.ends_with("px") || value.ends_with("em") || value.ends_with("rem") {
        let length = parse_length(&value, em, rem)?;
        return length
            .is_finite()
            .then_some(ObjectPositionValue::LengthPx(length));
    }
    let zero = value.parse::<f32>().ok()?;
    (zero.is_finite() && zero == 0.0).then_some(ObjectPositionValue::LengthPx(zero))
}

fn parse_linear_gradient(value: &str, current_color: u32) -> Option<LinearGradient> {
    let value = value.trim();
    let opening = value.find('(')?;
    if !value[..opening]
        .trim()
        .eq_ignore_ascii_case("linear-gradient")
        || !value.ends_with(')')
    {
        return None;
    }
    let mut arguments = split_top(&value[opening + 1..value.len() - 1], ',');
    if arguments.iter().any(|argument| argument.trim().is_empty()) {
        return None;
    }
    let mut angle = std::f32::consts::PI;
    if let Some(first) = arguments.first() {
        let first = first.trim();
        let lower = first.to_ascii_lowercase();
        if lower.starts_with("to ") {
            angle = parse_gradient_direction(&lower)?;
            arguments.remove(0);
        } else if let Some(parsed) = parse_gradient_angle(&lower) {
            angle = parsed;
            arguments.remove(0);
        }
    }
    if !(2..=8).contains(&arguments.len()) {
        return None;
    }
    let stops = arguments
        .iter()
        .map(|argument| parse_gradient_stop(argument, current_color))
        .collect::<Option<Vec<_>>>()?;
    Some(LinearGradient { angle, stops })
}

fn parse_gradient_direction(value: &str) -> Option<f32> {
    match value.trim().to_ascii_lowercase().as_str() {
        "to top" => Some(0.0),
        "to right" => Some(std::f32::consts::FRAC_PI_2),
        "to bottom" => Some(std::f32::consts::PI),
        "to left" => Some(std::f32::consts::PI * 1.5),
        _ => None,
    }
}

fn parse_gradient_angle(value: &str) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    let angle = if let Some(value) = value.strip_suffix("deg") {
        value.trim().parse::<f32>().ok()? * (std::f32::consts::PI / 180.0)
    } else if let Some(value) = value.strip_suffix("turn") {
        value.trim().parse::<f32>().ok()? * std::f32::consts::TAU
    } else if let Some(value) = value.strip_suffix("grad") {
        value.trim().parse::<f32>().ok()? * (std::f32::consts::PI / 200.0)
    } else if let Some(value) = value.strip_suffix("rad") {
        value.trim().parse::<f32>().ok()?
    } else {
        let zero = value.parse::<f32>().ok()?;
        if zero != 0.0 {
            return None;
        }
        zero
    };
    angle
        .is_finite()
        .then_some(angle.rem_euclid(std::f32::consts::TAU))
}

fn parse_gradient_stop(value: &str, current_color: u32) -> Option<GradientStop> {
    let tokens = split_ws_top(value.trim());
    let (color, position) = match tokens.as_slice() {
        [color] => (parse_color_or_current(color, current_color)?, None),
        [color, position] => {
            let position = position
                .trim()
                .strip_suffix('%')?
                .trim()
                .parse::<f32>()
                .ok()?
                / 100.0;
            if !position.is_finite() {
                return None;
            }
            (
                parse_color_or_current(color, current_color)?,
                Some(position),
            )
        }
        _ => return None,
    };
    Some(GradientStop { color, position })
}

/// Whitespace splitting that keeps function arguments (`calc(a * b)`,
/// `rgb(0 0 0)`) together.
trait SplitWsTop {
    fn split_ws_top_iter(&self) -> std::vec::IntoIter<&str>;
}

impl SplitWsTop for str {
    fn split_ws_top_iter(&self) -> std::vec::IntoIter<&str> {
        split_ws_top(self).into_iter()
    }
}

fn split_ws_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = None;
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth = depth.saturating_sub(1);
        }
        if c.is_whitespace() && depth == 0 {
            if let Some(a) = start.take() {
                out.push(&s[a..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(a) = start {
        out.push(&s[a..]);
    }
    out
}

fn strip_grid_line_names(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut depth = 0usize;
    for c in value.chars() {
        match c {
            '[' => {
                depth += 1;
                out.push(' ');
            }
            ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

fn parse_grid_track_list(value: &str, em: f32) -> Option<Vec<GridTrackBreadth>> {
    let value = strip_grid_line_names(value);
    let mut tracks = Vec::new();
    for token in split_ws_top(&value) {
        if token.eq_ignore_ascii_case("none") {
            return None;
        }
        if let Some(inner) = token
            .strip_prefix("repeat(")
            .and_then(|x| x.strip_suffix(')'))
        {
            let (count, list) = inner.split_once(',')?;
            let count = count.trim().parse::<usize>().ok()?;
            if !(1..=64).contains(&count) {
                return None;
            }
            let repeated = parse_grid_track_list(list, em)?;
            for _ in 0..count {
                tracks.extend(repeated.iter().cloned());
            }
        } else {
            tracks.push(parse_grid_track(token, em)?);
        }
    }
    (!tracks.is_empty()).then_some(tracks)
}

fn parse_grid_track(value: &str, em: f32) -> Option<GridTrackBreadth> {
    let x = value.trim().to_ascii_lowercase();
    match x.as_str() {
        "min-content" => return Some(GridTrackBreadth::MinContent),
        "max-content" => return Some(GridTrackBreadth::MaxContent),
        _ => {}
    }
    if x == "auto" || x.starts_with("fit-content(") {
        return Some(GridTrackBreadth::Auto);
    }
    if let Some(inner) = x.strip_prefix("minmax(").and_then(|x| x.strip_suffix(')')) {
        let parts = split_top(inner, ',');
        if parts.len() != 2 {
            return None;
        }
        let minimum = parse_grid_track(parts[0].trim(), em)?;
        let maximum = parse_grid_track(parts[1].trim(), em)?;
        if matches!(
            &minimum,
            GridTrackBreadth::Fraction(_) | GridTrackBreadth::MinMax(..)
        ) || matches!(&maximum, GridTrackBreadth::MinMax(..))
        {
            return None;
        }
        return Some(GridTrackBreadth::MinMax(
            Box::new(minimum),
            Box::new(maximum),
        ));
    }
    if let Some(v) = x.strip_suffix("fr") {
        let n = v.trim().parse::<f32>().ok()?;
        return n
            .is_finite()
            .then_some(GridTrackBreadth::Fraction(n))
            .filter(|_| n >= 0.0);
    }
    if let Some(v) = x.strip_suffix('%') {
        let n = v.trim().parse::<f32>().ok()? / 100.0;
        return n
            .is_finite()
            .then_some(GridTrackBreadth::Percent(n))
            .filter(|_| n >= 0.0);
    }
    let n = parse_length(&x, em, 16.0)?;
    (n.is_finite() && n >= 0.0).then_some(GridTrackBreadth::Fixed(n))
}

fn parse_grid_auto_flow(value: &str) -> Option<GridAutoFlow> {
    let tokens = value.to_ascii_lowercase();
    match tokens.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["row"] => Some(GridAutoFlow::Row),
        ["column"] => Some(GridAutoFlow::Column),
        ["row", "dense"] => Some(GridAutoFlow::RowDense),
        ["column", "dense"] => Some(GridAutoFlow::ColumnDense),
        _ => None,
    }
}

/// Named grid lines visible to an item: the container's explicit line
/// names and its template areas.
struct GridLineNames<'a> {
    names: &'a [(String, i32)],
    areas: &'a [Vec<String>],
    columns: bool,
}

impl GridLineNames<'static> {
    const NONE: GridLineNames<'static> = GridLineNames { names: &[], areas: &[], columns: true };
}

impl GridLineNames<'_> {
    fn lookup(&self, name: &str, end_side: bool) -> Option<i32> {
        let exact = |wanted: &str| {
            self.names
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(wanted))
                .map(|(_, line)| *line)
        };
        let suffixed = format!("{name}-{}", if end_side { "end" } else { "start" });
        if let Some(line) = exact(&suffixed).or_else(|| exact(name)) {
            return Some(line);
        }
        // Implicit lines around a named template area.
        let mut found: Option<(usize, usize)> = None;
        for (row, cells) in self.areas.iter().enumerate() {
            for (column, cell) in cells.iter().enumerate() {
                if cell == name {
                    let index = if self.columns { column } else { row };
                    found = Some(match found {
                        Some((lo, hi)) => (lo.min(index), hi.max(index)),
                        None => (index, index),
                    });
                }
            }
        }
        found.map(|(lo, hi)| if end_side { hi as i32 + 2 } else { lo as i32 + 1 })
    }
}

fn is_grid_ident(token: &str) -> bool {
    !token.is_empty()
        && token.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        && !token.starts_with(|c: char| c.is_ascii_digit())
        && !matches!(token, "span" | "auto")
}

/// One grid line value: `auto`, `<n>` (negative counts from the end),
/// `span <n>`, `<name>`, `<name> <n>`, or `span <name>` (treated as 1).
fn parse_grid_line_named(
    value: &str,
    lines: &GridLineNames,
    end_side: bool,
) -> Option<(Option<i32>, Option<u32>)> {
    let token = value.trim().to_ascii_lowercase();
    if token == "auto" {
        return Some((None, None));
    }
    let parts: Vec<&str> = token.split_whitespace().collect();
    match parts.as_slice() {
        ["span", n] | [n, "span"] => {
            if let Ok(span) = n.parse::<u32>() {
                return (span > 0).then_some((None, Some(span)));
            }
            is_grid_ident(n).then_some((None, Some(1)))
        }
        [n] => {
            if let Ok(line) = n.parse::<i32>() {
                return (line != 0).then_some((Some(line), None));
            }
            if !is_grid_ident(n) {
                return None;
            }
            // An unknown name refers to an implicit line; treat it as auto.
            Some((lines.lookup(n, end_side), None))
        }
        [a, b] => {
            let (name, _) = if is_grid_ident(a) && b.parse::<i32>().is_ok() {
                (a, b)
            } else if is_grid_ident(b) && a.parse::<i32>().is_ok() {
                (b, a)
            } else {
                return None;
            };
            Some((lines.lookup(name, end_side), None))
        }
        _ => None,
    }
}

fn parse_grid_placement_named(value: &str, lines: &GridLineNames) -> Option<GridPlacement> {
    let parts = split_top(value, '/');
    if parts.len() > 2 || parts.iter().any(|x| x.trim().is_empty()) {
        return None;
    }
    let first = parts[0].trim();
    let (start, start_span) = parse_grid_line_named(first, lines, false)?;
    let (end, end_span) = if parts.len() == 2 {
        parse_grid_line_named(parts[1].trim(), lines, true)?
    } else if is_grid_ident(&first.to_ascii_lowercase()) {
        // `grid-column: name` spans name-start to name-end.
        parse_grid_line_named(first, lines, true)?
    } else {
        (None, None)
    };
    Some(GridPlacement {
        start,
        end,
        span: start_span.or(end_span).unwrap_or(1),
    })
}

/// Collects `[name]` line names from a track list with their 1-based line
/// numbers. Fixed `repeat()`s advance by their track count; auto repeats
/// count once.
fn grid_line_names(value: &str) -> Vec<(String, i32)> {
    let mut names = Vec::new();
    let mut line = 1i32;
    let mut depth = 0usize;
    let mut token = String::new();
    let mut in_names = false;
    let mut current_name = String::new();
    let finish_token = |token: &mut String, line: &mut i32| {
        let t = token.trim().to_ascii_lowercase();
        if !t.is_empty() {
            if let Some(inner) = t.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')) {
                if let Some((count, list)) = inner.split_once(',') {
                    let count = count.trim().parse::<i32>().unwrap_or(1).clamp(1, 64);
                    let tracks = split_ws_top(&strip_grid_line_names(list)).len() as i32;
                    *line += count * tracks.max(1);
                }
            } else {
                *line += 1;
            }
        }
        token.clear();
    };
    for c in value.chars() {
        if in_names {
            match c {
                ']' => {
                    if !current_name.is_empty() {
                        names.push((std::mem::take(&mut current_name), line));
                    }
                    in_names = false;
                }
                c if c.is_whitespace() => {
                    if !current_name.is_empty() {
                        names.push((std::mem::take(&mut current_name), line));
                    }
                }
                c => current_name.push(c.to_ascii_lowercase()),
            }
            continue;
        }
        match c {
            '[' if depth == 0 => {
                finish_token(&mut token, &mut line);
                in_names = true;
            }
            '(' => {
                depth += 1;
                token.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                token.push(c);
            }
            c if c.is_whitespace() && depth == 0 => finish_token(&mut token, &mut line),
            c => token.push(c),
        }
    }
    names.truncate(256);
    names
}

/// Like `parse_grid_track_list`, but also accepts one
/// `repeat(auto-fill|auto-fit, <tracks>)`, returned separately.
fn parse_grid_track_list_with_auto_repeat(
    value: &str,
    em: f32,
) -> Option<(Vec<GridTrackBreadth>, Option<GridAutoRepeat>)> {
    let stripped = strip_grid_line_names(value);
    let mut tracks = Vec::new();
    let mut auto_repeat = None;
    for token in split_ws_top(&stripped) {
        let lower = token.to_ascii_lowercase();
        if let Some(inner) = lower.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')) {
            if let Some((count, list)) = inner.split_once(',') {
                let count = count.trim();
                if count == "auto-fill" || count == "auto-fit" {
                    if auto_repeat.is_some() {
                        return None;
                    }
                    auto_repeat = Some(GridAutoRepeat {
                        index: tracks.len(),
                        tracks: parse_grid_track_list(list, em)?,
                        fit: count == "auto-fit",
                    });
                    continue;
                }
            }
        }
        tracks.extend(parse_grid_track_list(token, em)?);
    }
    (!tracks.is_empty() || auto_repeat.is_some()).then_some((tracks, auto_repeat))
}

/// Parse `grid-template-areas` strings into rows of cell names. Every row must
/// have the same number of cells.
fn parse_grid_template_areas(value: &str) -> Option<Vec<Vec<String>>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    let mut rows = Vec::new();
    let mut rest = value;
    while let Some(open) = rest.find(|c| c == '"' || c == '\'') {
        let quote = rest[open..].chars().next()?;
        let after = &rest[open + 1..];
        let close = after.find(quote)?;
        let row: Vec<String> = after[..close]
            .split_ws_top_iter()
            .flat_map(|cell| {
                // "..." is one null cell token, as is any run of dots.
                if cell.chars().all(|c| c == '.') { vec![".".to_string()] } else { vec![cell.to_string()] }
            })
            .collect();
        if row.is_empty() {
            return None;
        }
        rows.push(row);
        rest = &after[close + 1..];
    }
    if rows.is_empty() || rows.len() > 64 {
        return None;
    }
    let width = rows[0].len();
    rows.iter().all(|row| row.len() == width && width <= 64).then_some(rows)
}

/// Parse the `grid-template` shorthand: `none`, `<rows> / <columns>`, or area
/// strings each optionally followed by a row size, then `/ <columns>`.
fn parse_grid_template_shorthand(
    value: &str,
    em: f32,
) -> Option<(Vec<GridTrackBreadth>, Vec<GridTrackBreadth>, Vec<Vec<String>>)> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some((Vec::new(), Vec::new(), Vec::new()));
    }
    let parts = split_top(value, '/');
    if parts.len() > 2 {
        return None;
    }
    let columns = match parts.get(1) {
        Some(columns) => parse_grid_track_list(columns, em)?,
        None => Vec::new(),
    };
    let left = parts[0].trim();
    if left.contains('"') || left.contains('\'') {
        let areas = parse_grid_template_areas(left)?;
        // Row sizes follow their area string; a row without one is auto.
        let mut rows = Vec::new();
        let mut rest = strip_grid_line_names(left);
        while let Some(open) = rest.find(|c| c == '"' || c == '\'') {
            let quote = rest[open..].chars().next()?;
            let close = rest[open + 1..].find(quote)? + open + 1;
            let tail = rest[close + 1..].to_string();
            let next = tail.find(|c| c == '"' || c == '\'').unwrap_or(tail.len());
            let size = tail[..next].trim();
            rows.push(if size.is_empty() { GridTrackBreadth::Auto } else { parse_grid_track(size, em)? });
            rest = tail;
        }
        Some((rows, columns, areas))
    } else {
        if parts.len() != 2 {
            return None;
        }
        Some((parse_grid_track_list(left, em)?, columns, Vec::new()))
    }
}

fn parse_grid_area_name(value: &str) -> Option<Option<String>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return Some(None);
    }
    let valid = !value.is_empty()
        && value.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        && !value.chars().next().is_some_and(|c| c.is_ascii_digit());
    valid.then(|| Some(value.to_string()))
}

fn parse_flex_direction(s: &str) -> Option<FlexDirection> {
    match s.trim().to_ascii_lowercase().as_str() {
        "row" => Some(FlexDirection::Row),
        "row-reverse" => Some(FlexDirection::RowReverse),
        "column" => Some(FlexDirection::Column),
        "column-reverse" => Some(FlexDirection::ColumnReverse),
        _ => None,
    }
}
fn parse_flex_wrap(s: &str) -> Option<FlexWrap> {
    match s.trim().to_ascii_lowercase().as_str() {
        "nowrap" => Some(FlexWrap::NoWrap),
        "wrap" => Some(FlexWrap::Wrap),
        "wrap-reverse" => Some(FlexWrap::WrapReverse),
        _ => None,
    }
}
fn parse_flex_flow(s: &str) -> Option<(String, String)> {
    let mut direction = "row";
    let mut wrap = "nowrap";
    let mut saw_direction = false;
    let mut saw_wrap = false;
    for token in s.split_ws_top_iter() {
        if parse_flex_direction(token).is_some() {
            if saw_direction {
                return None;
            }
            direction = match token.to_ascii_lowercase().as_str() {
                "row-reverse" => "row-reverse",
                "column" => "column",
                "column-reverse" => "column-reverse",
                _ => "row",
            };
            saw_direction = true;
        } else if parse_flex_wrap(token).is_some() {
            if saw_wrap {
                return None;
            }
            wrap = match token.to_ascii_lowercase().as_str() {
                "wrap" => "wrap",
                "wrap-reverse" => "wrap-reverse",
                _ => "nowrap",
            };
            saw_wrap = true;
        } else {
            return None;
        }
    }
    (saw_direction || saw_wrap).then(|| (direction.into(), wrap.into()))
}
fn parse_justify_content(s: &str) -> Option<JustifyContent> {
    match s.trim().to_ascii_lowercase().as_str() {
        "flex-start" => Some(JustifyContent::FlexStart),
        "center" => Some(JustifyContent::Center),
        "flex-end" => Some(JustifyContent::FlexEnd),
        "space-between" => Some(JustifyContent::SpaceBetween),
        "space-around" => Some(JustifyContent::SpaceAround),
        "space-evenly" => Some(JustifyContent::SpaceEvenly),
        _ => None,
    }
}
fn parse_align_items(s: &str) -> Option<AlignItems> {
    match s.trim().to_ascii_lowercase().as_str() {
        "stretch" => Some(AlignItems::Stretch),
        "flex-start" | "start" => Some(AlignItems::FlexStart),
        "center" => Some(AlignItems::Center),
        "flex-end" | "end" => Some(AlignItems::FlexEnd),
        _ => None,
    }
}
fn parse_align_content(s: &str) -> Option<AlignContent> {
    match s.trim().to_ascii_lowercase().as_str() {
        "stretch" => Some(AlignContent::Stretch),
        "flex-start" => Some(AlignContent::FlexStart),
        "center" => Some(AlignContent::Center),
        "flex-end" => Some(AlignContent::FlexEnd),
        "space-between" => Some(AlignContent::SpaceBetween),
        "space-around" => Some(AlignContent::SpaceAround),
        "space-evenly" => Some(AlignContent::SpaceEvenly),
        _ => None,
    }
}
fn parse_nonnegative_number(s: &str) -> Option<f32> {
    s.trim()
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}
fn parse_opacity_value(value: &str) -> Option<f32> {
    let (number, percentage) = parse_css_number_or_percentage(value)?;
    let opacity = if percentage { number / 100.0 } else { number };
    Some(opacity.clamp(0.0, 1.0))
}
fn parse_align(s: &str) -> Option<TextAlign> {
    match s.trim().to_ascii_lowercase().as_str() {
        "left" | "start" => Some(TextAlign::Left),
        "center" => Some(TextAlign::Center),
        "right" | "end" => Some(TextAlign::Right),
        _ => None,
    }
}
fn parse_white_space(s: &str) -> Option<WhiteSpace> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(WhiteSpace::Normal),
        "nowrap" => Some(WhiteSpace::Nowrap),
        "pre" => Some(WhiteSpace::Pre),
        "pre-wrap" => Some(WhiteSpace::PreWrap),
        "break-spaces" => Some(WhiteSpace::BreakSpaces),
        "pre-line" => Some(WhiteSpace::PreLine),
        _ => None,
    }
}
fn parse_text_decoration(s: &str) -> Option<TextDecoration> {
    let value = s.trim().to_ascii_lowercase();
    if value == "none" {
        return Some(TextDecoration::NONE);
    }
    let mut decoration = TextDecoration::NONE;
    for token in value.split_ascii_whitespace() {
        let line = match token {
            "underline" => TextDecoration::UNDERLINE,
            "overline" => TextDecoration::OVERLINE,
            "line-through" => TextDecoration::LINE_THROUGH,
            _ => return None,
        };
        if decoration.contains(line) {
            return None;
        }
        decoration = decoration.union(line);
    }
    (!decoration.is_none()).then_some(decoration)
}
fn parse_text_transform(s: &str) -> Option<TextTransform> {
    match s.trim().to_ascii_lowercase().as_str() {
        "none" => Some(TextTransform::None),
        "capitalize" => Some(TextTransform::Capitalize),
        "uppercase" => Some(TextTransform::Uppercase),
        "lowercase" => Some(TextTransform::Lowercase),
        _ => None,
    }
}
fn parse_font_style(s: &str) -> Option<FontStyle> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(FontStyle::Normal),
        "italic" => Some(FontStyle::Italic),
        "oblique" => Some(FontStyle::Oblique),
        _ => None,
    }
}

fn parse_font_family(value: &str) -> Option<FontFamily> {
    for candidate in value.split(',') {
        let family = candidate
            .trim()
            .trim_matches(['\'', '"'])
            .to_ascii_lowercase();
        if matches!(family.as_str(), "serif" | "ui-serif")
            || matches!(
                family.as_str(),
                "linux libertine"
                    | "hoefler text"
                    | "georgia"
                    | "times new roman"
                    | "times"
                    | "noto serif"
                    | "dejavu serif"
                    | "liberation serif"
                    | "palatino"
                    | "palatino linotype"
                    | "book antiqua"
                    | "cambria"
                    | "garamond"
                    | "baskerville"
                    | "charter"
                    | "iowan old style"
            )
        {
            return Some(FontFamily::Serif);
        }
        if matches!(
            family.as_str(),
            "monospace" | "ui-monospace" | "courier" | "courier new"
        ) || family.ends_with(" mono")
            || family.contains("monospace")
            || matches!(
                family.as_str(),
                "consolas" | "menlo" | "monaco" | "sfmono-regular" | "sf mono" | "fira code"
                    | "source code pro" | "lucida console" | "andale mono" | "inconsolata"
                    | "cascadia code" | "jetbrains mono"
            )
        {
            return Some(FontFamily::Monospace);
        }
        if matches!(
            family.as_str(),
            "sans-serif"
                | "ui-sans-serif"
                | "system-ui"
                | "arial"
                | "helvetica"
                | "noto sans"
                | "dejavu sans"
                | "liberation sans"
        ) {
            return Some(FontFamily::SansSerif);
        }
    }
    None
}

fn parse_font_size(value: &str, parent: Option<&ComputedStyle>) -> Option<f32> {
    let value = value.trim().to_ascii_lowercase();
    let parent_size = parent.map_or(16.0, |style| style.font_size);
    let size = match value.as_str() {
        "initial" | "medium" => 16.0,
        "inherit" | "unset" => parent_size,
        "xx-small" => 16.0 * 3.0 / 5.0,
        "x-small" => 16.0 * 3.0 / 4.0,
        "small" => 16.0 * 8.0 / 9.0,
        "large" => 16.0 * 6.0 / 5.0,
        "x-large" => 16.0 * 3.0 / 2.0,
        "xx-large" => 16.0 * 2.0,
        "xxx-large" => 16.0 * 3.0,
        "larger" => parent_size * 1.2,
        "smaller" => parent_size / 1.2,
        _ => {
            let has_supported_unit = ["px", "em", "rem", "%"]
                .iter()
                .any(|unit| value.ends_with(unit))
                || is_math_function(&value)
                || extra_unit_px(&value, parent_size, 16.0).is_some()
                || value.ends_with("vw")
                || value.ends_with("vh");
            let is_unitless_zero = value.parse::<f32>().is_ok_and(|number| number == 0.0);
            if !has_supported_unit && !is_unitless_zero {
                return None;
            }
            parse_length(&value, parent_size, 16.0)?
        }
    };
    (size.is_finite() && size >= 0.0).then_some(size)
}

fn parse_spacing(s: &str, font_size: f32) -> Option<f32> {
    let value = s.trim().to_ascii_lowercase();
    if value == "normal" {
        return Some(0.0);
    }
    let has_supported_unit = ["px", "em", "rem"].iter().any(|unit| value.ends_with(unit));
    let is_unitless_zero = value.parse::<f32>().is_ok_and(|number| number == 0.0);
    if !has_supported_unit && !is_unitless_zero {
        return None;
    }
    parse_length(&value, font_size, 16.0).filter(|length| length.is_finite())
}

fn parse_text_indent(
    value: &str,
    font_size: f32,
    parent: Option<&ComputedStyle>,
) -> Option<TextIndent> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "initial" => return Some(TextIndent::Length(0.0)),
        "inherit" | "unset" => {
            return Some(parent.map_or(TextIndent::Length(0.0), |style| style.text_indent))
        }
        _ => {}
    }
    if let Some(value) = value.strip_suffix('%') {
        let percent = value.trim().parse::<f32>().ok()? / 100.0;
        return percent.is_finite().then_some(TextIndent::Percent(percent));
    }
    let has_supported_unit = ["px", "em", "rem"].iter().any(|unit| value.ends_with(unit))
        || is_math_function(&value);
    let is_unitless_zero = value.parse::<f32>().is_ok_and(|number| number == 0.0);
    if !has_supported_unit && !is_unitless_zero {
        return None;
    }
    let length = parse_length(&value, font_size, 16.0)?;
    length.is_finite().then_some(TextIndent::Length(length))
}

fn parse_weight(s: &str) -> Option<u16> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(400),
        "bold" => Some(700),
        x => x.parse().ok().filter(|v: &u16| *v >= 100 && *v <= 900),
    }
}
fn parse_line_height(s: &str, size: f32) -> Option<LineHeight> {
    let x = s.trim();
    let parsed = if x.eq_ignore_ascii_case("normal") {
        Some(LineHeight::Number(1.25))
    } else if let Ok(v) = x.parse::<f32>() {
        (v.is_finite() && v >= 0.0).then_some(LineHeight::Number(v))
    } else if let Some(v) = x.strip_suffix('%') {
        v.trim()
            .parse::<f32>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| LineHeight::Length(n * size / 100.0))
    } else {
        parse_length(x, size, 16.0)
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(LineHeight::Length)
    };
    parsed.filter(|height| match height {
        LineHeight::Number(value) | LineHeight::Length(value) => value.is_finite() && *value >= 0.0,
    })
}
fn parse_position(value: &str) -> Option<Position> {
    match value.trim().to_ascii_lowercase().as_str() {
        "static" => Some(Position::Static),
        "relative" => Some(Position::Relative),
        "absolute" => Some(Position::Absolute),
        "fixed" => Some(Position::Fixed),
        "sticky" => Some(Position::Sticky),
        _ => None,
    }
}

fn parse_inset_value(value: &str, em: f32) -> Option<InsetValue> {
    let value = value.trim().to_ascii_lowercase();
    if value == "auto" {
        return Some(InsetValue::Auto);
    }
    if let Some(percent) = value.strip_suffix('%') {
        let fraction = percent.trim().parse::<f32>().ok()? / 100.0;
        return fraction
            .is_finite()
            .then_some(InsetValue::Percent(fraction));
    }
    if is_math_function(&value) {
        let math = eval_math(&value, em, 16.0)?;
        if !math.finite() {
            return None;
        }
        return Some(if math.fraction == 0.0 {
            InsetValue::Length(math.px)
        } else if math.px == 0.0 {
            InsetValue::Percent(math.fraction)
        } else {
            InsetValue::Calc { px: math.px, fraction: math.fraction }
        });
    }
    let has_length_unit = value.ends_with("px")
        || value.ends_with("em")
        || value.ends_with("rem")
        || value.ends_with("vw")
        || value.ends_with("vh")
        || extra_unit_px(&value, em, 16.0).is_some();
    if !has_length_unit && value.parse::<f32>().ok()? != 0.0 {
        return None;
    }
    let length = parse_length(&value, em, 16.0)?;
    length.is_finite().then_some(InsetValue::Length(length))
}

fn expand_inset_shorthand(value: &str) -> Option<Vec<String>> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    if matches!(lower.as_str(), "initial" | "inherit" | "unset") {
        return Some(vec![lower; 4]);
    }
    let values = value.split_ws_top_iter().collect::<Vec<_>>();
    if !(1..=4).contains(&values.len())
        || values
            .iter()
            .any(|value| parse_inset_value(value, 16.0).is_none())
    {
        return None;
    }
    let expanded = match values.len() {
        1 => [values[0], values[0], values[0], values[0]],
        2 => [values[0], values[1], values[0], values[1]],
        3 => [values[0], values[1], values[2], values[1]],
        4 => [values[0], values[1], values[2], values[3]],
        _ => return None,
    };
    Some(expanded.into_iter().map(str::to_owned).collect())
}

/// The value of a CSS math expression: `px + fraction * basis`, or a plain
/// number when `number` is set (for `*` and `/` operands).
#[derive(Clone, Copy, Debug, PartialEq)]
struct MathValue {
    px: f32,
    fraction: f32,
    number: bool,
}

impl MathValue {
    fn finite(self) -> bool {
        self.px.is_finite() && self.fraction.is_finite()
    }
    fn num(n: f32) -> Self {
        Self { px: n, fraction: 0.0, number: true }
    }
    /// Collapse to px for comparisons (min/max/clamp); percentages are
    /// estimated against the viewport width.
    fn estimate(self) -> f32 {
        self.px + self.fraction * viewport_size().0
    }
}

fn is_math_function(value: &str) -> bool {
    ["calc(", "min(", "max(", "clamp(", "-webkit-calc("]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        && value.ends_with(')')
}

/// Lengths in units beyond px/em/rem/%/vw/vh.
fn extra_unit_px(value: &str, em: f32, rem: f32) -> Option<f32> {
    let (w, h) = viewport_size();
    // Longest suffixes first so `vmin` is not read as `in`, `rem` not as `em`.
    const UNITS: [&str; 17] = [
        "vmin", "vmax", "dvh", "svh", "lvh", "dvw", "svw", "lvw", "rex", "rch", "ch", "ex",
        "pt", "pc", "cm", "mm", "in",
    ];
    for unit in UNITS {
        if let Some(number) = value.strip_suffix(unit) {
            let n = number.trim().parse::<f32>().ok()?;
            let factor = match unit {
                "vmin" => w.min(h) / 100.0,
                "vmax" => w.max(h) / 100.0,
                "dvh" | "svh" | "lvh" => h / 100.0,
                "dvw" | "svw" | "lvw" => w / 100.0,
                "ch" | "ex" => em * 0.5,
                "rch" | "rex" => rem * 0.5,
                "pt" => 4.0 / 3.0,
                "pc" => 16.0,
                "cm" => 96.0 / 2.54,
                "mm" => 96.0 / 25.4,
                "in" => 96.0,
                _ => return None,
            };
            return Some(n * factor);
        }
    }
    None
}

/// Evaluate `calc()`, `min()`, `max()` and `clamp()` (nested freely).
fn eval_math(source: &str, em: f32, rem: f32) -> Option<MathValue> {
    struct Parser<'a> {
        s: &'a [u8],
        i: usize,
        em: f32,
        rem: f32,
        depth: usize,
    }
    impl Parser<'_> {
        fn ws(&mut self) {
            while self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace()) {
                self.i += 1;
            }
        }
        fn eat(&mut self, c: u8) -> bool {
            self.ws();
            if self.s.get(self.i) == Some(&c) {
                self.i += 1;
                true
            } else {
                false
            }
        }
        fn expr(&mut self) -> Option<MathValue> {
            let mut value = self.term()?;
            loop {
                self.ws();
                match self.s.get(self.i) {
                    Some(b'+') | Some(b'-') => {
                        let minus = self.s[self.i] == b'-';
                        self.i += 1;
                        let rhs = self.term()?;
                        if value.number != rhs.number {
                            return None;
                        }
                        let sign = if minus { -1.0 } else { 1.0 };
                        value.px += sign * rhs.px;
                        value.fraction += sign * rhs.fraction;
                    }
                    _ => return Some(value),
                }
            }
        }
        fn term(&mut self) -> Option<MathValue> {
            let mut value = self.factor()?;
            loop {
                self.ws();
                match self.s.get(self.i) {
                    Some(b'*') => {
                        self.i += 1;
                        let rhs = self.factor()?;
                        value = match (value.number, rhs.number) {
                            (_, true) => MathValue { px: value.px * rhs.px, fraction: value.fraction * rhs.px, ..value },
                            (true, false) => MathValue { px: rhs.px * value.px, fraction: rhs.fraction * value.px, number: false },
                            _ => return None,
                        };
                    }
                    Some(b'/') => {
                        self.i += 1;
                        let rhs = self.factor()?;
                        if !rhs.number || rhs.px == 0.0 {
                            return None;
                        }
                        value.px /= rhs.px;
                        value.fraction /= rhs.px;
                    }
                    _ => return Some(value),
                }
            }
        }
        fn args(&mut self) -> Option<Vec<MathValue>> {
            let mut values = vec![self.expr()?];
            while self.eat(b',') {
                values.push(self.expr()?);
            }
            self.eat(b')').then_some(values)
        }
        fn factor(&mut self) -> Option<MathValue> {
            self.depth += 1;
            if self.depth > 32 {
                return None;
            }
            self.ws();
            let rest = std::str::from_utf8(&self.s[self.i..]).ok()?;
            let result = if self.eat(b'(') {
                let value = self.expr()?;
                self.eat(b')').then_some(value)
            } else if let Some(name) = ["-webkit-calc(", "calc(", "min(", "max(", "clamp("]
                .into_iter()
                .find(|name| rest.starts_with(name))
            {
                self.i += name.len();
                let args = self.args()?;
                let mixed_kinds = args.iter().any(|a| a.number != args[0].number);
                if mixed_kinds {
                    return None;
                }
                let pick = |values: &[MathValue], want_max: bool| {
                    let exact = values.iter().all(|v| v.fraction == 0.0) || values.iter().all(|v| v.px == 0.0);
                    let key = |v: &MathValue| if exact && v.px == 0.0 { v.fraction } else { v.estimate() };
                    let best = values.iter().copied().reduce(|a, b| {
                        if (key(&b) > key(&a)) == want_max { b } else { a }
                    });
                    best
                };
                match name.trim_end_matches('(') {
                    "calc" | "-webkit-calc" if args.len() == 1 => Some(args[0]),
                    "min" => pick(&args, false),
                    "max" => pick(&args, true),
                    "clamp" if args.len() == 3 => {
                        let preferred = pick(&[args[1], args[2]], false)?;
                        pick(&[args[0], preferred], true)
                    }
                    _ => None,
                }
            } else if rest.starts_with("var(") || rest.starts_with("env(") {
                None
            } else {
                // A number with an optional unit or %.
                let start = self.i;
                let bytes = self.s;
                let mut end = start;
                if matches!(bytes.get(end), Some(b'+') | Some(b'-')) {
                    end += 1;
                }
                while bytes.get(end).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                    end += 1;
                }
                if matches!(bytes.get(end), Some(b'e') | Some(b'E'))
                    && bytes.get(end + 1).is_some_and(|c| c.is_ascii_digit() || *c == b'-' || *c == b'+')
                {
                    end += 2;
                    while bytes.get(end).is_some_and(|c| c.is_ascii_digit()) {
                        end += 1;
                    }
                }
                let number: f32 = std::str::from_utf8(&bytes[start..end]).ok()?.parse().ok()?;
                let unit_start = end;
                while bytes.get(end).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'%') {
                    end += 1;
                }
                self.i = end;
                let unit = std::str::from_utf8(&bytes[unit_start..end]).ok()?;
                let (w, h) = viewport_size();
                Some(match unit {
                    "" => MathValue::num(number),
                    "%" => MathValue { px: 0.0, fraction: number / 100.0, number: false },
                    "px" => MathValue { px: number, fraction: 0.0, number: false },
                    "em" => MathValue { px: number * self.em, fraction: 0.0, number: false },
                    "rem" => MathValue { px: number * self.rem, fraction: 0.0, number: false },
                    "vw" => MathValue { px: number * w / 100.0, fraction: 0.0, number: false },
                    "vh" => MathValue { px: number * h / 100.0, fraction: 0.0, number: false },
                    other => MathValue {
                        px: extra_unit_px(&format!("{number}{other}"), self.em, self.rem)?,
                        fraction: 0.0,
                        number: false,
                    },
                })
            };
            self.depth -= 1;
            result
        }
    }
    let mut parser = Parser { s: source.trim().as_bytes(), i: 0, em, rem, depth: 0 };
    let value = parser.factor()?;
    parser.ws();
    if parser.i != parser.s.len() {
        return None;
    }
    // A bare number is only a length when it is zero.
    if value.number {
        return (value.px == 0.0).then_some(MathValue { number: false, ..value });
    }
    Some(value)
}

/// Viewport size used to resolve `vw`/`vh` lengths, kept current by the shell.
pub(crate) static VIEWPORT_SIZE: std::sync::Mutex<(f32, f32)> = std::sync::Mutex::new((1280.0, 733.0));

pub(crate) fn set_viewport_size(width: f32, height: f32) {
    if let Ok(mut size) = VIEWPORT_SIZE.lock() {
        *size = (width, height);
    }
}

pub(crate) fn viewport_size() -> (f32, f32) {
    VIEWPORT_SIZE.lock().map(|size| *size).unwrap_or((1280.0, 733.0))
}

fn parse_length(s: &str, em: f32, rem: f32) -> Option<f32> {
    let x = s.trim().to_ascii_lowercase();
    if x == "auto" || x == "none" {
        return None;
    }
    if is_math_function(&x) {
        // Percentages here are relative to the font size (the convention of
        // this parser's callers that accept them).
        let value = eval_math(&x, em, rem)?;
        return value.finite().then(|| value.px + value.fraction * em);
    }
    if let Some(px) = extra_unit_px(&x, em, rem) {
        return Some(px);
    }
    if let Some(v) = x.strip_suffix("vh") {
        return v.trim().parse::<f32>().ok().map(|n| n * viewport_size().1 / 100.0);
    }
    if let Some(v) = x.strip_suffix("vw") {
        return v.trim().parse::<f32>().ok().map(|n| n * viewport_size().0 / 100.0);
    }
    if let Some(v) = x.strip_suffix("px") {
        return v.trim().parse().ok();
    }
    if let Some(v) = x.strip_suffix("rem") {
        return v.trim().parse::<f32>().ok().map(|n| n * rem);
    }
    if let Some(v) = x.strip_suffix("em") {
        return v.trim().parse::<f32>().ok().map(|n| n * em);
    }
    if let Some(v) = x.strip_suffix('%') {
        return v.trim().parse::<f32>().ok().map(|n| n * em / 100.0);
    }
    x.parse().ok()
}

fn parse_width(s: &str, em: f32) -> Option<Width> {
    let x = s.trim().to_ascii_lowercase();
    if x == "auto" {
        return Some(Width::Auto);
    }
    if is_math_function(&x) {
        let value = eval_math(&x, em, 16.0)?;
        if !value.finite() {
            return None;
        }
        return if value.fraction == 0.0 {
            Width::px(value.px.max(0.0))
        } else if value.px == 0.0 {
            Width::percent(value.fraction.max(0.0))
        } else {
            Some(Width::Calc { px: value.px, fraction: value.fraction })
        };
    }
    let viewport_unit = |suffix: &str, basis: f32| {
        x.strip_suffix(suffix)
            .and_then(|v| v.trim().parse::<f32>().ok())
            .map(|n| n * basis / 100.0)
    };
    let (vw, vh) = viewport_size();
    if let Some(px) = extra_unit_px(&x, em, 16.0)
        .or_else(|| viewport_unit("vw", vw))
        .or_else(|| viewport_unit("vh", vh))
    {
        return Width::px(px);
    }
    if let Some(value) = x.strip_suffix('%') {
        let fraction = value.trim().parse::<f32>().ok()? / 100.0;
        return Width::percent(fraction);
    }
    let value = if let Some(value) = x.strip_suffix("px") {
        value.trim().parse().ok()?
    } else if let Some(value) = x.strip_suffix("rem") {
        value.trim().parse::<f32>().ok()? * 16.0
    } else if let Some(value) = x.strip_suffix("em") {
        value.trim().parse::<f32>().ok()? * em
    } else {
        let unitless = x.parse::<f32>().ok()?;
        if unitless != 0.0 {
            return None;
        }
        0.0
    };
    Width::px(value)
}

fn parse_border_radius(value: &str, em: f32) -> Option<[CornerRadius; 4]> {
    let mut parts = value.split('/');
    let horizontal_text = parts.next()?.trim();
    let vertical_text = parts.next().map(str::trim);
    if parts.next().is_some() || horizontal_text.is_empty() || vertical_text == Some("") {
        return None;
    }
    let horizontal = expand_radius_values(&parse_radius_values(horizontal_text, em)?)?;
    let vertical = match vertical_text {
        Some(text) => expand_radius_values(&parse_radius_values(text, em)?)?,
        None => horizontal,
    };
    Some(std::array::from_fn(|index| {
        CornerRadius::new(horizontal[index], vertical[index])
    }))
}

fn parse_corner_radius(value: &str, em: f32) -> Option<CornerRadius> {
    let values = parse_radius_values(value, em)?;
    match values.as_slice() {
        [radius] => Some(CornerRadius::circular(*radius)),
        [horizontal, vertical] => Some(CornerRadius::new(*horizontal, *vertical)),
        _ => None,
    }
}

fn expand_border_radius_shorthand(value: &str) -> Option<[String; 4]> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    if matches!(lower.as_str(), "initial" | "inherit" | "unset") {
        return Some(std::array::from_fn(|_| lower.clone()));
    }
    parse_border_radius(value, 16.0)?;
    let mut parts = value.split('/');
    let horizontal_tokens = parts.next()?.split_ws_top_iter().collect::<Vec<_>>();
    let vertical_text = parts.next().map(str::trim);
    if parts.next().is_some() {
        return None;
    }
    let horizontal = expand_radius_tokens(&horizontal_tokens)?;
    let vertical = match vertical_text {
        Some(text) => expand_radius_tokens(&text.split_ws_top_iter().collect::<Vec<_>>())?,
        None => horizontal,
    };
    Some(std::array::from_fn(|index| match vertical_text {
        Some(_) => format!("{} {}", horizontal[index], vertical[index]),
        None => horizontal[index].to_string(),
    }))
}

fn expand_radius_tokens<'a>(values: &[&'a str]) -> Option<[&'a str; 4]> {
    match values {
        [all] => Some([*all; 4]),
        [top_left, top_right] => Some([*top_left, *top_right, *top_left, *top_right]),
        [top_left, top_right, bottom_right] => {
            Some([*top_left, *top_right, *bottom_right, *top_right])
        }
        [top_left, top_right, bottom_right, bottom_left] => {
            Some([*top_left, *top_right, *bottom_right, *bottom_left])
        }
        _ => None,
    }
}

fn is_border_radius_property(name: &str) -> bool {
    matches!(
        name,
        "border-radius"
            | "border-top-left-radius"
            | "border-top-right-radius"
            | "border-bottom-right-radius"
            | "border-bottom-left-radius"
    )
}

fn parse_radius_values(value: &str, em: f32) -> Option<Vec<RadiusValue>> {
    let tokens = value.split_ws_top_iter().collect::<Vec<_>>();
    if !(1..=4).contains(&tokens.len()) {
        return None;
    }
    tokens
        .iter()
        .map(|token| {
            let token = token.trim().to_ascii_lowercase();
            let radius = if let Some(value) = token.strip_suffix('%') {
                let fraction = value.trim().parse::<f32>().ok()? / 100.0;
                (fraction.is_finite() && fraction >= 0.0)
                    .then_some(RadiusValue::Percent(fraction))?
            } else {
                let length = if let Some(value) = token.strip_suffix("px") {
                    value.trim().parse::<f32>().ok()?
                } else if let Some(value) = token.strip_suffix("rem") {
                    value.trim().parse::<f32>().ok()? * 16.0
                } else if let Some(value) = token.strip_suffix("em") {
                    value.trim().parse::<f32>().ok()? * em
                } else {
                    let value = token.parse::<f32>().ok()?;
                    if value != 0.0 {
                        return None;
                    }
                    0.0
                };
                (length.is_finite() && length >= 0.0).then_some(RadiusValue::Length(length))?
            };
            Some(radius)
        })
        .collect()
}

fn expand_radius_values(values: &[RadiusValue]) -> Option<[RadiusValue; 4]> {
    match values {
        [all] => Some([*all; 4]),
        [top_left, top_right] => Some([*top_left, *top_right, *top_left, *top_right]),
        [top_left, top_right, bottom_right] => {
            Some([*top_left, *top_right, *bottom_right, *top_right])
        }
        [top_left, top_right, bottom_right, bottom_left] => {
            Some([*top_left, *top_right, *bottom_right, *bottom_left])
        }
        _ => None,
    }
}

fn parse_overflow(value: &str) -> Option<Overflow> {
    match value.trim().to_ascii_lowercase().as_str() {
        "visible" => Some(Overflow::Visible),
        "hidden" | "clip" | "scroll" | "auto" | "overlay" => Some(Overflow::Clip),
        _ => None,
    }
}

fn parse_overflow_shorthand(value: &str) -> Option<(String, String)> {
    let tokens = value.split_ws_top_iter().collect::<Vec<_>>();
    if !(1..=2).contains(&tokens.len())
        || tokens.iter().any(|token| parse_overflow(token).is_none())
    {
        return None;
    }
    let x = tokens[0].to_ascii_lowercase();
    let y = tokens.get(1).unwrap_or(&tokens[0]).to_ascii_lowercase();
    Some((x, y))
}

/// `flex-basis`: `Some(None)` for `auto`/content keywords, `Some(Some(w))`
/// for a length, percentage or calc().
fn parse_flex_basis(s: &str, em: f32) -> Option<Option<Width>> {
    let x = s.trim().to_ascii_lowercase();
    if matches!(x.as_str(), "auto" | "content" | "max-content" | "min-content" | "fit-content") {
        return Some(None);
    }
    match parse_width(&x, em)? {
        Width::Auto => Some(None),
        Width::Px(v) if !v.is_finite() || v < 0.0 => None,
        Width::Percent(f) if !f.is_finite() || f < 0.0 => None,
        width => Some(Some(width)),
    }
}

fn parse_flex_length(s: &str, em: f32, rem: f32) -> Option<f32> {
    if s.trim().ends_with('%') {
        None
    } else {
        parse_length(s, em, rem)
    }
}
fn parse_color(s: &str) -> Option<u32> {
    let value = s.trim().to_ascii_lowercase();
    if value == "transparent" {
        return Some(encode_css_color(0, 0));
    }
    if let Some(hex) = value.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    named_color(&value).or_else(|| parse_function_color(&value))
}

// Opaque colors retain the historical 0x00RRGGBB form. Translucent colors use
// 0x(A+1)RRGGBB so alpha zero remains distinguishable from opaque black.
fn encode_css_color(rgb: u32, alpha: u8) -> u32 {
    let rgb = rgb & 0x00ff_ffff;
    if alpha == 255 {
        rgb
    } else {
        (((alpha as u32) + 1) << 24) | rgb
    }
}

fn parse_hex_color(hex: &str) -> Option<u32> {
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = hex.as_bytes();
    let (rgb, alpha) = match bytes.len() {
        3 | 4 => {
            let channel = |index: usize| {
                (bytes[index] as char)
                    .to_digit(16)
                    .map(|nibble| (nibble * 17) as u8)
            };
            let red = channel(0)? as u32;
            let green = channel(1)? as u32;
            let blue = channel(2)? as u32;
            let alpha = if bytes.len() == 4 { channel(3)? } else { 255 };
            ((red << 16) | (green << 8) | blue, alpha)
        }
        6 | 8 => {
            let pair = |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).ok();
            let red = pair(0)? as u32;
            let green = pair(2)? as u32;
            let blue = pair(4)? as u32;
            let alpha = if bytes.len() == 8 { pair(6)? } else { 255 };
            ((red << 16) | (green << 8) | blue, alpha)
        }
        _ => return None,
    };
    Some(encode_css_color(rgb, alpha))
}

fn parse_function_color(value: &str) -> Option<u32> {
    let open = value.find('(')?;
    if !value.ends_with(')') {
        return None;
    }
    let function = value[..open].trim();
    let body = value[open + 1..value.len() - 1].trim();
    if body.contains('(') || body.contains(')') {
        return None;
    }
    let is_hsl = matches!(function, "hsl" | "hsla");
    if !is_hsl && !matches!(function, "rgb" | "rgba") {
        return None;
    }

    let comma_syntax = body.contains(',');
    let (components, alpha_value) = if comma_syntax {
        if body.contains('/') {
            return None;
        }
        let values = body.split(',').map(str::trim).collect::<Vec<_>>();
        if !(3..=4).contains(&values.len()) || values.iter().any(|value| value.is_empty()) {
            return None;
        }
        (values[..3].to_vec(), values.get(3).copied())
    } else {
        let mut sections = body.split('/');
        let components = sections.next()?.split_ws_top_iter().collect::<Vec<_>>();
        let alpha = sections.next().map(str::trim);
        if sections.next().is_some() || components.len() != 3 || alpha == Some("") {
            return None;
        }
        (components, alpha)
    };

    let alpha = match alpha_value {
        Some(value) => parse_css_alpha(value)?,
        None => 255,
    };
    let rgb = if is_hsl {
        let hue = parse_css_hue(components[0])?;
        let saturation = parse_css_percentage(components[1])?;
        let lightness = parse_css_percentage(components[2])?;
        hsl_to_rgb(hue, saturation, lightness)
    } else {
        let channels = components
            .iter()
            .map(|component| parse_css_number_or_percentage(component))
            .collect::<Option<Vec<_>>>()?;
        if comma_syntax && channels.iter().any(|channel| channel.1 != channels[0].1) {
            return None;
        }
        let channel = |index: usize| {
            let (value, percentage) = channels[index];
            let value = if percentage {
                value * 255.0 / 100.0
            } else {
                value
            };
            value.clamp(0.0, 255.0).round() as u32
        };
        (channel(0) << 16) | (channel(1) << 8) | channel(2)
    };
    Some(encode_css_color(rgb, alpha))
}

fn parse_css_number_or_percentage(value: &str) -> Option<(f32, bool)> {
    let (number, percentage) = value
        .strip_suffix('%')
        .map(|number| (number, true))
        .unwrap_or((value, false));
    let number = number.trim().parse::<f32>().ok()?;
    number.is_finite().then_some((number, percentage))
}

fn parse_css_alpha(value: &str) -> Option<u8> {
    let (number, percentage) = parse_css_number_or_percentage(value)?;
    let alpha = if percentage { number / 100.0 } else { number };
    Some((alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn parse_css_percentage(value: &str) -> Option<f32> {
    let (number, percentage) = parse_css_number_or_percentage(value)?;
    percentage.then_some((number / 100.0).clamp(0.0, 1.0))
}

fn parse_css_hue(value: &str) -> Option<f32> {
    let (number, multiplier) = if let Some(number) = value.strip_suffix("grad") {
        (number, 0.9)
    } else if let Some(number) = value.strip_suffix("turn") {
        (number, 360.0)
    } else if let Some(number) = value.strip_suffix("rad") {
        (number, 180.0 / std::f32::consts::PI)
    } else if let Some(number) = value.strip_suffix("deg") {
        (number, 1.0)
    } else {
        (value, 1.0)
    };
    let degrees = number.trim().parse::<f32>().ok()? * multiplier;
    degrees.is_finite().then_some(degrees.rem_euclid(360.0))
}

fn hsl_to_rgb(hue: f32, saturation: f32, lightness: f32) -> u32 {
    let hue = hue / 60.0;
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let x = chroma * (1.0 - (hue.rem_euclid(2.0) - 1.0).abs());
    let (red, green, blue) = if hue < 1.0 {
        (chroma, x, 0.0)
    } else if hue < 2.0 {
        (x, chroma, 0.0)
    } else if hue < 3.0 {
        (0.0, chroma, x)
    } else if hue < 4.0 {
        (0.0, x, chroma)
    } else if hue < 5.0 {
        (x, 0.0, chroma)
    } else {
        (chroma, 0.0, x)
    };
    let offset = lightness - chroma / 2.0;
    let channel = |value: f32| ((value + offset) * 255.0).round().clamp(0.0, 255.0) as u32;
    (channel(red) << 16) | (channel(green) << 8) | channel(blue)
}

fn named_color(name: &str) -> Option<u32> {
    match name {
        "aliceblue" => Some(0xF0F8FF),
        "antiquewhite" => Some(0xFAEBD7),
        "aqua" => Some(0x00FFFF),
        "aquamarine" => Some(0x7FFFD4),
        "azure" => Some(0xF0FFFF),
        "beige" => Some(0xF5F5DC),
        "bisque" => Some(0xFFE4C4),
        "black" => Some(0x000000),
        "blanchedalmond" => Some(0xFFEBCD),
        "blue" => Some(0x0000FF),
        "blueviolet" => Some(0x8A2BE2),
        "brown" => Some(0xA52A2A),
        "burlywood" => Some(0xDEB887),
        "cadetblue" => Some(0x5F9EA0),
        "chartreuse" => Some(0x7FFF00),
        "chocolate" => Some(0xD2691E),
        "coral" => Some(0xFF7F50),
        "cornflowerblue" => Some(0x6495ED),
        "cornsilk" => Some(0xFFF8DC),
        "crimson" => Some(0xDC143C),
        "cyan" => Some(0x00FFFF),
        "darkblue" => Some(0x00008B),
        "darkcyan" => Some(0x008B8B),
        "darkgoldenrod" => Some(0xB8860B),
        "darkgray" => Some(0xA9A9A9),
        "darkgreen" => Some(0x006400),
        "darkgrey" => Some(0xA9A9A9),
        "darkkhaki" => Some(0xBDB76B),
        "darkmagenta" => Some(0x8B008B),
        "darkolivegreen" => Some(0x556B2F),
        "darkorange" => Some(0xFF8C00),
        "darkorchid" => Some(0x9932CC),
        "darkred" => Some(0x8B0000),
        "darksalmon" => Some(0xE9967A),
        "darkseagreen" => Some(0x8FBC8F),
        "darkslateblue" => Some(0x483D8B),
        "darkslategray" => Some(0x2F4F4F),
        "darkslategrey" => Some(0x2F4F4F),
        "darkturquoise" => Some(0x00CED1),
        "darkviolet" => Some(0x9400D3),
        "deeppink" => Some(0xFF1493),
        "deepskyblue" => Some(0x00BFFF),
        "dimgray" => Some(0x696969),
        "dimgrey" => Some(0x696969),
        "dodgerblue" => Some(0x1E90FF),
        "firebrick" => Some(0xB22222),
        "floralwhite" => Some(0xFFFAF0),
        "forestgreen" => Some(0x228B22),
        "fuchsia" => Some(0xFF00FF),
        "gainsboro" => Some(0xDCDCDC),
        "ghostwhite" => Some(0xF8F8FF),
        "gold" => Some(0xFFD700),
        "goldenrod" => Some(0xDAA520),
        "gray" => Some(0x808080),
        "green" => Some(0x008000),
        "greenyellow" => Some(0xADFF2F),
        "grey" => Some(0x808080),
        "honeydew" => Some(0xF0FFF0),
        "hotpink" => Some(0xFF69B4),
        "indianred" => Some(0xCD5C5C),
        "indigo" => Some(0x4B0082),
        "ivory" => Some(0xFFFFF0),
        "khaki" => Some(0xF0E68C),
        "lavender" => Some(0xE6E6FA),
        "lavenderblush" => Some(0xFFF0F5),
        "lawngreen" => Some(0x7CFC00),
        "lemonchiffon" => Some(0xFFFACD),
        "lightblue" => Some(0xADD8E6),
        "lightcoral" => Some(0xF08080),
        "lightcyan" => Some(0xE0FFFF),
        "lightgoldenrodyellow" => Some(0xFAFAD2),
        "lightgray" => Some(0xD3D3D3),
        "lightgreen" => Some(0x90EE90),
        "lightgrey" => Some(0xD3D3D3),
        "lightpink" => Some(0xFFB6C1),
        "lightsalmon" => Some(0xFFA07A),
        "lightseagreen" => Some(0x20B2AA),
        "lightskyblue" => Some(0x87CEFA),
        "lightslategray" => Some(0x778899),
        "lightslategrey" => Some(0x778899),
        "lightsteelblue" => Some(0xB0C4DE),
        "lightyellow" => Some(0xFFFFE0),
        "lime" => Some(0x00FF00),
        "limegreen" => Some(0x32CD32),
        "linen" => Some(0xFAF0E6),
        "magenta" => Some(0xFF00FF),
        "maroon" => Some(0x800000),
        "mediumaquamarine" => Some(0x66CDAA),
        "mediumblue" => Some(0x0000CD),
        "mediumorchid" => Some(0xBA55D3),
        "mediumpurple" => Some(0x9370DB),
        "mediumseagreen" => Some(0x3CB371),
        "mediumslateblue" => Some(0x7B68EE),
        "mediumspringgreen" => Some(0x00FA9A),
        "mediumturquoise" => Some(0x48D1CC),
        "mediumvioletred" => Some(0xC71585),
        "midnightblue" => Some(0x191970),
        "mintcream" => Some(0xF5FFFA),
        "mistyrose" => Some(0xFFE4E1),
        "moccasin" => Some(0xFFE4B5),
        "navajowhite" => Some(0xFFDEAD),
        "navy" => Some(0x000080),
        "oldlace" => Some(0xFDF5E6),
        "olive" => Some(0x808000),
        "olivedrab" => Some(0x6B8E23),
        "orange" => Some(0xFFA500),
        "orangered" => Some(0xFF4500),
        "orchid" => Some(0xDA70D6),
        "palegoldenrod" => Some(0xEEE8AA),
        "palegreen" => Some(0x98FB98),
        "paleturquoise" => Some(0xAFEEEE),
        "palevioletred" => Some(0xDB7093),
        "papayawhip" => Some(0xFFEFD5),
        "peachpuff" => Some(0xFFDAB9),
        "peru" => Some(0xCD853F),
        "pink" => Some(0xFFC0CB),
        "plum" => Some(0xDDA0DD),
        "powderblue" => Some(0xB0E0E6),
        "purple" => Some(0x800080),
        "rebeccapurple" => Some(0x663399),
        "red" => Some(0xFF0000),
        "rosybrown" => Some(0xBC8F8F),
        "royalblue" => Some(0x4169E1),
        "saddlebrown" => Some(0x8B4513),
        "salmon" => Some(0xFA8072),
        "sandybrown" => Some(0xF4A460),
        "seagreen" => Some(0x2E8B57),
        "seashell" => Some(0xFFF5EE),
        "sienna" => Some(0xA0522D),
        "silver" => Some(0xC0C0C0),
        "skyblue" => Some(0x87CEEB),
        "slateblue" => Some(0x6A5ACD),
        "slategray" => Some(0x708090),
        "slategrey" => Some(0x708090),
        "snow" => Some(0xFFFAFA),
        "springgreen" => Some(0x00FF7F),
        "steelblue" => Some(0x4682B4),
        "tan" => Some(0xD2B48C),
        "teal" => Some(0x008080),
        "thistle" => Some(0xD8BFD8),
        "tomato" => Some(0xFF6347),
        "turquoise" => Some(0x40E0D0),
        "violet" => Some(0xEE82EE),
        "wheat" => Some(0xF5DEB3),
        "white" => Some(0xFFFFFF),
        "whitesmoke" => Some(0xF5F5F5),
        "yellow" => Some(0xFFFF00),
        "yellowgreen" => Some(0x9ACD32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Document, NodeKind};
    fn doc() -> (Document, NodeId, NodeId) {
        let mut d = Document::new();
        let body = d.create(NodeKind::Element { tag: "body".into() }, vec![]);
        let p = d.create(
            NodeKind::Element { tag: "p".into() },
            vec![("class".into(), "note".into()), ("id".into(), "x".into())],
        );
        d.append(d.root, body);
        d.append(body, p);
        (d, body, p)
    }

    #[test]
    fn parses_css_named_hex_rgb_and_hsl_colors_with_alpha() {
        assert_eq!(parse_color("rebeccapurple"), Some(0x663399));
        assert_eq!(parse_color("DarkSlateGray"), Some(0x2f4f4f));
        assert_eq!(parse_color("#1234"), Some(encode_css_color(0x112233, 0x44)));
        assert_eq!(
            parse_color("#ff000080"),
            Some(encode_css_color(0xff0000, 128))
        );
        assert_eq!(parse_color("rgb(255, 0, 128)"), Some(0xff0080));
        assert_eq!(
            parse_color("rgba(100%, 0%, 50%, 50%)"),
            Some(encode_css_color(0xff0080, 128))
        );
        assert_eq!(
            parse_color("rgb(255 0% 0 / 25%)"),
            Some(encode_css_color(0xff0000, 64))
        );
        assert_eq!(parse_color("hsl(120, 100%, 50%)"), Some(0x00ff00));
        assert_eq!(
            parse_color("hsla(0.5turn 100% 50% / 0.5)"),
            Some(encode_css_color(0x00ffff, 128))
        );
        assert_eq!(parse_color("transparent"), Some(encode_css_color(0, 0)));
    }

    #[test]
    fn rejects_malformed_css_colors_and_mixed_legacy_rgb_channels() {
        for invalid in [
            "#12",
            "#12345",
            "#12€456",
            "rgb(1, 2)",
            "rgb(1%, 2, 3)",
            "rgb(1 2 3 /)",
            "hsl(120 50 50%)",
            "lab(50% 0 0)",
        ] {
            assert_eq!(parse_color(invalid), None, "accepted {invalid:?}");
        }
    }

    #[test]
    fn currentcolor_resolves_in_background_and_border_shorthands() {
        let document = crate::html::parse(
            r#"<div style="color: rgba(255, 0, 0, 50%)"><p id="target" style="color: currentColor; background: currentColor; border: 1px solid currentColor"></p></div>"#,
        );
        let target = document.elements_by_tag("p")[0];
        let styles = compute_styles(&document);
        let expected = encode_css_color(0xff0000, 128);
        assert_eq!(styles[target].color, expected);
        assert_eq!(styles[target].background, Some(expected));
        assert_eq!(styles[target].border_color, [expected; 4]);
    }

    #[test]
    fn descendant_selector() {
        let (mut d, _b, p) = doc();
        let st = d.create(
            NodeKind::Element {
                tag: "style".into(),
            },
            vec![],
        );
        let t = d.create(
            NodeKind::Text("body p.note { color: #123456 }".into()),
            vec![],
        );
        d.append(st, t);
        d.append(d.root, st);
        assert_eq!(compute_styles(&d)[p].color, 0x123456);
    }

    #[test]
    fn non_ascii_id_selector_does_not_panic_and_matches() {
        let document =
            crate::html::parse("<style>#café { color: red }</style><div id='café'>Unicode</div>");
        let target = document
            .nodes
            .iter()
            .enumerate()
            .find_map(|(node, _)| (document.attr(node, "id") == Some("café")).then_some(node))
            .unwrap();
        assert_eq!(compute_styles(&document)[target].color, 0xff0000);
    }

    #[test]
    fn cascade_and_inherit() {
        let (mut d, _b, p) = doc();
        let st = d.create(
            NodeKind::Element {
                tag: "style".into(),
            },
            vec![],
        );
        let t = d.create(
            NodeKind::Text("p { color: red; font-size: 20px } #x { color: blue }".into()),
            vec![],
        );
        d.append(st, t);
        d.append(d.root, st);
        let s = compute_styles(&d);
        assert_eq!(s[p].color, 0x0000ff);
        assert_eq!(s[p].font_size, 20.0);
    }

    #[test]
    fn box_sizing_is_cascaded_but_not_inherited() {
        let doc = crate::html::parse(
            "<div id='parent' style='box-sizing:border-box'><span id='child'></span></div>",
        );
        let styles = compute_styles(&doc);
        let parent = doc.elements_by_tag("div")[0];
        let child = doc.elements_by_tag("span")[0];
        assert_eq!(styles[parent].box_sizing, BoxSizing::BorderBox);
        assert_eq!(styles[child].box_sizing, BoxSizing::ContentBox);

        let invalid = crate::html::parse("<div style='box-sizing:padding-box'></div>");
        let element = invalid.elements_by_tag("div")[0];
        assert_eq!(
            compute_styles(&invalid)[element].box_sizing,
            BoxSizing::ContentBox
        );
    }

    #[test]
    fn visibility_inherits_and_supports_explicit_resets_and_collapse() {
        let doc = crate::html::parse(
            r#"<style>#root{visibility:hidden}#important{visibility:visible!important}#important{visibility:invalid!important}</style><div id="root"><span id="inherited"></span><span id="shown" style="visibility:visible"></span><span id="initial" style="visibility:initial"></span><span id="unset" style="visibility:unset"></span><span id="inherit" style="visibility:inherit"></span><span id="collapse" style="visibility:collapse"></span></div><div id="important"></div>"#,
        );
        let styles = compute_styles(&doc);
        let by_id = |id: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };

        assert_eq!(styles[by_id("root")].visibility, Visibility::Hidden);
        assert_eq!(styles[by_id("inherited")].visibility, Visibility::Hidden);
        assert_eq!(styles[by_id("shown")].visibility, Visibility::Visible);
        assert_eq!(styles[by_id("initial")].visibility, Visibility::Visible);
        assert_eq!(styles[by_id("unset")].visibility, Visibility::Hidden);
        assert_eq!(styles[by_id("inherit")].visibility, Visibility::Hidden);
        assert_eq!(styles[by_id("collapse")].visibility, Visibility::Collapse);
        assert_eq!(styles[by_id("important")].visibility, Visibility::Visible);
    }

    #[test]
    fn pointer_events_inherits_and_supports_html_values_and_css_wide_keywords() {
        let doc = crate::html::parse(
            r#"<style>#invalid{pointer-events:auto;pointer-events:visiblePainted!important}</style><div id="root" style="pointer-events:none"><span id="inherited"></span><span id="auto" style="pointer-events:auto"></span><span id="initial" style="pointer-events:initial"></span><span id="unset" style="pointer-events:unset"></span><span id="inherit" style="pointer-events:inherit"></span></div><div id="invalid"></div>"#,
        );
        let styles = compute_styles(&doc);
        let by_id = |id: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };

        assert_eq!(styles[by_id("root")].pointer_events, PointerEvents::None);
        assert_eq!(
            styles[by_id("inherited")].pointer_events,
            PointerEvents::None
        );
        assert_eq!(styles[by_id("auto")].pointer_events, PointerEvents::Auto);
        assert_eq!(styles[by_id("initial")].pointer_events, PointerEvents::Auto);
        assert_eq!(styles[by_id("unset")].pointer_events, PointerEvents::None);
        assert_eq!(styles[by_id("inherit")].pointer_events, PointerEvents::None);
        assert_eq!(styles[by_id("invalid")].pointer_events, PointerEvents::Auto);
    }

    #[test]
    fn important_declarations_precede_normal_rules_and_keep_shorthand_priority() {
        let doc = crate::html::parse(
            r#"<style>#target{color:red!important;overflow:hidden!important}.target{color:blue!important;overflow-x:visible}#inline{color:red!important}#flex{flex:0 0 40px!important}#flex{flex-grow:2}.order{color:red!important}.order{color:blue!important}</style><p id="target" class="target" style="color:green">target</p><p id="inline" style="color:blue ! IMPORTANT">inline</p><p class="order">order</p><div id="flex" style="flex-grow:1;flex-shrink:1;flex-basis:99px"></div>"#,
        );
        let styles = compute_styles(&doc);
        let target = doc.elements_by_tag("p")[0];
        let inline = doc.elements_by_tag("p")[1];
        let order = doc.elements_by_tag("p")[2];
        let flex = doc.elements_by_tag("div")[0];
        assert_eq!(styles[target].color, 0xff0000);
        assert_eq!(styles[target].overflow_x, Overflow::Clip);
        assert_eq!(styles[target].overflow_y, Overflow::Clip);
        assert_eq!(styles[inline].color, 0x0000ff);
        assert_eq!(styles[order].color, 0x0000ff);
        assert_eq!(styles[flex].flex_grow, 0.0);
        assert_eq!(styles[flex].flex_shrink, 0.0);
        assert_eq!(styles[flex].flex_basis, Some(Width::Px(40.0)));
    }

    #[test]
    fn background_shorthand_and_longhand_share_cascade_priority() {
        let doc = crate::html::parse(
            "<style>#normal{background-color:red!important;background:blue}#important{background-color:red;background:blue!important}</style><div id=normal></div><div id=important></div>",
        );
        let styles = compute_styles(&doc);
        let divs = doc.elements_by_tag("div");
        assert_eq!(styles[divs[0]].background, Some(0xff0000));
        assert_eq!(styles[divs[1]].background, Some(0x0000ff));
    }

    #[test]
    fn linear_gradient_background_parsing_and_cascade() {
        let doc = crate::html::parse(
            r#"
            <style>
                #parent { background-color: #224466; background-image: linear-gradient(to left, red, blue); }
                #longhand { color: #123456; background-color: blue; background-image: linear-gradient(to right, red 20%, currentColor 80%); }
                #default { background-image: linear-gradient(red, blue); }
                #turn { background-image: linear-gradient(.25turn, red 0%, green 30%, blue); }
                #grad { background-image: linear-gradient(100grad, red, blue); }
                #radian { background-image: linear-gradient(1.57079632679rad, red, blue); }
                #inherit { background-image: inherit; }
                #implicit { }
                #clear { background-image: linear-gradient(red, blue); background-image: none; }
                #initial { background-image: linear-gradient(red, blue); background-image: initial; }
                #shorthand { background-image: linear-gradient(to top, red, blue); background: linear-gradient(180deg, red, blue); }
                #color-reset { background-image: linear-gradient(red, blue); background: green; }
                #background-inherit { background: inherit; }
                #none-reset { background: linear-gradient(red, blue); background: none; }
                #wide-initial { background: linear-gradient(red, blue); background: initial; }
                #wide-unset { background: linear-gradient(red, blue); background: unset; }
                #color-inherit { background-color: inherit; }
                #color-initial { background-color: initial; }
                #color-unset { background-color: unset; }
                #important { background-image: linear-gradient(to left, red, blue) !important; background-image: linear-gradient(to right, red, blue); }
                #invalid { background-image: linear-gradient(to top, red, blue) !important; background-image: linear-gradient(red, blue 1px) !important; }
                #invalid-shorthand { background-image: linear-gradient(to top, red, blue); background: url(unavailable.png) red !important; }
            </style>
            <div id="parent"><div id="inherit"></div><div id="implicit"></div><div id="background-inherit"></div><div id="color-inherit"></div></div>
            <div id="longhand"></div><div id="default"></div><div id="turn"></div><div id="grad"></div><div id="radian"></div>
            <div id="clear"></div><div id="initial"></div><div id="shorthand"></div><div id="color-reset"></div>
            <div id="none-reset"></div><div id="wide-initial"></div><div id="wide-unset"></div>
            <div id="color-initial"></div><div id="color-unset"></div><div id="important"></div><div id="invalid"></div><div id="invalid-shorthand"></div>
            "#,
        );
        let styles = compute_styles(&doc);
        let id = |name: &str| {
            (0..doc.nodes.len())
                .find(|&node| doc.attr(node, "id") == Some(name))
                .unwrap()
        };
        let gradient = |name: &str| styles[id(name)].background_gradient.as_ref().unwrap();

        let longhand = gradient("longhand");
        assert!((longhand.angle - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert_eq!(longhand.stops[0].color, 0xff0000);
        assert_eq!(longhand.stops[0].position, Some(0.2));
        assert_eq!(longhand.stops[1].color, 0x123456);
        assert_eq!(longhand.stops[1].position, Some(0.8));
        assert_eq!(styles[id("longhand")].background, Some(0x0000ff));

        let default = gradient("default");
        assert!((default.angle - std::f32::consts::PI).abs() < 1e-5);
        assert_eq!(default.stops[0].position, None);
        assert_eq!(default.stops[1].position, None);
        for name in ["turn", "grad", "radian"] {
            assert!((gradient(name).angle - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        }
        assert_eq!(gradient("turn").stops[1].position, Some(0.3));

        assert!((gradient("parent").angle - std::f32::consts::PI * 1.5).abs() < 1e-5);
        assert_eq!(gradient("inherit"), gradient("parent"));
        assert_eq!(styles[id("parent")].background, Some(0x224466));
        assert!(styles[id("inherit")].background.is_none());
        assert_eq!(styles[id("background-inherit")].background, Some(0x224466));
        assert_eq!(
            styles[id("background-inherit")].background_gradient,
            styles[id("parent")].background_gradient
        );
        assert_eq!(styles[id("color-inherit")].background, Some(0x224466));
        assert!(styles[id("implicit")].background_gradient.is_none());
        assert!(styles[id("clear")].background_gradient.is_none());
        assert!(styles[id("initial")].background_gradient.is_none());
        assert!(styles[id("none-reset")].background_gradient.is_none());
        assert!(styles[id("wide-initial")].background_gradient.is_none());
        assert!(styles[id("wide-unset")].background_gradient.is_none());
        assert_eq!(styles[id("none-reset")].background, Some(0x0100_0000));
        assert_eq!(styles[id("wide-initial")].background, Some(0x0100_0000));
        assert_eq!(styles[id("wide-unset")].background, Some(0x0100_0000));
        assert_eq!(styles[id("color-initial")].background, Some(0x0100_0000));
        assert_eq!(styles[id("color-unset")].background, Some(0x0100_0000));
        assert_eq!(
            styles[id("shorthand")]
                .background_gradient
                .as_ref()
                .unwrap()
                .angle,
            std::f32::consts::PI
        );
        assert_eq!(styles[id("shorthand")].background, Some(0x0100_0000));
        assert!(styles[id("color-reset")].background_gradient.is_none());
        assert_eq!(styles[id("color-reset")].background, Some(0x008000));
        assert!((gradient("important").angle - std::f32::consts::PI * 1.5).abs() < 1e-5);
        assert_eq!(gradient("invalid").angle, 0.0);
        // `background: url(...) red` is a valid shorthand: it sets the image
        // layer (replacing the gradient) and the color.
        assert!(styles[id("invalid-shorthand")].background_gradient.is_none());
        assert_eq!(
            styles[id("invalid-shorthand")].background_image.as_deref(),
            Some("unavailable.png")
        );
    }

    #[test]
    fn opacity_clamps_values_and_is_non_inherited_with_css_wide_resets() {
        let doc = crate::html::parse(
            "<style>#parent{opacity:40%}#inherit{opacity:inherit}#unset{opacity:unset}#initial{opacity:initial}#clamped{opacity:150%}#negative{opacity:-0.25}#decimal{opacity:0.375}#priority{opacity:25%!important;opacity:2px!important}</style><div id=parent><span id=implicit></span><span id=inherit></span><span id=unset></span><span id=initial></span></div><div id=clamped></div><div id=negative></div><div id=decimal></div><div id=priority></div>",
        );
        let styles = compute_styles(&doc);
        let id = |name: &str| {
            (0..doc.nodes.len())
                .find(|&node| doc.attr(node, "id") == Some(name))
                .unwrap()
        };

        assert_eq!(styles[id("parent")].opacity, 0.4);
        assert_eq!(styles[id("implicit")].opacity, 1.0);
        assert_eq!(styles[id("inherit")].opacity, 0.4);
        assert_eq!(styles[id("unset")].opacity, 1.0);
        assert_eq!(styles[id("initial")].opacity, 1.0);
        assert_eq!(styles[id("clamped")].opacity, 1.0);
        assert_eq!(styles[id("negative")].opacity, 0.0);
        assert_eq!(styles[id("decimal")].opacity, 0.375);
        assert_eq!(styles[id("priority")].opacity, 0.25);
        assert_eq!(ComputedStyle::initial().opacity, 1.0);
    }

    #[test]
    fn object_fit_is_non_inherited_and_supports_all_modes_and_wide_keywords() {
        let doc = crate::html::parse(
            "<style>#parent{object-fit:cover}#inherit{object-fit:inherit}#unset{object-fit:unset}#initial{object-fit:initial}#contain{object-fit:contain}#none{object-fit:none}#scale{object-fit:scale-down}#invalid{object-fit:cover!important;object-fit:stretch!important}</style><div id=parent><span id=implicit></span><span id=inherit></span><span id=unset></span><span id=initial></span></div><div id=contain></div><div id=none></div><div id=scale></div><div id=invalid></div>",
        );
        let styles = compute_styles(&doc);
        let id = |name: &str| {
            (0..doc.nodes.len())
                .find(|&node| doc.attr(node, "id") == Some(name))
                .unwrap()
        };

        assert_eq!(styles[id("parent")].object_fit, ObjectFit::Cover);
        assert_eq!(styles[id("implicit")].object_fit, ObjectFit::Fill);
        assert_eq!(styles[id("inherit")].object_fit, ObjectFit::Cover);
        assert_eq!(styles[id("unset")].object_fit, ObjectFit::Fill);
        assert_eq!(styles[id("initial")].object_fit, ObjectFit::Fill);
        assert_eq!(styles[id("contain")].object_fit, ObjectFit::Contain);
        assert_eq!(styles[id("none")].object_fit, ObjectFit::None);
        assert_eq!(styles[id("scale")].object_fit, ObjectFit::ScaleDown);
        assert_eq!(styles[id("invalid")].object_fit, ObjectFit::Cover);
        assert_eq!(ComputedStyle::initial().object_fit, ObjectFit::Fill);
    }

    #[test]
    fn object_position_is_non_inherited_and_supports_bounded_values() {
        let doc = crate::html::parse(
            r#"
            <style>
                #parent { object-position: right top; }
                #inherit { object-position: inherit; }
                #unset { object-position: unset; }
                #initial { object-position: initial; }
                #percentage { object-position: 25% 75%; }
                #single { object-position: 10px; }
                #lengths { font-size: 20px; object-position: 1em -0.5rem; }
                #top { object-position: top; }
                #invalid { object-position: left top !important; object-position: calc(100% - 2px) 20px !important; }
            </style>
            <div id="parent"><span id="implicit"></span><span id="inherit"></span><span id="unset"></span><span id="initial"></span></div>
            <div id="percentage"></div><div id="single"></div><div id="lengths"></div><div id="top"></div><div id="invalid"></div>
            "#,
        );
        let styles = compute_styles(&doc);
        let id = |name: &str| {
            (0..doc.nodes.len())
                .find(|&node| doc.attr(node, "id") == Some(name))
                .unwrap()
        };
        let percent = |value| ObjectPositionValue::Percent(value);
        let length = |value| ObjectPositionValue::LengthPx(value);

        assert_eq!(
            styles[id("parent")].object_position,
            ObjectPosition {
                x: percent(1.0),
                y: percent(0.0)
            }
        );
        assert_eq!(
            styles[id("implicit")].object_position,
            ObjectPosition::CENTER
        );
        assert_eq!(
            styles[id("inherit")].object_position,
            styles[id("parent")].object_position
        );
        assert_eq!(styles[id("unset")].object_position, ObjectPosition::CENTER);
        assert_eq!(
            styles[id("initial")].object_position,
            ObjectPosition::CENTER
        );
        assert_eq!(
            styles[id("percentage")].object_position,
            ObjectPosition {
                x: percent(0.25),
                y: percent(0.75)
            }
        );
        assert_eq!(
            styles[id("single")].object_position,
            ObjectPosition {
                x: length(10.0),
                y: percent(0.5)
            }
        );
        assert_eq!(
            styles[id("lengths")].object_position,
            ObjectPosition {
                x: length(20.0),
                y: length(-8.0)
            }
        );
        assert_eq!(
            styles[id("top")].object_position,
            ObjectPosition {
                x: percent(0.5),
                y: percent(0.0)
            }
        );
        assert_eq!(
            styles[id("invalid")].object_position,
            ObjectPosition {
                x: percent(0.0),
                y: percent(0.0)
            }
        );
        assert_eq!(
            ComputedStyle::initial().object_position,
            ObjectPosition::CENTER
        );
    }

    #[test]
    fn invalid_important_values_do_not_hide_valid_declarations_or_shorthands() {
        let doc = crate::html::parse(
            r#"<style>#target{box-sizing:content-box!important;width:80px!important;color:#123456!important;padding:4px!important;margin-left:12px!important;border-width:3px!important;border-style:solid!important;flex-basis:20px!important;line-height:20px!important}#target{box-sizing:padding-box!important;width:calc(100% - )!important;color:invalidcolor!important;padding:1px bogus!important;margin-left:calc(2px +)!important;border-width:2px invalid!important;border-style:dotted!important;flex-basis:-10px!important;line-height:-1px!important}</style><div id="target"></div>"#,
        );
        let target = doc.elements_by_tag("div")[0];
        let style = &compute_styles(&doc)[target];
        assert_eq!(style.box_sizing, BoxSizing::ContentBox);
        assert_eq!(style.width, Width::Px(80.0));
        assert_eq!(style.color, 0x123456);
        assert_eq!(style.padding, [4.0; 4]);
        assert_eq!(style.margin[3], 12.0);
        assert_eq!(style.border_width, [3.0; 4]);
        assert_eq!(style.flex_basis, Some(Width::Px(20.0)));
        assert_eq!(style.line_height, LineHeight::Length(20.0));
        assert_eq!(parse_line_height("-1", 16.0), None);
        assert_eq!(parse_line_height("-1px", 16.0), None);
    }

    #[test]
    fn line_height_inherits_unitless_numbers_but_keeps_absolute_lengths() {
        let doc = crate::html::parse(
            r#"<style>
                #number{font-size:20px;line-height:1.5}
                #percent{font-size:20px;line-height:150%}
                #em{font-size:20px;line-height:2em}
                #pixels{font-size:20px;line-height:24px}
                .child{font-size:10px}
                #override .child{line-height:1.25}
            </style>
            <div id="number"><span class="child"></span></div>
            <div id="percent"><span class="child"></span></div>
            <div id="em"><span class="child"></span></div>
            <div id="pixels"><span class="child"></span></div>
            <div id="override" style="font-size:20px;line-height:30px"><span class="child"></span></div>"#,
        );
        let styles = compute_styles(&doc);
        let divs = doc.elements_by_tag("div");
        let spans = doc.elements_by_tag("span");

        assert_eq!(styles[divs[0]].line_height, LineHeight::Number(1.5));
        assert_eq!(styles[spans[0]].line_height, LineHeight::Number(1.5));
        assert_eq!(styles[divs[1]].line_height, LineHeight::Length(30.0));
        assert_eq!(styles[spans[1]].line_height, LineHeight::Length(30.0));
        assert_eq!(styles[divs[2]].line_height, LineHeight::Length(40.0));
        assert_eq!(styles[spans[2]].line_height, LineHeight::Length(40.0));
        assert_eq!(styles[divs[3]].line_height, LineHeight::Length(24.0));
        assert_eq!(styles[spans[3]].line_height, LineHeight::Length(24.0));
        assert_eq!(styles[spans[4]].line_height, LineHeight::Number(1.25));
    }

    #[test]
    fn text_align_supports_start_and_end_in_default_ltr_mode() {
        let doc = crate::html::parse(
            r#"<p id="start" style="text-align:start">start</p><p id="end" style="text-align:END">end</p>"#,
        );
        let styles = compute_styles(&doc);
        let paragraphs = doc.elements_by_tag("p");

        assert_eq!(parse_align("start"), Some(TextAlign::Left));
        assert_eq!(parse_align("end"), Some(TextAlign::Right));
        assert_eq!(styles[paragraphs[0]].text_align, TextAlign::Left);
        assert_eq!(styles[paragraphs[1]].text_align, TextAlign::Right);
        assert_eq!(parse_align("justify"), None);
    }

    #[test]
    fn text_indent_inherits_and_accepts_supported_lengths_percentages_and_resets() {
        let doc = crate::html::parse(
            r#"<div id="parent" style="font-size:20px;text-indent:1em"><p id="inherited"></p><p id="inherit" style="text-indent:inherit"></p><p id="unset" style="text-indent:unset"></p><p id="initial" style="text-indent:initial"></p><p id="percent" style="text-indent:-12.5%"></p><p id="negative" style="font-size:10px;text-indent:-2em"></p><p id="invalid" style="text-indent:4"></p></div>"#,
        );
        let styles = compute_styles(&doc);
        let by_id = |id: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };

        assert_eq!(
            styles[by_id("parent")].text_indent,
            TextIndent::Length(20.0)
        );
        assert_eq!(
            styles[by_id("inherited")].text_indent,
            TextIndent::Length(20.0)
        );
        assert_eq!(
            styles[by_id("inherit")].text_indent,
            TextIndent::Length(20.0)
        );
        assert_eq!(styles[by_id("unset")].text_indent, TextIndent::Length(20.0));
        assert_eq!(
            styles[by_id("initial")].text_indent,
            TextIndent::Length(0.0)
        );
        assert_eq!(
            styles[by_id("percent")].text_indent,
            TextIndent::Percent(-0.125)
        );
        assert_eq!(
            styles[by_id("negative")].text_indent,
            TextIndent::Length(-20.0)
        );
        assert_eq!(
            styles[by_id("invalid")].text_indent,
            TextIndent::Length(20.0)
        );
        assert_eq!(parse_text_indent("1", 16.0, None), None);
        assert_eq!(parse_text_indent("calc(1em + 2px)", 16.0, None).is_some(), true);
    }

    #[test]
    fn box_shorthand_em_units_use_the_computed_element_font_size() {
        let doc = crate::html::parse(
            r#"<style>#short{font-size:20px;padding:1em;margin:1em}#long{font-size:20px;padding-top:1em;padding-right:1em;padding-bottom:1em;padding-left:1em;margin-top:1em;margin-right:1em;margin-bottom:1em;margin-left:1em}</style><div id="short"></div><div id="long"></div>"#,
        );
        let styles = compute_styles(&doc);
        let divs = doc.elements_by_tag("div");
        assert_eq!(styles[divs[0]].padding, [20.0; 4]);
        assert_eq!(styles[divs[0]].margin, [20.0; 4]);
        assert_eq!(styles[divs[1]].padding, [20.0; 4]);
        assert_eq!(styles[divs[1]].margin, [20.0; 4]);
    }

    #[test]
    fn inline_style_wins() {
        let (mut d, _b, p) = doc();
        d.nodes[p]
            .attrs
            .push(("style".into(), "color: #123456; margin: 2px 4px".into()));
        let s = compute_styles(&d);
        assert_eq!(s[p].color, 0x123456);
        assert_eq!(s[p].margin, [2.0, 4.0, 2.0, 4.0]);
    }
    #[test]
    fn width_parser_preserves_percentages_and_rejects_invalid_values() {
        assert_eq!(parse_width("50%", 16.0), Some(Width::Percent(0.5)));
        assert_eq!(parse_width("24px", 16.0), Some(Width::Px(24.0)));
        assert_eq!(parse_width("2em", 16.0), Some(Width::Px(32.0)));
        assert_eq!(parse_width("0", 16.0), Some(Width::Px(0.0)));
        assert_eq!(parse_width("auto", 16.0), Some(Width::Auto));
        assert_eq!(parse_width("-2px", 16.0), None);
        assert_eq!(parse_width("NaN%", 16.0), None);
        assert_eq!(parse_width("2", 16.0), None);
    }

    #[test]
    fn responsive_width_constraints_and_auto_margins_are_cascaded() {
        let (mut d, _, p) = doc();
        d.nodes[p].attrs.push((
            "style".into(),
            "min-width:120px;max-width:70%;margin:1em auto".into(),
        ));
        let style = &compute_styles(&d)[p];
        assert_eq!(style.min_width, Width::Px(120.0));
        assert_eq!(style.max_width, Some(Width::Percent(0.7)));
        assert_eq!(style.margin, [16.0, 0.0, 16.0, 0.0]);
        assert_eq!(style.margin_auto, [false, true, false, true]);
    }

    #[test]
    fn overflow_shorthand_and_axis_longhands_cascade_independently() {
        let doc = crate::html::parse(
            "<style>.both{overflow:hidden}.axes{overflow:visible scroll}.override{overflow:clip hidden;overflow-x:visible}</style><div class=both></div><div class=axes></div><div class=override></div>",
        );
        let styles = compute_styles(&doc);
        let divs = doc.elements_by_tag("div");
        assert_eq!(styles[divs[0]].overflow_x, Overflow::Clip);
        assert_eq!(styles[divs[0]].overflow_y, Overflow::Clip);
        assert_eq!(styles[divs[1]].overflow_x, Overflow::Visible);
        assert_eq!(styles[divs[1]].overflow_y, Overflow::Clip);
        assert_eq!(styles[divs[2]].overflow_x, Overflow::Visible);
        assert_eq!(styles[divs[2]].overflow_y, Overflow::Clip);
        assert_eq!(ComputedStyle::initial().overflow_x, Overflow::Visible);
    }

    #[test]
    fn child_and_attribute() {
        let (mut d, b, p) = doc();
        let st = d.create(
            NodeKind::Element {
                tag: "style".into(),
            },
            vec![],
        );
        let t = d.create(
            NodeKind::Text("body > p[class=note] { display: none }".into()),
            vec![],
        );
        d.append(st, t);
        d.append(d.root, st);
        assert_eq!(compute_styles(&d)[p].display, Display::None);
        assert_eq!(compute_styles(&d)[b].display, Display::Block);
    }

    #[test]
    fn attribute_selector_operators_and_case_flags_match() {
        let doc = crate::html::parse(
            r#"<div id="SomeID" class="One Two" data-token="red blue green" data-lang="en-US" data-url="https://example.test/path?q=x" data-case="AbC" data-quote='say "hi"' type="TeXt"></div>"#,
        );
        let target = doc.elements_by_tag("div")[0];
        let matches = |source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, target, &selector))
        };

        for selector in [
            "[id]",
            "[id=SomeID]",
            "[data-token~=blue]",
            "[data-lang|=en]",
            "[data-lang|=en-US]",
            "[data-url^=https]",
            "[data-url$=\"q=x\"]",
            "[data-url*=\"example.test\"]",
            "[data-case=AbC]",
            "[data-case=abc i]",
            "[data-case=AbC s]",
            "[type=text]",
            "[type=TEXT i]",
            r#"[data-quote="say \"hi\""]"#,
        ] {
            assert!(matches(selector), "expected {selector} to match");
        }

        for selector in [
            "[id=someid]",
            "[class=one]",
            "[data-token~=blu]",
            "[data-lang|=EN]",
            "[data-url^=HTTP]",
            "[data-url$=missing]",
            "[data-url*=missing]",
            "[data-case=abc]",
            "[data-case=abc s]",
            "[type=text s]",
            "[data-url^=\"\"]",
            "[data-url$=\"\"]",
            "[data-url*=\"\"]",
        ] {
            assert!(!matches(selector), "expected {selector} not to match");
        }
    }

    #[test]
    fn attribute_selector_lists_use_css_whitespace_and_reject_bad_modifiers() {
        let doc = crate::html::parse("<div data-words='one\ttwo\nthree' data-value='x'></div>");
        let target = doc.elements_by_tag("div")[0];
        let matches = |source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, target, &selector))
        };
        assert!(matches("[data-words~=two]"));
        assert!(!matches("[data-words~=\"one two\"]"));
        assert!(!matches("[data-words~=\"\"]"));
        for selector in [
            "[data-value~=]",
            "[data-value=x q]",
            "[data-value=x i s]",
            "[data-value=\"x\"i]",
            "[data-value?=x]",
            "[=x]",
        ] {
            assert!(parse_selector(selector).is_none(), "accepted {selector}");
        }
    }

    #[test]
    fn common_container_elements_have_block_defaults() {
        let doc = crate::html::parse(
            "<div id=div></div><main id=main></main><form id=form></form><section id=section></section><dialog id=closed></dialog><dialog id=open open></dialog>",
        );
        let styles = compute_styles(&doc);
        let display = |id: &str| {
            let node = doc
                .nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap();
            styles[node].display
        };
        for id in ["div", "main", "form", "section"] {
            assert_eq!(display(id), Display::Block, "{id} default display");
        }
        assert_eq!(display("closed"), Display::None);
        assert_eq!(display("open"), Display::Block);
    }

    fn styled_children(css: &str) -> (Document, Vec<NodeId>) {
        let mut d = Document::new();
        let root = d.create(NodeKind::Element { tag: "html".into() }, vec![]);
        let body = d.create(NodeKind::Element { tag: "body".into() }, vec![]);
        d.append(d.root, root);
        d.append(root, body);
        let style = d.create(
            NodeKind::Element {
                tag: "style".into(),
            },
            vec![],
        );
        let text = d.create(NodeKind::Text(css.into()), vec![]);
        d.append(style, text);
        d.append(root, style);
        let mut children = Vec::new();
        for tag in ["a", "b", "c", "d"] {
            let child = d.create(NodeKind::Element { tag: tag.into() }, vec![]);
            d.append(body, child);
            children.push(child);
        }
        (d, children)
    }

    #[test]
    fn structural_pseudos_match() {
        let (mut d, children) = styled_children(
            ":root { color: red } a:first-child { color: blue } b:last-child { color: green } c:only-child { color: white } d:empty { color: red }",
        );
        let root = 1;
        let comment = d.create(NodeKind::Comment("ignored".into()), vec![]);
        d.append(children[3], comment);
        let styles = compute_styles(&d);
        assert_eq!(styles[root].color, 0xff0000);
        assert_eq!(styles[children[0]].color, 0x0000ff);
        assert_eq!(styles[children[3]].color, 0xff0000);
        assert!(matches_selector(
            &d,
            children[3],
            &parse_selector("d:empty").unwrap()
        ));
        assert!(!matches_selector(
            &d,
            children[0],
            &parse_selector("a:only-child").unwrap()
        ));
    }

    #[test]
    fn focus_pseudo_tracks_the_document_focused_element() {
        let mut doc = crate::html::parse(
            "<style>input:focus{color:#ff0000}button:focus{color:#0000ff}</style><input id=field><button id=button>Go</button>",
        );
        let field = doc.elements_by_tag("input")[0];
        let button = doc.elements_by_tag("button")[0];
        let focus = parse_selector(":focus").unwrap();

        assert_eq!(focus.specificity, (0, 1, 0));
        assert!(parse_selector(":focus()").is_none());
        assert!(!matches_selector(&doc, field, &focus));
        assert_eq!(
            query_selector_all(&doc, ":focus").unwrap(),
            Vec::<NodeId>::new()
        );

        assert!(doc.set_focused_element(Some(field)));
        assert!(!doc.set_focused_element(Some(field)));
        assert!(matches_selector(&doc, field, &focus));
        assert_eq!(query_selector_all(&doc, ":focus").unwrap(), vec![field]);
        assert_eq!(compute_styles(&doc)[field].color, 0xff0000);

        assert!(doc.set_focused_element(Some(button)));
        assert!(!matches_selector(&doc, field, &focus));
        assert!(matches_selector(&doc, button, &focus));
        assert_eq!(compute_styles(&doc)[button].color, 0x0000ff);

        assert!(doc.set_focused_element(None));
        assert_eq!(
            query_selector_all(&doc, ":focus").unwrap(),
            Vec::<NodeId>::new()
        );
    }

    #[test]
    fn document_scope_matches_root_in_stylesheets_and_queries() {
        let doc = crate::html::parse(
            "<style>:scope { color: red } :scope > body { background-color: #00ff00 }</style><p>Content</p>",
        );
        let root = doc.elements_by_tag("html")[0];
        let body = doc.elements_by_tag("body")[0];
        let styles = compute_styles(&doc);

        assert_eq!(styles[root].color, 0xff0000);
        assert_eq!(styles[body].background, Some(0x00ff00));
        assert!(matches_selector(
            &doc,
            root,
            &parse_selector(":scope").unwrap()
        ));
        assert!(!matches_selector(
            &doc,
            body,
            &parse_selector(":scope").unwrap()
        ));
        assert!(matches_selector(
            &doc,
            body,
            &parse_selector(":scope > body").unwrap()
        ));
        assert_eq!(parse_selector(":scope").unwrap().specificity, (0, 1, 0));
        assert_eq!(query_selector_first(&doc, ":scope"), Some(root));
        assert_eq!(query_selector_first(&doc, ":scope > body"), Some(body));
        assert_eq!(query_selector_all(&doc, ":scope"), Some(vec![root]));
        assert_eq!(query_selector_all(&doc, ":scope > body"), Some(vec![body]));
        assert!(parse_selector(":scope()").is_none());
    }

    #[test]
    fn query_selector_all_returns_unique_matches_in_document_order() {
        let doc = crate::html::parse(
            r#"<main><span id="first"></span><span id="second"></span><p id="last"></p></main>"#,
        );
        let ids = query_selector_all(&doc, "span, #second, p")
            .unwrap()
            .into_iter()
            .map(|id| doc.attr(id, "id").unwrap().to_owned())
            .collect::<Vec<_>>();

        assert_eq!(ids, ["first", "second", "last"]);
        assert!(query_selector_all(&doc, "span:not-real(").is_none());
    }

    #[test]
    fn query_selector_all_fails_closed_when_result_limit_is_exceeded() {
        let markup = format!(
            "<main>{}</main>",
            "<span></span>".repeat(MAX_QUERY_SELECTOR_RESULTS + 1)
        );
        let doc = crate::html::parse(&markup);

        assert_eq!(
            doc.elements_by_tag("span").len(),
            MAX_QUERY_SELECTOR_RESULTS + 1
        );
        assert!(query_selector_all(&doc, "span").is_none());
    }

    #[test]
    fn query_selector_all_fails_closed_when_match_attempt_budget_is_exceeded() {
        let markup = format!("<main>{}</main>", "<span></span>".repeat(1_000));
        let doc = crate::html::parse(&markup);
        let alternatives = (0..21)
            .map(|index| format!(".missing-{index}"))
            .collect::<Vec<_>>()
            .join(", ");

        assert!(query_selector_all(&doc, &alternatives).is_none());
        assert!(query_selector_first(&doc, &alternatives).is_none());
    }

    #[test]
    fn query_apis_share_a_matching_work_budget_across_candidates() {
        let markup = format!(
            "<main><span class=\"initial-match\"></span>{}</main>",
            "<span></span>".repeat(300)
        );
        let doc = crate::html::parse(&markup);
        let main = doc.elements_by_tag("main")[0];
        let selector = "#missing ~ span";
        let all_selector = ".initial-match, #missing ~ span";

        assert!(query_selector_first(&doc, selector).is_none());
        assert!(query_selector_all(&doc, all_selector).is_none());
        assert!(query_selector_first_in(&doc, main, selector).is_none());
        assert!(query_selector_all_in(&doc, main, all_selector).is_none());
    }

    #[test]
    fn element_selector_matching_fails_closed_after_bounded_backtracking_work() {
        let markup = format!("<main>{}</main>", "<span></span>".repeat(2_400));
        let doc = crate::html::parse(&markup);
        let target = *doc.elements_by_tag("span").last().unwrap();
        let selector = format!("#missing ~ {}", vec!["span"; 50].join(" ~ "));

        assert!(!element_matches_selector(&doc, target, &selector));
        assert_eq!(closest_element(&doc, target, &selector), None);
    }

    #[test]
    fn closest_skips_non_element_nodes_in_the_ancestor_chain() {
        let mut doc = crate::html::parse(r#"<div id="outer"><p id="target"></p></div>"#);
        let outer = doc
            .elements_by_tag("div")
            .into_iter()
            .find(|&id| doc.attr(id, "id") == Some("outer"))
            .unwrap();
        let target = doc
            .elements_by_tag("p")
            .into_iter()
            .find(|&id| doc.attr(id, "id") == Some("target"))
            .unwrap();
        let comment = doc.create(NodeKind::Comment("intermediate".into()), Vec::new());
        doc.append(comment, target);
        doc.append(outer, comment);

        assert_eq!(doc.nodes[target].parent, Some(comment));
        assert_eq!(closest_element(&doc, target, "#outer"), Some(outer));
    }

    #[test]
    fn link_pseudo_classes_match_only_hyperlink_elements_with_href() {
        let doc = crate::html::parse(
            r#"<a id="linked" href=""></a><a id="plain"></a><area id="area" href="/map"><div id="div" href="/fake"></div>"#,
        );
        let element = |tag: &str, id: &str| {
            doc.elements_by_tag(tag)
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let matches = |node: NodeId, source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        let linked = element("a", "linked");
        let plain = element("a", "plain");
        let area = element("area", "area");
        let div = element("div", "div");
        assert!(matches(linked, "a:link"));
        assert!(matches(linked, "a:any-link"));
        assert!(matches(area, "area:link"));
        assert!(matches(area, ":any-link"));
        assert!(!matches(plain, ":link"));
        assert!(matches(plain, "a:not(:link)"));
        assert!(!matches(div, ":any-link"));
        // :visited parses but never matches (Kiln keeps no history styling).
        assert!(!matches(linked, "a:visited"));
        assert!(parse_selector(":link()").is_none());
    }

    #[test]
    fn enabled_and_disabled_match_supported_controls_symmetrically() {
        let doc = crate::html::parse(
            r#"<input id="input-enabled"><input id="input-disabled" disabled><button id="button-enabled"></button><button id="button-disabled" disabled></button><select id="select-enabled"></select><select id="select-disabled" disabled></select><textarea id="textarea-enabled"></textarea><textarea id="textarea-disabled" disabled></textarea><fieldset id="fieldset" disabled></fieldset><div id="div" disabled></div>"#,
        );
        let element = |tag: &str, id: &str| {
            doc.elements_by_tag(tag)
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let matches = |node: NodeId, source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        for (tag, id) in [
            ("input", "input-enabled"),
            ("button", "button-enabled"),
            ("select", "select-enabled"),
            ("textarea", "textarea-enabled"),
        ] {
            let node = element(tag, id);
            assert!(matches(node, ":enabled"), "{id} should be enabled");
            assert!(!matches(node, ":disabled"), "{id} should not be disabled");
        }
        for (tag, id) in [
            ("input", "input-disabled"),
            ("button", "button-disabled"),
            ("select", "select-disabled"),
            ("textarea", "textarea-disabled"),
        ] {
            let node = element(tag, id);
            assert!(matches(node, ":disabled"), "{id} should be disabled");
            assert!(!matches(node, ":enabled"), "{id} should not be enabled");
        }
        let fieldset = element("fieldset", "fieldset");
        assert!(!matches(fieldset, ":enabled"));
        assert!(matches(fieldset, ":disabled"));
        let div = element("div", "div");
        assert!(!matches(div, ":enabled"), "div is outside the subset");
        assert!(!matches(div, ":disabled"), "div is outside the subset");
        assert!(parse_selector(":enabled()").is_none());
    }

    #[test]
    fn disabled_fieldset_propagates_except_through_its_first_legend() {
        let doc = crate::html::parse(
            r#"<fieldset id="disabled" disabled>
                <legend><input id="legend-input"><span><button id="nested-legend-button"></button></span></legend>
                <input id="after-legend">
                <legend><input id="second-legend-input"></legend>
                <fieldset id="nested"><input id="nested-input"></fieldset>
            </fieldset>
            <fieldset disabled><legend><fieldset id="inner-disabled" disabled>
                <legend><input id="nested-first-legend"></legend>
                <input id="nested-after-legend">
            </fieldset></legend></fieldset>
            <fieldset id="enabled"><input id="enabled-input"></fieldset>"#,
        );
        let matches = |id: &str, selector: &str| {
            let node = doc
                .nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(id)).then_some(node))
                .unwrap();
            parse_selector(selector).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        assert!(matches("disabled", ":disabled"));
        assert!(!matches("disabled", ":enabled"));
        assert!(matches("legend-input", ":enabled"));
        assert!(!matches("legend-input", ":disabled"));
        assert!(matches("nested-legend-button", ":enabled"));
        assert!(matches("after-legend", ":disabled"));
        assert!(matches("second-legend-input", ":disabled"));
        assert!(matches("nested", ":disabled"));
        assert!(matches("nested-input", ":disabled"));
        assert!(matches("nested-first-legend", ":enabled"));
        assert!(matches("nested-after-legend", ":disabled"));
        assert!(matches("enabled-input", ":enabled"));
    }

    #[test]
    fn checked_matches_checkbox_radio_and_selected_option_markup() {
        let doc = crate::html::parse(
            r#"<input id="checkbox" type="checkbox" checked><input id="radio" type="radio" checked><input id="text" type="text" checked><select><option id="selected" selected>One</option><option id="unselected">Two</option></select><div id="div" checked></div>"#,
        );
        let element = |tag: &str, id: &str| {
            doc.elements_by_tag(tag)
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let matches = |node: NodeId, source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        for id in ["checkbox", "radio"] {
            assert!(
                matches(element("input", id), ":checked"),
                "{id} should match"
            );
        }
        assert!(!matches(element("input", "text"), ":checked"));
        assert!(matches(element("option", "selected"), "option:checked"));
        assert!(!matches(element("option", "unselected"), ":checked"));
        assert!(!matches(element("div", "div"), ":checked"));
    }

    #[test]
    fn required_and_optional_match_controls_that_support_required() {
        let doc = crate::html::parse(
            r#"<input id="required-text" type="text" required><input id="optional-email" type="EMAIL"><input id="required-checkbox" type="checkbox" required><input id="required-file" type="file" required><input id="unknown-required" type="mystery" required><input id="hidden" type="hidden" required><input id="range" type="range"><input id="color" type="color" required><input id="submit" type="submit" required><select id="required-select" required></select><select id="optional-select"></select><textarea id="required-textarea" required></textarea><textarea id="optional-textarea"></textarea><button id="button" required></button>"#,
        );
        let element = |tag: &str, id: &str| {
            doc.elements_by_tag(tag)
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let matches = |node: NodeId, source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        for (tag, id) in [
            ("input", "required-text"),
            ("input", "required-checkbox"),
            ("input", "required-file"),
            ("input", "unknown-required"),
            ("select", "required-select"),
            ("textarea", "required-textarea"),
        ] {
            let node = element(tag, id);
            assert!(matches(node, ":required"), "{id} should be required");
            assert!(!matches(node, ":optional"), "{id} should not be optional");
        }
        for (tag, id) in [
            ("input", "optional-email"),
            ("select", "optional-select"),
            ("textarea", "optional-textarea"),
        ] {
            let node = element(tag, id);
            assert!(matches(node, ":optional"), "{id} should be optional");
            assert!(!matches(node, ":required"), "{id} should not be required");
        }
        for (tag, id) in [
            ("input", "hidden"),
            ("input", "range"),
            ("input", "color"),
            ("input", "submit"),
            ("button", "button"),
        ] {
            let node = element(tag, id);
            assert!(!matches(node, ":required"), "{id} cannot be required");
            assert!(!matches(node, ":optional"), "{id} is outside both states");
        }
    }

    #[test]
    fn default_matches_initial_defaults_and_the_first_form_submitter() {
        let mut doc = crate::html::parse(
            r#"<button id="external" form="f">External</button><form id="f"><input id="checkbox" type="checkbox" checked><input id="text" type="text" checked><select><option id="option" selected>One</option><option id="other">Two</option></select><button id="first">First</button><button id="second" type="submit">Second</button><button id="nonsubmit" type="button">Other</button></form><form><input id="input-submit" type="submit"><input id="later-submit" type="image"></form>"#,
        );
        let find = |tag: &str, id: &str| {
            doc.elements_by_tag(tag)
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let external = find("button", "external");
        let checkbox = find("input", "checkbox");
        let text = find("input", "text");
        let option = find("option", "option");
        let other_option = find("option", "other");
        let first = find("button", "first");
        let second = find("button", "second");
        let nonsubmit = find("button", "nonsubmit");
        let input_submit = find("input", "input-submit");
        let later_submit = find("input", "later-submit");
        append_style(&mut doc, ":default { color: red }");
        let styles = compute_styles(&doc);

        for id in [external, checkbox, option, input_submit] {
            assert!(
                matches_selector(&doc, id, &parse_selector(":default").unwrap()),
                "id={:?}, tag={:?}",
                doc.attr(id, "id"),
                doc.tag_name(id)
            );
            assert_eq!(styles[id].color, 0xff0000);
        }
        for id in [text, other_option, first, second, nonsubmit, later_submit] {
            assert!(!matches_selector(
                &doc,
                id,
                &parse_selector(":default").unwrap()
            ));
        }
        assert!(parse_selector(":default").is_some());
        assert!(parse_selector(":default()").is_none());
    }

    #[test]
    fn valid_and_invalid_match_supported_controls_and_exclude_barred_ones() {
        let mut doc = crate::html::parse(
            r#"<form><input type="email" value="bad"><input type="email" value="ok@example.com"><input required><input type="hidden" required><input type="email" value="bad" readonly><input type="email" value="bad" disabled><select required></select><textarea required></textarea><input type="number" value="not-a-number"></form><input type="email" value="bad">"#,
        );
        append_style(
            &mut doc,
            "input:valid { color: green } input:invalid { color: red } select:invalid, textarea:invalid { color: red }",
        );
        let inputs = doc.elements_by_tag("input");
        let select = doc.elements_by_tag("select")[0];
        let textarea = doc.elements_by_tag("textarea")[0];
        let matches = |node: NodeId, source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        assert!(matches(inputs[0], ":invalid"));
        assert!(matches(inputs[1], ":valid"));
        assert!(matches(inputs[2], ":invalid"));
        for id in [inputs[3], inputs[4], inputs[5]] {
            assert!(!matches(id, ":valid"));
            assert!(!matches(id, ":invalid"));
        }
        assert!(matches(inputs[6], ":invalid"));
        assert!(matches(select, ":invalid"));
        assert!(matches(textarea, ":invalid"));
        assert!(matches(inputs[7], ":invalid"));
        let styles = compute_styles(&doc);
        assert_eq!(styles[inputs[0]].color, 0xff0000);
        assert_eq!(styles[inputs[1]].color, 0x008000);
        assert_eq!(styles[select].color, 0xff0000);
        assert!(doc.set_control_value(inputs[0], "new@example.test".into()));
        assert!(element_matches_selector(&doc, inputs[0], ":valid"));
        assert!(!element_matches_selector(&doc, inputs[0], ":invalid"));
        assert!(element_matches_selector(&doc, inputs[6], ":invalid"));
        assert!(parse_selector("input:valid").is_some());
        assert!(parse_selector("input:invalid()").is_none());
    }

    #[test]
    fn numeric_range_pseudos_require_enabled_bounded_number_values() {
        let mut doc = crate::html::parse(
            r#"<input type="number" min="0" max="10" value="5"><input type="number" min="0" max="10" value="11"><input type="number" min="3" value="2"><input type="number" max="10" value="10"><input type="number" value="5"><input type="text" min="0" max="10" value="5"><input type="number" min="0" max="10" value="bad"><input type="number" min="0" max="10" value="11" disabled><input type="number" min="0" max="10" value="11" readonly>"#,
        );
        append_style(
            &mut doc,
            "input:in-range { color: green } input:out-of-range { color: red }",
        );
        let inputs = doc.elements_by_tag("input");
        let matches = |node: NodeId, source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        for id in [inputs[0], inputs[3]] {
            assert!(matches(id, ":in-range"));
            assert!(!matches(id, ":out-of-range"));
        }
        for id in [inputs[1], inputs[2]] {
            assert!(matches(id, ":out-of-range"));
            assert!(!matches(id, ":in-range"));
        }
        for id in [inputs[4], inputs[5], inputs[6], inputs[7], inputs[8]] {
            assert!(!matches(id, ":in-range"));
            assert!(!matches(id, ":out-of-range"));
        }
        let styles = compute_styles(&doc);
        assert_eq!(styles[inputs[0]].color, 0x008000);
        assert_eq!(styles[inputs[1]].color, 0xff0000);
        assert!(doc.set_control_value(inputs[0], "10.1".into()));
        assert!(element_matches_selector(&doc, inputs[0], ":out-of-range"));
        assert!(parse_selector("input:in-range").is_some());
        assert!(parse_selector("input:out-of-range()").is_none());
    }

    #[test]
    fn negation_pseudo_matches_compound_and_nested_arguments() {
        let doc = crate::html::parse(
            r#"<style>p:not(.excluded){color:red} p:not(:nth-child(odd)){background-color:#00ff00} p:not(:not(.excluded)){font-weight:700}</style><div><p id="first">first</p><p id="excluded" class="excluded">excluded</p><p id="third">third</p></div>"#,
        );
        let styles = compute_styles(&doc);
        let style_for = |id: &str| {
            let node = doc
                .elements_by_tag("p")
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap();
            &styles[node]
        };
        assert_eq!(style_for("first").color, 0xff0000);
        assert_eq!(style_for("first").background, None);
        assert_eq!(style_for("excluded").color, 0x000000);
        assert_eq!(style_for("excluded").background, Some(0x00ff00));
        assert_eq!(style_for("excluded").font_weight, 700);
        assert_eq!(style_for("third").color, 0xff0000);
        assert_eq!(style_for("third").background, None);
    }

    #[test]
    fn negation_specificity_and_bounded_argument_parsing() {
        let doc = crate::html::parse(
            r#"<style>p:not(#missing){color:red} #target{color:blue}</style><p id="target">target</p><p id="quoted" data-label="a)b]c,d">quoted</p>"#,
        );
        let target = doc
            .elements_by_tag("p")
            .into_iter()
            .find(|&node| doc.attr(node, "id") == Some("target"))
            .unwrap();
        assert_eq!(compute_styles(&doc)[target].color, 0xff0000);
        assert_eq!(parse_selector("p:not(#x)").unwrap().specificity, (1, 0, 1));
        assert_eq!(parse_selector("p:not(.x)").unwrap().specificity, (0, 1, 1));
        assert_eq!(
            parse_selector("p:not(:not(#x))").unwrap().specificity,
            (1, 0, 1)
        );

        let quoted = doc
            .elements_by_tag("p")
            .into_iter()
            .find(|&node| doc.attr(node, "id") == Some("quoted"))
            .unwrap();
        assert!(!matches_selector(
            &doc,
            quoted,
            &parse_selector(r#"p:not([data-label="a)b]c,d"])"#).unwrap()
        ));
        let list = parse_selector_list(r#"p:not([data-label="a)b]c,d"]), span"#);
        assert_eq!(list.len(), 2);
        assert!(!matches_selector(&doc, quoted, &list[0]));
        assert!(matches_selector(
            &doc,
            quoted,
            &parse_selector(r#"p:not([data-label="other)"])"#).unwrap()
        ));

        // Selectors Level 4 allows a list inside :not().
        let listed = parse_selector("p:not(.a, .b)").unwrap();
        assert!(matches_selector(&doc, quoted, &listed));
        for selector in [
            "p:not()",
            "p:not(.a > .b)",
            "p:not(::before)",
            "p:not(:nth-of-type(2 of .x))",
            "p:not(.unclosed",
        ] {
            assert!(parse_selector(selector).is_none(), "accepted {selector}");
        }
        let within_limit = format!("{}*{}", ":not(".repeat(32), ")".repeat(32));
        let over_limit = format!("{}*{}", ":not(".repeat(33), ")".repeat(33));
        assert!(parse_selector(&within_limit).is_some());
        assert!(parse_selector(&over_limit).is_none());
    }

    #[test]
    fn matches_any_and_where_use_forgiving_compound_lists() {
        let doc = crate::html::parse(
            r#"<style>p:is(.featured,#missing){color:red} #target{color:blue} p.featured{font-weight:400} p:where(#target){font-weight:700} p:is(:unknown,.featured){background-color:#00ff00}</style><p id="target" class="featured">target</p><p id="other">other</p>"#,
        );
        let target = doc
            .elements_by_tag("p")
            .into_iter()
            .find(|&node| doc.attr(node, "id") == Some("target"))
            .unwrap();
        let other = doc
            .elements_by_tag("p")
            .into_iter()
            .find(|&node| doc.attr(node, "id") == Some("other"))
            .unwrap();
        let styles = compute_styles(&doc);
        assert_eq!(styles[target].color, 0xff0000);
        assert_eq!(styles[target].font_weight, 400);
        assert_eq!(styles[target].background, Some(0x00ff00));
        assert_eq!(styles[other].color, 0x000000);
        assert_eq!(styles[other].background, None);

        assert_eq!(
            parse_selector("p:is(.featured, #missing)")
                .unwrap()
                .specificity,
            (1, 0, 1)
        );
        assert_eq!(
            parse_selector("p:where(#target)").unwrap().specificity,
            (0, 0, 1)
        );
        assert_eq!(
            parse_selector("p:where(:is(#target, .featured))")
                .unwrap()
                .specificity,
            (0, 0, 1)
        );
        let forgiving = parse_selector("p:is(:unknown, .featured > span, .featured)").unwrap();
        assert!(matches_selector(&doc, target, &forgiving));
        let no_supported_arguments = parse_selector("p:is(:unknown, .a > .b)").unwrap();
        assert!(!matches_selector(&doc, target, &no_supported_arguments));
        assert!(parse_selector("p:is()").is_some());
        assert!(parse_selector("p:where()").is_some());
    }

    #[test]
    fn has_matches_only_anchor_scoped_relative_candidates() {
        let doc = crate::html::parse(
            r#"<div id="outer"><div id="anchor"></div><span id="peer"></span><p id="next"></p><!-- spacer --><p class="later"></p><div id="deep"><section><span class="child" data-label="a,b"></span></section></div></div><section id="parent"><span class="child" data-label="a,b"></span></section><span id="self" class="own"></span>"#,
        );
        let node = |id: &str| {
            (0..doc.nodes.len())
                .find(|&node| doc.tag_name(node).is_some() && doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let matches = |node: NodeId, source: &str| {
            parse_selector(source).is_some_and(|selector| matches_selector(&doc, node, &selector))
        };

        assert!(matches(node("outer"), "#outer:has(.child)"));
        assert!(!matches(node("outer"), "#outer:has(> .child)"));
        assert!(matches(
            node("parent"),
            r#"section:has(> span.child[data-label="a,b"])"#
        ));
        assert!(matches(node("next"), "p:has(+ .later)"));
        assert!(matches(node("next"), "p:has(~ .later)"));
        assert!(matches(node("anchor"), "#anchor:has(~ .later)"));
        assert!(!matches(node("anchor"), "#anchor:has(.later)"));
        assert!(!matches(node("anchor"), "#anchor:has(+ .later)"));
        assert!(!matches(node("self"), "#self:has(.own)"));
        assert!(!matches(node("self"), "#self:has(*)"));
    }

    #[test]
    fn has_specificity_cascade_and_bounded_argument_grammar() {
        let doc = crate::html::parse(
            r#"<style>p:has(.active, #missing) { color: red } #target { color: blue }</style><p id="target"><span class="active"></span></p>"#,
        );
        let target = doc
            .elements_by_tag("p")
            .into_iter()
            .find(|&node| doc.attr(node, "id") == Some("target"))
            .unwrap();
        assert_eq!(compute_styles(&doc)[target].color, 0xff0000);
        assert_eq!(
            parse_selector("article:has(.featured, #missing)")
                .unwrap()
                .specificity,
            (1, 0, 1)
        );
        assert_eq!(
            parse_selector("article:has(div.featured)")
                .unwrap()
                .specificity,
            (0, 1, 2)
        );

        for selector in [
            "div:has()",
            "div:has(.a, )",
            "div:has(.a .b)",
            "div:has(.a > .b)",
            "div:has(+ p span)",
            "div:has(::before)",
            "div:has(:unknown, .a)",
            "div:has(:has(.nested))",
            "div:has(:is(:has(.nested)))",
            "div:has(:not(:has(.nested)))",
            "div:has(:where(:has(.nested)))",
            "div:has(:empty)",
            "div:has(:nth-child(2))",
        ] {
            assert!(parse_selector(selector).is_none(), "accepted {selector}");
        }
        let within_byte_limit = format!("div:has(.{})", "x".repeat(MAX_HAS_ARGUMENT_BYTES - 1));
        let over_byte_limit = format!("div:has(.{})", "x".repeat(MAX_HAS_ARGUMENT_BYTES));
        assert!(parse_selector(&within_byte_limit).is_some());
        assert!(parse_selector(&over_byte_limit).is_none());
        let over_alternative_limit = format!(
            "div:has({})",
            vec![".x"; MAX_HAS_RELATIVE_SELECTORS + 1].join(", ")
        );
        assert!(parse_selector(&over_alternative_limit).is_none());
        assert!(parse_selector(&format!(
            "div:has({})",
            vec![".x"; MAX_HAS_RELATIVE_SELECTORS].join(", ")
        ))
        .is_some());
        let within_pseudo_limit = format!("div{}", ":has(.x)".repeat(MAX_HAS_PSEUDOS_PER_SELECTOR));
        let over_pseudo_limit =
            format!("div{}", ":has(.x)".repeat(MAX_HAS_PSEUDOS_PER_SELECTOR + 1));
        assert!(parse_selector(&within_pseudo_limit).is_some());
        assert!(parse_selector(&over_pseudo_limit).is_none());
        assert!(parse_selector(&"x".repeat(MAX_STYLESHEET_SELECTOR_BYTES + 1)).is_none());
        let over_stylesheet_list = vec!["div"; MAX_STYLESHEET_SELECTOR_ALTERNATIVES + 1].join(",");
        assert!(parse_selector_list(&over_stylesheet_list).is_empty());
    }

    #[test]
    fn has_search_budget_is_shared_and_fails_closed() {
        let make_document = |unmatched_nodes: usize| {
            let mut markup = String::from(r#"<div id="anchor">"#);
            for _ in 0..unmatched_nodes {
                markup.push_str("<i></i>");
            }
            markup.push_str(r#"<b class="target"></b></div>"#);
            crate::html::parse(&markup)
        };
        let matches_target = |doc: &Document| {
            let anchor = doc
                .elements_by_tag("div")
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some("anchor"))
                .unwrap();
            matches_selector(
                &doc,
                anchor,
                &parse_selector("#anchor:has(.target)").unwrap(),
            )
        };

        assert!(matches_target(&make_document(MAX_HAS_SEARCH_NODES - 1)));
        assert!(!matches_target(&make_document(MAX_HAS_SEARCH_NODES)));
    }

    #[test]
    fn nth_child_of_selector_filters_siblings_before_counting() {
        let doc = crate::html::parse(
            r#"<style>li:nth-child(2 of .marked, #missing){color:red}#second{color:blue}li:nth-child(odd of .marked){background-color:#00ff00}li:nth-last-child(1 of .marked){font-weight:700}</style><ul><li id="first" class="marked" data-label="of, item">first</li><li id="plain">plain</li><li id="second" class="marked">second marked</li><li id="last" class="marked">last marked</li></ul>"#,
        );
        let node = |id: &str| {
            doc.elements_by_tag("li")
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap()
        };
        let matches = |id: &str, source: &str| {
            let selector = parse_selector(source).unwrap();
            matches_selector(&doc, node(id), &selector)
        };

        assert!(!matches("plain", "li:nth-child(2 of .marked)"));
        assert!(matches("second", "li:nth-child(2 of .marked)"));
        assert!(matches("first", "li:nth-child(odd of .marked)"));
        assert!(!matches("second", "li:nth-child(odd of .marked)"));
        assert!(matches("last", "li:nth-last-child(1 of .marked)"));
        assert!(matches(
            "first",
            r#"li:nth-child(1 of [data-label="of, item"])"#
        ));
        assert!(matches("first", "li:nth-child(1 of .marked, #missing)"));

        let styles = compute_styles(&doc);
        assert_eq!(styles[node("second")].color, 0xff0000);
        assert_eq!(styles[node("first")].background, Some(0x00ff00));
        assert_eq!(styles[node("second")].background, None);
        assert_eq!(styles[node("last")].font_weight, 700);
        assert_eq!(
            parse_selector("li:nth-child(2n of .marked, #missing)")
                .unwrap()
                .specificity,
            (1, 1, 1)
        );
        assert_eq!(
            parse_selector("li:nth-child(2n)").unwrap().specificity,
            (0, 1, 1)
        );

        for selector in [
            "li:nth-child(of .marked)",
            "li:nth-child(2 of)",
            "li:nth-child(2 of .marked,)",
            "li:nth-child(2 of .marked > span)",
            "li:nth-child(2 of :unknown)",
            "li:nth-of-type(2 of .marked)",
        ] {
            assert!(parse_selector(selector).is_none(), "accepted {selector}");
        }
        let over_selector_limit = format!(
            "li:nth-child(2 of {})",
            vec![".marked"; MAX_NTH_FILTER_SELECTORS + 1].join(",")
        );
        assert!(parse_selector(&over_selector_limit).is_none());
        let over_byte_limit = format!("li:nth-child(2 of .{})", "x".repeat(MAX_NTH_FILTER_BYTES));
        assert!(parse_selector(&over_byte_limit).is_none());
    }

    #[test]
    fn adjacent_sibling_selector_ignores_text_but_requires_the_previous_element() {
        let doc = crate::html::parse(
            "<style>p + p { color: red }</style><div><p>first</p> \n<!-- spacer --><p>adjacent</p><div>barrier</div><p>not adjacent</p></div><p>outside</p>",
        );
        let paragraphs = doc.elements_by_tag("p");
        assert_eq!(paragraphs.len(), 4);
        let styles = compute_styles(&doc);
        assert_eq!(styles[paragraphs[1]].color, 0xff0000);
        assert_eq!(styles[paragraphs[2]].color, 0x000000);
        assert_eq!(styles[paragraphs[3]].color, 0x000000);
        assert!(parse_selector("p + p").is_some());
        assert!(parse_selector("p ++ p").is_none());
        assert!(parse_selector("p +").is_none());
    }

    #[test]
    fn general_sibling_selector_matches_any_earlier_element_sibling() {
        let doc = crate::html::parse(
            r#"<style>p ~ p { color: red }</style><div><p id="first">first</p> text<!-- spacer --><div><p id="nested">nested</p></div><p id="later">later</p><p id="after">after</p></div><p id="outside">outside</p>"#,
        );
        let styles = compute_styles(&doc);
        let color = |id: &str| {
            let node = doc
                .elements_by_tag("p")
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap();
            styles[node].color
        };
        assert_eq!(color("first"), 0x000000);
        assert_eq!(color("nested"), 0x000000);
        assert_eq!(color("later"), 0xff0000);
        assert_eq!(color("after"), 0xff0000);
        assert_eq!(color("outside"), 0x000000);
        assert!(parse_selector("p ~ p").is_some());
        assert!(parse_selector("p ~~ p").is_none());
        assert!(parse_selector("p ~").is_none());
    }

    #[test]
    fn type_relative_pseudos_count_only_same_tag_siblings() {
        let doc = crate::html::parse(
            r#"<style>p:first-of-type{color:red} p:nth-of-type(even){background-color:#00ff00} p:last-of-type{opacity:25%} p:only-of-type{font-weight:bold}</style><div><span>before</span><p id="first">first</p><em>between</em><p id="second">second</p><p id="last">last</p></div><section><p id="only">only</p><span>after</span></section>"#,
        );
        let styles = compute_styles(&doc);
        let style_for = |id: &str| {
            let node = doc
                .elements_by_tag("p")
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap();
            &styles[node]
        };
        assert_eq!(style_for("first").color, 0xff0000);
        assert_eq!(style_for("second").background, Some(0x00ff00));
        assert_eq!(style_for("last").opacity, 0.25);
        assert_eq!(style_for("only").font_weight, 700);
        assert!(parse_selector("p:nth-of-type(2n + 1)").is_some());
        assert!(parse_selector("p:nth-of-type()").is_none());
        assert!(parse_selector("p:first-of-type(1)").is_none());
    }

    #[test]
    fn reverse_nth_pseudos_count_from_the_end() {
        let doc = crate::html::parse(
            r#"<style>p:nth-last-child(even){background-color:#00ff00} p:nth-last-of-type(2n){opacity:50%} p:nth-last-of-type(-n + 2){color:red}</style><div><p id="first">first</p><!-- ignored --><span>gap</span><p id="second">second</p><p id="last">last</p><em>tail</em></div>"#,
        );
        let styles = compute_styles(&doc);
        let style_for = |id: &str| {
            let node = doc
                .elements_by_tag("p")
                .into_iter()
                .find(|&node| doc.attr(node, "id") == Some(id))
                .unwrap();
            &styles[node]
        };
        assert_eq!(style_for("last").background, Some(0x00ff00));
        assert_eq!(style_for("second").opacity, 0.5);
        assert_eq!(style_for("second").color, 0xff0000);
        assert_eq!(style_for("last").color, 0xff0000);
        assert_eq!(style_for("first").color, 0x000000);
        assert!(parse_selector("p:nth-last-child(even)").is_some());
        assert!(parse_selector("p:nth-last-of-type(-n + 2)").is_some());
        assert!(parse_selector("p:nth-last-child()").is_none());
        assert!(parse_selector("p:nth-last-child(2 of .special)").is_some());
    }

    #[test]
    fn extreme_nth_formula_values_do_not_overflow_matching() {
        let doc = crate::html::parse("<div><p id='target'>text</p></div>");
        let target = doc.elements_by_tag("p")[0];
        for selector in [
            "p:nth-child(2n-9223372036854775808)",
            "p:nth-of-type(2n-9223372036854775808)",
        ] {
            assert!(!matches_selector(
                &doc,
                target,
                &parse_selector(selector).unwrap()
            ));
        }
    }

    #[test]
    fn form_state_pseudos_match_checkbox_and_disabled_controls() {
        let doc = crate::html::parse(
            r#"<style>input:checked{color:red} input:disabled{background-color:#cccccc} button:disabled{background-color:#cccccc}</style><input id="checked" type="checkbox" checked><input id="off" type="radio"><button id="disabled" disabled>Go</button>"#,
        );
        let checked = doc
            .elements_by_tag("input")
            .into_iter()
            .find(|&id| doc.attr(id, "id") == Some("checked"))
            .unwrap();
        let unchecked = doc
            .elements_by_tag("input")
            .into_iter()
            .find(|&id| doc.attr(id, "id") == Some("off"))
            .unwrap();
        let disabled = doc.elements_by_tag("button")[0];
        let styles = compute_styles(&doc);
        assert_eq!(styles[checked].color, 0xff0000);
        assert_eq!(styles[unchecked].color, 0x000000);
        assert_eq!(styles[disabled].background, Some(0xcccccc));
    }

    #[test]
    fn nth_child_forms_and_element_counting() {
        let (mut d, children) = styled_children(
            "a:nth-child(odd) { color: red } b:nth-child(even) { color: blue } c:nth-child(3n) { color: green } d:nth-child(-n+4) { color: white }",
        );
        let text = d.create(NodeKind::Text("not an element".into()), vec![]);
        let comment = d.create(NodeKind::Comment("not an element".into()), vec![]);
        d.append(2, text);
        d.append(2, comment);
        let styles = compute_styles(&d);
        assert_eq!(styles[children[0]].color, 0xff0000);
        assert_eq!(styles[children[1]].color, 0x0000ff);
        assert_eq!(styles[children[2]].color, 0x008000);
        assert_eq!(styles[children[3]].color, 0xffffff);
        assert!(matches_selector(
            &d,
            children[2],
            &parse_selector("c:nth-child(3)").unwrap()
        ));
        assert!(matches_selector(
            &d,
            children[3],
            &parse_selector("d:nth-child(4n-4)").unwrap()
        ));
    }

    #[test]
    fn pseudo_specificity_and_malformed_selectors() {
        let (mut d, children) = styled_children(
            "a { color: red } a:first-child { color: blue } a:hover { color: green } a:nth-child( { color: white } b:unknown { color: white }",
        );
        let styles = compute_styles(&d);
        assert_eq!(styles[children[0]].color, 0x0000ff);
        assert_eq!(styles[children[1]].color, 0x000000);
        // Dynamic pseudo-classes parse but never match in a static render.
        assert!(parse_selector("a:hover").is_some());
        assert!(matches_selector(&d, children[0], &parse_selector("a:not(:hover)").unwrap()));
        assert!(parse_selector("a:nth-child(2n+)").is_none());
        assert!(parse_selector("a:first-child(").is_none());
        d.nodes[children[0]]
            .attrs
            .push(("class".into(), "x".into()));
        assert_eq!(
            parse_selector("a:first-child").unwrap().specificity,
            (0, 1, 1)
        );
    }

    fn append_style(doc: &mut Document, css: &str) {
        let style = doc.create(
            NodeKind::Element {
                tag: "style".into(),
            },
            vec![],
        );
        let text = doc.create(NodeKind::Text(css.into()), vec![]);
        doc.append(style, text);
        doc.append(doc.root, style);
    }

    #[test]
    fn media_min_and_max_width_are_inclusive_and_keep_source_order() {
        let (mut doc, _, paragraph) = doc();
        append_style(
            &mut doc,
            "p { color: blue } @media (min-width: 700px) { p { color: red } } @media (max-width: 700px) { p { font-weight: 700 } }",
        );
        let below = compute_styles_for_viewport(&doc, 699.0);
        let edge = compute_styles_for_viewport(&doc, 700.0);
        let above = compute_styles_for_viewport(&doc, 701.0);
        assert_eq!(below[paragraph].color, 0x0000ff);
        assert_eq!(below[paragraph].font_weight, 700);
        assert_eq!(edge[paragraph].color, 0xff0000);
        assert_eq!(edge[paragraph].font_weight, 700);
        assert_eq!(above[paragraph].color, 0xff0000);
        assert_eq!(above[paragraph].font_weight, 400);
    }

    #[test]
    fn border_shorthand_and_style_values_cascade_to_used_widths() {
        let document = crate::html::parse(
            "<style>#all{color:red;border:2px solid red!important;border:4px solid blue;border-style:dotted}#none{border:none}#edges{color:blue;border-style:solid none solid none;border-top-width:thin;border-bottom-width:thick;border-color:currentColor}#side{border-left:2rem solid #123456}#dots{border:2px dotted red}#dashes{border-style:dashed solid;border-width:1px}#styleonly{border-style:dotted}#colors1{border:1px solid;border-color:#123456}#colors2{border:1px solid;border-color:#ffff00 #0000ff}#colors3{border:1px solid;border-color:red green blue}#colors4{border:1px solid black;border-color:red green blue black}#current{color:#13579b;border-color:currentColor}#sides{border-color:red;border-top-color:currentColor;border-right-color:green;border-bottom-color:blue;border-left-color:#ffff00}</style><div id=all></div><div id=none></div><div id=edges></div><div id=side></div><div id=dots></div><div id=dashes></div><div id=styleonly></div><div id=colors1></div><div id=colors2></div><div id=colors3></div><div id=colors4></div><div id=current></div><div id=sides></div>",
        );
        let styles = compute_styles(&document);
        let by_id = |id: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (document.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };
        let all = &styles[by_id("all")];
        assert_eq!(all.border_width, [2.0; 4]);
        assert_eq!(all.border_style, [BorderStyle::Solid; 4]);
        assert_eq!(all.border_color, [0xff0000; 4]);

        let none = &styles[by_id("none")];
        assert_eq!(none.border_width, [0.0; 4]);
        assert_eq!(none.border_style, [BorderStyle::None; 4]);

        let edges = &styles[by_id("edges")];
        assert_eq!(edges.border_width, [1.0, 0.0, 5.0, 0.0]);
        assert_eq!(
            edges.border_style,
            [
                BorderStyle::Solid,
                BorderStyle::None,
                BorderStyle::Solid,
                BorderStyle::None
            ]
        );
        assert_eq!(edges.border_color, [0x0000ff; 4]);

        let side = &styles[by_id("side")];
        assert_eq!(side.border_width, [0.0, 0.0, 0.0, 32.0]);
        assert_eq!(side.border_style[3], BorderStyle::Solid);
        assert_eq!(side.border_color, [0x000000, 0x000000, 0x000000, 0x123456]);

        let dots = &styles[by_id("dots")];
        assert_eq!(dots.border_width, [2.0; 4]);
        assert_eq!(dots.border_style, [BorderStyle::Dotted; 4]);
        assert_eq!(dots.border_color, [0xff0000; 4]);

        let dashes = &styles[by_id("dashes")];
        assert_eq!(dashes.border_width, [1.0; 4]);
        assert_eq!(
            dashes.border_style,
            [
                BorderStyle::Dashed,
                BorderStyle::Solid,
                BorderStyle::Dashed,
                BorderStyle::Solid
            ]
        );

        let style_only = &styles[by_id("styleonly")];
        assert_eq!(style_only.border_width, [3.0; 4]);
        assert_eq!(style_only.border_style, [BorderStyle::Dotted; 4]);

        assert_eq!(styles[by_id("colors1")].border_color, [0x123456; 4]);
        assert_eq!(
            styles[by_id("colors2")].border_color,
            [0xffff00, 0x0000ff, 0xffff00, 0x0000ff]
        );
        assert_eq!(
            styles[by_id("colors3")].border_color,
            [0xff0000, 0x008000, 0x0000ff, 0x008000]
        );
        assert_eq!(
            styles[by_id("colors4")].border_color,
            [0xff0000, 0x008000, 0x0000ff, 0x000000]
        );
        assert_eq!(styles[by_id("current")].border_color, [0x13579b; 4]);
        assert_eq!(
            styles[by_id("sides")].border_color,
            [0x000000, 0x008000, 0x0000ff, 0xffff00]
        );
    }

    #[test]
    fn border_radius_shorthand_maps_corner_order_and_uses_computed_font_size() {
        let length = RadiusValue::Length;
        let percent = RadiusValue::Percent;
        let corner = CornerRadius::new;
        assert_eq!(
            parse_border_radius("5px", 16.0),
            Some([CornerRadius::circular(length(5.0)); 4])
        );
        assert_eq!(
            parse_border_radius("2px 8px", 16.0),
            Some([
                CornerRadius::circular(length(2.0)),
                CornerRadius::circular(length(8.0)),
                CornerRadius::circular(length(2.0)),
                CornerRadius::circular(length(8.0)),
            ])
        );
        assert_eq!(
            parse_border_radius("10% 20% / 30% 40%", 16.0),
            Some([
                corner(percent(0.1), percent(0.3)),
                corner(percent(0.2), percent(0.4)),
                corner(percent(0.1), percent(0.3)),
                corner(percent(0.2), percent(0.4)),
            ])
        );
        assert_eq!(
            parse_border_radius("1em 2rem 3px 4px", 20.0),
            Some([
                CornerRadius::circular(length(20.0)),
                CornerRadius::circular(length(32.0)),
                CornerRadius::circular(length(3.0)),
                CornerRadius::circular(length(4.0)),
            ])
        );
        assert_eq!(
            parse_border_radius("4px 8px / 1em 2rem", 20.0),
            Some([
                corner(length(4.0), length(20.0)),
                corner(length(8.0), length(32.0)),
                corner(length(4.0), length(20.0)),
                corner(length(8.0), length(32.0)),
            ])
        );
        for invalid in [
            "-1px",
            "-10%",
            "4px /",
            "/ 2px",
            "4px / 2px 3px / 1px",
            "1px 2px 3px 4px 5px",
            "10% / 20% / 30%",
        ] {
            assert!(
                parse_border_radius(invalid, 16.0).is_none(),
                "accepted {invalid:?}"
            );
        }

        let document = crate::html::parse(
            r#"<style>
                #parent { border-radius: 25% / 40% }
                #inherit { border-radius: inherit }
                #initial { border-radius: 10px; border-radius: initial }
                #unset { border-radius: 10px; border-radius: unset }
                #invalid { border-radius: 10% 20% / 30% 40%; border-radius: -1% }
                #font { font-size: 20px; border-radius: 1em }
            </style>
            <div id="parent"><span id="inherit"></span></div>
            <span id="initial"></span><span id="unset"></span>
            <span id="invalid"></span><span id="font"></span>"#,
        );
        let styles = compute_styles_for_viewport(&document, 800.0);
        let by_id = |name: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find_map(|(id, _)| (document.attr(id, "id") == Some(name)).then_some(id))
                .unwrap()
        };
        let parent_radius = [corner(percent(0.25), percent(0.4)); 4];
        assert_eq!(styles[by_id("parent")].border_radius, parent_radius);
        assert_eq!(styles[by_id("inherit")].border_radius, parent_radius);
        assert_eq!(
            styles[by_id("initial")].border_radius,
            [CornerRadius::ZERO; 4]
        );
        assert_eq!(
            styles[by_id("unset")].border_radius,
            [CornerRadius::ZERO; 4]
        );
        assert_eq!(
            styles[by_id("invalid")].border_radius,
            [
                corner(percent(0.1), percent(0.3)),
                corner(percent(0.2), percent(0.4)),
                corner(percent(0.1), percent(0.3)),
                corner(percent(0.2), percent(0.4)),
            ]
        );
        assert_eq!(
            styles[by_id("font")].border_radius,
            [CornerRadius::circular(length(20.0)); 4]
        );
    }

    #[test]
    fn border_radius_corner_longhands_follow_shorthand_order_and_css_wide_rules() {
        let length = RadiusValue::Length;
        let percent = RadiusValue::Percent;
        let corner = CornerRadius::new;
        assert_eq!(
            parse_corner_radius("3px", 16.0),
            Some(CornerRadius::circular(length(3.0)))
        );
        assert_eq!(
            parse_corner_radius("25% 2em", 20.0),
            Some(corner(percent(0.25), length(40.0)))
        );
        for invalid in ["-1px", "1px 2px 3px", "20% / 30%"] {
            assert!(
                parse_corner_radius(invalid, 16.0).is_none(),
                "accepted {invalid:?}"
            );
        }

        let document = crate::html::parse(
            r#"<style>
                #source { border-radius: 20px 10px / 8px 4px }
                #longhand { border-radius: 5px; border-top-left-radius: 20% 30px; border-bottom-right-radius: 2em 10% }
                #shorthand-after { border-top-left-radius: 20px 10px; border-radius: 3px 4px }
                #longhand-after { border-radius: 3px 4px; border-top-left-radius: 20px 10px }
                #important { border-radius: 2px; border-top-left-radius: 9px 6px !important; border-radius: 4px }
                #invalid { border-radius: 12px; border-top-left-radius: -1px }
                #parent { border-top-left-radius: 18% 14px }
                #inherit { border-top-left-radius: inherit; border-top-right-radius: inherit }
                #wide { border-radius: 15px; border-top-left-radius: initial; border-bottom-right-radius: unset }
                #font { font-size: 20px; border-top-left-radius: 1em 10% }
            </style>
            <div id="source"></div><div id="longhand"></div>
            <div id="shorthand-after"></div><div id="longhand-after"></div>
            <div id="important"></div><div id="invalid"></div>
            <div id="parent"><span id="inherit"></span></div>
            <div id="wide"></div><div id="font"></div>"#,
        );
        let styles = compute_styles_for_viewport(&document, 800.0);
        let by_id = |name: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find_map(|(id, _)| (document.attr(id, "id") == Some(name)).then_some(id))
                .unwrap()
        };
        assert_eq!(
            styles[by_id("source")].border_radius,
            [
                corner(length(20.0), length(8.0)),
                corner(length(10.0), length(4.0)),
                corner(length(20.0), length(8.0)),
                corner(length(10.0), length(4.0)),
            ]
        );
        assert_eq!(
            styles[by_id("longhand")].border_radius,
            [
                corner(percent(0.2), length(30.0)),
                CornerRadius::circular(length(5.0)),
                corner(length(32.0), percent(0.1)),
                CornerRadius::circular(length(5.0)),
            ]
        );
        assert_eq!(
            styles[by_id("shorthand-after")].border_radius,
            [
                CornerRadius::circular(length(3.0)),
                CornerRadius::circular(length(4.0)),
                CornerRadius::circular(length(3.0)),
                CornerRadius::circular(length(4.0)),
            ]
        );
        assert_eq!(
            styles[by_id("longhand-after")].border_radius,
            [
                corner(length(20.0), length(10.0)),
                CornerRadius::circular(length(4.0)),
                CornerRadius::circular(length(3.0)),
                CornerRadius::circular(length(4.0)),
            ]
        );
        assert_eq!(
            styles[by_id("important")].border_radius,
            [
                corner(length(9.0), length(6.0)),
                CornerRadius::circular(length(4.0)),
                CornerRadius::circular(length(4.0)),
                CornerRadius::circular(length(4.0)),
            ]
        );
        assert_eq!(
            styles[by_id("invalid")].border_radius,
            [CornerRadius::circular(length(12.0)); 4]
        );
        assert_eq!(
            styles[by_id("inherit")].border_radius,
            [
                corner(percent(0.18), length(14.0)),
                CornerRadius::ZERO,
                CornerRadius::ZERO,
                CornerRadius::ZERO,
            ]
        );
        assert_eq!(
            styles[by_id("wide")].border_radius,
            [
                CornerRadius::ZERO,
                CornerRadius::circular(length(15.0)),
                CornerRadius::ZERO,
                CornerRadius::circular(length(15.0)),
            ]
        );
        assert_eq!(
            styles[by_id("font")].border_radius[0],
            corner(length(20.0), percent(0.1))
        );
        assert!(!styles[by_id("source")].border_explicit);
        assert!(!styles[by_id("longhand")].border_explicit);
    }

    #[test]
    fn white_space_values_inherit_and_pre_has_a_default() {
        let document = crate::html::parse(
            "<pre>code</pre><pre style=\"white-space:normal\">plain</pre><div style=\"white-space:nowrap\"><span>child</span></div><p style=\"white-space:break-spaces\"><span>preserved</span></p>",
        );
        let styles = compute_styles(&document);
        let pre = document.elements_by_tag("pre");
        let div = document.elements_by_tag("div")[0];
        let span = document.elements_by_tag("span")[0];
        let paragraph = document.elements_by_tag("p")[0];
        let break_span = document.elements_by_tag("span")[1];
        assert_eq!(styles[pre[0]].white_space, WhiteSpace::Pre);
        assert_eq!(styles[pre[1]].white_space, WhiteSpace::Normal);
        assert_eq!(styles[div].white_space, WhiteSpace::Nowrap);
        assert_eq!(styles[span].white_space, WhiteSpace::Nowrap);
        assert_eq!(styles[paragraph].white_space, WhiteSpace::BreakSpaces);
        assert_eq!(styles[break_span].white_space, WhiteSpace::BreakSpaces);
        assert_eq!(parse_white_space("PRE-WRAP"), Some(WhiteSpace::PreWrap));
        assert_eq!(
            parse_white_space("break-spaces"),
            Some(WhiteSpace::BreakSpaces)
        );
    }

    #[test]
    fn text_decoration_underlines_links_and_cascades_none() {
        let document = crate::html::parse(
            "<style>#longhand{text-decoration:underline}#longhand{text-decoration-line:none}</style><a id=default><span id=child>nested</span><span id=childnone style='text-decoration:none'>none cannot cancel parent</span></a><a id=reset style='text-decoration:none'><span id=plain>plain</span></a><a id=longhand>later longhand</a><a id=invalid style='text-decoration:blink'>unsupported</a>",
        );
        let styles = compute_styles(&document);
        let element = |id: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find(|(node, _)| document.attr(*node, "id") == Some(id))
                .map(|(node, _)| node)
                .unwrap()
        };
        assert_eq!(
            styles[element("default")].text_decoration,
            TextDecoration::UNDERLINE
        );
        assert_eq!(
            styles[element("child")].text_decoration,
            TextDecoration::NONE
        );
        assert_eq!(
            styles[element("default")].propagated_text_decoration,
            TextDecoration::UNDERLINE
        );
        assert_eq!(
            styles[element("child")].propagated_text_decoration,
            TextDecoration::UNDERLINE
        );
        assert_eq!(
            styles[element("childnone")].text_decoration,
            TextDecoration::NONE
        );
        assert_eq!(
            styles[element("childnone")].propagated_text_decoration,
            TextDecoration::UNDERLINE
        );
        assert_eq!(
            styles[element("reset")].text_decoration,
            TextDecoration::NONE
        );
        assert_eq!(
            styles[element("plain")].text_decoration,
            TextDecoration::NONE
        );
        assert_eq!(
            styles[element("longhand")].text_decoration,
            TextDecoration::NONE
        );
        assert_eq!(
            styles[element("invalid")].text_decoration,
            TextDecoration::UNDERLINE
        );
        assert_eq!(
            parse_text_decoration("UNDERLINE"),
            Some(TextDecoration::UNDERLINE)
        );
        assert_eq!(
            parse_text_decoration("overline"),
            Some(TextDecoration::OVERLINE)
        );
        assert_eq!(parse_text_decoration("blink"), None);
        assert_eq!(parse_text_decoration("underline underline"), None);
        assert_eq!(parse_text_decoration("none underline"), None);
    }

    #[test]
    fn text_decoration_lines_parse_and_propagate_together() {
        let document = crate::html::parse(
            "<div id=lines style='text-decoration-line:overline line-through'><span id=child style='text-decoration:underline'>combined</span><span id=plain>inherited</span></div><p id=combo style='text-decoration:underline line-through'>two lines</p>",
        );
        let styles = compute_styles(&document);
        let element = |id: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (document.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };
        let overline_and_strike = TextDecoration::OVERLINE.union(TextDecoration::LINE_THROUGH);
        assert_eq!(
            styles[element("lines")].text_decoration,
            overline_and_strike
        );
        assert_eq!(
            styles[element("lines")].propagated_text_decoration,
            overline_and_strike
        );
        assert_eq!(
            styles[element("plain")].text_decoration,
            TextDecoration::NONE
        );
        assert_eq!(
            styles[element("plain")].propagated_text_decoration,
            overline_and_strike
        );
        assert_eq!(
            styles[element("child")].propagated_text_decoration,
            overline_and_strike.union(TextDecoration::UNDERLINE)
        );
        assert_eq!(
            styles[element("combo")].text_decoration,
            TextDecoration::UNDERLINE.union(TextDecoration::LINE_THROUGH)
        );
        assert_eq!(
            parse_text_decoration("OVERLINE line-through"),
            Some(overline_and_strike)
        );
        assert_eq!(parse_text_decoration("none"), Some(TextDecoration::NONE));
    }

    #[test]
    fn text_transform_values_inherit_and_reject_unsupported_forms() {
        let document = crate::html::parse(
            "<div style='text-transform:uppercase'><span id=child>lower</span></div><p id=lower style='text-transform:lowercase'>UPPER</p><p id=capitalize style='text-transform:capitalize'>hello</p><p id=invalid style='text-transform:full-width'>unchanged</p>",
        );
        let styles = compute_styles(&document);
        let element = |id: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find(|(node, _)| document.attr(*node, "id") == Some(id))
                .map(|(node, _)| node)
                .unwrap()
        };
        assert_eq!(
            styles[element("child")].text_transform,
            TextTransform::Uppercase
        );
        assert_eq!(
            styles[element("lower")].text_transform,
            TextTransform::Lowercase
        );
        assert_eq!(
            styles[element("capitalize")].text_transform,
            TextTransform::Capitalize
        );
        assert_eq!(
            styles[element("invalid")].text_transform,
            TextTransform::None
        );
        assert_eq!(
            parse_text_transform("UPPERCASE"),
            Some(TextTransform::Uppercase)
        );
        assert_eq!(parse_text_transform("full-width"), None);
    }

    #[test]
    fn font_style_inherits_and_semantic_elements_get_default_emphasis() {
        let document = crate::html::parse(
            "<strong id=strong>bold</strong><em id=em><span id=emchild>italic</span></em><div id=oblique style='font-style:oblique'><span id=obliquechild>slanted</span></div><p id=invalid style='font-style:fantasy'>plain</p>",
        );
        let styles = compute_styles(&document);
        let element = |id: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find(|(node, _)| document.attr(*node, "id") == Some(id))
                .map(|(node, _)| node)
                .unwrap()
        };
        assert_eq!(styles[element("strong")].font_weight, 700);
        assert_eq!(styles[element("em")].font_style, FontStyle::Italic);
        assert_eq!(styles[element("emchild")].font_style, FontStyle::Italic);
        assert_eq!(
            styles[element("obliquechild")].font_style,
            FontStyle::Oblique
        );
        assert_eq!(styles[element("invalid")].font_style, FontStyle::Normal);
        assert_eq!(parse_font_style("ITALIC"), Some(FontStyle::Italic));
        assert_eq!(parse_font_style("oblique 14deg"), None);
    }

    #[test]
    fn font_size_keywords_and_relative_values_compute_to_lengths() {
        let document = crate::html::parse(
            "<div id=parent style='font-size:20px'><span id=xx-small style='font-size:xx-small'></span><span id=x-small style='font-size:x-small'></span><span id=small style='font-size:small'></span><span id=medium style='font-size:medium'></span><span id=large style='font-size:large'></span><span id=x-large style='font-size:x-large'></span><span id=xx-large style='font-size:xx-large'></span><span id=xxx-large style='font-size:xxx-large'></span><span id=larger style='font-size:larger'></span><span id=smaller style='font-size:smaller'></span><span id=percent style='font-size:50%'></span><span id=em style='font-size:1.5em'></span><span id=inherit style='font-size:inherit'></span><span id=unset style='font-size:unset'></span><span id=initial style='font-size:initial'></span><span id=invalid style='font-size:10'></span><span id=negative style='font-size:-1px'></span></div>",
        );
        let styles = compute_styles(&document);
        let font_size = |id: &str| {
            let node = document
                .nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (document.attr(node, "id") == Some(id)).then_some(node))
                .unwrap();
            styles[node].font_size
        };

        let expected = [
            ("xx-small", 16.0 * 3.0 / 5.0),
            ("x-small", 16.0 * 3.0 / 4.0),
            ("small", 16.0 * 8.0 / 9.0),
            ("medium", 16.0),
            ("large", 16.0 * 6.0 / 5.0),
            ("x-large", 16.0 * 3.0 / 2.0),
            ("xx-large", 32.0),
            ("xxx-large", 48.0),
            ("larger", 24.0),
            ("smaller", 20.0 / 1.2),
            ("percent", 10.0),
            ("em", 30.0),
            ("inherit", 20.0),
            ("unset", 20.0),
            ("initial", 16.0),
            ("invalid", 20.0),
            ("negative", 20.0),
        ];
        for (id, expected) in expected {
            assert!((font_size(id) - expected).abs() < 0.001, "{id}");
        }
        assert_eq!(parse_font_size("12", None), None);
        assert_eq!(parse_font_size("calc(1em + 2px)", None), Some(18.0));
        assert_eq!(parse_font_size("initial", None), Some(16.0));
    }

    #[test]
    fn text_spacing_inherits_resolves_em_and_rejects_invalid_units() {
        let document = crate::html::parse(
            "<div id=spaced style='font-size:20px;letter-spacing:0.1em;word-spacing:2px'><span id=child>text</span></div><p id=negative style='letter-spacing:-1px;word-spacing:-0.25em'>more text</p><p id=invalid style='letter-spacing:1;word-spacing:50%'>unchanged</p>",
        );
        let styles = compute_styles(&document);
        let element = |id: &str| {
            document
                .nodes
                .iter()
                .enumerate()
                .find(|(node, _)| document.attr(*node, "id") == Some(id))
                .map(|(node, _)| node)
                .unwrap()
        };
        assert_eq!(styles[element("spaced")].letter_spacing, 2.0);
        assert_eq!(styles[element("child")].letter_spacing, 2.0);
        assert_eq!(styles[element("child")].word_spacing, 2.0);
        assert_eq!(styles[element("negative")].letter_spacing, -1.0);
        assert_eq!(styles[element("negative")].word_spacing, -4.0);
        assert_eq!(styles[element("invalid")].letter_spacing, 0.0);
        assert_eq!(styles[element("invalid")].word_spacing, 0.0);
        assert_eq!(parse_spacing("normal", 16.0), Some(0.0));
        assert_eq!(parse_spacing("1", 16.0), None);
        assert_eq!(parse_spacing("1%", 16.0), None);
    }

    #[test]
    fn media_supports_screen_comma_alternatives_and_initial_font_size_em() {
        let (mut doc, _, paragraph) = doc();
        append_style(
            &mut doc,
            "@media only screen and (min-width: 40em) { p { color: red } } @media (max-width: 500px), (min-width: 800px) { p { font-weight: 700 } } @media print { p { background: blue } } @media (orientation: landscape) { p { color: green } }",
        );
        let at_640 = compute_styles_for_viewport(&doc, 640.0);
        let at_800 = compute_styles_for_viewport(&doc, 800.0);
        let at_639 = compute_styles_for_viewport(&doc, 639.0);
        assert_eq!(at_640[paragraph].color, 0xff0000);
        assert_eq!(at_640[paragraph].font_weight, 400);
        assert_eq!(at_800[paragraph].font_weight, 700);
        assert_eq!(at_639[paragraph].color, 0x000000);
        assert_eq!(at_639[paragraph].background, None);
        assert_eq!(parse_media_length("40em"), Some(640.0));
        assert_eq!(parse_media_length("-1px"), None);
    }

    #[test]
    fn media_level_four_width_ranges_support_comparisons_chains_and_negation() {
        assert!(media_query_list_matches("(width >= 700px)", 700.0));
        assert!(!media_query_list_matches("(width >= 700px)", 699.9));
        assert!(!media_query_list_matches("(width > 700px)", 700.0));
        assert!(media_query_list_matches("(700px < width <= 900px)", 700.1));
        assert!(media_query_list_matches("(700px < width <= 900px)", 900.0));
        assert!(!media_query_list_matches("(700px < width <= 900px)", 900.1));
        assert!(media_query_list_matches("(1000px >= width)", 1000.0));
        assert!(media_query_list_matches(
            "screen and (width >= 40em) and (width < 800px)",
            700.0
        ));
        assert!(!media_query_list_matches(
            "screen and (width >= 40em) and (width < 800px)",
            800.0
        ));
        assert!(media_query_list_matches("not print", 700.0));
        assert!(!media_query_list_matches("not screen", 700.0));
        assert!(media_query_list_matches("not (width >= 700px)", 699.9));
        assert!(media_query_list_matches(
            "(height > 600px), (width > 1000px)",
            1200.0
        ));
        assert!(media_query_list_matches("(width > -1px)", 0.0));

        let (mut document, _, paragraph) = doc();
        append_style(
            &mut document,
            "@media (width >= 700px) { p { color: red } } @media (400px < width < 900px) { p { font-weight: 700 } }",
        );
        let at_700 = compute_styles_for_viewport(&document, 700.0);
        let at_900 = compute_styles_for_viewport(&document, 900.0);
        assert_eq!(at_700[paragraph].color, 0xff0000);
        assert_eq!(at_700[paragraph].font_weight, 700);
        assert_eq!(at_900[paragraph].color, 0xff0000);
        assert_eq!(at_900[paragraph].font_weight, 400);
    }

    #[test]
    fn invalid_media_conditions_do_not_leak_rules_and_inline_style_still_wins() {
        let (mut doc, _, paragraph) = doc();
        doc.nodes[paragraph]
            .attrs
            .push(("style".into(), "color: blue".into()));
        append_style(
            &mut doc,
            "p { color: green } @media (min-width: 10vw) { p { font-weight: 700 } } @media (min-width: NaNpx) { p { color: red } }",
        );
        let styles = compute_styles_for_viewport(&doc, 800.0);
        assert_eq!(styles[paragraph].color, 0x0000ff);
        assert_eq!(styles[paragraph].font_weight, 400);
    }

    #[test]
    fn unmatched_closing_delimiters_do_not_panic_when_splitting_queries() {
        assert_eq!(
            split_top("screen), (min-width: 500px", ','),
            ["screen)", " (min-width: 500px"]
        );
        assert_eq!(split_top("screen], print", ','), ["screen]", " print"]);
    }
}

#[cfg(test)]
mod flex_tests {
    use super::*;
    use crate::model::{AlignContent, Document, NodeKind};

    #[test]
    fn flex_properties_parse_and_cascade() {
        let mut d = Document::new();
        let el = d.create(NodeKind::Element { tag: "div".into() }, vec![("style".into(), "display:flex; flex-direction:column-reverse; flex-grow:2; flex-shrink:0; flex-basis:3em; gap:4px 2rem; justify-content:space-around; align-items:flex-end; align-content:space-around".into())]);
        d.append(d.root, el);
        let s = compute_styles(&d)[el].clone();
        assert_eq!(s.display, Display::Flex);
        assert_eq!(s.flex_direction, FlexDirection::ColumnReverse);
        assert_eq!(s.flex_grow, 2.0);
        assert_eq!(s.flex_shrink, 0.0);
        assert_eq!(s.flex_basis, Some(Width::Px(48.0)));
        assert_eq!(s.row_gap, 4.0);
        assert_eq!(s.column_gap, 32.0);
        assert_eq!(s.justify_content, JustifyContent::SpaceAround);
        assert_eq!(s.align_items, AlignItems::FlexEnd);
        assert_eq!(s.align_content, AlignContent::SpaceAround);
    }

    #[test]
    fn space_evenly_parses_for_flex_content_distribution() {
        let mut document = Document::new();
        let node = document.create(
            NodeKind::Element { tag: "div".into() },
            vec![(
                "style".into(),
                "display:flex;justify-content:space-evenly;align-content:space-evenly".into(),
            )],
        );
        document.append(document.root, node);
        let style = compute_styles(&document)[node].clone();
        assert_eq!(style.justify_content, JustifyContent::SpaceEvenly);
        assert_eq!(style.align_content, AlignContent::SpaceEvenly);
    }

    #[test]
    fn invalid_align_content_does_not_override_initial_or_valid_value() {
        let mut d = Document::new();
        let default = d.create(
            NodeKind::Element { tag: "div".into() },
            vec![("style".into(), "align-content: sideways".into())],
        );
        let valid_then_invalid = d.create(
            NodeKind::Element { tag: "div".into() },
            vec![(
                "style".into(),
                "align-content:center;align-content: sideways".into(),
            )],
        );
        d.append(d.root, default);
        d.append(d.root, valid_then_invalid);
        let styles = compute_styles(&d);
        assert_eq!(styles[default].align_content, AlignContent::Stretch);
        assert_eq!(
            styles[valid_then_invalid].align_content,
            AlignContent::Center
        );
    }

    #[test]
    fn flex_shorthand_expands_and_percentage_gap_is_not_misread() {
        let mut d = Document::new();
        let el = d.create(
            NodeKind::Element { tag: "div".into() },
            vec![("style".into(), "flex:2 0 30px; gap:4px 20%".into())],
        );
        d.append(d.root, el);
        let s = compute_styles(&d)[el].clone();
        assert_eq!(s.flex_grow, 2.0);
        assert_eq!(s.flex_shrink, 0.0);
        assert_eq!(s.flex_basis, Some(Width::Px(30.0)));
        assert_eq!(s.row_gap, 0.0);
        assert_eq!(s.column_gap, 0.0);

        let item = d.create(
            NodeKind::Element { tag: "div".into() },
            vec![("style".into(), "flex:1".into())],
        );
        d.append(el, item);
        let styles = compute_styles(&d);
        assert_eq!(styles[item].flex_grow, 1.0);
        assert_eq!(styles[item].flex_shrink, 1.0);
        assert_eq!(styles[item].flex_basis, Some(Width::Px(0.0)));
    }

    #[test]
    fn flex_wrap_defaults_and_flex_flow_shorthand_are_supported() {
        let mut doc = Document::new();
        let default = doc.create(NodeKind::Element { tag: "div".into() }, vec![]);
        let wrapped = doc.create(
            NodeKind::Element { tag: "div".into() },
            vec![("style".into(), "flex-flow: row-reverse wrap".into())],
        );
        let reversed = doc.create(
            NodeKind::Element { tag: "div".into() },
            vec![("style".into(), "flex-wrap: wrap-reverse".into())],
        );
        doc.append(doc.root, default);
        doc.append(doc.root, wrapped);
        doc.append(doc.root, reversed);
        let styles = compute_styles(&doc);
        assert_eq!(styles[default].flex_wrap, FlexWrap::NoWrap);
        assert_eq!(styles[wrapped].flex_direction, FlexDirection::RowReverse);
        assert_eq!(styles[wrapped].flex_wrap, FlexWrap::Wrap);
        assert_eq!(styles[reversed].flex_wrap, FlexWrap::WrapReverse);
        assert!(parse_flex_flow("row column wrap").is_none());
    }

    #[test]
    fn relative_position_and_inset_shorthand_cascade_bounded_values() {
        let doc = crate::html::parse(
            r#"<div id="parent" style="font-size:20px;position:relative;inset:1em 10% auto -5px">
                <span id="inherit" style="position:inherit;top:inherit"></span>
                <span id="reset" style="position:unset;inset:unset"></span>
                <span id="invalid" style="position:relative;position:bogus;top:8px;top:2"></span>
            </div>"#,
        );
        let id = |name: &str| {
            doc.nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (doc.attr(node, "id") == Some(name)).then_some(node))
                .unwrap()
        };
        let styles = compute_styles(&doc);
        let parent = &styles[id("parent")];
        assert_eq!(parent.position, Position::Relative);
        assert_eq!(
            parent.inset,
            [
                InsetValue::Length(20.0),
                InsetValue::Percent(0.1),
                InsetValue::Auto,
                InsetValue::Length(-5.0),
            ]
        );
        let inherited = &styles[id("inherit")];
        assert_eq!(inherited.position, Position::Relative);
        assert_eq!(inherited.inset[0], InsetValue::Length(20.0));
        let reset = &styles[id("reset")];
        assert_eq!(reset.position, Position::Static);
        assert_eq!(reset.inset, [InsetValue::Auto; 4]);
        let invalid = &styles[id("invalid")];
        assert_eq!(invalid.position, Position::Relative);
        assert_eq!(invalid.inset[0], InsetValue::Length(8.0));
        assert_eq!(
            parse_inset_value("-1.5rem", 20.0),
            Some(InsetValue::Length(-24.0))
        );
        assert_eq!(parse_inset_value("12", 16.0), None);
        assert_eq!(parse_inset_value("NaN%", 16.0), None);
        assert!(expand_inset_shorthand("1px 2px 3px 4px 5px").is_none());
    }

    #[test]
    fn font_family_global_keywords_are_valid_and_cascade_correctly() {
        let doc = crate::html::parse(
            r#"<div id="parent" style="font-family:serif"><span id="inherit" style="font-family:inherit"></span><span id="unset" style="font-family:unset"></span><span id="initial" style="font-family:initial"></span><span id="fallback" style="font-family:fantasy;font-family:monospace"></span></div>"#,
        );
        let styles = compute_styles(&doc);
        let style = |name: &str| {
            let id = doc
                .nodes
                .iter()
                .enumerate()
                .find_map(|(id, _)| (doc.attr(id, "id") == Some(name)).then_some(id))
                .unwrap();
            styles[id].font_family
        };

        assert_eq!(style("inherit"), FontFamily::Serif);
        assert_eq!(style("unset"), FontFamily::Serif);
        assert_eq!(style("initial"), FontFamily::SansSerif);
        assert_eq!(style("fallback"), FontFamily::Monospace);
    }
}

#[cfg(test)]
mod grid_tests {
    use super::*;
    use crate::model::{Document, GridAutoFlow, GridTrackBreadth, NodeKind};

    #[test]
    fn grid_tracks_display_and_units_parse() {
        let mut d = Document::new();
        let el = d.create(
            NodeKind::Element { tag: "div".into() },
            vec![(
                "style".into(),
                "display:grid; font-size:20px; grid-template-columns: 10px 2em 25% 1fr minmax(4px, 2fr) repeat(2, auto); grid-template-rows: 1rem auto".into(),
            )],
        );
        d.append(d.root, el);
        let s = &compute_styles(&d)[el];
        assert_eq!(s.display, Display::Grid);
        assert_eq!(s.grid_template_columns[0], GridTrackBreadth::Fixed(10.0));
        assert_eq!(s.grid_template_columns[1], GridTrackBreadth::Fixed(40.0));
        assert_eq!(s.grid_template_columns[2], GridTrackBreadth::Percent(0.25));
        assert_eq!(s.grid_template_columns[3], GridTrackBreadth::Fraction(1.0));
        assert_eq!(s.grid_template_columns.len(), 7);
        assert_eq!(s.grid_template_rows[0], GridTrackBreadth::Fixed(16.0));
    }

    #[test]
    fn grid_flow_and_placements_parse_with_auto_defaults() {
        let mut d = Document::new();
        let auto = d.create(NodeKind::Element { tag: "div".into() }, vec![]);
        let el = d.create(
            NodeKind::Element { tag: "div".into() },
            vec![(
                "style".into(),
                "display:inline-grid; grid-auto-columns:minmax(2px, 1fr); grid-auto-flow:column dense; grid-column:2 / span 3; grid-row-start:span 2; grid-row-end:5; justify-items:center".into(),
            )],
        );
        d.append(d.root, auto);
        d.append(d.root, el);
        let styles = compute_styles(&d);
        assert_eq!(styles[auto].grid_auto_flow, GridAutoFlow::Row);
        assert_eq!(styles[auto].grid_column.span, 1);
        assert_eq!(styles[el].display, Display::InlineGrid);
        assert_eq!(styles[el].grid_auto_flow, GridAutoFlow::ColumnDense);
        assert_eq!(styles[el].grid_column.start, Some(2));
        assert_eq!(styles[el].grid_column.end, None);
        assert_eq!(styles[el].grid_column.span, 3);
        assert_eq!(styles[el].grid_row.start, None);
        assert_eq!(styles[el].grid_row.end, Some(5));
        assert_eq!(styles[el].grid_row.span, 2);
        assert_eq!(styles[el].justify_items, AlignItems::Center);
    }

    #[test]
    fn invalid_grid_declarations_are_ignored() {
        let mut d = Document::new();
        let el = d.create(
            NodeKind::Element { tag: "div".into() },
            vec![(
                "style".into(),
                "grid-template-columns:repeat(65, 1fr); grid-column:0 / -2; grid-auto-flow:diagonal; grid-auto-rows:bogus".into(),
            )],
        );
        d.append(d.root, el);
        let s = &compute_styles(&d)[el];
        assert!(s.grid_template_columns.is_empty());
        assert_eq!(s.grid_column.start, None);
        assert_eq!(s.grid_column.end, None);
        assert_eq!(s.grid_auto_flow, GridAutoFlow::Row);
        assert_eq!(s.grid_auto_rows, GridTrackBreadth::Auto);
    }

    #[test]
    fn shadow_styles_stay_in_their_tree_and_host_slotted_rewrite() {
        let doc = crate::html::parse(
            r#"<style>p{color:green}</style><x-a><template shadowrootmode="open"><style>:host{display:block;color:blue} p{color:red} ::slotted(span){color:purple}</style><p id="inner">in</p><slot></slot></template><span id="light">x</span></x-a><p id="outer">out</p>"#,
        );
        let styles = compute_styles(&doc);
        let id = |name: &str| (0..doc.nodes.len()).find(|&n| doc.attr(n, "id") == Some(name)).unwrap();
        assert_eq!(styles[id("outer")].color, 0x008000, "shadow p rule must not leak");
        assert_eq!(styles[id("inner")].color, 0xff0000, "document p rule must not reach in");
        assert_eq!(styles[id("light")].color, 0x800080);
        let host = doc.elements_by_tag("x-a")[0];
        assert_eq!(styles[host].display, Display::Block);
    }

    #[test]
    fn common_media_features_are_answered_for_a_desktop_screen() {
        let yes = [
            "screen and (min-width: 1024px) and (hover: hover)",
            "(min-width:1000px)and (min-height:700px)",
            "screen and(min-width:1000px)",
            "(pointer: fine)",
            "(prefers-color-scheme: light)",
            "(prefers-reduced-motion: no-preference)",
            "(orientation: landscape)",
            "(min-resolution: 1dppx)",
            "(hover: none) or (min-width: 100px)",
            "not (prefers-color-scheme: dark)",
            "((min-width: 100px) and (color))",
            "(min-height: 400px)",
        ];
        for query in yes {
            assert!(media_query_list_matches(query, 1280.0), "{query}");
        }
        let no = [
            "(hover: none)",
            "(prefers-color-scheme: dark)",
            "(prefers-reduced-motion: reduce)",
            "(-webkit-min-device-pixel-ratio: 2)",
            "(forced-colors: active)",
            "(orientation: portrait)",
        ];
        for query in no {
            assert!(!media_query_list_matches(query, 1280.0), "{query}");
        }
    }

    #[test]
    fn absolutize_keeps_quoted_urls_with_parentheses_intact() {
        let base = url::Url::parse("https://a.test/css/site.css").unwrap();
        let css = ".a{content:url('data:image/svg+xml,<g transform=\"translate(1 2)\"/>')}.b{background:url( \"i(1).png\" )}.c{background:url(x.png)}";
        let out = absolutize_css_urls(css, &base);
        assert!(out.contains("url('data:image/svg+xml,<g transform=\"translate(1 2)\"/>')}.b"), "{out}");
        assert!(out.contains("url(\"https://a.test/css/i(1).png\")}.c"), "{out}");
        assert!(out.contains("url(\"https://a.test/css/x.png\")"), "{out}");
    }

    #[test]
    fn explicit_inherit_copies_non_inherited_properties() {
        let doc = crate::html::parse(
            r#"<style>ul{display:flex;justify-content:space-between;padding:5px;width:300px;gap:12px}div{display:inherit;justify-content:inherit;padding-left:inherit;width:inherit;gap:inherit}</style><ul><div><div>x</div></div></ul>"#,
        );
        let styles = compute_styles(&doc);
        let divs = doc.elements_by_tag("div");
        for &div in &divs {
            assert_eq!(styles[div].display, Display::Flex);
            assert_eq!(styles[div].justify_content, styles[doc.elements_by_tag("ul")[0]].justify_content);
            assert_eq!(styles[div].padding[3], 5.0);
            assert_eq!(styles[div].width, crate::model::Width::Px(300.0));
            assert_eq!(styles[div].column_gap, 12.0);
        }
    }

    #[test]
    fn later_longhand_beats_earlier_var_shorthand_in_same_rule() {
        let body = "<p></p>".repeat(64);
        let doc = crate::html::parse(&format!(
            "<style>p{{--m:5px;margin:var(--m);margin-left:1px;padding-top:2px;padding:var(--m)}}</style>{body}"
        ));
        let styles = compute_styles(&doc);
        for p in doc.elements_by_tag("p") {
            assert_eq!(styles[p].margin[3], 1.0);
            assert_eq!(styles[p].margin[0], 5.0);
            assert_eq!(styles[p].padding[0], 5.0);
        }
    }

    #[test]
    fn unterminated_string_ends_at_newline() {
        let doc = crate::html::parse(
            "<style>700&display=swap');\n.x{color:#00f}.a{color:#f00}</style><p class=a>x</p>",
        );
        let styles = compute_styles(&doc);
        let p = doc.elements_by_tag("p")[0];
        assert_eq!(styles[p].color, 0x00ff_0000);
    }

    #[test]
    fn closed_details_hides_content_despite_author_display() {
        let doc = crate::html::parse(
            "<style>.flex{display:flex}</style><details><summary>s</summary><section class=flex>x</section></details><details open><summary>s</summary><section class=flex id=o>y</section></details>",
        );
        let styles = compute_styles(&doc);
        let sections = doc.elements_by_tag("section");
        assert_eq!(styles[sections[0]].display, Display::None);
        assert_eq!(styles[sections[1]].display, Display::Flex);
        assert_ne!(styles[doc.elements_by_tag("summary")[0]].display, Display::None);
    }

    #[test]
    fn nested_rules_are_flattened() {
        let doc = crate::html::parse(
            r#"<style>#n{color:#010101;& ul{margin:0;& li{color:#ff0000}}.x{color:#00ff00}&.on{padding:3px}@media (min-width:1px){border-top:2px solid red}>p{color:#0000ff}}</style><div id="n" class="on"><ul><li>a</li></ul><span class="x"></span><p></p></div>"#,
        );
        let styles = compute_styles(&doc);
        let div = doc.elements_by_tag("div")[0];
        assert_eq!(styles[div].color, 0x010101);
        assert_eq!(styles[div].padding[0], 3.0);
        assert_eq!(styles[div].border_width[0], 2.0);
        assert_eq!(styles[doc.elements_by_tag("li")[0]].color, 0xff0000);
        assert_eq!(styles[doc.elements_by_tag("span")[0]].color, 0x00ff00);
        assert_eq!(styles[doc.elements_by_tag("p")[0]].color, 0x0000ff);
    }

    #[test]
    fn escaped_selectors_and_calc_shorthands_work() {
        let doc = crate::html::parse(
            r#"<style>:root{--s:4px}.w-\[20px\]{width:20px}.md\:flex{display:flex;gap:calc(var(--s) * 2);padding:calc(var(--s) * 3) 1px}.\31 0x{color:#ff0000}.after{color:#00ff00}</style><div class="w-[20px]"></div><div class="md:flex"></div><p class="10x"></p><p class="after"></p>"#,
        );
        let styles = compute_styles(&doc);
        let divs = doc.elements_by_tag("div");
        assert_eq!(styles[divs[0]].width, Width::Px(20.0));
        assert_eq!(styles[divs[1]].display, Display::Flex);
        assert_eq!(styles[divs[1]].column_gap, 8.0);
        assert_eq!(styles[divs[1]].padding[0], 12.0);
        let ps = doc.elements_by_tag("p");
        assert_eq!(styles[ps[0]].color, 0xff0000);
        // Rules after the escaped brackets still parse.
        assert_eq!(styles[ps[1]].color, 0x00ff00);
    }

    #[test]
    fn author_rules_beat_ua_rules_regardless_of_specificity() {
        let doc = crate::html::parse(
            r#"<style>:where(ul){padding-left:0}:where(.nav){display:flex}</style><ul><li>x</li></ul><div class="nav"></div><table bgcolor="red"></table><style>:where(table){background-color:blue}</style>"#,
        );
        let styles = compute_styles(&doc);
        let ul = doc.elements_by_tag("ul")[0];
        assert_eq!(styles[ul].padding[3], 0.0);
        let nav = doc.elements_by_tag("div")[0];
        assert_eq!(styles[nav].display, Display::Flex);
        // Presentational hints lose to any author rule.
        let table = doc.elements_by_tag("table")[0];
        assert_eq!(styles[table].background, Some(0x0000ff));
    }

    #[test]
    fn noscript_style_blocks_apply_but_noscript_content_does_not_render() {
        let doc = crate::html::parse(
            r#"<noscript><style>.ph{visibility:hidden}</style><p>enable js</p></noscript><img class="ph" alt="x">"#,
        );
        let styles = compute_styles(&doc);
        let img = doc.elements_by_tag("img")[0];
        assert_eq!(styles[img].visibility, Visibility::Hidden);
        let noscript = doc.elements_by_tag("noscript")[0];
        assert_eq!(styles[noscript].display, Display::None);
    }

    #[test]
    fn logical_properties_map_to_physical_sides() {
        let declarations = parse_declarations(
            "inline-size: 16ch; margin-inline: 4px 8px; padding-block: 2px; inset-inline-start: 3px !important",
        );
        let get = |name: &str| declarations.iter().find(|d| d.name == name).map(|d| (d.value.clone(), d.important));
        assert_eq!(get("width"), Some(("16ch".into(), false)));
        assert_eq!(get("margin-left"), Some(("4px".into(), false)));
        assert_eq!(get("margin-right"), Some(("8px".into(), false)));
        assert_eq!(get("padding-top"), Some(("2px".into(), false)));
        assert_eq!(get("padding-bottom"), Some(("2px".into(), false)));
        assert_eq!(get("left"), Some(("3px".into(), true)));
    }

    #[test]
    fn math_functions_evaluate_lengths_and_mixed_percentages() {
        let v = eval_math("calc(100% - 2 * 10px)", 16.0, 16.0).unwrap();
        assert_eq!((v.px, v.fraction), (-20.0, 1.0));
        assert_eq!(eval_math("min(10px, 2em)", 16.0, 16.0).unwrap().px, 10.0);
        assert_eq!(eval_math("max(10px, 2em)", 16.0, 16.0).unwrap().px, 32.0);
        assert_eq!(eval_math("clamp(1rem, 0.5px * 4, 3rem)", 16.0, 16.0).unwrap().px, 16.0);
        assert_eq!(eval_math("calc((1px + 2px) / 3)", 16.0, 16.0).unwrap().px, 1.0);
        assert!(eval_math("calc(1px + 2)", 16.0, 16.0).is_none());
        assert!(eval_math("calc(1px / 0)", 16.0, 16.0).is_none());
        assert_eq!(parse_width("calc(50% - 10px)", 16.0), Some(Width::Calc { px: -10.0, fraction: 0.5 }));
        assert_eq!(parse_width("calc(20px + 1em)", 16.0), Some(Width::Px(36.0)));
        assert_eq!(parse_length("calc(1em + 2px)", 16.0, 16.0), Some(18.0));
        assert_eq!(parse_length("12pt", 16.0, 16.0), Some(16.0));
    }

    #[test]
    fn background_shorthand_keeps_urls_with_slashes_and_reads_size() {
        let parts = parse_background_shorthand(
            "#eee url(\"https://a.example/i/x.png\") no-repeat center / 20px auto",
        )
        .unwrap();
        assert_eq!(parts.color.as_deref(), Some("#eee"));
        assert_eq!(
            parts.image.as_deref().and_then(css_url_token).as_deref(),
            Some("https://a.example/i/x.png")
        );
        assert_eq!(parts.position.as_deref(), Some("center"));
        assert_eq!(parts.size.as_deref(), Some("20px auto"));
        assert_eq!(parts.repeat.as_deref(), Some("no-repeat"));
        let base = url::Url::parse("https://a.example/css/site.css").unwrap();
        assert_eq!(
            absolutize_css_urls("a{background:url(../img/b.png)}", &base),
            "a{background:url(\"https://a.example/img/b.png\")}"
        );
    }

    #[test]
    fn minmax_rejects_flexible_or_nested_minimums() {
        assert!(parse_grid_track("minmax(1fr, 2fr)", 16.0).is_none());
        assert!(parse_grid_track("minmax(minmax(1px, 2px), 3fr)", 16.0).is_none());
        assert!(parse_grid_track("minmax(1px, minmax(2px, 3fr))", 16.0).is_none());

        let mut doc = Document::new();
        let element = doc.create(
            NodeKind::Element { tag: "div".into() },
            vec![(
                "style".into(),
                "grid-template-columns:minmax(1fr,2fr)".into(),
            )],
        );
        doc.append(doc.root, element);
        assert!(compute_styles(&doc)[element]
            .grid_template_columns
            .is_empty());
    }
}

#[cfg(test)]
mod custom_property_tests {
    use super::*;
    use crate::model::RadiusValue;

    #[test]
    fn custom_properties_cascade_inherit_and_keep_case_sensitive_names() {
        let document = crate::html::parse(
            r#"<style>.theme { --Accent: green; --accent: blue } #parent { --Accent: red }</style><div class="theme" id="parent"><p id="child" style="color:var(--Accent);background-color:var(--accent)"></p></div>"#,
        );
        let child = document
            .nodes
            .iter()
            .enumerate()
            .find_map(|(node, _)| (document.attr(node, "id") == Some("child")).then_some(node))
            .unwrap();
        let style = &compute_styles(&document)[child];
        assert_eq!(style.color, 0xff0000);
        assert_eq!(style.background, Some(0x0000ff));
    }

    #[test]
    fn nested_fallbacks_and_shorthands_resolve_after_cascade() {
        let document = crate::html::parse(
            r#"<div id="target" style="display:flex;--grow:2;--basis:10px;--radius:8px;flex:var(--grow) 0 var(--basis);border-radius:var(--radius);color:var(--missing,var(--also-missing,blue));background-color:var(--no-color,rgb(1, 2, 3))"></div>"#,
        );
        let target = document.elements_by_tag("div")[0];
        let style = &compute_styles(&document)[target];
        assert_eq!(style.flex_grow, 2.0);
        assert_eq!(style.flex_shrink, 0.0);
        assert_eq!(style.flex_basis, Some(Width::Px(10.0)));
        assert_eq!(style.border_radius[0].horizontal, RadiusValue::Length(8.0));
        assert_eq!(style.color, 0x0000ff);
        assert_eq!(style.background, Some(0x010203));
    }

    #[test]
    fn custom_property_cycles_are_invalid_and_fallbacks_still_work() {
        let document = crate::html::parse(
            r#"<div id="target" style="--a:var(--b,red);--b:var(--a);--c:var(--a,blue);color:var(--c);background-color:var(--a,green)"></div>"#,
        );
        let target = document.elements_by_tag("div")[0];
        let style = &compute_styles(&document)[target];
        assert_eq!(style.color, 0x0000ff);
        assert_eq!(style.background, Some(0x008000));
    }

    #[test]
    fn initial_resets_inherited_custom_properties_and_empty_values_do_not_fallback() {
        let document = crate::html::parse(
            r#"<div style="--tone:red"><p id="reset" style="--tone:initial;color:var(--tone,blue)"></p><p id="empty" style="--tone:;color:var(--tone,blue)"></p></div>"#,
        );
        let find = |id| {
            document
                .nodes
                .iter()
                .enumerate()
                .find_map(|(node, _)| (document.attr(node, "id") == Some(id)).then_some(node))
                .unwrap()
        };
        let styles = compute_styles(&document);
        assert_eq!(styles[find("reset")].color, 0x0000ff);
        assert_eq!(styles[find("empty")].color, 0x000000);
    }

    #[test]
    fn declaration_splitting_preserves_quoted_semicolons_and_fallback_commas() {
        let declarations = parse_declarations(
            r#"--label:"one; var(--not-a-reference)";color:red;background-color:var(--missing, rgb(1, 2, 3))"#,
        );
        assert_eq!(declarations.len(), 3);
        assert_eq!(declarations[0].name, "--label");
        assert_eq!(declarations[0].value, r#""one; var(--not-a-reference)""#);
        assert_eq!(declarations[1].name, "color");
        assert_eq!(declarations[2].value, "var(--missing, rgb(1, 2, 3))");

        let (_, name, fallback) = parse_var_call("var(--missing, rgb(1, 2, 3))", 0).unwrap();
        assert_eq!(name, "--missing");
        assert_eq!(fallback, Some(" rgb(1, 2, 3)"));
    }

    #[test]
    fn quoted_var_text_is_not_substituted_and_missing_var_invalidates_declaration() {
        let variables =
            std::collections::HashMap::from([("--accent".to_string(), "red".to_string())]);
        let mut budget = MAX_VAR_RESOLUTION_WORK;
        let resolved = resolve_var_value(
            r#""var(--missing)" var(--accent)"#,
            &variables,
            &mut Vec::new(),
            &mut budget,
        );
        assert_eq!(resolved.as_deref(), Some(r#""var(--missing)" red"#));

        let document =
            crate::html::parse(r#"<div style="color:purple;color:var(--missing)"></div>"#);
        let target = document.elements_by_tag("div")[0];
        assert_eq!(compute_styles(&document)[target].color, 0x000000);
    }

    #[test]
    fn custom_properties_resolve_into_current_position_and_inset_shorthand() {
        let document = crate::html::parse(
            r#"<div id="target" style="--offset:12px;position:relative;inset:var(--offset) 5px"></div>"#,
        );
        let target = document.elements_by_tag("div")[0];
        let style = &compute_styles(&document)[target];
        assert_eq!(style.position, crate::model::Position::Relative);
        assert_eq!(
            style.inset,
            [
                crate::model::InsetValue::Length(12.0),
                crate::model::InsetValue::Length(5.0),
                crate::model::InsetValue::Length(12.0),
                crate::model::InsetValue::Length(5.0),
            ]
        );
    }
}
