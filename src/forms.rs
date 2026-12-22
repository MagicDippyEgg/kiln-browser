//! Safe, deliberately small native form support.
//!
//! The helpers operate on the renderer's immutable DOM model. Form ownership
//! supports ancestor forms and the bounded explicit `form=` association model.

use crate::model::{Document, NodeId, NodeKind};
use url::Url;

/// Maximum number of name/value pairs accepted from one form submission.
pub const MAX_FORM_PAIRS: usize = 128;
/// Maximum serialized target URL size in bytes.
pub const MAX_FORM_URL_BYTES: usize = 8 * 1024;
/// Maximum query-string size in bytes (excluding the leading `?`).
pub const MAX_FORM_QUERY_BYTES: usize = 4 * 1024;
/// Maximum URL-encoded POST body size.
pub const MAX_FORM_BODY_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormMethod {
    Get,
    Post,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormSubmission {
    pub method: FormMethod,
    pub target: Url,
    /// UTF-8 `application/x-www-form-urlencoded` body; empty for GET.
    pub body: String,
}

/// Find the nearest ancestor `<form>` for a node, including the node itself.
///
/// Malformed parent links and parent cycles are handled safely by bounding the
/// walk to the number of nodes in the document.
pub fn nearest_form_owner(document: &Document, node: NodeId) -> Option<NodeId> {
    let mut current = Some(node);
    for _ in 0..=document.nodes.len() {
        let id = current?;
        let item = document.nodes.get(id)?;
        if matches!(&item.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("form")) {
            return Some(id);
        }
        current = item.parent;
    }
    None
}

/// Alias with the shorter name useful to callers handling a control.
pub fn form_owner(document: &Document, node: NodeId) -> Option<NodeId> {
    if !is_form_associated_tag(document.tag_name(node)) {
        return nearest_form_owner(document, node);
    }
    form_owner_map(document).get(node).copied().flatten()
}

/// Return the form owner for every connected node, respecting explicit `form=`
/// association on listed form-associated elements.
pub fn form_owner_map(document: &Document) -> Vec<Option<NodeId>> {
    let order = tree_ordered_node_ids(document);
    let mut first_id = std::collections::HashMap::<String, NodeId>::new();
    for &id in &order {
        if document.tag_name(id).is_some() {
            if let Some(value) = document.attr(id, "id") {
                first_id.entry(value.to_string()).or_insert(id);
            }
        }
    }

    let mut owners = vec![None; document.nodes.len()];
    for id in order {
        let Some(node) = document.nodes.get(id) else {
            continue;
        };
        let tag = document.tag_name(id);
        if tag.is_some_and(|tag| tag.eq_ignore_ascii_case("form")) {
            owners[id] = Some(id);
            continue;
        }
        let inherited = node
            .parent
            .and_then(|parent| owners.get(parent).copied().flatten());
        if is_form_associated_tag(tag) {
            if let Some(form_id) = document.attr(id, "form") {
                owners[id] = first_id.get(form_id).copied().filter(|&target| {
                    document
                        .tag_name(target)
                        .is_some_and(|name| name.eq_ignore_ascii_case("form"))
                });
                continue;
            }
        }
        owners[id] = inherited;
    }
    owners
}

/// Return listed form-associated elements owned by `form` in document tree order.
pub fn controls_owned_by(document: &Document, form: NodeId) -> Vec<NodeId> {
    if !document
        .tag_name(form)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("form"))
    {
        return Vec::new();
    }
    let owners = form_owner_map(document);
    tree_ordered_node_ids(document)
        .into_iter()
        .filter(|&id| is_form_associated_tag(document.tag_name(id)))
        .filter(|&id| owners.get(id).copied().flatten() == Some(form))
        .collect()
}

fn is_form_associated_tag(tag: Option<&str>) -> bool {
    tag.is_some_and(|tag| {
        [
            "button", "fieldset", "input", "object", "output", "select", "textarea",
        ]
        .iter()
        .any(|supported| tag.eq_ignore_ascii_case(supported))
    })
}

fn tree_ordered_node_ids(document: &Document) -> Vec<NodeId> {
    let mut result = Vec::with_capacity(document.nodes.len());
    let mut visited = vec![false; document.nodes.len()];
    let mut stack = vec![document.root];
    while let Some(id) = stack.pop() {
        if id >= document.nodes.len() || visited[id] {
            continue;
        }
        visited[id] = true;
        result.push(id);
        for &child in document.nodes[id].children.iter().rev() {
            stack.push(child);
        }
    }
    result
}

