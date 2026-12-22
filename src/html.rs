use crate::model::{Document, NodeId, NodeKind};

const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
const HEAD_ELEMENTS: &[&str] = &[
    "base", "link", "meta", "title", "style", "script", "noscript", "template",
];
const RAW_ELEMENTS: &[&str] = &["script", "style", "title", "textarea", "noscript"];
const BLOCK_ELEMENTS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "details",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "main",
    "listing",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

/// Parse a useful, error-tolerant static HTML subset into the browser's document model.
/// This is deliberately a small hand-written parser, not a WHATWG-conforming parser.
pub fn parse(input: &str) -> Document {
    let normalized = input
        .contains('\r')
        .then(|| input.replace("\r\n", "\n").replace('\r', "\n"));
    let input = normalized.as_deref().unwrap_or(input);
    let mut doc = Document::new();
    let html = doc.create(NodeKind::Element { tag: "html".into() }, Vec::new());
    let head = doc.create(NodeKind::Element { tag: "head".into() }, Vec::new());
    let body = doc.create(NodeKind::Element { tag: "body".into() }, Vec::new());
    doc.append(doc.root, html);
    doc.append(html, head);
    doc.append(html, body);

    let mut stack = vec![html, head];
    let mut pos = 0usize;
    while pos < input.len() {
        if input.as_bytes()[pos] != b'<' {
            let end = input[pos..].find('<').map_or(input.len(), |n| pos + n);
            let text = decode_text_entities(&input[pos..end]);
            if stack.last() == Some(&head) && text.bytes().any(|byte| !byte.is_ascii_whitespace()) {
                stack.truncate(1);
                stack.push(body);
            }
            append_parser_text(&mut doc, &stack, body, &text);
            pos = end;
            continue;
        }

        if input[pos..].starts_with("<!--") {
            let content_start = pos + 4;
            let (content_end, next) = match input[content_start..].find("-->") {
                Some(n) => (content_start + n, content_start + n + 3),
                None => (input.len(), input.len()),
            };
            let id = doc.create(
                NodeKind::Comment(input[content_start..content_end].to_string()),
                Vec::new(),
            );
            doc.append(current_parent(&stack, body), id);
            pos = next;
            continue;
        }
        if starts_with_ci(input, pos, "<!doctype")
            || input.as_bytes().get(pos + 1) == Some(&b'!')
            || input.as_bytes().get(pos + 1) == Some(&b'?')
        {
            pos = input[pos + 1..]
                .find('>')
                .map_or(input.len(), |n| pos + 1 + n + 1);
            continue;
        }
        if input.as_bytes().get(pos + 1) == Some(&b'/') {
            let mut p = pos + 2;
            while p < input.len() && is_name_byte(input.as_bytes()[p]) {
                p += 1;
            }
            let name = input[pos + 2..p].to_ascii_lowercase();
            if !name.is_empty() {
                if name == "table" {
                    close_table(&mut stack, &doc);
                } else if let Some(i) = stack
                    .iter()
                    .rposition(|&id| doc.tag_name(id) == Some(name.as_str()))
                {
                    stack.truncate(i);
                }
            }
            pos = input[p..].find('>').map_or(input.len(), |n| p + n + 1);
            if stack.len() == 1 {
                stack.push(body);
            }
            continue;
        }

        let mut p = pos + 1;
        while p < input.len() && is_name_byte(input.as_bytes()[p]) {
            p += 1;
        }
        if p == pos + 1 {
            append_parser_text(&mut doc, &stack, body, "<");
            pos += 1;
            continue;
        }
        let tag = input[pos + 1..p].to_ascii_lowercase();
        let (attrs, end, self_closing) = parse_attributes(input, p);

        if tag == "html" {
            // The document already owns its single html/head/body skeleton.
            // Ignore a source html start tag instead of dropping the implied
            // head and making following content a direct child of html.
            // Its attributes (lang, class, data-*) still apply to it.
            merge_missing_attrs(&mut doc, html, attrs);
            pos = end;
            continue;
        }
        if tag == "head" {
            stack.truncate(1);
            stack.push(head);
            pos = end;
            continue;
        }
        if tag == "body" {
            stack.truncate(1);
            stack.push(body);
            merge_missing_attrs(&mut doc, body, attrs);
            pos = end;
            continue;
        }
        if stack.last() == Some(&head) && !HEAD_ELEMENTS.contains(&tag.as_str()) {
            stack.truncate(1);
            stack.push(body);
        }
        let mut fostered_table = table_foster_parent(&stack, &doc);
        if tag == "table" && fostered_table.is_some() {
            close_table(&mut stack, &doc);
            fostered_table = None;
        }
        let foster_parent = fostered_table.filter(|_| should_foster_table_element(&tag, &attrs));
        prepare_table_start(&mut stack, &mut doc, &tag);
        close_implied_end_tags(&mut stack, &doc, &tag);
        let parent = current_parent(&stack, body);
        let id = doc.create(NodeKind::Element { tag: tag.clone() }, attrs);
        if foster_parent.is_some_and(|table| insert_before_table(&mut doc, table, id)) {
            // The element remains on the open-element stack so its descendants
            // are inserted inside it, while its DOM position precedes the table.
        } else {
            doc.append(parent, id);
        }
        pos = end;
        if !self_closing && matches!(tag.as_str(), "pre" | "textarea" | "listing") {
            pos = skip_initial_line_feed(input, pos);
        }
        if VOID_ELEMENTS.contains(&tag.as_str()) || self_closing {
            continue;
        }

        if stack.len() >= 2048 {
            continue;
        }
        stack.push(id);
        if RAW_ELEMENTS.contains(&tag.as_str()) {
            let close = find_end_tag(input, pos, &tag).unwrap_or(input.len());
            let raw = &input[pos..close];
            let value = if tag == "script" || tag == "style" {
                raw.to_string()
            } else {
                decode_text_entities(raw)
            };
            append_text(&mut doc, id, &value);
            if close == input.len() {
                break;
            }
            let after = input[close + 2..]
                .find('>')
                .map_or(input.len(), |n| close + 2 + n + 1);
            pos = after;
            stack.pop();
        }
    }
    attach_declarative_shadow_roots(&mut doc);
    doc
}

/// Attribute marking an element as part of shadow tree N.
pub const SHADOW_SCOPE_ATTR: &str = "data-kiln-scope";
/// Attribute marking an element as the host of shadow tree N.
pub const SHADOW_HOST_ATTR: &str = "data-kiln-host";
/// Attribute marking a light-DOM element slotted into shadow tree N.
pub const SHADOW_SLOTTED_ATTR: &str = "data-kiln-slotted";

/// Declarative shadow DOM: a `<template shadowrootmode>` becomes its parent's
/// shadow tree. Kiln renders the flattened tree: the host's children are
/// replaced by the shadow content, with light children distributed into
/// `<slot>`s (unassigned ones are not rendered). Shadow elements are tagged
/// with a scope id so the cascade can keep shadow styles inside their tree.
fn attach_declarative_shadow_roots(doc: &mut Document) {
    let templates: Vec<NodeId> = (0..doc.nodes.len())
        .filter(|&id| {
            doc.tag_name(id).is_some_and(|t| t.eq_ignore_ascii_case("template"))
                && doc
                    .attr(id, "shadowrootmode")
                    .or_else(|| doc.attr(id, "shadowroot"))
                    .is_some_and(|m| m.eq_ignore_ascii_case("open") || m.eq_ignore_ascii_case("closed"))
        })
        .collect();
    // Innermost first, so an outer tree carries already-flattened hosts.
    for (index, &template) in templates.iter().enumerate().rev() {
        let Some(host) = doc.nodes[template].parent else { continue };
        if doc.attr(host, SHADOW_HOST_ATTR).is_some() {
            continue; // only the first shadow root of a host is used
        }
        let scope = (index + 1).to_string();
        let shadow_children = std::mem::take(&mut doc.nodes[template].children);
        let light_children: Vec<NodeId> = doc.nodes[host]
            .children
            .iter()
            .copied()
            .filter(|&c| c != template)
            .collect();
        doc.nodes[template].parent = None;
        doc.nodes[host].attrs.push((SHADOW_HOST_ATTR.into(), scope.clone()));

        // Tag shadow elements (those not already in an inner tree).
        let mut stack = shadow_children.clone();
        let mut slots = Vec::new();
        while let Some(id) = stack.pop() {
            if !matches!(doc.nodes[id].kind, NodeKind::Element { .. }) {
                continue;
            }
            if doc.attr(id, SHADOW_SCOPE_ATTR).is_some() {
                continue;
            }
            doc.nodes[id].attrs.push((SHADOW_SCOPE_ATTR.into(), scope.clone()));
            if doc.tag_name(id).is_some_and(|t| t.eq_ignore_ascii_case("slot")) {
                slots.push(id);
            }
            stack.extend(doc.nodes[id].children.iter().copied());
        }

        // Distribute light children to slots by name (first matching slot wins).
        let mut assigned: Vec<(NodeId, Vec<NodeId>)> = slots.iter().map(|&s| (s, Vec::new())).collect();
        for &child in &light_children {
            let name = match doc.nodes[child].kind {
                NodeKind::Element { .. } => doc.attr(child, "slot").unwrap_or("").to_string(),
                NodeKind::Text(ref t) if t.trim().is_empty() => continue,
                NodeKind::Text(_) => String::new(),
                _ => continue,
            };
            if let Some((_, nodes)) = assigned
                .iter_mut()
                .find(|(slot, _)| doc.attr(*slot, "name").unwrap_or("") == name)
            {
                nodes.push(child);
            } else {
                doc.nodes[child].parent = None; // unassigned: not rendered
            }
        }
        for (slot, nodes) in assigned {
            if nodes.is_empty() {
                continue; // keep the slot's fallback content
            }
            for &old in &doc.nodes[slot].children.clone() {
                doc.nodes[old].parent = None;
            }
            doc.nodes[slot].children.clear();
            for node in nodes {
                if matches!(doc.nodes[node].kind, NodeKind::Element { .. }) {
                    doc.nodes[node].attrs.push((SHADOW_SLOTTED_ATTR.into(), scope.clone()));
                }
                doc.nodes[node].parent = Some(slot);
                doc.nodes[slot].children.push(node);
            }
        }
        for &child in &shadow_children {
            doc.nodes[child].parent = Some(host);
        }
        doc.nodes[host].children = shadow_children;
    }
}