/// Return an input type, applying HTML's text-state fallback to unknown values.
pub fn normalized_input_type(document: &Document, id: NodeId) -> String {
    let kind = document
        .attr(id, "type")
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();
    match kind.as_str() {
        "hidden" | "text" | "search" | "tel" | "url" | "email" | "password" | "date" | "month"
        | "week" | "time" | "datetime-local" | "number" | "checkbox" | "radio" | "file"
        | "submit" | "image" | "reset" | "button" | "color" | "range" => kind,
        _ => "text".into(),
    }
}

/// Return successful `(name, value)` pairs in DOM tree order.
///
/// Only controls owned by `form` are considered. `submitter` is included only
/// when it is a submit-capable control belonging to that same form. A missing
/// `submitter` means that no submit control contributes a pair.
pub fn successful_control_entries(
    document: &Document,
    form: NodeId,
    submitter: Option<NodeId>,
) -> Result<Vec<(String, String)>, String> {
    if !matches!(document.tag_name(form), Some(tag) if tag.eq_ignore_ascii_case("form")) {
        return Err("form owner is not a <form> element".into());
    }

    let mut pairs = Vec::new();
    for id in controls_owned_by(document, form) {
        let Some(tag) = document.tag_name(id) else {
            continue;
        };
        let tag_is_input = tag.eq_ignore_ascii_case("input");
        let tag_is_button = tag.eq_ignore_ascii_case("button");
        let tag_is_textarea = tag.eq_ignore_ascii_case("textarea");
        let tag_is_select = tag.eq_ignore_ascii_case("select");
        if !tag_is_input && !tag_is_button && !tag_is_textarea && !tag_is_select
            || document.is_disabled_form_control(id)
        {
            continue;
        }
        let Some(name) = document.attr(id, "name").filter(|name| !name.is_empty()) else {
            continue;
        };
        let kind = if tag_is_input {
            normalized_input_type(document, id)
        } else if tag_is_button {
            let kind = document
                .attr(id, "type")
                .unwrap_or("submit")
                .trim()
                .to_ascii_lowercase();
            if matches!(kind.as_str(), "submit" | "button" | "reset") {
                kind
            } else {
                "submit".into()
            }
        } else {
            tag.to_ascii_lowercase()
        };
        let is_submitter = submitter == Some(id);
        let include = if tag_is_button {
            (kind == "submit" || kind.is_empty()) && is_submitter
        } else if tag_is_textarea || tag_is_select {
            true
        } else {
            match kind.as_str() {
                "text" | "search" | "email" | "url" | "hidden" => true,
                "checkbox" | "radio" => document.attr(id, "checked").is_some(),
                "submit" => is_submitter,
                _ => false,
            }
        };
        if !include {
            continue;
        }
        if tag_is_select {
            for value in successful_select_values(document, id) {
                push_pair(&mut pairs, name, value)?;
            }
        } else {
            let value = if tag_is_textarea {
                normalize_line_breaks(&document.control_value(id))
            } else if (kind == "checkbox" || kind == "radio")
                && document.attr(id, "value").is_none()
            {
                "on".to_string()
            } else {
                document.attr(id, "value").unwrap_or("").to_string()
            };
            push_pair(&mut pairs, name, value)?;
        }
    }
    Ok(pairs)
}

fn push_pair(pairs: &mut Vec<(String, String)>, name: &str, value: String) -> Result<(), String> {
    if value.len() > crate::model::MAX_NATIVE_CONTROL_VALUE_BYTES {
        return Err("form control value exceeds the 4 KiB limit".into());
    }
    if pairs.len() >= MAX_FORM_PAIRS {
        return Err(format!("form submission exceeds {} pairs", MAX_FORM_PAIRS));
    }
    pairs.push((name.to_string(), value));
    Ok(())
}

fn successful_select_values(document: &Document, select: NodeId) -> Vec<String> {
    let options = document.option_nodes(select);
    if document.attr(select, "multiple").is_some() {
        return options
            .into_iter()
            .filter(|&option| {
                document.attr(option, "selected").is_some() && !option_is_disabled(document, option)
            })
            .map(|option| document.option_value(option))
            .collect();
    }

    let chosen = options
        .iter()
        .copied()
        .find(|&option| document.attr(option, "selected").is_some())
        .or_else(|| options.first().copied());
    chosen
        .filter(|&option| !option_is_disabled(document, option))
        .map(|option| vec![document.option_value(option)])
        .unwrap_or_default()
}