/// Serialize a node and its descendants as HTML-like markup.
pub fn serialize(doc: &Document, node: NodeId) -> String {
    let Some(n) = doc.nodes.get(node) else {
        return String::new();
    };
    match &n.kind {
        NodeKind::Document => n.children.iter().map(|&id| serialize(doc, id)).collect(),
        NodeKind::Text(text) => escape_text(text),
        NodeKind::Comment(text) => format!("<!--{}-->", text),
        NodeKind::Element { tag } => {
            let mut out = String::new();
            out.push('<');
            out.push_str(tag);
            for (key, value) in &n.attrs {
                out.push(' ');
                out.push_str(key);
                out.push_str("=\"");
                out.push_str(&escape_attr(value));
                out.push('"');
            }
            out.push('>');
            for &child in &n.children {
                out.push_str(&serialize(doc, child));
            }
            if !VOID_ELEMENTS.contains(&tag.as_str()) {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            out
        }
    }
}

fn current_parent(stack: &[NodeId], body: NodeId) -> NodeId {
    stack.last().copied().unwrap_or(body)
}

fn append_parser_text(doc: &mut Document, stack: &[NodeId], body: NodeId, text: &str) {
    if text.bytes().any(|byte| !byte.is_ascii_whitespace()) {
        if let Some(table) = table_foster_parent(stack, doc) {
            let id = doc.create(NodeKind::Text(text.to_string()), Vec::new());
            if insert_before_table(doc, table, id) {
                return;
            }
        }
    }
    append_text(doc, current_parent(stack, body), text);
}

fn table_foster_parent(stack: &[NodeId], doc: &Document) -> Option<NodeId> {
    let table_index = stack
        .iter()
        .rposition(|&id| doc.tag_name(id) == Some("table"))?;
    if stack[table_index + 1..]
        .iter()
        .any(|&id| !matches!(doc.tag_name(id), Some("tbody" | "tfoot" | "thead" | "tr")))
    {
        return None;
    }
    Some(stack[table_index])
}

fn should_foster_table_element(tag: &str, attrs: &[(String, String)]) -> bool {
    if matches!(
        tag,
        "caption"
            | "col"
            | "colgroup"
            | "tbody"
            | "tfoot"
            | "thead"
            | "tr"
            | "td"
            | "th"
            | "style"
            | "script"
            | "template"
            | "form"
            | "table"
    ) {
        return false;
    }
    if tag == "input" {
        return !attrs
            .iter()
            .any(|(name, value)| name == "type" && value.eq_ignore_ascii_case("hidden"));
    }
    true
}

fn insert_before_table(doc: &mut Document, table: NodeId, node: NodeId) -> bool {
    let Some(parent) = doc.nodes.get(table).and_then(|table| table.parent) else {
        return false;
    };
    let Some(position) = doc
        .nodes
        .get(parent)
        .and_then(|parent| parent.children.iter().position(|&child| child == table))
    else {
        return false;
    };
    let Some(node_ref) = doc.nodes.get_mut(node) else {
        return false;
    };
    node_ref.parent = Some(parent);
    doc.nodes[parent].children.insert(position, node);
    true
}

fn prepare_table_start(stack: &mut Vec<NodeId>, doc: &mut Document, incoming: &str) {
    let Some(table_index) = stack
        .iter()
        .rposition(|&id| doc.tag_name(id) == Some("table"))
    else {
        return;
    };

    if matches!(incoming, "thead" | "tbody" | "tfoot") {
        // A section starts directly under its nearest table. This also closes
        // an unfinished row/cell and avoids adding a second implicit section.
        stack.truncate(table_index + 1);
        return;
    }

    if incoming == "tr" {
        if let Some(section_index) = stack[table_index + 1..]
            .iter()
            .rposition(|&id| matches!(doc.tag_name(id), Some("thead" | "tbody" | "tfoot")))
        {
            stack.truncate(table_index + 1 + section_index + 1);
        } else {
            stack.truncate(table_index + 1);
            let tbody = doc.create(
                NodeKind::Element {
                    tag: "tbody".into(),
                },
                Vec::new(),
            );
            doc.append(stack[table_index], tbody);
            stack.push(tbody);
        }
        return;
    }

    if matches!(incoming, "td" | "th") {
        let row_index = stack[table_index + 1..]
            .iter()
            .rposition(|&id| doc.tag_name(id) == Some("tr"));
        if let Some(row_index) = row_index {
            stack.truncate(table_index + 1 + row_index + 1);
            return;
        }

        stack.truncate(table_index + 1);
        let section = doc.create(
            NodeKind::Element {
                tag: "tbody".into(),
            },
            Vec::new(),
        );
        doc.append(stack[table_index], section);
        stack.push(section);
        let row = doc.create(NodeKind::Element { tag: "tr".into() }, Vec::new());
        doc.append(section, row);
        stack.push(row);
    }
}

fn close_table(stack: &mut Vec<NodeId>, doc: &Document) {
    if let Some(index) = stack
        .iter()
        .rposition(|&id| doc.tag_name(id) == Some("table"))
    {
        stack.truncate(index);
    }
}

fn close_implied_end_tags(stack: &mut Vec<NodeId>, doc: &Document, incoming: &str) {
    if incoming == "p" || BLOCK_ELEMENTS.contains(&incoming) {
        truncate_at_open_tag(stack, doc, "p");
    }
    if incoming == "li" {
        truncate_at_scoped_tag(stack, doc, "li", &["ol", "ul"]);
    }
    if incoming == "option" {
        truncate_at_scoped_tag(stack, doc, "option", &["select", "optgroup"]);
    } else if incoming == "optgroup" {
        truncate_at_scoped_tag(stack, doc, "option", &["select", "optgroup"]);
        truncate_at_scoped_tag(stack, doc, "optgroup", &["select"]);
    }
    if matches!(incoming, "dt" | "dd") {
        truncate_at_scoped_tag(stack, doc, incoming, &["dl"]);
        truncate_at_scoped_tag(
            stack,
            doc,
            if incoming == "dt" { "dd" } else { "dt" },
            &["dl"],
        );
    }
    if matches!(incoming, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
        if let Some(index) = stack.iter().rposition(|&id| {
            matches!(
                doc.tag_name(id),
                Some("h1" | "h2" | "h3" | "h4" | "h5" | "h6")
            )
        }) {
            stack.truncate(index);
        }
    }
}

fn truncate_at_open_tag(stack: &mut Vec<NodeId>, doc: &Document, tag: &str) {
    if let Some(index) = stack.iter().rposition(|&id| doc.tag_name(id) == Some(tag)) {
        stack.truncate(index);
    }
}

fn truncate_at_scoped_tag(stack: &mut Vec<NodeId>, doc: &Document, tag: &str, scopes: &[&str]) {
    let Some(scope_index) = stack
        .iter()
        .rposition(|&id| doc.tag_name(id).is_some_and(|name| scopes.contains(&name)))
    else {
        return;
    };
    if let Some(index) = stack[scope_index + 1..]
        .iter()
        .rposition(|&id| doc.tag_name(id) == Some(tag))
    {
        stack.truncate(scope_index + 1 + index);
    }
}

fn append_text(doc: &mut Document, parent: NodeId, text: &str) {
    if text.is_empty() {
        return;
    }
    let id = doc.create(NodeKind::Text(text.to_string()), Vec::new());
    doc.append(parent, id);
}

/// A source `<html>`/`<body>` start tag adds its attributes to the implied
/// element unless that element already has an attribute of the same name.
fn merge_missing_attrs(doc: &mut Document, id: NodeId, attrs: Vec<(String, String)>) {
    let node = &mut doc.nodes[id];
    for (name, value) in attrs {
        if !node.attrs.iter().any(|(existing, _)| existing == &name) {
            node.attrs.push((name, value));
        }
    }
}

fn parse_attributes(input: &str, mut p: usize) -> (Vec<(String, String)>, usize, bool) {
    let bytes = input.as_bytes();
    let mut attrs = Vec::new();
    let mut self_closing = false;
    while p < input.len() {
        while p < input.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        if p >= input.len() {
            break;
        }
        if bytes[p] == b'>' {
            p += 1;
            break;
        }
        if bytes[p] == b'/' && bytes.get(p + 1) == Some(&b'>') {
            self_closing = true;
            p += 2;
            break;
        }
        let start = p;
        while p < input.len() && is_name_byte(bytes[p]) {
            p += 1;
        }
        if start == p {
            p += 1;
            continue;
        }
        let name = input[start..p].to_ascii_lowercase();
        while p < input.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        let mut value = String::new();
        if bytes.get(p) == Some(&b'=') {
            p += 1;
            while p < input.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if let Some(&quote @ (b'\'' | b'"')) = bytes.get(p) {
                p += 1;
                let begin = p;
                while p < input.len() && bytes[p] != quote {
                    p += 1;
                }
                value = decode_attribute_entities(&input[begin..p]);
                if p < input.len() {
                    p += 1;
                }
            } else {
                let begin = p;
                while p < input.len() && !bytes[p].is_ascii_whitespace() && bytes[p] != b'>' {
                    p += 1;
                }
                value = decode_attribute_entities(&input[begin..p]);
            }
        }
        if !attrs.iter().any(|(key, _)| key == &name) {
            attrs.push((name, value));
        }
    }
    (attrs, p, self_closing)
}

fn find_end_tag(input: &str, from: usize, tag: &str) -> Option<usize> {
    let mut p = from;
    while let Some(n) = input[p..].find("</") {
        let at = p + n;
        let mut q = at + 2;
        while q < input.len() && is_name_byte(input.as_bytes()[q]) {
            q += 1;
        }
        if input[at + 2..q].eq_ignore_ascii_case(tag)
            && input.as_bytes().get(q).map_or(true, |b| !is_name_byte(*b))
        {
            return Some(at);
        }
        p = at + 2;
    }
    None
}

fn starts_with_ci(input: &str, at: usize, needle: &str) -> bool {
    input
        .get(at..at.saturating_add(needle.len()))
        .map_or(false, |s| s.eq_ignore_ascii_case(needle))
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':')
}