fn option_is_disabled(document: &Document, option: NodeId) -> bool {
    if document.attr(option, "disabled").is_some() {
        return true;
    }
    let mut parent = document.nodes.get(option).and_then(|node| node.parent);
    for _ in 0..=document.nodes.len() {
        let Some(id) = parent else {
            return false;
        };
        if document.tag_name(id) == Some("select") {
            return false;
        }
        if document.tag_name(id) == Some("optgroup") && document.attr(id, "disabled").is_some() {
            return true;
        }
        parent = document.nodes.get(id).and_then(|node| node.parent);
    }
    true
}

fn normalize_line_breaks(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

/// Resolve and construct a safe native GET form target.
///
/// `submitter` is the activated submit button/input, if any. The action is
/// resolved against `current_url`; an omitted action submits to the current
/// URL. The action's query is replaced by the serialized entries while its
/// fragment is retained.
#[cfg_attr(not(test), allow(dead_code))]
pub fn construct_get_target(
    document: &Document,
    form: NodeId,
    current_url: &Url,
    submitter: Option<NodeId>,
) -> Result<Url, String> {
    let method = document.attr(form, "method").unwrap_or("get");
    if !method.eq_ignore_ascii_case("get") {
        return Err(format!("unsupported form method: {method}"));
    }
    let action = document.attr(form, "action").unwrap_or("");
    let mut target = if action.is_empty() {
        current_url.clone()
    } else {
        current_url
            .join(action)
            .map_err(|e| format!("invalid form action: {e}"))?
    };
    validate_target(&target)?;
    let pairs = successful_control_entries(document, form, submitter)?;
    target.set_query(None);
    if !pairs.is_empty() {
        let mut query = target.query_pairs_mut();
        for (name, value) in pairs {
            query.append_pair(&name, &value);
        }
    }
    let query_len = target.query().map_or(0, str::len);
    if query_len > MAX_FORM_QUERY_BYTES {
        return Err(format!("form query exceeds {MAX_FORM_QUERY_BYTES} bytes"));
    }
    if target.as_str().len() > MAX_FORM_URL_BYTES {
        return Err(format!("form target exceeds {MAX_FORM_URL_BYTES} bytes"));
    }
    Ok(target)
}

/// Validate the subset of native controls implemented by Kiln before submission.
pub fn validate_form(document: &Document, form: NodeId) -> Result<(), String> {
    if document.tag_name(form) != Some("form") {
        return Err("form owner is not a <form> element".into());
    }
    let controls = controls_owned_by(document, form);
    for id in controls.iter().copied() {
        if document.is_disabled_form_control(id) {
            continue;
        }
        let Some(tag) = document.tag_name(id) else {
            continue;
        };
        let tag = tag.to_ascii_lowercase();
        if !matches!(tag.as_str(), "input" | "textarea" | "select") {
            continue;
        }
        let required = document.attr(id, "required").is_some();
        let kind = if tag == "input" {
            normalized_input_type(document, id)
        } else {
            tag
        };
        if document.attr(id, "readonly").is_some()
            && matches!(
                kind.as_str(),
                "text" | "search" | "email" | "url" | "textarea"
            )
        {
            continue;
        }
        let value = document.control_value(id);
        if required {
            let satisfied = match kind.as_str() {
                "checkbox" => document.attr(id, "checked").is_some(),
                "radio" => radio_group_is_checked(document, &controls, id),
                "select" => !successful_select_values(document, id)
                    .first()
                    .map_or(true, String::is_empty),
                "textarea" | "text" | "search" | "email" | "url" => !value.is_empty(),
                "hidden" | "submit" | "button" | "reset" | "image" | "color" | "range" => true,
                _ => return Err("a required form field uses an unsupported control type".into()),
            };
            if !satisfied {
                return Err("a required form field is empty".into());
            }
        }
        if !value.is_empty() {
            if kind == "email" && !valid_email(&value) {
                return Err("an email field has an invalid value".into());
            }
            if kind == "url" && !valid_web_url(&value) {
                return Err("a URL field has an invalid value".into());
            }
        }
    }
    Ok(())
}

/// Return controls that fail the implemented required/email/URL checks.
pub fn invalid_control_ids(document: &Document, form: NodeId) -> Vec<NodeId> {
    let mut invalid = Vec::new();
    if document.tag_name(form) != Some("form") {
        return invalid;
    }
    let controls = controls_owned_by(document, form);
    for id in controls.iter().copied() {
        if document.is_disabled_form_control(id) {
            continue;
        }
        let Some(tag) = document.tag_name(id) else {
            continue;
        };
        let tag = tag.to_ascii_lowercase();
        if !matches!(tag.as_str(), "input" | "textarea" | "select") {
            continue;
        }
        let kind = if tag == "input" {
            normalized_input_type(document, id)
        } else {
            tag
        };
        if document.attr(id, "readonly").is_some()
            && matches!(
                kind.as_str(),
                "text" | "search" | "email" | "url" | "textarea"
            )
        {
            continue;
        }
        let value = document.control_value(id);
        let required = document.attr(id, "required").is_some();
        let required_satisfied = match kind.as_str() {
            "checkbox" => document.attr(id, "checked").is_some(),
            "radio" => radio_group_is_checked(document, &controls, id),
            "select" => !successful_select_values(document, id)
                .first()
                .map_or(true, String::is_empty),
            "textarea" | "text" | "search" | "email" | "url" => !value.is_empty(),
            "hidden" | "submit" | "button" | "reset" | "image" | "color" | "range" => true,
            _ => !required,
        };
        if required && !required_satisfied
            || !value.is_empty()
                && (kind == "email" && !valid_email(&value)
                    || kind == "url" && !valid_web_url(&value))
        {
            invalid.push(id);
        }
    }
    invalid
}

/// Return the supported constraint-validity state for one input, select, or textarea.
/// `None` means the element is disabled, barred from validation, or outside this subset.
pub fn control_validity(document: &Document, id: NodeId) -> Option<bool> {
    let tag = document.tag_name(id)?;
    if !matches!(tag, "input" | "select" | "textarea") || document.is_disabled_form_control(id) {
        return None;
    }
    let kind = if tag == "input" {
        normalized_input_type(document, id)
    } else {
        tag.to_owned()
    };
    if matches!(
        kind.as_str(),
        "hidden" | "submit" | "image" | "reset" | "button"
    ) {
        return None;
    }
    if document.attr(id, "readonly").is_some()
        && matches!(
            kind.as_str(),
            "text"
                | "search"
                | "email"
                | "url"
                | "tel"
                | "password"
                | "number"
                | "date"
                | "month"
                | "week"
                | "time"
                | "datetime-local"
                | "textarea"
        )
    {
        return None;
    }

    let value = document.control_value(id);
    let required = document.attr(id, "required").is_some()
        && match tag {
            "select" | "textarea" => true,
            "input" => !matches!(
                kind.as_str(),
                "hidden" | "range" | "color" | "button" | "submit" | "reset" | "image"
            ),
            _ => false,
        };
    let required_satisfied = match kind.as_str() {
        "checkbox" => document.attr(id, "checked").is_some(),
        "radio" => radio_group_is_checked_for_control(document, id),
        "select" => successful_select_values(document, id)
            .iter()
            .any(|option_value| !option_value.is_empty()),
        "hidden" | "submit" | "button" | "reset" | "image" | "color" | "range" => true,
        _ => !value.is_empty(),
    };
    let invalid_value = !value.is_empty()
        && (kind == "email" && !valid_email(&value)
            || kind == "url" && !valid_web_url(&value)
            || kind == "number"
                && (!value.parse::<f64>().is_ok_and(f64::is_finite)
                    || number_range_state(document, id) == Some(false)));
    Some(!(required && !required_satisfied || invalid_value))
}

/// Return the supported numeric range state for bounded number inputs.
/// `None` means the input is excluded or lacks a finite value/range bound.
pub fn number_range_state(document: &Document, id: NodeId) -> Option<bool> {
    if document.tag_name(id) != Some("input")
        || normalized_input_type(document, id) != "number"
        || document.is_disabled_form_control(id)
        || document.attr(id, "readonly").is_some()
    {
        return None;
    }
    let min = document
        .attr(id, "min")
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite());
    let max = document
        .attr(id, "max")
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite());
    if min.is_none() && max.is_none() {
        return None;
    }
    let value = document.control_value(id).parse::<f64>().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some(
        min.map_or(true, |minimum| value >= minimum)
            && max.map_or(true, |maximum| value <= maximum),
    )
}

fn radio_group_is_checked_for_control(document: &Document, radio: NodeId) -> bool {
    let owners = form_owner_map(document);
    let owner = owners.get(radio).copied().flatten();
    let name = document.attr(radio, "name").unwrap_or("");
    owners.iter().enumerate().any(|(id, candidate_owner)| {
        document.tag_name(id) == Some("input")
            && normalized_input_type(document, id) == "radio"
            && *candidate_owner == owner
            && (name.is_empty() || document.attr(id, "name") == Some(name))
            && document.attr(id, "checked").is_some()
    })
}

fn radio_group_is_checked(document: &Document, controls: &[NodeId], radio: NodeId) -> bool {
    let name = document.attr(radio, "name").unwrap_or("");
    controls.iter().copied().any(|id| {
        document.tag_name(id) == Some("input")
            && normalized_input_type(document, id) == "radio"
            && (name.is_empty() || document.attr(id, "name") == Some(name))
            && document.attr(id, "checked").is_some()
    })
}

fn valid_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.contains('.')
        && !value.chars().any(char::is_whitespace)
        && !domain.contains('@')
}

fn valid_web_url(value: &str) -> bool {
    Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

/// Build a GET navigation or a bounded URL-encoded POST request using the
/// document URL as both the actual page URL and the relative-URL base.
#[cfg_attr(not(test), allow(dead_code))]
pub fn construct_submission(
    document: &Document,
    form: NodeId,
    current_url: &Url,
    submitter: Option<NodeId>,
) -> Result<FormSubmission, String> {
    construct_submission_with_base(document, form, current_url, current_url, submitter)
}

/// Build a submission, resolving a non-empty action against `document_base_url`.
/// An omitted or empty action still targets the actual `current_url`.
pub fn construct_submission_with_base(
    document: &Document,
    form: NodeId,
    current_url: &Url,
    document_base_url: &Url,
    submitter: Option<NodeId>,
) -> Result<FormSubmission, String> {
    if document.tag_name(form) != Some("form") {
        return Err("form owner is not a <form> element".into());
    }
    let owners = form_owner_map(document);
    let submitter = submitter.filter(|&id| owners.get(id).copied().flatten() == Some(form));
    let method = submitter
        .and_then(|id| document.attr(id, "formmethod"))
        .unwrap_or_else(|| document.attr(form, "method").unwrap_or("get"));
    let method = if method.eq_ignore_ascii_case("get") {
        FormMethod::Get
    } else if method.eq_ignore_ascii_case("post") {
        FormMethod::Post
    } else {
        return Err(format!("unsupported form method: {method}"));
    };
    let action = submitter
        .and_then(|id| document.attr(id, "formaction"))
        .unwrap_or_else(|| document.attr(form, "action").unwrap_or(""));
    let mut target = if action.is_empty() {
        current_url.clone()
    } else {
        document_base_url
            .join(action)
            .map_err(|error| format!("invalid form action: {error}"))?
    };
    validate_target(&target)?;
    let pairs = successful_control_entries(document, form, submitter)?;
    match method {
        FormMethod::Get => {
            target.set_query(None);
            if !pairs.is_empty() {
                let mut query = target.query_pairs_mut();
                for (name, value) in pairs {
                    query.append_pair(&name, &value);
                }
            }
            let query_len = target.query().map_or(0, str::len);
            if query_len > MAX_FORM_QUERY_BYTES {
                return Err(format!("form query exceeds {MAX_FORM_QUERY_BYTES} bytes"));
            }
            if target.as_str().len() > MAX_FORM_URL_BYTES {
                return Err(format!("form target exceeds {MAX_FORM_URL_BYTES} bytes"));
            }
            Ok(FormSubmission {
                method,
                target,
                body: String::new(),
            })
        }
        FormMethod::Post => {
            let enctype = submitter
                .and_then(|id| document.attr(id, "formenctype"))
                .unwrap_or_else(|| {
                    document
                        .attr(form, "enctype")
                        .unwrap_or("application/x-www-form-urlencoded")
                });
            if !enctype
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            {
                return Err(format!("unsupported form encoding: {enctype}"));
            }
            let body = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(
                    pairs
                        .iter()
                        .map(|(name, value)| (name.as_str(), value.as_str())),
                )
                .finish();
            if body.len() > MAX_FORM_BODY_BYTES {
                return Err(format!("form body exceeds {MAX_FORM_BODY_BYTES} bytes"));
            }
            if target.as_str().len() > MAX_FORM_URL_BYTES {
                return Err(format!("form target exceeds {MAX_FORM_URL_BYTES} bytes"));
            }
            Ok(FormSubmission {
                method,
                target,
                body,
            })
        }
    }
}

/// Alternate descriptive name for callers that prefer URL-oriented wording.
#[cfg_attr(not(test), allow(dead_code))]
pub fn construct_get_url(
    document: &Document,
    form: NodeId,
    current_url: &Url,
    submitter: Option<NodeId>,
) -> Result<Url, String> {
    construct_get_target(document, form, current_url, submitter)
}

fn validate_target(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!(
            "form target uses unsupported scheme: {}",
            url.scheme()
        ));
    }
    if url.username() != "" || url.password().is_some() {
        return Err("form target must not contain userinfo".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(doc: &mut Document, parent: NodeId, tag: &str, attrs: &[(&str, &str)]) -> NodeId {
        let id = doc.create(
            NodeKind::Element { tag: tag.into() },
            attrs
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
        );
        doc.append(parent, id);
        id
    }

    #[test]
    fn collects_tree_order_and_submitter_rules() {
        let mut d = Document::new();
        let root = d.root;
        let form = el(&mut d, root, "form", &[("action", "/find?old=1#frag")]);
        let first = el(
            &mut d,
            form,
            "input",
            &[("name", "q"), ("type", "search"), ("value", "a b")],
        );
        el(
            &mut d,
            form,
            "input",
            &[("name", "no"), ("type", "checkbox")],
        );
        el(
            &mut d,
            form,
            "input",
            &[("name", "yes"), ("type", "checkbox"), ("checked", "false")],
        );
        let button = el(&mut d, form, "button", &[("name", "go"), ("value", "now")]);
        assert_eq!(nearest_form_owner(&d, first), Some(form));
        assert_eq!(
            successful_control_entries(&d, form, Some(button)).unwrap(),
            vec![
                ("q".into(), "a b".into()),
                ("yes".into(), "on".into()),
                ("go".into(), "now".into())
            ]
        );
        let url = construct_get_target(
            &d,
            form,
            &Url::parse("https://example.test/base").unwrap(),
            Some(button),
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://example.test/find?q=a+b&yes=on&go=now#frag"
        );
    }

    #[test]
    fn excludes_non_successful_controls_and_nested_form_ownership() {
        let mut d = Document::new();
        let root = d.root;
        let outer = el(&mut d, root, "form", &[]);
        el(
            &mut d,
            outer,
            "input",
            &[("name", "disabled"), ("disabled", "")],
        );
        el(
            &mut d,
            outer,
            "input",
            &[("name", "file"), ("type", "file")],
        );
        let nested = el(&mut d, outer, "form", &[]);
        let inner = el(
            &mut d,
            nested,
            "input",
            &[("name", "inner"), ("value", "x")],
        );
        assert_eq!(form_owner(&d, inner), Some(nested));
        assert!(successful_control_entries(&d, outer, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn disabled_fieldset_controls_are_excluded_except_inside_first_legend() {
        let document = crate::html::parse(
            r#"<form id="form">
                <fieldset disabled>
                    <legend><input name="legend" value="allowed" required></legend>
                    <input name="disabled" value="ignored" required>
                </fieldset>
                <input name="outside" value="included">
            </form>"#,
        );
        let form = document
            .nodes
            .iter()
            .enumerate()
            .find_map(|(node, _)| (document.attr(node, "id") == Some("form")).then_some(node))
            .unwrap();

        assert_eq!(
            successful_control_entries(&document, form, None).unwrap(),
            vec![
                ("legend".into(), "allowed".into()),
                ("outside".into(), "included".into()),
            ]
        );
        assert!(validate_form(&document, form).is_ok());
        assert!(invalid_control_ids(&document, form).is_empty());
    }

    #[test]
    fn external_form_controls_override_ancestors_and_serialize_in_tree_order() {
        let mut d = Document::new();
        let root = d.root;
        let before = el(
            &mut d,
            root,
            "input",
            &[("form", "target"), ("name", "before"), ("value", "first")],
        );
        let form = el(&mut d, root, "form", &[("id", "target")]);
        let inside = el(
            &mut d,
            form,
            "input",
            &[("name", "inside"), ("value", "middle")],
        );
        let after = el(
            &mut d,
            root,
            "textarea",
            &[("form", "target"), ("name", "after")],
        );
        let text = d.create(NodeKind::Text("last".into()), Vec::new());
        d.append(after, text);
        let submitter = el(
            &mut d,
            root,
            "button",
            &[("form", "target"), ("name", "go"), ("value", "now")],
        );

        assert_eq!(form_owner(&d, before), Some(form));
        assert_eq!(form_owner(&d, inside), Some(form));
        assert_eq!(
            successful_control_entries(&d, form, Some(submitter)).unwrap(),
            vec![
                ("before".into(), "first".into()),
                ("inside".into(), "middle".into()),
                ("after".into(), "last".into()),
                ("go".into(), "now".into())
            ]
        );
    }

    #[test]
    fn explicit_form_reference_overrides_ancestor_and_first_duplicate_id_controls() {
        let mut d = Document::new();
        let root = d.root;
        let outer = el(&mut d, root, "form", &[("id", "outer")]);
        let inner = el(&mut d, outer, "form", &[("id", "inner")]);
        let redirected = el(
            &mut d,
            inner,
            "input",
            &[("form", "outer"), ("name", "redirected")],
        );
        let unmatched = el(
            &mut d,
            inner,
            "input",
            &[("form", "missing"), ("name", "unmatched")],
        );
        assert_eq!(form_owner(&d, redirected), Some(outer));
        assert_eq!(form_owner(&d, unmatched), None);

        let mut d = Document::new();
        let root = d.root;
        el(&mut d, root, "div", &[("id", "duplicate")]);
        let form = el(&mut d, root, "form", &[("id", "duplicate")]);
        let control = el(&mut d, root, "input", &[("form", "duplicate")]);
        assert_eq!(form_owner(&d, control), None);
        assert!(successful_control_entries(&d, form, None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn external_required_controls_participate_in_validation() {
        let mut d = Document::new();
        let root = d.root;
        let control = el(
            &mut d,
            root,
            "input",
            &[
                ("form", "required-form"),
                ("name", "email"),
                ("required", ""),
            ],
        );
        let form = el(&mut d, root, "form", &[("id", "required-form")]);
        assert!(validate_form(&d, form).is_err());
        assert_eq!(invalid_control_ids(&d, form), vec![control]);
    }

    #[test]
    fn rejects_methods_schemes_userinfo_and_limits() {
        let mut d = Document::new();
        let root = d.root;
        let form = el(&mut d, root, "form", &[("method", "post")]);
        assert!(
            construct_get_target(&d, form, &Url::parse("https://example.test").unwrap(), None)
                .is_err()
        );
        let root = d.root;
        let form = el(&mut d, root, "form", &[]);
        assert!(
            construct_get_target(&d, form, &Url::parse("file:///tmp/x").unwrap(), None).is_err()
        );
        assert!(construct_get_target(
            &d,
            form,
            &Url::parse("https://user:pass@example.test").unwrap(),
            None
        )
        .is_err());
        let mut d = Document::new();
        let root = d.root;
        let form = el(&mut d, root, "form", &[]);
        for i in 0..=MAX_FORM_PAIRS {
            el(
                &mut d,
                form,
                "input",
                &[("name", &format!("n{i}")), ("value", "v")],
            );
        }
        assert!(successful_control_entries(&d, form, None).is_err());
    }

    #[test]
    fn default_button_type_and_missing_action() {
        let mut d = Document::new();
        let root = d.root;
        let form = el(&mut d, root, "form", &[]);
        let button = el(&mut d, form, "button", &[("name", "ok")]);
        let url = construct_get_url(
            &d,
            form,
            &Url::parse("https://example.test/p?q=1#x").unwrap(),
            Some(button),
        )
        .unwrap();
        assert_eq!(url.as_str(), "https://example.test/p?ok=#x");
    }

    #[test]
    fn serializes_live_textarea_and_selected_options_in_tree_order() {
        let mut d = Document::new();
        let root = d.root;
        let form = el(
            &mut d,
            root,
            "form",
            &[("method", "post"), ("action", "/submit")],
        );
        let textarea = el(&mut d, form, "textarea", &[("name", "notes")]);
        let initial = d.create(NodeKind::Text("original\ntext".into()), Vec::new());
        d.append(textarea, initial);
        assert_eq!(d.control_value(textarea), "original\ntext");
        assert!(d.set_control_value(textarea, "edited\nline".into()));

        let single = el(&mut d, form, "select", &[("name", "single")]);
        el(&mut d, single, "option", &[("value", "first")]);
        el(
            &mut d,
            single,
            "option",
            &[("value", "second"), ("selected", "")],
        );

        let multiple = el(
            &mut d,
            form,
            "select",
            &[("name", "multi"), ("multiple", "")],
        );
        el(
            &mut d,
            multiple,
            "option",
            &[("value", "a"), ("selected", "")],
        );
        el(
            &mut d,
            multiple,
            "option",
            &[("value", "disabled"), ("selected", ""), ("disabled", "")],
        );
        let group = el(&mut d, multiple, "optgroup", &[("disabled", "")]);
        el(
            &mut d,
            group,
            "option",
            &[("value", "group-disabled"), ("selected", "")],
        );
        el(
            &mut d,
            multiple,
            "option",
            &[("value", "b"), ("selected", "")],
        );

        let submission = construct_submission(
            &d,
            form,
            &Url::parse("https://example.test/page").unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(submission.method, FormMethod::Post);
        assert_eq!(submission.target.as_str(), "https://example.test/submit");
        assert_eq!(
            submission.body,
            "notes=edited%0D%0Aline&single=second&multi=a&multi=b"
        );
    }

    #[test]
    fn post_encoding_keeps_action_query_and_enforces_body_cap() {
        let mut d = Document::new();
        let root = d.root;
        let form = el(
            &mut d,
            root,
            "form",
            &[("action", "/send?keep=2"), ("method", "get")],
        );
        el(&mut d, form, "input", &[("name", "q"), ("value", "a & b")]);
        let submitter = el(
            &mut d,
            form,
            "button",
            &[
                ("type", "submit"),
                ("name", "go"),
                ("value", "yes"),
                ("formmethod", "post"),
            ],
        );
        let submission = construct_submission(
            &d,
            form,
            &Url::parse("https://example.test/page").unwrap(),
            Some(submitter),
        )
        .unwrap();
        assert_eq!(
            submission.target.as_str(),
            "https://example.test/send?keep=2"
        );
        assert_eq!(submission.body, "q=a+%26+b&go=yes");

        let mut large = Document::new();
        let root = large.root;
        let form = el(&mut large, root, "form", &[("method", "post")]);
        let value = "x".repeat(3_000);
        for name in ["a", "b", "c"] {
            el(
                &mut large,
                form,
                "input",
                &[("name", name), ("value", &value)],
            );
        }
        assert!(construct_submission(
            &large,
            form,
            &Url::parse("https://example.test/").unwrap(),
            None,
        )
        .unwrap_err()
        .contains("body exceeds"));
    }

    #[test]
    fn relative_form_action_uses_document_base_but_empty_action_uses_document_url() {
        let mut document = Document::new();
        let root = document.root;
        let relative = el(&mut document, root, "form", &[("action", "submit")]);
        let empty = el(
            &mut document,
            root,
            "form",
            &[("action", ""), ("method", "post")],
        );
        let current = Url::parse("https://example.test/articles/page?old=1").unwrap();
        let base = Url::parse("https://example.test/forms/").unwrap();

        let relative =
            construct_submission_with_base(&document, relative, &current, &base, None).unwrap();
        let empty =
            construct_submission_with_base(&document, empty, &current, &base, None).unwrap();

        assert_eq!(
            relative.target.as_str(),
            "https://example.test/forms/submit"
        );
        assert_eq!(
            empty.target.as_str(),
            "https://example.test/articles/page?old=1"
        );
    }

    #[test]
    fn required_validation_and_invalid_input_type_fallback_are_explicit() {
        let mut d = Document::new();
        let root = d.root;
        let form = el(&mut d, root, "form", &[]);
        let required = el(
            &mut d,
            form,
            "input",
            &[("id", "required"), ("name", "q"), ("required", "")],
        );
        assert!(validate_form(&d, form).is_err());
        assert_eq!(invalid_control_ids(&d, form), vec![required]);

        d.set_control_value(required, "ok".into());
        let email = el(
            &mut d,
            form,
            "input",
            &[("type", "email"), ("name", "email"), ("value", "bad")],
        );
        assert!(validate_form(&d, form).unwrap_err().contains("email"));
        assert_eq!(invalid_control_ids(&d, form), vec![email]);
        d.set_control_value(email, "valid@example.test".into());

        let unknown = el(
            &mut d,
            form,
            "input",
            &[
                ("type", "not-a-real-state"),
                ("name", "fallback"),
                ("value", "x"),
            ],
        );
        assert_eq!(normalized_input_type(&d, unknown), "text");
        assert!(successful_control_entries(&d, form, None)
            .unwrap()
            .contains(&("fallback".into(), "x".into())));

        let numeric = el(
            &mut d,
            form,
            "input",
            &[
                ("type", "number"),
                ("name", "n"),
                ("required", ""),
                ("value", "1"),
            ],
        );
        assert!(validate_form(&d, form)
            .unwrap_err()
            .contains("unsupported control type"));
        assert!(invalid_control_ids(&d, form).contains(&numeric));
    }
}