fn skip_initial_line_feed(input: &str, pos: usize) -> usize {
    let Some(rest) = input.get(pos..) else {
        return pos;
    };
    if rest.starts_with("\r\n") {
        pos + 2
    } else if rest.starts_with('\n') || rest.starts_with('\r') {
        pos + 1
    } else {
        pos
    }
}

fn decode_text_entities(input: &str) -> String {
    htmlize::unescape(input).into_owned()
}

fn decode_attribute_entities(input: &str) -> String {
    htmlize::unescape_attribute(input).into_owned()
}

fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn escape_attr(s: &str) -> String {
    escape_text(s).replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NodeKind;

    fn assert_single_shell(d: &Document) -> (NodeId, NodeId, NodeId) {
        let html = d.elements_by_tag("html");
        let head = d.elements_by_tag("head");
        let body = d.elements_by_tag("body");
        assert_eq!(html.len(), 1);
        assert_eq!(head.len(), 1);
        assert_eq!(body.len(), 1);
        let (html, head, body) = (html[0], head[0], body[0]);
        assert_eq!(d.nodes[html].parent, Some(d.root));
        assert_eq!(d.nodes[html].children, vec![head, body]);
        assert_eq!(d.nodes[head].parent, Some(html));
        assert_eq!(d.nodes[body].parent, Some(html));
        (html, head, body)
    }

    #[test]
    fn declarative_shadow_root_flattens_with_slots() {
        let doc = parse(
            r#"<x-card><template shadowrootmode="open"><style>p{color:red}</style><div class="frame"><slot name="title"></slot><slot>fallback</slot></div><slot name="hidden-panel"></slot></template><h2 slot="title">T</h2><p>body</p><span slot="nowhere">gone</span></x-card>"#,
        );
        let host = doc.elements_by_tag("x-card")[0];
        assert!(doc.attr(host, SHADOW_HOST_ATTR).is_some());
        let frame = doc.elements_by_tag("div")[0];
        assert_eq!(doc.nodes[frame].parent, Some(host));
        let text = doc.text_content(host);
        assert!(text.contains('T') && text.contains("body"), "{text}");
        assert!(!text.contains("gone") && !text.contains("fallback"), "{text}");
        let h2 = doc.elements_by_tag("h2")[0];
        assert!(doc.attr(h2, SHADOW_SLOTTED_ATTR).is_some());
        assert!(doc.attr(frame, SHADOW_SCOPE_ATTR).is_some());
    }

    #[test]
    fn explicit_html_keeps_content_inside_the_single_body() {
        let d = parse("<html><div id='x'>content</div></html>");
        let (_, _, body) = assert_single_shell(&d);
        let div = d.elements_by_tag("div")[0];
        assert_eq!(d.nodes[div].parent, Some(body));
        assert_eq!(d.text_content(body), "content");
    }

    #[test]
    fn omitted_containers_keep_title_in_head_and_body_content_in_body() {
        let d = parse("<title>T</title><p>P</p>");
        let (_, head, body) = assert_single_shell(&d);
        let title = d.elements_by_tag("title")[0];
        let paragraph = d.elements_by_tag("p")[0];
        assert_eq!(d.nodes[title].parent, Some(head));
        assert_eq!(d.nodes[paragraph].parent, Some(body));
    }

    #[test]
    fn head_script_stays_in_head_and_following_content_moves_to_body() {
        let d = parse("<html><head><script>let x = 1;</script></head><p>P</p></html>");
        let (_, head, body) = assert_single_shell(&d);
        let script = d.elements_by_tag("script")[0];
        let paragraph = d.elements_by_tag("p")[0];
        assert_eq!(d.nodes[script].parent, Some(head));
        assert_eq!(d.nodes[paragraph].parent, Some(body));
    }

    #[test]
    fn non_whitespace_text_after_html_start_is_body_content() {
        let d = parse("<html>text<p>P</p></html>");
        let (_, _, body) = assert_single_shell(&d);
        let text = d
            .nodes
            .iter()
            .enumerate()
            .find_map(|(id, node)| match &node.kind {
                NodeKind::Text(value) if value == "text" => Some(id),
                _ => None,
            })
            .expect("body text node");
        let paragraph = d.elements_by_tag("p")[0];
        assert_eq!(d.nodes[text].parent, Some(body));
        assert_eq!(d.nodes[paragraph].parent, Some(body));
    }

    #[test]
    fn explicit_head_and_body_reuse_the_synthetic_elements() {
        let d = parse("<html><head><meta charset='utf-8'></head><body><p>P</p></body></html>");
        let (_, head, body) = assert_single_shell(&d);
        let meta = d.elements_by_tag("meta")[0];
        let paragraph = d.elements_by_tag("p")[0];
        assert_eq!(d.nodes[meta].parent, Some(head));
        assert_eq!(d.nodes[paragraph].parent, Some(body));
    }

    #[test]
    fn trailing_content_after_html_end_tag_is_appended_to_body() {
        let d = parse("<html><head></head></html>after");
        let (_, _, body) = assert_single_shell(&d);
        let trailing = d
            .nodes
            .iter()
            .enumerate()
            .find_map(|(id, node)| match &node.kind {
                NodeKind::Text(value) if value == "after" => Some(id),
                _ => None,
            })
            .expect("trailing body text node");
        assert_eq!(d.nodes[trailing].parent, Some(body));
    }

    #[test]
    fn containers_and_malformed_markup() {
        let d = parse("<p>one<b>two</p>tail");
        let p = d.elements_by_tag("p")[0];
        assert_eq!(d.text_content(p), "onetwo");
        assert_eq!(d.text_content(d.root), "onetwotail");
        assert_eq!(d.elements_by_tag("html").len(), 1);
        assert_eq!(d.elements_by_tag("head").len(), 1);
        assert_eq!(d.elements_by_tag("body").len(), 1);
    }

    #[test]
    fn void_attrs_entities_and_duplicate_first_wins() {
        let d = parse(r#"<IMG SRC='a&amp;b' disabled src=x><br> &lt;x&gt;"#);
        let img = d.elements_by_tag("img")[0];
        assert_eq!(d.attr(img, "src"), Some("a&b"));
        assert_eq!(d.attr(img, "disabled"), Some(""));
        assert_eq!(
            d.text_content(d.root),
            " &lt;x&gt;".replace("&lt;", "<").replace("&gt;", ">")
        );
    }

    #[test]
    fn html5_named_and_numeric_character_references_decode_in_text() {
        let d = parse("<p>&copy; &eacute; &NotEqualTilde; &#x1f642; &copy today &amp</p>");
        let paragraph = d.elements_by_tag("p")[0];
        assert_eq!(d.text_content(paragraph), "© é ≂̸ 🙂 © today &");
    }

    #[test]
    fn attribute_character_references_observe_ambiguous_ampersand_rules() {
        let d = parse("<a href='?x=&copy=2' title='&copy; &copy 2 &notin=3'></a>");
        let anchor = d.elements_by_tag("a")[0];
        assert_eq!(d.attr(anchor, "href"), Some("?x=&copy=2"));
        assert_eq!(d.attr(anchor, "title"), Some("© © 2 &notin=3"));
    }

    #[test]
    fn raw_text_is_not_parsed_as_markup() {
        let d = parse("<style>.x{content:'<b>'}</style><script>if (a < b) x++;</script><title>A &amp; B</title>");
        assert_eq!(
            d.text_content(d.elements_by_tag("style")[0]),
            ".x{content:'<b>'}"
        );
        assert_eq!(
            d.text_content(d.elements_by_tag("script")[0]),
            "if (a < b) x++;"
        );
        assert_eq!(d.text_content(d.elements_by_tag("title")[0]), "A & B");
    }

    #[test]
    fn incomplete_comment_and_doctype_are_safe() {
        let d = parse("<!doctype html><!-- unfinished");
        assert!(d
            .nodes
            .iter()
            .any(|n| matches!(n.kind, NodeKind::Comment(_))));
    }

    #[test]
    fn omitted_end_tags_recover_common_tree_shapes() {
        let d = parse("<p>one<p>two<div>three</div><p>four<h1>first<h2>second</h2><h3>third</h3>");
        let paragraphs = d.elements_by_tag("p");
        let headings = ["h1", "h2", "h3"]
            .into_iter()
            .flat_map(|tag| d.elements_by_tag(tag))
            .collect::<Vec<_>>();
        let body = d.elements_by_tag("body")[0];
        assert_eq!(paragraphs.len(), 3);
        assert!(paragraphs
            .iter()
            .all(|&id| d.nodes[id].parent == Some(body)));
        assert_eq!(headings.len(), 3);
        assert!(headings.iter().all(|&id| d.nodes[id].parent == Some(body)));
        assert_eq!(d.text_content(d.root), "onetwothreefourfirstsecondthird");

        let lists = parse("<ul><li>outer<ul><li>inner</li></ul>after<li>second</ul>");
        let outer_list = lists.elements_by_tag("ul")[0];
        let inner_list = lists.elements_by_tag("ul")[1];
        let items = lists.elements_by_tag("li");
        assert_eq!(items.len(), 3);
        assert_eq!(lists.nodes[items[0]].parent, Some(outer_list));
        assert_eq!(lists.nodes[items[1]].parent, Some(inner_list));
        assert_eq!(lists.nodes[items[2]].parent, Some(outer_list));
        assert_eq!(lists.text_content(lists.root), "outerinneraftersecond");
        assert_eq!(lists.text_content(items[0]), "outerinnerafter");
        assert_eq!(lists.text_content(items[1]), "inner");
        assert_eq!(lists.text_content(items[2]), "second");
    }

    #[test]
    fn html_line_endings_normalize_in_text_and_attributes() {
        let d = parse("<p title=\"a\rb\r\nc\">a\rb\r\nc</p>");
        let paragraph = d.elements_by_tag("p")[0];
        assert_eq!(d.attr(paragraph, "title"), Some("a\nb\nc"));
        assert_eq!(d.text_content(paragraph), "a\nb\nc");
    }

    #[test]
    fn omitted_option_end_tags_create_sibling_options() {
        let d = parse(
            "<select><option value=a>One<option value=b>Two<optgroup><option>Three<option>Four</select>",
        );
        let select = d.elements_by_tag("select")[0];
        let options = d.elements_by_tag("option");
        assert_eq!(options.len(), 4);
        assert_eq!(d.nodes[options[0]].parent, Some(select));
        assert_eq!(d.nodes[options[1]].parent, Some(select));
        let group = d.elements_by_tag("optgroup")[0];
        assert_eq!(d.nodes[options[2]].parent, Some(group));
        assert_eq!(d.nodes[options[3]].parent, Some(group));
        assert_eq!(d.text_content(select), "OneTwoThreeFour");
    }

    #[test]
    fn html_and_body_start_tags_keep_their_attributes() {
        let d = parse(r#"<!DOCTYPE html><html lang="en" class="js"><head><title>t</title></head><body class="rustdoc mod" data-x="1"><p>hi</p></body></html>"#);
        let html = d.elements_by_tag("html")[0];
        let body = d.elements_by_tag("body")[0];
        assert_eq!(d.attr(html, "lang"), Some("en"));
        assert_eq!(d.attr(html, "class"), Some("js"));
        assert_eq!(d.attr(body, "class"), Some("rustdoc mod"));
        assert_eq!(d.attr(body, "data-x"), Some("1"));
    }

    #[test]
    fn body_noscript_content_is_raw_text_not_executable_markup() {
        let d = parse(
            "<noscript><script>document.body.setAttribute('bad','yes')</script><b>fallback</b></noscript>",
        );
        assert!(d.elements_by_tag("script").is_empty());
        assert!(d.elements_by_tag("b").is_empty());
        let noscript = d.elements_by_tag("noscript")[0];
        assert_eq!(
            d.text_content(noscript),
            "<script>document.body.setAttribute('bad','yes')</script><b>fallback</b>"
        );
    }

    #[test]
    fn table_rows_get_an_implied_tbody() {
        let d = parse("<table><tr><td>one<td>two</table>");
        let table = d.elements_by_tag("table")[0];
        let tbody = d.elements_by_tag("tbody")[0];
        let row = d.elements_by_tag("tr")[0];
        let cells = d.elements_by_tag("td");
        assert_eq!(d.nodes[tbody].parent, Some(table));
        assert_eq!(d.nodes[row].parent, Some(tbody));
        assert!(cells.iter().all(|&id| d.nodes[id].parent == Some(row)));
        assert_eq!(d.text_content(table), "onetwo");
    }

    #[test]
    fn table_foster_parenting_moves_stray_content_before_the_table() {
        let d =
            parse("<div>before<table>orphan<div>block</div><tr><td>x</td></tr></table>after</div>");
        let divs = d.elements_by_tag("div");
        let (container, fostered) = (divs[0], divs[1]);
        let table = d.elements_by_tag("table")[0];
        assert_eq!(d.nodes[fostered].parent, Some(container));
        let children = &d.nodes[container].children;
        let fostered_position = children.iter().position(|&id| id == fostered).unwrap();
        let table_position = children.iter().position(|&id| id == table).unwrap();
        assert!(fostered_position < table_position);
        assert!(children
            .iter()
            .any(|&id| { matches!(&d.nodes[id].kind, NodeKind::Text(text) if text == "orphan") }));
        assert_eq!(d.text_content(fostered), "block");
        assert_eq!(d.text_content(table), "x");
        assert_eq!(d.text_content(container), "beforeorphanblockxafter");

        let whitespace = parse("<table> \n<tr><td>x</td></tr></table>");
        let table = whitespace.elements_by_tag("table")[0];
        assert!(whitespace.nodes[table].children.iter().any(|&id| {
            matches!(&whitespace.nodes[id].kind, NodeKind::Text(text) if text == " \n")
        }));
    }

    #[test]
    fn table_omitted_row_and_cell_end_tags_preserve_text_order() {
        let d = parse("<table><tr><th>A<th>B<tr><td>C<td>D</table>after");
        let rows = d.elements_by_tag("tr");
        let cells = d
            .elements_by_tag("th")
            .into_iter()
            .chain(d.elements_by_tag("td"))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 2);
        assert!(cells.iter().all(|&cell| {
            d.nodes[cell]
                .parent
                .is_some_and(|parent| d.tag_name(parent) == Some("tr"))
        }));
        assert_eq!(d.text_content(d.elements_by_tag("table")[0]), "ABCD");
        assert_eq!(d.text_content(d.root), "ABCDafter");
    }

    #[test]
    fn preformatted_elements_drop_one_initial_line_feed() {
        let d = parse(
            "<pre>\nfirst</pre><pre>\r\nsecond</pre><pre>\rthird</pre><pre> \nfourth</pre><textarea>\nvalue</textarea><listing>\nlegacy</listing>",
        );
        let pre = d.elements_by_tag("pre");
        assert_eq!(d.text_content(pre[0]), "first");
        assert_eq!(d.text_content(pre[1]), "second");
        assert_eq!(d.text_content(pre[2]), "third");
        assert_eq!(d.text_content(pre[3]), " \nfourth");
        assert_eq!(d.text_content(d.elements_by_tag("textarea")[0]), "value");
        assert_eq!(d.text_content(d.elements_by_tag("listing")[0]), "legacy");
    }

    #[test]
    fn explicit_table_sections_are_not_duplicated() {
        let d = parse(
            "<table><thead><tr><th>H</thead><tbody><tr><td>B</tbody><tfoot><tr><td>F</tfoot></table>",
        );
        assert_eq!(d.elements_by_tag("thead").len(), 1);
        assert_eq!(d.elements_by_tag("tbody").len(), 1);
        assert_eq!(d.elements_by_tag("tfoot").len(), 1);
        let table = d.elements_by_tag("table")[0];
        assert!(d.nodes[table]
            .children
            .iter()
            .all(|&id| { matches!(d.tag_name(id), Some("thead" | "tbody" | "tfoot")) }));
        assert_eq!(d.text_content(table), "HBF");
    }

    #[test]
    fn table_close_does_not_corrupt_outer_stack() {
        let d = parse("<div>before<table><tr><td>inside</table>after</div>");
        let div = d.elements_by_tag("div")[0];
        let table = d.elements_by_tag("table")[0];
        assert_eq!(d.nodes[table].parent, Some(div));
        assert_eq!(d.text_content(div), "beforeinsideafter");
        assert_eq!(d.text_content(d.root), "beforeinsideafter");
    }

    #[test]
    fn malformed_nested_tables_close_nearest_table_only() {
        let d = parse("<table><tr><td>outer<table><tr><td>inner</table>tail</table>done");
        let tables = d.elements_by_tag("table");
        assert_eq!(tables.len(), 2);
        let nested_parent = d.nodes[tables[1]].parent.expect("nested table parent");
        assert_eq!(d.tag_name(nested_parent), Some("td"));
        assert_eq!(
            d.nodes[nested_parent].parent.map(|id| d.tag_name(id)),
            Some(Some("tr"))
        );
        assert_eq!(d.text_content(tables[0]), "outerinnertail");
        assert_eq!(d.text_content(d.root), "outerinnertaildone");
    }
}
