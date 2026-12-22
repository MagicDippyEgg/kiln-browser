//! Small, bounded JavaScript bridge for Kiln's original document model.
//!
//! Only classic inline scripts are considered. A page-owned context persists across initial
//! scripts and bounded UI events; the live DOM pointer is installed only while each synchronous
//! host call owns the document. Network access is limited to same-origin GET fetches.

use crate::model::{Document, NodeId, NodeKind};
use rquickjs::{
    class::Trace, context::EvalOptions, Array, Class, Coerced, Context, Ctx, Function, IntoJs,
    JsLifetime, Object, Result as JsResult, Runtime, Value,
};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::marker::PhantomData;
use std::rc::Rc;
use std::time::{Duration, Instant};
use url::Url;

const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const STACK_LIMIT: usize = 256 * 1024;
const SCRIPT_LIMIT: Duration = Duration::from_millis(250);
const LARGE_EXTERNAL_SCRIPT_BYTES: usize = 256 * 1024;
const BUNDLED_SCRIPT_LIMIT: Duration = Duration::from_secs(1);
const TIMER_CALLBACK_LIMIT: Duration = Duration::from_secs(3);
pub const MAX_EXTERNAL_SCRIPT_SOURCE_BYTES: usize = 1024 * 1024;
const MAX_SOURCE_BYTES: usize = MAX_EXTERNAL_SCRIPT_SOURCE_BYTES;
const MAX_EXTERNAL_SCRIPT_COUNT: usize = 17;
const MAX_TOTAL_SCRIPT_SOURCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_DYNAMIC_EXTERNAL_SCRIPT_COUNT: usize = 32;
const MAX_DYNAMIC_SCRIPT_SCAN_NODES: usize = 4096;
const MAX_DYNAMIC_SCRIPT_SOURCE_BYTES: usize = 4 * 1024 * 1024;
const MAX_DOM_NODES: usize = 10_000;
const MAX_ELEMENT_WRAPPER_CACHE: usize = 10_000;
const MAX_TEXT_BYTES: usize = 1024 * 1024;
const MAX_INNER_HTML_BYTES: usize = 64 * 1024;
const MAX_DOM_PARSER_SOURCE_BYTES: usize = 256 * 1024;
const MAX_ATTRIBUTE_BYTES: usize = 4096;
const HTML_NAMESPACE_URI: &str = "http://www.w3.org/1999/xhtml";
const SVG_NAMESPACE_URI: &str = "http://www.w3.org/2000/svg";
const XML_NAMESPACE_URI: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE_URI: &str = "http://www.w3.org/2000/xmlns/";
const MAX_ATTRIBUTES_PER_ELEMENT: usize = 256;
const MAX_SCRIPT_COUNT: usize = 256;
const MAX_EVENT_HANDLER_COUNT: usize = 256;
const MAX_EVENT_SOURCE_BYTES: usize = 512 * 1024;
const MAX_EVENT_TYPE_BYTES: usize = 256;
const MAX_TIMER_CALLBACKS_PER_TICK: usize = 32;
const DOCUMENT_EVENT_TARGET_ID: NodeId = MAX_DOM_NODES + 1;
const WINDOW_EVENT_TARGET_ID: NodeId = MAX_DOM_NODES + 2;
const DUCKDUCKGO_HIDDEN_STATE_COMPAT: &str = r#"(() => {
  const hidden = globalThis.DDG && DDG.Models && DDG.Models.Hidden;
  const prototype = hidden && hidden.prototype;
  if (!prototype || typeof prototype.clear !== "function" ||
      typeof prototype.toJSON !== "function" || prototype.__kilnFalseyClearCompat) return;
  const originalClear = prototype.clear;
  const originalToJSON = prototype.toJSON;
  Object.defineProperty(prototype, "__kilnFalseyClearCompat", { value: true });
  prototype.clear = function(key) {
    if (this && this._vals &&
        Object.prototype.hasOwnProperty.call(this._vals, key) && !this._vals[key]) {
      return undefined;
    }
    return originalClear.apply(this, arguments);
  };
  prototype.toJSON = function() {
    const values = originalToJSON.apply(this, arguments);
    Object.keys(values).forEach(key => { if (!values[key]) delete values[key]; });
    return values;
  };
})();"#;
thread_local! {
    static ACTIVE_DOCUMENT: RefCell<Option<*mut Document>> = const { RefCell::new(None) };
    static ACTIVE_SCRIPT: Cell<Option<NodeId>> = const { Cell::new(None) };
}

/// Keeps the synchronous host callback pointer valid only for the duration of script execution.
struct ActiveDocumentGuard;

impl ActiveDocumentGuard {
    fn install(doc: &mut Document) -> Self {
        ACTIVE_DOCUMENT.with(|slot| *slot.borrow_mut() = Some(doc as *mut Document));
        Self
    }
}

impl Drop for ActiveDocumentGuard {
    fn drop(&mut self) {
        ACTIVE_DOCUMENT.with(|slot| *slot.borrow_mut() = None);
    }
}

/// Exposes the currently evaluated classic script only for its synchronous execution.
struct ActiveScriptGuard;

impl ActiveScriptGuard {
    fn install(id: NodeId) -> Self {
        ACTIVE_SCRIPT.with(|slot| slot.set(Some(id)));
        Self
    }
}

impl Drop for ActiveScriptGuard {
    fn drop(&mut self) {
        ACTIVE_SCRIPT.with(|slot| slot.set(None));
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptReport {
    pub executed: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
    pub timeouts: usize,
    pub default_prevented: bool,
}

fn with_doc<R>(f: impl FnOnce(&mut Document) -> R) -> Option<R> {
    ACTIVE_DOCUMENT.with(|slot| {
        let ptr = *slot.borrow();
        // The pointer is installed only while the caller owns the exclusive `Document`
        // borrow and is cleared before this function returns.
        ptr.map(|ptr| unsafe { f(&mut *ptr) })
    })
}

fn element_object<'js>(ctx: &rquickjs::Ctx<'js>, id: NodeId) -> JsResult<Class<'js, Element>> {
    let globals = ctx.globals();
    let get_cached: Function<'js> = globals.get("__kilnGetElement")?;
    if let Some(element) = get_cached.call::<_, Option<Class<'js, Element>>>((id,))? {
        return Ok(element);
    }
    let element = Class::instance(ctx.clone(), Element { id })?;
    let tag_name = with_doc(|doc| doc.tag_name(id).map(str::to_ascii_lowercase))
        .flatten()
        .unwrap_or_default();
    let set_prototype: Function<'js> = globals.get("__kilnSetElementPrototype")?;
    set_prototype.call::<_, ()>((element.clone(), tag_name))?;
    let cache_element: Function<'js> = globals.get("__kilnCacheElement")?;
    let _cached: bool = cache_element.call((id, element.clone(), MAX_ELEMENT_WRAPPER_CACHE))?;
    Ok(element)
}

fn element_result_value<'js>(ctx: Ctx<'js>, id: Option<NodeId>) -> JsResult<Value<'js>> {
    match id {
        Some(id) => element_object(&ctx, id)?.into_js(&ctx),
        None => Ok(Value::new_null(ctx)),
    }
}

fn child_node_ids(doc: &Document, id: NodeId) -> Vec<NodeId> {
    doc.nodes
        .get(id)
        .map(|node| node.children.clone())
        .unwrap_or_default()
}

fn child_element_ids(doc: &Document, id: NodeId) -> Vec<NodeId> {
    child_node_ids(doc, id)
        .into_iter()
        .filter(|child| {
            doc.nodes
                .get(*child)
                .is_some_and(|node| matches!(&node.kind, NodeKind::Element { .. }))
        })
        .collect()
}

fn node_list_value<'js>(ctx: &Ctx<'js>, ids: Vec<NodeId>) -> JsResult<Value<'js>> {
    let nodes = Array::new(ctx.clone())?;
    for (index, id) in ids.into_iter().enumerate() {
        nodes.set(index, element_object(ctx, id)?)?;
    }
    let create_node_list: Function<'js> = ctx.globals().get("__kilnCreateNodeList")?;
    create_node_list.call((nodes,))
}

fn element_tag_has_src_property(tag: &str) -> bool {
    matches!(
        tag,
        "audio" | "embed" | "iframe" | "img" | "input" | "script" | "source" | "track" | "video"
    )
}

#[derive(Clone, Trace, JsLifetime)]
#[rquickjs::class]
struct Element {
    #[qjs(skip_trace)]
    id: NodeId,
}

#[rquickjs::methods]
impl Element {
    #[qjs(get, rename = "onbeforeload")]
    fn onbeforeload(&self) -> bool {
        false
    }
    #[qjs(set, rename = "onbeforeload")]
    fn set_onbeforeload(&mut self, _handler: Value<'_>) {}

    #[qjs(get, rename = "onload")]
    fn onload<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let getter: Function<'js> = ctx.globals().get("__kilnGetDom0Handler")?;
        getter.call((self.id, "load"))
    }

    #[qjs(set, rename = "onload")]
    fn set_onload<'js>(&mut self, ctx: Ctx<'js>, handler: Value<'js>) -> JsResult<()> {
        let setter: Function<'js> = ctx.globals().get("__kilnSetDom0Handler")?;
        let added: bool = setter.call((self.id, "load", handler))?;
        if added {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "EventTarget",
                "event listener limit exceeded",
            ))
        }
    }

    #[qjs(get, rename = "onerror")]
    fn onerror<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let getter: Function<'js> = ctx.globals().get("__kilnGetDom0Handler")?;
        getter.call((self.id, "error"))
    }

    #[qjs(set, rename = "onerror")]
    fn set_onerror<'js>(&mut self, ctx: Ctx<'js>, handler: Value<'js>) -> JsResult<()> {
        let setter: Function<'js> = ctx.globals().get("__kilnSetDom0Handler")?;
        let added: bool = setter.call((self.id, "error", handler))?;
        if added {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "EventTarget",
                "event listener limit exceeded",
            ))
        }
    }

    #[qjs(get, rename = "parentNode")]
    fn parent_node<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let parent = with_doc(|doc| {
            doc.nodes
                .get(self.id)
                .and_then(|node| node.parent.map(|parent| (parent, parent == doc.root)))
        })
        .flatten();
        match parent {
            Some((_, true)) => ctx.globals().get("document"),
            Some((id, false)) => element_result_value(ctx, Some(id)),
            None => Ok(Value::new_null(ctx)),
        }
    }

    #[qjs(get, rename = "nodeType")]
    fn node_type(&self) -> u8 {
        with_doc(|doc| {
            doc.nodes.get(self.id).map(|node| match &node.kind {
                NodeKind::Document if self.id == doc.root => 9,
                NodeKind::Document => 11,
                NodeKind::Text(_) => 3,
                NodeKind::Comment(_) => 8,
                NodeKind::Element { .. } => 1,
            })
        })
        .flatten()
        .unwrap_or(0)
    }

    #[qjs(get, rename = "nodeName")]
    fn node_name(&self) -> String {
        with_doc(|doc| {
            doc.nodes.get(self.id).map(|node| match &node.kind {
                NodeKind::Document if self.id == doc.root => "#document".to_owned(),
                NodeKind::Document => "#document-fragment".to_owned(),
                NodeKind::Element { tag } => tag.to_ascii_uppercase(),
                NodeKind::Text(_) => "#text".to_owned(),
                NodeKind::Comment(_) => "#comment".to_owned(),
            })
        })
        .flatten()
        .unwrap_or_default()
    }

    #[qjs(get, rename = "tagName")]
    fn tag_name(&self) -> String {
        with_doc(|doc| doc.tag_name(self.id).map(str::to_ascii_uppercase))
            .flatten()
            .unwrap_or_default()
    }

    #[qjs(get, rename = "localName")]
    fn local_name(&self) -> String {
        with_doc(|doc| doc.tag_name(self.id).map(str::to_owned))
            .flatten()
            .unwrap_or_default()
    }

    #[qjs(get, rename = "ownerDocument")]
    fn owner_document<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        ctx.globals().get("document")
    }

    #[qjs(get, rename = "style")]
    fn style<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let style = Class::instance(ctx.clone(), StyleDeclaration { id: self.id })?;
        let proxy: Function<'js> = ctx.globals().get("__kilnCreateStyleProxy")?;
        proxy.call((style,))
    }

    #[qjs(get, rename = "id")]
    fn id_value(&self) -> String {
        with_doc(|doc| doc.attr(self.id, "id").unwrap_or_default().to_owned()).unwrap_or_default()
    }
    #[qjs(set, rename = "id")]
    fn set_id_value(&mut self, value: String) -> JsResult<()> {
        if value.len() > MAX_ATTRIBUTE_BYTES {
            return Err(rquickjs::Error::new_from_js("string", "id limit exceeded"));
        }
        let changed = with_doc(|doc| set_attribute(doc, self.id, "id", value)).unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "DOM mutation limit exceeded",
            ))
        }
    }
    #[qjs(get, rename = "className")]
    fn class_name(&self) -> String {
        with_doc(|doc| doc.attr(self.id, "class").unwrap_or_default().to_owned())
            .unwrap_or_default()
    }
    #[qjs(set, rename = "className")]
    fn set_class_name(&mut self, value: String) -> JsResult<()> {
        if value.len() > MAX_ATTRIBUTE_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "className limit exceeded",
            ));
        }
        let changed = with_doc(|doc| set_attribute(doc, self.id, "class", value)).unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "DOM mutation limit exceeded",
            ))
        }
    }
    #[qjs(get, rename = "classList")]
    fn class_list<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let create: Function<'js> = ctx.globals().get("__kilnCreateClassList")?;
        let element = element_object(&ctx, self.id)?;
        create.call((element,))
    }
    #[qjs(get, rename = "value")]
    fn value(&self) -> String {
        with_doc(|doc| doc.control_value(self.id)).unwrap_or_default()
    }

    #[qjs(rename = "focus")]
    fn focus(&self) {
        with_doc(|doc| {
            if connected_element(doc, self.id) {
                doc.set_focused_element(Some(self.id));
            }
        });
    }

    #[qjs(rename = "blur")]
    fn blur(&self) {
        with_doc(|doc| {
            if doc.focused_element == Some(self.id) {
                doc.set_focused_element(None);
            }
        });
    }

    #[qjs(get, rename = "src")]
    fn src<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let source = with_doc(|doc| {
            doc.tag_name(self.id)
                .is_some_and(element_tag_has_src_property)
                .then(|| {
                    doc.attr(self.id, "src")
                        .unwrap_or_default()
                        .trim()
                        .to_owned()
                })
        })
        .flatten();
        let Some(source) = source else {
            return Ok(Value::new_undefined(ctx));
        };
        if source.is_empty() {
            return source.into_js(&ctx);
        }

        let location: rquickjs::Object<'js> = ctx.globals().get("location")?;
        let document_url: String = location.get("href")?;
        let resolved = with_doc(|doc| {
            let base = crate::resolve_document_base_url(doc, &document_url);
            base.join(&source)
                .map(|url| url.to_string())
                .unwrap_or_else(|_| source.clone())
        })
        .unwrap_or(source);
        resolved.into_js(&ctx)
    }

    #[qjs(set, rename = "src")]
    fn set_src(&mut self, value: String) -> JsResult<()> {
        if value.len() > MAX_ATTRIBUTE_BYTES {
            return Err(rquickjs::Error::new_from_js("string", "src limit exceeded"));
        }
        let changed = with_doc(|doc| {
            doc.tag_name(self.id)
                .is_some_and(element_tag_has_src_property)
                && set_attribute(doc, self.id, "src", value)
        })
        .unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "DOM mutation limit exceeded",
            ))
        }
    }

    #[qjs(set, rename = "value")]
    fn set_value(&mut self, value: String) -> JsResult<()> {
        if value.len() > MAX_ATTRIBUTE_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "value limit exceeded",
            ));
        }
        let changed = with_doc(|doc| {
            if matches!(doc.tag_name(self.id), Some("textarea" | "select")) {
                doc.set_control_value(self.id, value)
            } else {
                set_attribute(doc, self.id, "value", value)
            }
        })
        .unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "DOM mutation limit exceeded",
            ))
        }
    }

    #[qjs(get, rename = "textContent")]
    fn text_content(&self) -> String {
        with_doc(|doc| doc.text_content(self.id)).unwrap_or_default()
    }

    #[qjs(set, rename = "textContent")]
    fn set_text_content(&mut self, text: String) -> JsResult<()> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "textContent limit exceeded",
            ));
        }
        let changed = with_doc(|doc| replace_text(doc, self.id, &text)).unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "DOM mutation limit exceeded",
            ))
        }
    }

    #[qjs(get, rename = "childNodes")]
    fn child_nodes<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let ids = with_doc(|doc| child_node_ids(doc, self.id)).unwrap_or_default();
        node_list_value(&ctx, ids)
    }

    #[qjs(get, rename = "children")]
    fn children<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let ids = with_doc(|doc| child_element_ids(doc, self.id)).unwrap_or_default();
        node_list_value(&ctx, ids)
    }

    #[qjs(get, rename = "childElementCount")]
    fn child_element_count(&self) -> usize {
        with_doc(|doc| child_element_ids(doc, self.id).len()).unwrap_or_default()
    }

    #[qjs(get, rename = "firstChild")]
    fn first_child<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| doc.nodes.get(self.id)?.children.first().copied()).flatten();
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "lastChild")]
    fn last_child<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| doc.nodes.get(self.id)?.children.last().copied()).flatten();
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "innerHTML")]
    fn inner_html(&self) -> String {
        with_doc(|doc| {
            let Some(node) = doc.nodes.get(self.id) else {
                return String::new();
            };
            if !matches!(&node.kind, NodeKind::Element { .. } | NodeKind::Document) {
                return String::new();
            }
            let mut output = String::new();
            for &child in &node.children {
                let part = crate::html::serialize(doc, child);
                let remaining = MAX_INNER_HTML_BYTES.saturating_sub(output.len());
                if part.len() <= remaining {
                    output.push_str(&part);
                } else {
                    let mut end = remaining;
                    while !part.is_char_boundary(end) {
                        end -= 1;
                    }
                    output.push_str(&part[..end]);
                    break;
                }
            }
            output
        })
        .unwrap_or_default()
    }

    #[qjs(get, rename = "attributes")]
    fn attributes<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let attributes = with_doc(|doc| doc.nodes.get(self.id).map(|node| node.attrs.clone()))
            .flatten()
            .unwrap_or_default();
        let pairs = Array::new(ctx.clone())?;
        for (index, (name, value)) in attributes.into_iter().enumerate() {
            let pair = Array::new(ctx.clone())?;
            pair.set(0, name)?;
            pair.set(1, value)?;
            pairs.set(index, pair)?;
        }
        let create_attributes: Function<'js> = ctx.globals().get("__kilnCreateAttributes")?;
        create_attributes.call((pairs,))
    }

    #[qjs(set, rename = "innerHTML")]
    fn set_inner_html(&mut self, source: String) -> JsResult<()> {
        if source.len() > MAX_INNER_HTML_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "innerHTML limit exceeded",
            ));
        }
        let changed = with_doc(|doc| replace_inner_html(doc, self.id, &source)).unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "innerHTML mutation limit exceeded",
            ))
        }
    }

    #[qjs(rename = "getAttribute")]
    fn get_attribute<'js>(&self, ctx: Ctx<'js>, name: String) -> JsResult<Value<'js>> {
        if name.len() > MAX_ATTRIBUTE_BYTES {
            return Ok(Value::new_null(ctx));
        }
        match with_doc(|doc| doc.attr(self.id, &name).map(str::to_owned)).flatten() {
            Some(value) => value.into_js(&ctx),
            None => Ok(Value::new_null(ctx)),
        }
    }

    #[qjs(rename = "hasAttribute")]
    fn has_attribute(&self, name: String) -> bool {
        name.len() <= MAX_ATTRIBUTE_BYTES
            && with_doc(|doc| doc.attr(self.id, &name).is_some()).unwrap_or(false)
    }

    #[qjs(rename = "removeAttribute")]
    fn remove_attribute(&self, name: String) -> JsResult<()> {
        if name.len() > MAX_ATTRIBUTE_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "attribute name limit exceeded",
            ));
        }
        with_doc(|doc| remove_dom_attribute(doc, self.id, &name));
        Ok(())
    }

    #[qjs(rename = "setAttribute")]
    fn set_attribute(&mut self, name: String, value: String) -> JsResult<()> {
        if name.is_empty() || name.len() > MAX_ATTRIBUTE_BYTES || value.len() > MAX_ATTRIBUTE_BYTES
        {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "attribute limit exceeded",
            ));
        }
        let changed = with_doc(|doc| set_attribute(doc, self.id, &name, value)).unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "DOM mutation limit exceeded",
            ))
        }
    }

    #[qjs(rename = "querySelector")]
    fn query_selector<'js>(&self, ctx: Ctx<'js>, selector: String) -> JsResult<Value<'js>> {
        let found =
            with_doc(|doc| crate::css::query_selector_first_in(doc, self.id, &selector)).flatten();
        element_result_value(ctx, found)
    }

    #[qjs(rename = "querySelectorAll")]
    fn query_selector_all<'js>(&self, ctx: Ctx<'js>, selector: String) -> JsResult<Array<'js>> {
        let found = with_doc(|doc| crate::css::query_selector_all_in(doc, self.id, &selector))
            .flatten()
            .unwrap_or_default();
        let results = Array::new(ctx.clone())?;
        for (index, id) in found.into_iter().enumerate() {
            results.set(index, element_object(&ctx, id)?)?;
        }
        Ok(results)
    }

    #[qjs(rename = "getElementsByClassName")]
    fn get_elements_by_class_name<'js>(
        &self,
        ctx: Ctx<'js>,
        class_names: String,
    ) -> JsResult<Array<'js>> {
        let found =
            with_doc(|doc| elements_by_class_name(doc, self.id, &class_names)).unwrap_or_default();
        element_id_array(&ctx, found)
    }

    #[qjs(rename = "getElementsByTagName")]
    fn get_elements_by_tag_name<'js>(
        &self,
        ctx: Ctx<'js>,
        tag_name: String,
    ) -> JsResult<Array<'js>> {
        let found =
            with_doc(|doc| elements_by_tag_name(doc, self.id, &tag_name)).unwrap_or_default();
        element_id_array(&ctx, found)
    }

    #[qjs(rename = "matches")]
    fn matches_selector(&self, selector: String) -> bool {
        with_doc(|doc| crate::css::element_matches_selector(doc, self.id, &selector))
            .unwrap_or(false)
    }

    #[qjs(rename = "closest")]
    fn closest<'js>(&self, ctx: Ctx<'js>, selector: String) -> JsResult<Value<'js>> {
        let found = with_doc(|doc| crate::css::closest_element(doc, self.id, &selector)).flatten();
        element_result_value(ctx, found)
    }

    #[qjs(rename = "appendChild")]
    fn append_child<'js>(&mut self, ctx: Ctx<'js>, child: Element) -> JsResult<Element> {
        let inserted_roots = with_doc(|doc| {
            if self.id == child.id || child.id == doc.root || is_descendant(doc, self.id, child.id)
            {
                return None;
            }
            let is_fragment = matches!(
                doc.nodes.get(child.id).map(|node| &node.kind),
                Some(NodeKind::Document)
            );
            let inserted_roots = if is_fragment {
                doc.nodes[child.id].children.clone()
            } else {
                vec![child.id]
            };
            for child_id in inserted_roots.iter().copied() {
                doc.append(self.id, child_id);
            }
            Some(inserted_roots)
        })
        .flatten();
        if let Some(inserted_roots) = inserted_roots {
            for root in inserted_roots {
                queue_connected_dynamic_scripts(&ctx, root)?;
            }
            Ok(child)
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "cannot append ancestor or invalid node",
            ))
        }
    }

    #[qjs(rename = "insertBefore")]
    fn insert_before<'js>(
        &mut self,
        ctx: Ctx<'js>,
        child: Element,
        reference: Option<Element>,
    ) -> JsResult<Element> {
        let inserted_roots = with_doc(|doc| {
            let roots = if matches!(
                doc.nodes.get(child.id).map(|node| &node.kind),
                Some(NodeKind::Document)
            ) {
                child_node_ids(doc, child.id)
            } else {
                vec![child.id]
            };
            insert_node_before(doc, self.id, child.id, reference.map(|node| node.id))
                .then_some(roots)
        })
        .flatten();
        if let Some(inserted_roots) = inserted_roots {
            for root in inserted_roots {
                queue_connected_dynamic_scripts(&ctx, root)?;
            }
            Ok(child)
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "cannot insert ancestor or invalid node",
            ))
        }
    }

    #[qjs(rename = "cloneNode")]
    fn clone_node<'js>(&self, ctx: Ctx<'js>, deep: Option<bool>) -> JsResult<Value<'js>> {
        let deep = deep.unwrap_or(false);
        let is_fragment = with_doc(|doc| {
            self.id != doc.root
                && matches!(
                    doc.nodes.get(self.id).map(|node| &node.kind),
                    Some(NodeKind::Document)
                )
        })
        .unwrap_or(false);
        let id = with_doc(|doc| clone_dom_node(doc, self.id, deep))
            .flatten()
            .ok_or_else(|| rquickjs::Error::new_from_js("Node", "cloneNode limit exceeded"))?;
        let cloned = element_object(&ctx, id)?;
        if is_fragment {
            let mark: Function<'js> = ctx.globals().get("__kilnMarkDocumentFragment")?;
            mark.call((cloned,))
        } else {
            cloned.into_js(&ctx)
        }
    }

    #[qjs(rename = "removeChild")]
    fn remove_child(&self, child: Element) -> JsResult<Element> {
        let removed = with_doc(|doc| {
            if doc.nodes.get(child.id).and_then(|node| node.parent) != Some(self.id) {
                return false;
            }
            if let Some(parent) = doc.nodes.get_mut(self.id) {
                parent.children.retain(|id| *id != child.id);
            } else {
                return false;
            }
            if let Some(node) = doc.nodes.get_mut(child.id) {
                node.parent = None;
            }
            true
        })
        .unwrap_or(false);
        if removed {
            Ok(child)
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "The node to be removed is not a child of this node",
            ))
        }
    }

    #[qjs(rename = "addEventListener")]
    fn add_event_listener<'js>(
        &self,
        ctx: Ctx<'js>,
        event_type: String,
        callback: Function<'js>,
    ) -> JsResult<()> {
        if !valid_event_name(&event_type) {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "event type limit exceeded",
            ));
        }
        let register: Function<'js> = ctx.globals().get("__kilnAddListener")?;
        let added: bool = register.call((self.id, event_type, callback))?;
        if added {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "EventTarget",
                "event listener limit exceeded",
            ))
        }
    }

    #[qjs(rename = "removeEventListener")]
    fn remove_event_listener<'js>(
        &self,
        ctx: Ctx<'js>,
        event_type: String,
        callback: Function<'js>,
    ) -> JsResult<()> {
        if !valid_event_name(&event_type) {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "event type limit exceeded",
            ));
        }
        let remove: Function<'js> = ctx.globals().get("__kilnRemoveListener")?;
        let _: bool = remove.call((self.id, event_type, callback))?;
        Ok(())
    }

    #[qjs(rename = "dispatchEvent")]
    fn dispatch_event<'js>(&self, ctx: Ctx<'js>, event: Object<'js>) -> JsResult<bool> {
        let dispatch: Function<'js> = ctx.globals().get("__kilnDispatchScriptEvent")?;
        let target = element_object(&ctx, self.id)?;
        dispatch.call((self.id, target, event))
    }
}

#[derive(Clone, Trace, JsLifetime)]
#[rquickjs::class]
struct StyleDeclaration {
    #[qjs(skip_trace)]
    id: NodeId,
}

#[rquickjs::methods]
impl StyleDeclaration {
    #[qjs(get, rename = "cssText")]
    fn css_text(&self) -> String {
        with_doc(|doc| doc.attr(self.id, "style").unwrap_or_default().to_owned())
            .unwrap_or_default()
    }

    #[qjs(set, rename = "cssText")]
    fn set_css_text(&mut self, value: String) -> JsResult<()> {
        if value.len() > MAX_ATTRIBUTE_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "style text limit exceeded",
            ));
        }
        let changed = with_doc(|doc| {
            if value.is_empty() {
                remove_dom_attribute(doc, self.id, "style");
                true
            } else {
                set_attribute(doc, self.id, "style", value)
            }
        })
        .unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "CSSStyleDeclaration",
                "style mutation failed",
            ))
        }
    }

    #[qjs(get, rename = "length")]
    fn length(&self) -> usize {
        with_doc(|doc| style_declarations(doc.attr(self.id, "style").unwrap_or_default()).len())
            .unwrap_or_default()
    }

    #[qjs(rename = "item")]
    fn item(&self, index: usize) -> String {
        with_doc(|doc| {
            style_declarations(doc.attr(self.id, "style").unwrap_or_default())
                .get(index)
                .map(|(name, _)| name.clone())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    #[qjs(rename = "getPropertyValue")]
    fn get_property_value(&self, name: String) -> String {
        with_doc(|doc| {
            style_declarations(doc.attr(self.id, "style").unwrap_or_default())
                .into_iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name.trim()))
                .map(|(_, value)| value)
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    #[qjs(rename = "setProperty")]
    fn set_property(&self, name: Coerced<String>, value: Coerced<String>) -> JsResult<()> {
        let changed =
            with_doc(|doc| set_style_property(doc, self.id, &name.0, &value.0)).unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "CSSStyleDeclaration",
                "style mutation failed",
            ))
        }
    }

    #[qjs(rename = "removeProperty")]
    fn remove_property(&self, name: String) -> String {
        with_doc(|doc| {
            let previous = style_declarations(doc.attr(self.id, "style").unwrap_or_default())
                .into_iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name.trim()))
                .map(|(_, value)| value)
                .unwrap_or_default();
            let _ = set_style_property(doc, self.id, &name, "");
            previous
        })
        .unwrap_or_default()
    }
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class]
struct DocumentFacade {
    #[qjs(skip_trace)]
    _marker: PhantomData<()>,
    #[qjs(skip_trace)]
    document_url: String,
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class]
struct HtmlParserBridge {
    #[qjs(skip_trace)]
    _marker: PhantomData<()>,
}

#[rquickjs::methods]
impl HtmlParserBridge {
    #[qjs(rename = "parse")]
    fn parse(&self, source: String) -> JsResult<String> {
        if source.len() > MAX_DOM_PARSER_SOURCE_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "DOMParser",
                "input size limit exceeded",
            ));
        }
        let document = crate::html::parse(&source);
        if document.nodes.len() > MAX_DOM_NODES {
            return Err(rquickjs::Error::new_from_js(
                "DOMParser",
                "node count limit exceeded",
            ));
        }
        let nodes = document
            .nodes
            .iter()
            .map(|node| {
                let (kind, name, data) = match &node.kind {
                    NodeKind::Document => ("document", None, None),
                    NodeKind::Element { tag } => ("element", Some(tag.as_str()), None),
                    NodeKind::Text(value) => ("text", None, Some(value.as_str())),
                    NodeKind::Comment(value) => ("comment", None, Some(value.as_str())),
                };
                serde_json::json!({
                    "kind": kind,
                    "name": name,
                    "data": data,
                    "attrs": &node.attrs,
                    "parent": node.parent,
                    "children": &node.children,
                })
            })
            .collect::<Vec<_>>();
        serde_json::to_string(&serde_json::json!({
            "root": document.root,
            "nodes": nodes,
        }))
        .map_err(|_| rquickjs::Error::new_from_js("DOMParser", "could not serialize parsed HTML"))
    }
}

#[rquickjs::methods]
impl DocumentFacade {
    #[qjs(get, rename = "nodeType")]
    fn node_type(&self) -> u8 {
        9
    }

    #[qjs(get, rename = "nodeName")]
    fn node_name(&self) -> String {
        "#document".to_owned()
    }

    #[qjs(get, rename = "defaultView")]
    fn default_view<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        ctx.globals().get("window")
    }

    #[qjs(get, rename = "childNodes")]
    fn child_nodes<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let ids = with_doc(|doc| child_node_ids(doc, doc.root)).unwrap_or_default();
        node_list_value(&ctx, ids)
    }

    #[qjs(get, rename = "firstChild")]
    fn first_child<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| doc.nodes.get(doc.root)?.children.first().copied()).flatten();
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "lastChild")]
    fn last_child<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| doc.nodes.get(doc.root)?.children.last().copied()).flatten();
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "currentScript")]
    fn current_script<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = ACTIVE_SCRIPT.with(|slot| slot.get());
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "activeElement")]
    fn active_element<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| {
            doc.focused_element
                .filter(|&id| connected_element(doc, id))
                .or_else(|| {
                    first_connected_element(doc, |doc, id| doc.tag_name(id) == Some("body"))
                })
        })
        .flatten();
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "cookie")]
    fn cookie(&self) -> String {
        Url::parse(&self.document_url)
            .map(|url| crate::cookies::document_cookie(&url))
            .unwrap_or_default()
    }

    #[qjs(set, rename = "cookie")]
    fn set_cookie(&mut self, value: String) {
        if let Ok(url) = Url::parse(&self.document_url) {
            crate::cookies::set_document_cookie(&url, &value);
        }
    }

    #[qjs(get, rename = "location")]
    fn location<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        ctx.globals().get("location")
    }

    #[qjs(get, rename = "title")]
    fn title(&self) -> String {
        with_doc(|doc| {
            first_connected_element(doc, |doc, id| doc.tag_name(id) == Some("title"))
                .map(|id| doc.text_content(id))
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    #[qjs(set, rename = "title")]
    fn set_title(&mut self, value: String) -> JsResult<()> {
        if value.len() > MAX_TEXT_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "title limit exceeded",
            ));
        }
        let changed = with_doc(|doc| {
            let id = first_connected_element(doc, |doc, id| doc.tag_name(id) == Some("title"))
                .unwrap_or_else(|| {
                    if doc.nodes.len() >= MAX_DOM_NODES {
                        return usize::MAX;
                    }
                    let id = doc.create(
                        NodeKind::Element {
                            tag: "title".into(),
                        },
                        Vec::new(),
                    );
                    let head = doc
                        .elements_by_tag("head")
                        .into_iter()
                        .next()
                        .unwrap_or(doc.root);
                    doc.append(head, id);
                    id
                });
            id != usize::MAX && replace_text(doc, id, &value)
        })
        .unwrap_or(false);
        if changed {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "Document",
                "DOM mutation limit exceeded",
            ))
        }
    }

    #[qjs(get, rename = "body")]
    fn body<'js>(&self, ctx: rquickjs::Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| {
            first_connected_element(doc, |doc, id| doc.tag_name(id) == Some("body"))
        })
        .flatten();
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "head")]
    fn head<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| {
            first_connected_element(doc, |doc, id| doc.tag_name(id) == Some("head"))
        })
        .flatten();
        element_result_value(ctx, id)
    }

    #[qjs(get, rename = "documentElement")]
    fn document_element<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| {
            first_connected_element(doc, |doc, id| doc.tag_name(id) == Some("html"))
        })
        .flatten();
        element_result_value(ctx, id)
    }

    #[qjs(rename = "getElementById")]
    fn get_element_by_id<'js>(&self, ctx: rquickjs::Ctx<'js>, id: String) -> JsResult<Value<'js>> {
        let found = with_doc(|doc| {
            first_connected_element(doc, |doc, node| doc.attr(node, "id") == Some(id.as_str()))
        })
        .flatten();
        element_result_value(ctx, found)
    }

    #[qjs(rename = "getElementsByClassName")]
    fn get_elements_by_class_name<'js>(
        &self,
        ctx: Ctx<'js>,
        class_names: String,
    ) -> JsResult<Array<'js>> {
        let found =
            with_doc(|doc| elements_by_class_name(doc, doc.root, &class_names)).unwrap_or_default();
        element_id_array(&ctx, found)
    }

    #[qjs(rename = "getElementsByTagName")]
    fn get_elements_by_tag_name<'js>(
        &self,
        ctx: Ctx<'js>,
        tag_name: String,
    ) -> JsResult<Array<'js>> {
        let found =
            with_doc(|doc| elements_by_tag_name(doc, doc.root, &tag_name)).unwrap_or_default();
        element_id_array(&ctx, found)
    }

    #[qjs(rename = "querySelector")]
    fn query_selector<'js>(
        &self,
        ctx: rquickjs::Ctx<'js>,
        selector: String,
    ) -> JsResult<Value<'js>> {
        let found = with_doc(|doc| crate::css::query_selector_first(doc, &selector)).flatten();
        element_result_value(ctx, found)
    }

    #[qjs(rename = "querySelectorAll")]
    fn query_selector_all<'js>(&self, ctx: Ctx<'js>, selector: String) -> JsResult<Array<'js>> {
        let found = with_doc(|doc| crate::css::query_selector_all(doc, &selector))
            .flatten()
            .unwrap_or_default();
        let results = Array::new(ctx.clone())?;
        for (index, id) in found.into_iter().enumerate() {
            results.set(index, element_object(&ctx, id)?)?;
        }
        Ok(results)
    }

    #[qjs(rename = "createElement")]
    fn create_element<'js>(
        &self,
        ctx: rquickjs::Ctx<'js>,
        tag: String,
    ) -> JsResult<Class<'js, Element>> {
        if tag.is_empty() || tag.len() > 256 {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "invalid element name",
            ));
        }
        let id = with_doc(|doc| {
            if doc.nodes.len() >= MAX_DOM_NODES {
                return None;
            }
            Some(doc.create(
                NodeKind::Element {
                    tag: tag.to_ascii_lowercase(),
                },
                Vec::new(),
            ))
        })
        .flatten()
        .ok_or_else(|| rquickjs::Error::new_from_js("Document", "no active document"))?;
        element_object(&ctx, id)
    }

    #[qjs(rename = "createElementNS")]
    fn create_element_ns<'js>(
        &self,
        ctx: Ctx<'js>,
        namespace_uri: Option<String>,
        qualified_name: String,
    ) -> JsResult<Class<'js, Element>> {
        let namespace_uri = namespace_uri.filter(|namespace| !namespace.is_empty());
        if namespace_uri
            .as_ref()
            .is_some_and(|namespace| namespace.len() > MAX_ATTRIBUTE_BYTES)
            || qualified_name.is_empty()
            || qualified_name.len() > 256
        {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "namespace or qualified name limit exceeded",
            ));
        }

        let (prefix, local_name) = match qualified_name.split_once(':') {
            Some((prefix, local_name)) => (Some(prefix), local_name),
            None => (None, qualified_name.as_str()),
        };
        let mut characters = local_name.chars();
        let valid_local_name = match characters.next() {
            Some(first) if first.is_ascii_alphabetic() => local_name.chars().all(|character| {
                !character.is_ascii_whitespace()
                    && character != '\0'
                    && character != '/'
                    && character != '>'
            }),
            Some(first) if first == ':' || first == '_' || !first.is_ascii() => {
                characters.all(|character| {
                    character.is_ascii_alphanumeric()
                        || matches!(character, '-' | '.' | ':' | '_')
                        || !character.is_ascii()
                })
            }
            _ => false,
        };
        if !valid_local_name {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "invalid qualified element name",
            ));
        }

        if let Some(prefix) = prefix {
            let valid_prefix = !prefix.is_empty()
                && prefix.chars().all(|character| {
                    !character.is_ascii_whitespace()
                        && character != '\0'
                        && character != '/'
                        && character != '>'
                });
            let namespace = namespace_uri.as_deref().unwrap_or_default();
            if !valid_prefix || namespace.is_empty() {
                return Err(rquickjs::Error::new_from_js(
                    "string",
                    "invalid namespace prefix",
                ));
            }
            if prefix == "xml" && namespace != XML_NAMESPACE_URI {
                return Err(rquickjs::Error::new_from_js(
                    "string",
                    "invalid XML namespace prefix",
                ));
            }
            if (prefix == "xmlns" || qualified_name == "xmlns") && namespace != XMLNS_NAMESPACE_URI
            {
                return Err(rquickjs::Error::new_from_js(
                    "string",
                    "invalid XMLNS namespace prefix",
                ));
            }
        }
        if namespace_uri.as_deref() == Some(XMLNS_NAMESPACE_URI)
            && qualified_name != "xmlns"
            && prefix != Some("xmlns")
        {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "invalid XMLNS qualified name",
            ));
        }

        let tag = if namespace_uri.as_deref() == Some(HTML_NAMESPACE_URI) {
            local_name.to_ascii_lowercase()
        } else {
            local_name.to_owned()
        };
        let id = with_doc(|doc| {
            if doc.nodes.len() >= MAX_DOM_NODES {
                return None;
            }
            Some(doc.create(NodeKind::Element { tag }, Vec::new()))
        })
        .flatten()
        .ok_or_else(|| rquickjs::Error::new_from_js("Document", "DOM node limit exceeded"))?;
        let element = element_object(&ctx, id)?;
        let namespace_kind = match namespace_uri.as_deref() {
            Some(SVG_NAMESPACE_URI) => 1_u8,
            Some(HTML_NAMESPACE_URI) => 2_u8,
            _ => 0_u8,
        };
        let set_namespace_prototype: Function<'js> =
            ctx.globals().get("__kilnSetNamespacedElementPrototype")?;
        set_namespace_prototype.call::<_, ()>((element.clone(), namespace_kind))?;
        Ok(element)
    }

    #[qjs(rename = "createTextNode")]
    fn create_text_node<'js>(&self, ctx: Ctx<'js>, text: String) -> JsResult<Class<'js, Element>> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "text node limit exceeded",
            ));
        }
        let id = with_doc(|doc| {
            (doc.nodes.len() < MAX_DOM_NODES).then(|| doc.create(NodeKind::Text(text), Vec::new()))
        })
        .flatten()
        .ok_or_else(|| rquickjs::Error::new_from_js("Document", "DOM node limit exceeded"))?;
        element_object(&ctx, id)
    }

    #[qjs(rename = "createComment")]
    fn create_comment<'js>(&self, ctx: Ctx<'js>, text: String) -> JsResult<Class<'js, Element>> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "comment node limit exceeded",
            ));
        }
        let id = with_doc(|doc| {
            (doc.nodes.len() < MAX_DOM_NODES)
                .then(|| doc.create(NodeKind::Comment(text), Vec::new()))
        })
        .flatten()
        .ok_or_else(|| rquickjs::Error::new_from_js("Document", "DOM node limit exceeded"))?;
        element_object(&ctx, id)
    }

    #[qjs(rename = "createDocumentFragment")]
    fn create_document_fragment<'js>(&self, ctx: Ctx<'js>) -> JsResult<Value<'js>> {
        let id = with_doc(|doc| {
            if doc.nodes.len() >= MAX_DOM_NODES {
                return None;
            }
            Some(doc.create(NodeKind::Document, Vec::new()))
        })
        .flatten()
        .ok_or_else(|| rquickjs::Error::new_from_js("Document", "no active document"))?;
        let fragment = element_object(&ctx, id)?;
        let mark: Function<'js> = ctx.globals().get("__kilnMarkDocumentFragment")?;
        mark.call((fragment,))
    }

    #[qjs(rename = "removeChild")]
    fn remove_child(&self, child: Element) -> JsResult<Element> {
        let removed = with_doc(|doc| {
            if doc.nodes.get(child.id).and_then(|node| node.parent) != Some(doc.root) {
                return false;
            }
            if let Some(parent) = doc.nodes.get_mut(doc.root) {
                parent.children.retain(|id| *id != child.id);
            } else {
                return false;
            }
            if let Some(node) = doc.nodes.get_mut(child.id) {
                node.parent = None;
            }
            true
        })
        .unwrap_or(false);
        if removed {
            Ok(child)
        } else {
            Err(rquickjs::Error::new_from_js(
                "Node",
                "The node to be removed is not a child of this document",
            ))
        }
    }

    #[qjs(rename = "addEventListener")]
    fn add_event_listener<'js>(
        &self,
        ctx: Ctx<'js>,
        event_type: String,
        callback: Function<'js>,
    ) -> JsResult<()> {
        if !valid_event_name(&event_type) {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "event type limit exceeded",
            ));
        }
        let register: Function<'js> = ctx.globals().get("__kilnAddListener")?;
        let added: bool = register.call((DOCUMENT_EVENT_TARGET_ID, event_type, callback))?;
        if added {
            Ok(())
        } else {
            Err(rquickjs::Error::new_from_js(
                "EventTarget",
                "event listener limit exceeded",
            ))
        }
    }

    #[qjs(rename = "removeEventListener")]
    fn remove_event_listener<'js>(
        &self,
        ctx: Ctx<'js>,
        event_type: String,
        callback: Function<'js>,
    ) -> JsResult<()> {
        if !valid_event_name(&event_type) {
            return Err(rquickjs::Error::new_from_js(
                "string",
                "event type limit exceeded",
            ));
        }
        let remove: Function<'js> = ctx.globals().get("__kilnRemoveListener")?;
        let _: bool = remove.call((DOCUMENT_EVENT_TARGET_ID, event_type, callback))?;
        Ok(())
    }
}

fn replace_text(doc: &mut Document, id: NodeId, text: &str) -> bool {
    if text.len() > MAX_TEXT_BYTES || doc.nodes.get(id).is_none() {
        return false;
    }
    let existing = doc.nodes[id].children.clone();
    if existing.len() == 1 {
        let child = existing[0];
        if let Some(node) = doc.nodes.get_mut(child) {
            if matches!(node.kind, NodeKind::Text(_)) {
                node.kind = NodeKind::Text(text.to_owned());
                return true;
            }
        }
    }
    if doc.nodes.len() >= MAX_DOM_NODES {
        return false;
    }
    let old = doc
        .nodes
        .get(id)
        .map(|n| n.children.clone())
        .unwrap_or_default();
    for child in old {
        if let Some(node) = doc.nodes.get_mut(child) {
            node.parent = None;
        }
    }
    if let Some(node) = doc.nodes.get_mut(id) {
        node.children.clear();
    }
    let text_id = doc.create(NodeKind::Text(text.to_owned()), Vec::new());
    doc.append(id, text_id);
    true
}

fn subtree_node_count(doc: &Document, roots: &[NodeId]) -> Option<usize> {
    let mut pending = roots.to_vec();
    let mut count = 0;
    while let Some(id) = pending.pop() {
        if count >= MAX_DOM_NODES {
            return None;
        }
        let node = doc.nodes.get(id)?;
        count += 1;
        pending.extend(node.children.iter().copied());
    }
    Some(count)
}

fn clone_subtree_into(
    target: &mut Document,
    source: &Document,
    source_root: NodeId,
    target_parent: NodeId,
) -> Option<NodeId> {
    let source_node = source.nodes.get(source_root)?.clone();
    let cloned_root = target.create(source_node.kind, source_node.attrs);
    target.nodes[cloned_root].live_value = source_node.live_value;
    target.append(target_parent, cloned_root);

    let mut pending = vec![(source_root, cloned_root)];
    while let Some((source_parent, target_parent)) = pending.pop() {
        let children = source.nodes.get(source_parent)?.children.clone();
        for child in children {
            let source_node = source.nodes.get(child)?.clone();
            let cloned_child = target.create(source_node.kind, source_node.attrs);
            target.nodes[cloned_child].live_value = source_node.live_value;
            target.append(target_parent, cloned_child);
            pending.push((child, cloned_child));
        }
    }
    Some(cloned_root)
}

fn clone_dom_node(doc: &mut Document, root: NodeId, deep: bool) -> Option<NodeId> {
    let source_len = doc.nodes.len();
    let mut visited = vec![false; source_len];
    let mut snapshots = Vec::new();
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if id >= source_len || visited[id] {
            continue;
        }
        if snapshots.len() >= MAX_DOM_NODES {
            return None;
        }
        visited[id] = true;
        let node = doc.nodes.get(id)?.clone();
        if deep {
            pending.extend(node.children.iter().rev().copied());
        }
        snapshots.push((id, node));
    }
    if doc.nodes.len().saturating_add(snapshots.len()) > MAX_DOM_NODES {
        return None;
    }

    let mut clones = vec![None; source_len];
    for (source_id, source_node) in &snapshots {
        let cloned = doc.create(source_node.kind.clone(), source_node.attrs.clone());
        doc.nodes[cloned].live_value = source_node.live_value.clone();
        clones[*source_id] = Some(cloned);
    }
    for (source_id, source_node) in &snapshots {
        let parent = clones[*source_id]?;
        for &child in &source_node.children {
            if let Some(cloned_child) = clones.get(child).copied().flatten() {
                doc.append(parent, cloned_child);
            }
        }
    }
    clones.get(root).copied().flatten()
}

fn replace_inner_html(doc: &mut Document, id: NodeId, source: &str) -> bool {
    if source.len() > MAX_INNER_HTML_BYTES
        || !matches!(
            doc.nodes.get(id).map(|node| &node.kind),
            Some(NodeKind::Element { .. } | NodeKind::Document)
        )
    {
        return false;
    }

    let parsed = crate::html::parse(source);
    let Some(body) = parsed.elements_by_tag("body").first().copied() else {
        return false;
    };
    let roots = parsed.nodes[body].children.clone();
    let Some(count) = subtree_node_count(&parsed, &roots) else {
        return false;
    };
    if doc.nodes.len().saturating_add(count) > MAX_DOM_NODES {
        return false;
    }

    let old_children = doc.nodes[id].children.clone();
    for child in old_children {
        if let Some(node) = doc.nodes.get_mut(child) {
            node.parent = None;
        }
    }
    doc.nodes[id].children.clear();
    for root in roots {
        if clone_subtree_into(doc, &parsed, root, id).is_none() {
            return false;
        }
    }
    true
}

fn style_declarations(style: &str) -> Vec<(String, String)> {
    style
        .split(';')
        .filter_map(|declaration| {
            let (name, value) = declaration.split_once(':')?;
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            Some((name.to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect()
}

fn set_style_property(doc: &mut Document, id: NodeId, name: &str, value: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    if name.is_empty() || name.len() > 256 || value.len() > MAX_ATTRIBUTE_BYTES {
        return false;
    }
    let mut declarations = style_declarations(doc.attr(id, "style").unwrap_or_default());
    declarations.retain(|(key, _)| !key.eq_ignore_ascii_case(&name));
    if !value.trim().is_empty() {
        declarations.push((name, value.trim().to_owned()));
    }
    if declarations.is_empty() {
        remove_dom_attribute(doc, id, "style");
        true
    } else {
        let serialized = declarations
            .into_iter()
            .map(|(key, value)| format!("{key}: {value}"))
            .collect::<Vec<_>>()
            .join("; ");
        set_attribute(doc, id, "style", serialized)
    }
}

fn set_attribute(doc: &mut Document, id: NodeId, name: &str, value: String) -> bool {
    let name = name.to_ascii_lowercase();
    let Some(node) = doc.nodes.get_mut(id) else {
        return false;
    };
    if !matches!(node.kind, NodeKind::Element { .. }) {
        return false;
    }
    if let Some((_, old)) = node
        .attrs
        .iter_mut()
        .find(|(key, _)| key.eq_ignore_ascii_case(&name))
    {
        *old = value;
        return true;
    }
    if node.attrs.len() >= MAX_ATTRIBUTES_PER_ELEMENT {
        return false;
    }
    node.attrs.push((name, value));
    true
}

fn remove_dom_attribute(doc: &mut Document, id: NodeId, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let Some(node) = doc.nodes.get_mut(id) else {
        return false;
    };
    if !matches!(node.kind, NodeKind::Element { .. }) {
        return false;
    }
    node.attrs
        .retain(|(key, _)| !key.eq_ignore_ascii_case(&name));
    true
}

fn is_descendant(doc: &Document, ancestor: NodeId, node: NodeId) -> bool {
    let mut current = doc.nodes.get(ancestor).and_then(|n| n.parent);
    while let Some(id) = current {
        if id == node {
            return true;
        }
        current = doc.nodes.get(id).and_then(|n| n.parent);
    }
    false
}

fn insert_node_before(
    doc: &mut Document,
    parent: NodeId,
    child: NodeId,
    reference: Option<NodeId>,
) -> bool {
    if parent >= doc.nodes.len() || child >= doc.nodes.len() || parent == child || child == doc.root
    {
        return false;
    }
    if let Some(reference) = reference {
        if doc.nodes.get(reference).and_then(|node| node.parent) != Some(parent) {
            return false;
        }
    }
    let is_fragment = matches!(
        doc.nodes.get(child).map(|node| &node.kind),
        Some(NodeKind::Document)
    );
    if !is_fragment && is_descendant(doc, parent, child) {
        return false;
    }
    if !is_fragment && reference == Some(child) {
        return true;
    }

    let insert_nodes = if is_fragment {
        child_node_ids(doc, child)
    } else {
        vec![child]
    };
    if insert_nodes
        .iter()
        .any(|candidate| *candidate == parent || is_descendant(doc, parent, *candidate))
    {
        return false;
    }
    for candidate in &insert_nodes {
        if let Some(old_parent) = doc.nodes.get(*candidate).and_then(|node| node.parent) {
            if let Some(node) = doc.nodes.get_mut(old_parent) {
                node.children.retain(|id| id != candidate);
            }
        }
        if let Some(node) = doc.nodes.get_mut(*candidate) {
            node.parent = None;
        }
    }

    let mut insert_at = match reference {
        Some(reference) => {
            let Some(index) = doc.nodes[parent]
                .children
                .iter()
                .position(|id| *id == reference)
            else {
                return false;
            };
            index
        }
        None => doc.nodes[parent].children.len(),
    };
    for candidate in insert_nodes {
        let Some(node) = doc.nodes.get_mut(candidate) else {
            return false;
        };
        node.parent = Some(parent);
        doc.nodes[parent].children.insert(insert_at, candidate);
        insert_at += 1;
    }
    true
}

fn first_connected_element(
    doc: &Document,
    mut matches: impl FnMut(&Document, NodeId) -> bool,
) -> Option<NodeId> {
    let mut stack = vec![doc.root];
    while let Some(id) = stack.pop() {
        let node = doc.nodes.get(id)?;
        if doc.tag_name(id) != Some("template") {
            for &child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        if id != doc.root && doc.tag_name(id).is_some() && matches(doc, id) {
            return Some(id);
        }
    }
    None
}

fn descendant_element_ids(doc: &Document, scope: NodeId) -> Vec<NodeId> {
    let Some(root) = doc.nodes.get(scope) else {
        return Vec::new();
    };
    let mut pending = root.children.iter().rev().copied().collect::<Vec<_>>();
    let mut elements = Vec::new();
    let mut visited = 0;
    while let Some(id) = pending.pop() {
        if visited >= MAX_DOM_NODES {
            break;
        }
        visited += 1;
        let Some(node) = doc.nodes.get(id) else {
            continue;
        };
        let is_element = matches!(&node.kind, NodeKind::Element { .. });
        let is_template = doc.tag_name(id) == Some("template");
        if is_element {
            elements.push(id);
        }
        if !is_template {
            pending.extend(node.children.iter().rev().copied());
        }
    }
    elements
}

fn elements_by_class_name(doc: &Document, scope: NodeId, class_names: &str) -> Vec<NodeId> {
    if class_names.len() > MAX_ATTRIBUTE_BYTES {
        return Vec::new();
    }
    let wanted = class_names.split_ascii_whitespace().collect::<Vec<_>>();
    if wanted.is_empty() {
        return Vec::new();
    }
    descendant_element_ids(doc, scope)
        .into_iter()
        .filter(|id| {
            let Some(classes) = doc.attr(*id, "class") else {
                return false;
            };
            wanted.iter().all(|name| {
                classes
                    .split_ascii_whitespace()
                    .any(|candidate| candidate == *name)
            })
        })
        .collect()
}

fn elements_by_tag_name(doc: &Document, scope: NodeId, tag_name: &str) -> Vec<NodeId> {
    if tag_name.is_empty() || tag_name.len() > 256 {
        return Vec::new();
    }
    if tag_name == "*" {
        return descendant_element_ids(doc, scope);
    }
    descendant_element_ids(doc, scope)
        .into_iter()
        .filter(|id| {
            doc.tag_name(*id)
                .is_some_and(|tag| tag.eq_ignore_ascii_case(tag_name))
        })
        .collect()
}

fn element_id_array<'js>(ctx: &Ctx<'js>, ids: Vec<NodeId>) -> JsResult<Array<'js>> {
    let results = Array::new(ctx.clone())?;
    for (index, id) in ids.into_iter().enumerate() {
        results.set(index, element_object(ctx, id)?)?;
    }
    Ok(results)
}

const JAVASCRIPT_MIME_TYPE_ESSENCES: &[&str] = &[
    "application/ecmascript",
    "application/javascript",
    "application/x-ecmascript",
    "application/x-javascript",
    "text/ecmascript",
    "text/javascript",
    "text/javascript1.0",
    "text/javascript1.1",
    "text/javascript1.2",
    "text/javascript1.3",
    "text/javascript1.4",
    "text/javascript1.5",
    "text/jscript",
    "text/livescript",
    "text/x-ecmascript",
    "text/x-javascript",
];

/// Match the MIME essence strings recognized as JavaScript by the MIME Sniffing Standard.
pub fn is_javascript_mime_type_essence(value: &str) -> bool {
    JAVASCRIPT_MIME_TYPE_ESSENCES
        .iter()
        .any(|essence| value.eq_ignore_ascii_case(essence))
}

fn classic_script(doc: &Document, id: NodeId) -> bool {
    let Some(node) = doc.nodes.get(id) else {
        return false;
    };
    if !matches!(&node.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("script")) {
        return false;
    }
    match doc.attr(id, "type") {
        None | Some("") => true,
        Some(value) => is_javascript_mime_type_essence(
            value.trim_matches(|character: char| character.is_ascii_whitespace()),
        ),
    }
}

fn external_module_script(doc: &Document, id: NodeId) -> bool {
    doc.attr(id, "type")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("module"))
        && doc.attr(id, "src").is_some()
}

fn exception_summary(ctx: &Ctx<'_>, error: &rquickjs::Error) -> String {
    if matches!(error, rquickjs::Error::Exception) {
        let exception = ctx.catch();
        let formatted = ctx
            .eval::<Function, _>(
                r#"value => {
                    if (value && (typeof value === "object" || typeof value === "function")) {
                      const name = typeof value.name === "string" && value.name ? value.name : "Error";
                      const message = typeof value.message === "string" ? value.message : String(value);
                      const stack = typeof value.stack === "string" ? value.stack : "";
                      return name + ": " + message + (stack ? "\n" + stack : "");
                    }
                    return String(value);
                  }"#,
            )
            .and_then(|format| format.call::<_, String>((exception,)));
        if let Ok(message) = formatted {
            return message.chars().take(2048).collect();
        }
    }
    error.to_string().chars().take(2048).collect()
}

fn navigation_requested(ctx: &Ctx<'_>) -> bool {
    ctx.globals()
        .get::<_, Function>("__kilnHasNavigationRequest")
        .ok()
        .and_then(|check| check.call::<_, bool>(()).ok())
        .unwrap_or(false)
}

fn drain_pending_jobs(
    ctx: &Ctx<'_>,
    started: Instant,
    script_limit: Duration,
    report: &mut ScriptReport,
) {
    if started.elapsed() >= script_limit {
        return;
    }
    if let Err(error) = ctx.drain_jobs() {
        if started.elapsed() < script_limit {
            report.errors.push(
                format!("Promise job: {error:?}")
                    .chars()
                    .take(512)
                    .collect(),
            );
        }
    }
}

fn eval_source(
    ctx: &Ctx<'_>,
    script_started: &SyncCell<Instant>,
    active_script_limit: &SyncCell<Duration>,
    script_id: NodeId,
    source: &str,
    script_limit: Duration,
    report: &mut ScriptReport,
) -> bool {
    let previous_script_limit = active_script_limit.replace(script_limit);
    let started = Instant::now();
    let timeouts_before = report.timeouts;
    let label = with_doc(|doc| {
        let label = if let Some(source) = doc.attr(script_id, "src") {
            format!(
                "script node {script_id} src={}",
                source.chars().take(180).collect::<String>()
            )
        } else {
            let index = scripts_in_order(doc)
                .iter()
                .position(|id| *id == script_id)
                .map(|index| index + 1)
                .unwrap_or_default();
            format!("inline script #{index} node {script_id}")
        };
        label
    })
    .unwrap_or_else(|| format!("script node {script_id}"));
    script_started.set(started);
    let _active_script = ActiveScriptGuard::install(script_id);
    let mut options = EvalOptions::default();
    // HTML classic scripts are non-strict unless their source opts in with a directive.
    options.strict = false;
    match ctx.eval_with_options::<(), _>(source, options) {
        Ok(()) => report.executed += 1,
        Err(err) => {
            let text = exception_summary(ctx, &err);
            if text.to_ascii_lowercase().contains("interrupt") || started.elapsed() >= script_limit
            {
                report.timeouts += 1;
            } else {
                report.errors.push(format!("{label}: {text}"));
            }
        }
    }
    drain_pending_jobs(ctx, started, script_limit, report);
    if started.elapsed() >= script_limit && report.timeouts == timeouts_before {
        report.timeouts += 1;
    }
    let requested = navigation_requested(ctx);
    active_script_limit.set(previous_script_limit);
    requested
}

fn scripts_in_order(doc: &Document) -> Vec<NodeId> {
    fn walk(doc: &Document, id: NodeId, out: &mut Vec<NodeId>) {
        if matches!(&doc.nodes.get(id).map(|n| &n.kind), Some(NodeKind::Element { tag }) if tag.eq_ignore_ascii_case("script"))
        {
            out.push(id);
        }
        if doc.tag_name(id) == Some("template") {
            return;
        }
        for &child in &doc
            .nodes
            .get(id)
            .map(|n| n.children.clone())
            .unwrap_or_default()
        {
            walk(doc, child, out);
        }
    }
    let mut out = Vec::new();
    walk(doc, doc.root, &mut out);
    out
}

fn valid_event_name(event_type: &str) -> bool {
    event_type.len() <= MAX_EVENT_TYPE_BYTES
}

fn supported_user_event_type(event_type: &str) -> bool {
    matches!(
        event_type,
        "click" | "input" | "change" | "submit" | "invalid" | "load" | "error"
    )
}

/// One isolated, bounded JavaScript context owned by a single page.
///
/// The context survives user events so script globals, closures, and registered listeners keep
/// their state for the lifetime of the page. It is dropped with the page on navigation.
#[derive(Clone, Debug)]
pub struct BrowserFetchResponse {
    pub url: String,
    pub status: u16,
    pub body: String,
    pub content_type: Option<String>,
}

type FetchHandler = Rc<RefCell<dyn FnMut(&str) -> Result<BrowserFetchResponse, String>>>;

/// A `Copy` value shared with the QuickJS interrupt handler, which must be `Send`
/// so a whole page (script runtime included) can be built on a loader thread.
pub(crate) struct SyncCell<T: Copy>(std::sync::Mutex<T>);

impl<T: Copy> SyncCell<T> {
    fn new(value: T) -> Self {
        Self(std::sync::Mutex::new(value))
    }
    fn get(&self) -> T {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn set(&self, value: T) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = value;
    }
    fn replace(&self, value: T) -> T {
        std::mem::replace(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()), value)
    }
}

pub struct PageScript {
    // Keep Context before Runtime so the context is dropped before its owning runtime.
    context: Context,
    _runtime: Runtime,
    script_started: Arc<SyncCell<Instant>>,
    active_script_limit: Arc<SyncCell<Duration>>,
}

impl PageScript {
    #[cfg(test)]
    pub fn new() -> Result<Self, String> {
        Self::new_with_url("https://kiln.invalid/")
    }

    pub fn new_with_url(initial_url: &str) -> Result<Self, String> {
        Self::new_with_url_inner(initial_url, None)
    }

    pub fn new_with_url_and_fetcher<F>(initial_url: &str, fetcher: F) -> Result<Self, String>
    where
        F: FnMut(&str) -> Result<BrowserFetchResponse, String> + 'static,
    {
        let fetcher: FetchHandler = Rc::new(RefCell::new(fetcher));
        Self::new_with_url_inner(initial_url, Some(fetcher))
    }

    fn new_with_url_inner(
        initial_url: &str,
        fetcher: Option<FetchHandler>,
    ) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|err| format!("runtime: {err}"))?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(STACK_LIMIT);
        let script_started = Arc::new(SyncCell::new(Instant::now()));
        let active_script_limit = Arc::new(SyncCell::new(SCRIPT_LIMIT));
        let interrupt_clock = Arc::clone(&script_started);
        let interrupt_limit = Arc::clone(&active_script_limit);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            interrupt_clock.get().elapsed() >= interrupt_limit.get()
        })));
        let context = Context::full(&runtime).map_err(|err| format!("context: {err}"))?;
        context
            .with(|ctx| -> JsResult<()> {
                let globals = ctx.globals();
                Class::<Element>::define(&globals)?;
                Class::<StyleDeclaration>::define(&globals)?;
                Class::<DocumentFacade>::define(&globals)?;
                Class::<HtmlParserBridge>::define(&globals)?;
                let parser_bridge = Class::instance(
                    ctx.clone(),
                    HtmlParserBridge {
                        _marker: PhantomData,
                    },
                )?;
                globals.set("__kilnHtmlParserBridge", parser_bridge)?;
                crate::url_api::install(&ctx)?;
                crate::location_api::install(&ctx, initial_url)?;
                ctx.eval::<(), _>(r#"
                    globalThis.history = {
                      state: null,
                      length: 1,
                      scrollRestoration: "auto",
                      pushState(state) { this.state = state == null ? null : state; },
                      replaceState(state) { this.state = state == null ? null : state; },
                      back() {},
                      forward() {},
                      go() {}
                    };
                    if (typeof globalThis.Intl === "undefined") {
                      class DateTimeFormatFallback {
                        constructor(locale, options = {}) {
                          this.locale = locale;
                          this.options = options;
                        }
                        static supportedLocalesOf(locales) { return Array.from(locales || []); }
                        format(value = new Date()) {
                          const date = value instanceof Date ? value : new Date(value);
                          const parts = this.formatToParts(date);
                          if (!parts.length) return date.toISOString();
                          const separator = this.options.year && this.options.month && this.options.day ? "-" : ":";
                          return parts.map(part => part.value).join(separator);
                        }
                        formatToParts(value = new Date()) {
                          const date = value instanceof Date ? value : new Date(value);
                          const pad = (number, option) => option === "2-digit"
                            ? String(number).padStart(2, "0") : String(number);
                          const values = {
                            year: String(date.getUTCFullYear()),
                            month: pad(date.getUTCMonth() + 1, this.options.month),
                            day: pad(date.getUTCDate(), this.options.day),
                            hour: pad(date.getUTCHours(), this.options.hour),
                            minute: pad(date.getUTCMinutes(), this.options.minute),
                            second: pad(date.getUTCSeconds(), this.options.second)
                          };
                          return ["year", "month", "day", "hour", "minute", "second"]
                            .filter(type => this.options[type])
                            .map(type => ({ type, value: values[type] }));
                        }
                      }
                      class NumberFormatFallback {
                        constructor(locale, options = {}) { this.options = options; }
                        format(value) {
                          const number = Number(value);
                          return Number.isFinite(number) ? String(number) : String(value);
                        }
                      }
                      class ListFormatFallback {
                        constructor(locale, options = {}) { this.options = options; }
                        formatToParts(values) {
                          const items = Array.from(values || [], value => String(value));
                          return items.flatMap((value, index) => index === items.length - 1
                            ? [{ type: "element", value }]
                            : [{ type: "element", value }, { type: "literal", value: ", " }]);
                        }
                        format(values) { return this.formatToParts(values).map(part => part.value).join(""); }
                      }
                      globalThis.Intl = {
                        DateTimeFormat: DateTimeFormatFallback,
                        NumberFormat: NumberFormatFallback,
                        ListFormat: ListFormatFallback
                      };
                    }
                    Error.stackTraceLimit = 50;
                    globalThis.matchMedia = query => ({
                      matches: false,
                      media: String(query),
                      onchange: null,
                      addListener() {},
                      removeListener() {},
                      addEventListener() {},
                      removeEventListener() {},
                      dispatchEvent() { return true; }
                    });
                    globalThis.getComputedStyle = element => {
                      if (!element || element.nodeType !== 1) throw new TypeError("getComputedStyle expects an element");
                      const inline = element.style;
                      const tag = String(element.localName || "").toLowerCase();
                      const blockTags = new Set([
                        "html", "body", "address", "article", "aside", "blockquote", "div", "dl", "fieldset",
                        "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header",
                        "hr", "main", "nav", "ol", "p", "pre", "section", "table", "ul"
                      ]);
                      const inlineTags = new Set([
                        "a", "abbr", "b", "bdi", "bdo", "cite", "code", "em", "i", "label", "q", "s", "small",
                        "span", "strong", "sub", "sup", "time", "u"
                      ]);
                      const inlineBlockTags = new Set(["button", "input", "select", "textarea", "img"]);
                      const fallback = property => {
                        const name = String(property).replace(/[A-Z]/g, char => "-" + char.toLowerCase());
                        if (name === "display") {
                          if (blockTags.has(tag)) return "block";
                          if (inlineBlockTags.has(tag)) return "inline-block";
                          if (inlineTags.has(tag) || tag === "svg") return "inline";
                          return "block";
                        }
                        if (name === "opacity") return "1";
                        if (name === "position") return "static";
                        if (name === "visibility") return "visible";
                        return "";
                      };
                      const valueFor = property => {
                        const value = inline.getPropertyValue(String(property));
                        return value === "" ? fallback(property) : value;
                      };
                      return new Proxy({}, {
                        get(_object, key) {
                          if (key === "getPropertyValue") return valueFor;
                          if (key === "getPropertyPriority") return () => "";
                          if (key === "item") return index => inline.item(index);
                          if (key === "length") return inline.length;
                          if (key === "parentRule") return null;
                          return typeof key === "string" ? valueFor(key) : undefined;
                        },
                        set() { return false; }
                      });
                    };
                    globalThis.__kilnCreateNodeList = items => {
                      Object.defineProperty(items, "item", {
                        configurable: true,
                        value(index) {
                          const position = Number(index);
                          return Number.isInteger(position) && position >= 0 && position < items.length
                            ? items[position] : null;
                        }
                      });
                      return items;
                    };
                    globalThis.__kilnCreateClassList = element => {
                      const cache = globalThis.__kilnClassLists || (globalThis.__kilnClassLists = new WeakMap());
                      const existing = cache.get(element);
                      if (existing) return existing;
                      const tokens = () => element.className.split(/\\s+/).filter(Boolean);
                      const validToken = value => {
                        const token = String(value);
                        if (!token || /\\s/.test(token)) throw new TypeError("classList token must be non-empty and contain no whitespace");
                        return token;
                      };
                      const list = {
                        get value() { return element.className; },
                        set value(value) { element.className = String(value); },
                        get length() { return tokens().length; },
                        item(index) { return tokens()[Number(index)] || null; },
                        contains(value) { return tokens().includes(validToken(value)); },
                        add(...values) {
                          const current = tokens();
                          for (const value of values) {
                            const token = validToken(value);
                            if (!current.includes(token)) current.push(token);
                          }
                          element.className = current.join(" ");
                        },
                        remove(...values) {
                          const removed = new Set(values.map(validToken));
                          element.className = tokens().filter(token => !removed.has(token)).join(" ");
                        },
                        toggle(value, force) {
                          const token = validToken(value);
                          const current = tokens();
                          const present = current.includes(token);
                          const shouldAdd = force === undefined ? !present : Boolean(force);
                          if (shouldAdd && !present) current.push(token);
                          if (!shouldAdd && present) current.splice(current.indexOf(token), 1);
                          element.className = current.join(" ");
                          return shouldAdd;
                        },
                        toString() { return element.className; },
                        [Symbol.iterator]() { return tokens()[Symbol.iterator](); }
                      };
                      cache.set(element, list);
                      return list;
                    };
                    globalThis.__kilnCreateAttributes = items => {
                      const attributes = Object.create(null);
                      Object.defineProperty(attributes, "length", { value: items.length });
                      for (let index = 0; index < items.length; index++) {
                        const [name, value] = items[index];
                        const attribute = {
                          name, value, nodeName: name, nodeValue: value,
                          specified: true, expando: false
                        };
                        attributes[index] = attribute;
                        attributes[name] = attribute;
                      }
                      attributes.item = index => attributes[Number(index)] || null;
                      attributes.getNamedItem = name => attributes[String(name).toLowerCase()] || null;
                      return attributes;
                    };
                    globalThis.__kilnCreateStyleProxy = function(target) {
                      function cssName(key) {
                        return key === "cssFloat" ? "float" : key.replace(/[A-Z]/g, c => "-" + c.toLowerCase());
                      }
                      return new Proxy(target, {
                        get(object, key) {
                          if (typeof key !== "string" || key in object) {
                            const value = Reflect.get(object, key, object);
                            return typeof value === "function" ? value.bind(object) : value;
                          }
                          return object.getPropertyValue(cssName(key));
                        },
                        set(object, key, value) {
                          if (typeof key !== "string" || key in object) {
                            return Reflect.set(object, key, value, object);
                          }
                          object.setProperty(cssName(key), String(value));
                          return true;
                        }
                      });
                    };
                "#)?;
                ctx.eval::<(), _>(r#"
                    (function() {
                      const elements = new Map();
                      Object.defineProperty(globalThis, "__kilnGetElement", {
                        value: id => elements.get(id)
                      });
                      Object.defineProperty(globalThis, "__kilnCacheElement", {
                        value: (id, element, capacity) => {
                          if (!elements.has(id) && elements.size >= capacity) return false;
                          elements.set(id, element);
                          return true;
                        }
                      });
                    })();
                "#)?;
                let document = Class::instance(
                    ctx.clone(),
                    DocumentFacade {
                        _marker: PhantomData,
                        document_url: initial_url.to_string(),
                    },
                )?;
                globals.set("document", document)?;
                globals.set("window", globals.clone())?;
                globals.set("self", globals.clone())?;
                globals.set("parent", globals.clone())?;
                let element_prototype = Class::<Element>::prototype(&ctx)?
                    .ok_or_else(|| rquickjs::Error::new_from_js("Element", "prototype unavailable"))?;
                let document_prototype = Class::<DocumentFacade>::prototype(&ctx)?
                    .ok_or_else(|| rquickjs::Error::new_from_js("Document", "prototype unavailable"))?;
                globals.set("__kilnElementPrototype", element_prototype)?;
                globals.set("__kilnDocumentPrototype", document_prototype)?;
                ctx.eval::<(), _>(r#"
                    (function() {
                      function Node() { throw new TypeError("Illegal constructor"); }
                      function Element() { throw new TypeError("Illegal constructor"); }
                      Element.prototype = globalThis.__kilnElementPrototype;
                      function Document() { throw new TypeError("Illegal constructor"); }
                      Document.prototype = globalThis.__kilnDocumentPrototype;
                      const nodeTypes = {
                        ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8,
                        DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11
                      };
                      Object.assign(Node, nodeTypes);
                      Object.assign(Node.prototype, nodeTypes);
                      Object.setPrototypeOf(Element.prototype, Node.prototype);
                      Object.setPrototypeOf(Document.prototype, Node.prototype);
                      Element.prototype.getBoundingClientRect = function() {
                        const dimension = (property, attribute) => {
                          const styled = this.style.getPropertyValue(property);
                          const raw = styled || this.getAttribute(attribute) || "0";
                          const match = String(raw).trim().match(/^(-?\d+(?:\.\d+)?)(?:px)?$/i);
                          const value = match ? Number(match[1]) : 0;
                          return Number.isFinite(value) ? Math.max(0, value) : 0;
                        };
                        const width = dimension("width", "width");
                        const height = dimension("height", "height");
                        return { x: 0, y: 0, left: 0, top: 0, right: width, bottom: height, width, height };
                      };
                      function DocumentFragment() { throw new TypeError("Illegal constructor"); }
                      DocumentFragment.prototype = Object.create(Element.prototype);
                      Object.defineProperty(DocumentFragment.prototype, "constructor", { value: DocumentFragment });
                      globalThis.Node = Node;
                      globalThis.Element = Element;
                      globalThis.HTMLElement = Element;
                      globalThis.Document = Document;
                      globalThis.DocumentFragment = DocumentFragment;
                      function defineElementConstructor(name, parent) {
                        const constructor = function() { throw new TypeError("Illegal constructor"); };
                        Object.defineProperty(constructor, "name", {value: name});
                        constructor.prototype = Object.create(parent.prototype);
                        Object.defineProperty(constructor.prototype, "constructor", {value: constructor});
                        Object.setPrototypeOf(constructor, parent);
                        globalThis[name] = constructor;
                        return constructor;
                      }
                      const HTMLAnchorElement = defineElementConstructor("HTMLAnchorElement", Element);
                      const HTMLButtonElement = defineElementConstructor("HTMLButtonElement", Element);
                      const HTMLDivElement = defineElementConstructor("HTMLDivElement", Element);
                      const HTMLIFrameElement = defineElementConstructor("HTMLIFrameElement", Element);
                      const HTMLImageElement = defineElementConstructor("HTMLImageElement", Element);
                      const HTMLInputElement = defineElementConstructor("HTMLInputElement", Element);
                      const HTMLSelectElement = defineElementConstructor("HTMLSelectElement", Element);
                      const HTMLTextAreaElement = defineElementConstructor("HTMLTextAreaElement", Element);
                      HTMLInputElement.prototype.select = function() {};
                      HTMLTextAreaElement.prototype.select = function() {};
                      const SVGElement = defineElementConstructor("SVGElement", Element);
                      function CSSTransition() { throw new TypeError("Illegal constructor"); }
                      globalThis.CSSTransition = CSSTransition;
                      const htmlElementConstructors = {
                        a: HTMLAnchorElement,
                        button: HTMLButtonElement,
                        div: HTMLDivElement,
                        iframe: HTMLIFrameElement,
                        img: HTMLImageElement,
                        input: HTMLInputElement,
                        select: HTMLSelectElement,
                        textarea: HTMLTextAreaElement
                      };
                      const svgElementNames = new Set([
                        "svg", "g", "path", "circle", "ellipse", "line", "polygon", "polyline",
                        "rect", "text", "tspan", "defs", "use", "symbol", "clippath", "mask",
                        "lineargradient", "radialgradient", "stop", "title", "desc", "foreignobject"
                      ]);
                      const htmlNamespaceURI = "http://www.w3.org/1999/xhtml";
                      const svgNamespaceURI = "http://www.w3.org/2000/svg";
                      globalThis.__kilnSetElementPrototype = (element, tagName) => {
                        const tag = String(tagName).toLowerCase();
                        const isSvg = svgElementNames.has(tag);
                        Object.defineProperty(element, "namespaceURI", {
                          configurable: true, enumerable: true,
                          value: isSvg ? svgNamespaceURI : htmlNamespaceURI
                        });
                        const constructor = htmlElementConstructors[tag] ||
                          (isSvg ? SVGElement : null);
                        if (constructor) Object.setPrototypeOf(element, constructor.prototype);
                      };
                      globalThis.__kilnSetNamespacedElementPrototype = (element, namespaceKind) => {
                        const tag = String(element.localName || "").toLowerCase();
                        Object.defineProperty(element, "namespaceURI", {
                          configurable: true, enumerable: true,
                          value: namespaceKind === 1 ? svgNamespaceURI : namespaceKind === 2 ? htmlNamespaceURI : null
                        });
                        const constructor = namespaceKind === 1
                          ? SVGElement
                          : namespaceKind === 2
                            ? htmlElementConstructors[tag] || Element
                            : Element;
                        Object.setPrototypeOf(element, constructor.prototype);
                      };
                      globalThis.__kilnMarkDocumentFragment = fragment => {
                        Object.setPrototypeOf(fragment, DocumentFragment.prototype);
                        return fragment;
                      };
                      delete globalThis.__kilnElementPrototype;
                      delete globalThis.__kilnDocumentPrototype;
                    })();
                "#)?;
                ctx.eval::<(), _>(r#"
                    (function() {
                      function Image(width, height) {
                        const image = document.createElement("img");
                        function setDimension(name, value) {
                          const number = Number(value);
                          const reflected = Number.isFinite(number)
                            ? Math.min(10000000, Math.max(0, Math.floor(number)))
                            : 0;
                          image.setAttribute(name, String(reflected));
                        }
                        function getDimension(name) {
                          const value = image.getAttribute(name);
                          return value === null ? 0 : Number(value) || 0;
                        }
                        Object.defineProperties(image, {
                          src: {
                            configurable: true,
                            enumerable: true,
                            get() {
                              const source = image.getAttribute("src");
                              if (source === null || source === "") return "";
                              try {
                                const base = document.querySelector("base");
                                const baseHref = base === null ? location.href : base.getAttribute("href");
                                const documentBase = new URL(baseHref || location.href, location.href).href;
                                return new URL(source, documentBase).href;
                              } catch (_) {
                                return source;
                              }
                            },
                            set(value) { image.setAttribute("src", String(value)); }
                          },
                          width: {
                            configurable: true,
                            enumerable: true,
                            get() { return getDimension("width"); },
                            set(value) { setDimension("width", value); }
                          },
                          height: {
                            configurable: true,
                            enumerable: true,
                            get() { return getDimension("height"); },
                            set(value) { setDimension("height", value); }
                          }
                        });
                        if (Object.getPrototypeOf(Image.prototype) !== Object.getPrototypeOf(image)) {
                          Object.setPrototypeOf(Image.prototype, Object.getPrototypeOf(image));
                        }
                        Object.setPrototypeOf(image, Image.prototype);
                        if (arguments.length > 0) image.width = width;
                        if (arguments.length > 1) image.height = height;
                        return image;
                      }
                      globalThis.Image = Image;
                    })();
                "#)?;
                ctx.eval::<(), _>(r#"
                    (function() {
                      const consoleObject = {};
                      const noop = function() {};
                      for (const method of [
                        "assert", "clear", "count", "countReset", "debug", "dir", "dirxml",
                        "error", "group", "groupCollapsed", "groupEnd", "info", "log", "profile",
                        "profileEnd", "table", "time", "timeEnd", "timeLog", "timeStamp", "trace", "warn"
                      ]) consoleObject[method] = noop;
                      consoleObject.exception = consoleObject.error;
                      globalThis.console = consoleObject;
                    })();
                "#)?;
                globals.set("__kilnUserAgent", crate::USER_AGENT)?;
                ctx.eval::<(), _>(r#"
                    (function() {
                      const navigatorObject = {};
                      Object.defineProperties(navigatorObject, {
                        userAgent: {value: globalThis.__kilnUserAgent, enumerable: true},
                        platform: {value: "Linux x86_64", enumerable: true},
                        language: {value: "en", enumerable: true},
                        languages: {value: ["en"], enumerable: true},
                        onLine: {value: true, enumerable: true},
                        cookieEnabled: {value: true, enumerable: true}
                      });
                      Object.defineProperty(globalThis, "navigator", {
                        value: navigatorObject,
                        writable: false,
                        configurable: false,
                        enumerable: true
                      });
                    })();
                    delete globalThis.__kilnUserAgent;
                "#)?;
                if let Some(fetcher) = fetcher {
                    let native_fetch = Function::new(
                        ctx.clone(),
                        move |url: String| -> JsResult<String> {
                            let result = fetcher
                                .borrow_mut()(&url)
                                .map_err(|_| rquickjs::Error::new_from_js("fetch", "Failed to fetch"))?;
                            let payload = serde_json::json!({
                                "url": result.url,
                                "status": result.status,
                                "body": result.body,
                                "contentType": result.content_type.unwrap_or_default()
                            });
                            serde_json::to_string(&payload)
                                .map_err(|_| rquickjs::Error::new_from_js("fetch", "Failed to fetch"))
                        },
                    )?;
                    globals.set("__kilnNativeFetch", native_fetch)?;
                    ctx.eval::<(), _>(r#"
                        (function() {
                          const nativeFetch = globalThis.__kilnNativeFetch;
                          function createResponse(data) {
                            let bodyUsed = false;
                            const contentType = data.contentType || "";
                            const headers = {
                              get(name) { return String(name).toLowerCase() === "content-type" && contentType ? contentType : null; },
                              has(name) { return String(name).toLowerCase() === "content-type" && !!contentType; },
                              forEach(callback, thisArg) {
                                if (contentType && typeof callback === "function") callback.call(thisArg, contentType, "content-type", headers);
                              }
                            };
                            const response = Object.create(Response.prototype);
                            Object.defineProperties(response, {
                              url: {value: data.url, enumerable: true},
                              status: {value: data.status, enumerable: true},
                              statusText: {value: "", enumerable: true},
                              ok: {value: data.status >= 200 && data.status < 300, enumerable: true},
                              redirected: {value: data.url !== data.requestedUrl, enumerable: true},
                              type: {value: "basic", enumerable: true},
                              headers: {value: headers, enumerable: true},
                              bodyUsed: {get() { return bodyUsed; }, enumerable: true}
                            });
                            function consume() {
                              if (bodyUsed) return Promise.reject(new TypeError("Response body is already used"));
                              bodyUsed = true;
                              return Promise.resolve(data.body);
                            }
                            response.text = consume;
                            response.json = function() {
                              return consume().then(value => JSON.parse(value));
                            };
                            response.clone = function() {
                              if (bodyUsed) throw new TypeError("Response body is already used");
                              return createResponse(data);
                            };
                            return response;
                          }
                          globalThis.Response = function Response(body, init) {
                            const options = init || {};
                            const status = options.status === undefined ? 200 : Number(options.status);
                            return createResponse({
                              url: "",
                              requestedUrl: "",
                              status: Number.isFinite(status) ? status : 200,
                              body: body == null ? "" : String(body),
                              contentType: ""
                            });
                          };
                          globalThis.fetch = function fetch(input, init) {
                            const options = init || {};
                            const method = options.method === undefined ? "GET" : String(options.method).toUpperCase();
                            if (method !== "GET" || (options.body !== undefined && options.body !== null)) {
                              return Promise.reject(new TypeError("Kiln fetch currently supports GET requests only"));
                            }
                            let requestedUrl;
                            try {
                              const inputUrl = input && typeof input === "object" && typeof input.url === "string"
                                ? input.url : String(input);
                              requestedUrl = inputUrl;
                            } catch (_) {
                              return Promise.reject(new TypeError("Invalid fetch URL"));
                            }
                            try {
                              const data = JSON.parse(nativeFetch(requestedUrl));
                              data.requestedUrl = requestedUrl;
                              return Promise.resolve(createResponse(data));
                            } catch (_) {
                              return Promise.reject(new TypeError("Failed to fetch"));
                            }
                          };
                          delete globalThis.__kilnNativeFetch;
                        })();
                    "#)?;
                }
                ctx.eval::<(), _>(r#"
                    (function() {
                      const listeners = [];
                      const maxRegisteredListeners = 8192;
                      let sourceBytes = 0;
                      let eventErrors = [];
                      let viewportScrollY = 0;
                      Object.defineProperties(globalThis, {
                        scrollY: {get: () => viewportScrollY, enumerable: true},
                        pageYOffset: {get: () => viewportScrollY, enumerable: true}
                      });
                      globalThis.__kilnSetScrollY = function(value) {
                        const next = Number(value);
                        viewportScrollY = Number.isFinite(next) ? Math.max(0, next) : 0;
                      };

                      globalThis.__kilnAddListener = function(nodeId, type, callback) {
                        if (typeof callback !== "function") return false;
                        if (listeners.some(x => x.nodeId === nodeId && x.type === type && x.callback === callback)) return true;
                        const source = Function.prototype.toString.call(callback);
                        if (listeners.length >= maxRegisteredListeners || source.length > 524288 || sourceBytes + source.length > 524288) {
                          return false;
                        }
                        listeners.push({nodeId, type, callback, sourceLength: source.length});
                        sourceBytes += source.length;
                        return true;
                      };

                      globalThis.__kilnRemoveListener = function(nodeId, type, callback) {
                        const index = listeners.findIndex(x => x.nodeId === nodeId && x.type === type && x.callback === callback);
                        if (index < 0) return false;
                        sourceBytes -= listeners[index].sourceLength;
                        listeners.splice(index, 1);
                        return true;
                      };
                      const dom0Handlers = new Map();
                      const dom0Key = (nodeId, type) => String(nodeId) + ":" + type;
                      globalThis.__kilnGetDom0Handler = function(nodeId, type) {
                        return dom0Handlers.get(dom0Key(nodeId, type)) || null;
                      };
                      globalThis.__kilnSetDom0Handler = function(nodeId, type, handler) {
                        const key = dom0Key(nodeId, type);
                        const previous = dom0Handlers.get(key);
                        if (previous === handler) return true;
                        if (previous) globalThis.__kilnRemoveListener(nodeId, type, previous);
                        dom0Handlers.delete(key);
                        if (typeof handler !== "function") return true;
                        if (!globalThis.__kilnAddListener(nodeId, type, handler)) {
                          if (previous && globalThis.__kilnAddListener(nodeId, type, previous)) {
                            dom0Handlers.set(key, previous);
                          }
                          return false;
                        }
                        dom0Handlers.set(key, handler);
                        return true;
                      };

                      const dynamicScriptQueue = [];
                      const dynamicScriptNodeIds = new Set();
                      globalThis.__kilnQueueDynamicScript = function(nodeId) {
                        const id = Number(nodeId);
                        if (!Number.isSafeInteger(id) || id < 0 ||
                            dynamicScriptNodeIds.has(id) ||
                            dynamicScriptNodeIds.size >= 32) return false;
                        dynamicScriptNodeIds.add(id);
                        dynamicScriptQueue.push(id);
                        return true;
                      };
                      globalThis.__kilnTakeDynamicScriptQueue = function() {
                        return JSON.stringify(dynamicScriptQueue.splice(0, dynamicScriptQueue.length));
                      };

                      const timers = [];
                      let nextTimerId = 1;
                      function scheduleTimer(callback, delay, args, repeating) {
                        if (typeof callback !== "function" || timers.length >= 256) return 0;
                        let milliseconds = Number(delay);
                        if (!Number.isFinite(milliseconds)) milliseconds = 0;
                        milliseconds = Math.floor(Math.min(2147483647, Math.max(0, milliseconds)));
                        let id = nextTimerId;
                        do {
                          id = nextTimerId++;
                          if (nextTimerId > 2147483647) nextTimerId = 1;
                        } while (timers.some(timer => timer.id === id));
                        timers.push({
                          id,
                          callback,
                          args,
                          due: Date.now() + milliseconds,
                          interval: repeating ? Math.max(1, milliseconds) : 0
                        });
                        return id;
                      }
                      globalThis.setTimeout = function(callback, delay, ...args) {
                        return scheduleTimer(callback, delay, args, false);
                      };
                      // QuickJS exposes a host setImmediate, but its callbacks are
                      // outside Kiln's browser-loop pump. Route it through the same
                      // bounded queue so libraries such as React can finish commits.
                      globalThis.setImmediate = function(callback, ...args) {
                        return scheduleTimer(callback, 0, args, false);
                      };
                      globalThis.setInterval = function(callback, delay, ...args) {
                        return scheduleTimer(callback, delay, args, true);
                      };
                      globalThis.clearTimeout = globalThis.clearInterval = function(id) {
                        const index = timers.findIndex(timer => timer.id === Number(id));
                        if (index >= 0) timers.splice(index, 1);
                      };
                      globalThis.clearImmediate = globalThis.clearTimeout;
                      globalThis.__kilnRunDueTimers = function(limit) {
                        eventErrors = [];
                        const now = Date.now();
                        const ready = timers
                          .filter(timer => timer.due <= now)
                          .sort((a, b) => a.due - b.due || a.id - b.id)
                          .slice(0, limit);
                        let called = 0;
                        for (const timer of ready) {
                          const index = timers.findIndex(item => item.id === timer.id);
                          if (index < 0) continue;
                          timers.splice(index, 1);
                          if (timer.interval > 0) {
                            timer.due = Date.now() + timer.interval;
                            timers.push(timer);
                          }
                          try {
                            timer.callback.apply(globalThis, timer.args);
                          } catch (error) {
                            const stack = error && error.stack ? String(error.stack) : "";
                            let source = "";
                            try { source = Function.prototype.toString.call(timer.callback).slice(0, 256); } catch (_) {}
                            eventErrors.push((String(error) + (stack ? "\n" + stack : "") +
                              "\ntimer id=" + timer.id + " " + (timer.callback.name || "anonymous") +
                              " source=" + source).slice(0, 4096));
                          }
                          called += 1;
                        }
                        return called;
                      };

                      globalThis.addEventListener = function(type, callback) {
                        const eventType = String(type);
                        if (eventType.length > 256) throw new TypeError("event type limit exceeded");
                        if (!globalThis.__kilnAddListener(10002, eventType, callback)) throw new Error("event listener limit exceeded");
                      };
                      globalThis.removeEventListener = function(type, callback) {
                        const eventType = String(type);
                        if (eventType.length > 256) throw new TypeError("event type limit exceeded");
                        globalThis.__kilnRemoveListener(10002, eventType, callback);
                      };

                      globalThis.Event = class Event {
                        constructor(type, init = {}) {
                          const options = init == null ? {} : Object(init);
                          this.type = String(type);
                          this.bubbles = Boolean(options.bubbles);
                          this.cancelable = Boolean(options.cancelable);
                          this.composed = Boolean(options.composed);
                          this.target = null;
                          this.currentTarget = null;
                          this.eventPhase = 0;
                          this.defaultPrevented = false;
                          this.timeStamp = Date.now();
                          this.isTrusted = false;
                          this.__propagationStopped = false;
                          this.__immediateStopped = false;
                        }
                        preventDefault() { if (this.cancelable) this.defaultPrevented = true; }
                        stopPropagation() { this.__propagationStopped = true; }
                        stopImmediatePropagation() {
                          this.__immediateStopped = true;
                          this.__propagationStopped = true;
                        }
                        composedPath() { return this.target ? [this.target] : []; }
                      };

                      globalThis.__kilnBeginEvent = function(type, target, bubbles = true, cancelable = true) {
                        eventErrors = [];
                        globalThis.__kilnActiveEvent = {
                          type: type,
                          target: target,
                          currentTarget: null,
                          eventPhase: 0,
                          bubbles: bubbles,
                          cancelable: cancelable,
                          defaultPrevented: false,
                          __propagationStopped: false,
                          __immediateStopped: false,
                          preventDefault: function() { if (this.cancelable) this.defaultPrevented = true; },
                          stopPropagation: function() { this.__propagationStopped = true; },
                          stopImmediatePropagation: function() { this.__immediateStopped = true; this.__propagationStopped = true; }
                        };
                      };

                      globalThis.__kilnSetCurrentTarget = function(currentTarget, isTarget, nodeId) {
                        const event = globalThis.__kilnActiveEvent;
                        if (!event) return;
                        if (nodeId === 10001) currentTarget = globalThis.document;
                        if (nodeId === 10002) currentTarget = globalThis.window;
                        event.currentTarget = currentTarget;
                        event.eventPhase = isTarget ? 2 : 3;
                      };

                      globalThis.__kilnDispatchAt = function(nodeId, currentTarget, isTarget, limit) {
                        const event = globalThis.__kilnActiveEvent;
                        if (!event || event.__immediateStopped) return 0;
                        if (nodeId === 10001) currentTarget = globalThis.document;
                        if (nodeId === 10002) currentTarget = globalThis.window;
                        event.currentTarget = currentTarget;
                        event.eventPhase = isTarget ? 2 : 3;
                        let called = 0;
                        for (const listener of listeners.slice()) {
                          if (listener.nodeId !== nodeId || listener.type !== event.type) continue;
                          if (called >= limit) break;
                          try {
                            listener.callback.call(currentTarget, event);
                            called += 1;
                          } catch (error) {
                            const message = String(error);
                            const stack = error && error.stack ? String(error.stack) : "";
                            let source = "";
                            try { source = Function.prototype.toString.call(listener.callback).slice(0, 256); } catch (_) {}
                            const origin = "listener " + listener.type + " node=" + listener.nodeId +
                              " " + (listener.callback.name || "anonymous") + " source=" + source;
                            eventErrors.push((message + (stack ? "\n" + stack : "") + "\n" + origin).slice(0, 4096));
                          }
                          if (event.__immediateStopped) break;
                        }
                        return called;
                      };

                      globalThis.__kilnDispatchScriptEvent = function(nodeId, target, event) {
                        if (!event || typeof event !== "object") throw new TypeError("Event object required");
                        const type = String(event.type);
                        if (!type || type.length > 256) throw new TypeError("event type limit exceeded");
                        if (globalThis.__kilnActiveEvent) throw new Error("event dispatch is already active");
                        eventErrors = [];
                        event.type = type;
                        event.target = target;
                        event.currentTarget = target;
                        event.eventPhase = 2;
                        event.__propagationStopped = false;
                        event.__immediateStopped = false;
                        globalThis.__kilnActiveEvent = event;
                        try {
                          globalThis.__kilnDispatchAt(nodeId, target, true, 256);
                        } finally {
                          event.currentTarget = null;
                          event.eventPhase = 0;
                          globalThis.__kilnActiveEvent = null;
                          globalThis.__kilnLastScriptEventErrors = eventErrors.slice();
                          eventErrors = [];
                        }
                        return !event.defaultPrevented;
                      };

                      globalThis.__kilnShouldStop = function() {
                        return !!(globalThis.__kilnActiveEvent && globalThis.__kilnActiveEvent.__propagationStopped);
                      };
                      globalThis.__kilnReadEventErrors = function() {
                        const result = eventErrors.join(" | ");
                        eventErrors = [];
                        return result;
                      };
                      globalThis.__kilnEndEvent = function() {
                        const event = globalThis.__kilnActiveEvent;
                        const prevented = !!(event && event.defaultPrevented);
                        if (event) {
                          event.currentTarget = null;
                          event.eventPhase = 0;
                        }
                        globalThis.__kilnActiveEvent = null;
                        return prevented;
                      };

                      globalThis.__kilnDispatchViewportScroll = function(limit) {
                        globalThis.__kilnBeginEvent("scroll", globalThis.document, true, false);
                        let called = globalThis.__kilnDispatchAt(10001, globalThis.document, true, limit);
                        if (!globalThis.__kilnShouldStop() && called < limit) {
                          called += globalThis.__kilnDispatchAt(10002, globalThis.window, false, limit - called);
                        }
                        globalThis.__kilnEndEvent();
                        return called;
                      };
                      globalThis.__kilnDispatchDOMContentLoaded = function(limit) {
                        const target = globalThis.document;
                        const event = {
                          type: "DOMContentLoaded",
                          target: target,
                          currentTarget: target,
                          eventPhase: 2,
                          bubbles: false,
                          cancelable: false,
                          defaultPrevented: false,
                          __propagationStopped: false,
                          __immediateStopped: false,
                          preventDefault: function() {},
                          stopPropagation: function() { this.__propagationStopped = true; },
                          stopImmediatePropagation: function() { this.__immediateStopped = true; this.__propagationStopped = true; }
                        };
                        eventErrors = [];
                        globalThis.__kilnActiveEvent = event;
                        let called = 0;
                        for (const listener of listeners.slice()) {
                          if (listener.nodeId !== 10001 || listener.type !== "DOMContentLoaded") continue;
                          if (called >= limit) break;
                          try {
                            listener.callback.call(target, event);
                            called += 1;
                          } catch (error) {
                            const message = String(error);
                            const stack = error && error.stack ? String(error.stack) : "";
                            let source = "";
                            try { source = Function.prototype.toString.call(listener.callback).slice(0, 256); } catch (_) {}
                            const origin = "listener " + listener.type + " node=" + listener.nodeId +
                              " " + (listener.callback.name || "anonymous") + " source=" + source;
                            eventErrors.push((message + (stack ? "\n" + stack : "") + "\n" + origin).slice(0, 4096));
                          }
                          if (event.__immediateStopped) break;
                        }
                        event.currentTarget = null;
                        event.eventPhase = 0;
                        globalThis.__kilnActiveEvent = null;
                        return called;
                      };
                      let windowLoadDispatched = false;
                      globalThis.__kilnDispatchWindowLoad = function(limit) {
                        if (windowLoadDispatched) return 0;
                        windowLoadDispatched = true;
                        const target = globalThis.window;
                        const event = {
                          type: "load",
                          target: target,
                          currentTarget: target,
                          eventPhase: 2,
                          bubbles: false,
                          cancelable: false,
                          defaultPrevented: false,
                          __propagationStopped: false,
                          __immediateStopped: false,
                          preventDefault: function() {},
                          stopPropagation: function() { this.__propagationStopped = true; },
                          stopImmediatePropagation: function() { this.__immediateStopped = true; this.__propagationStopped = true; }
                        };
                        eventErrors = [];
                        globalThis.__kilnActiveEvent = event;
                        const called = globalThis.__kilnDispatchAt(10002, target, true, limit);
                        event.currentTarget = null;
                        event.eventPhase = 0;
                        globalThis.__kilnActiveEvent = null;
                        return called;
                      };
                    })();
                "#)?;
                ctx.eval::<(), _>(include_str!("dom_parser_compat.js"))?;
                Ok(())
            })
            .map_err(|err| format!("DOM setup: {err}"))?;
        Ok(Self {
            context,
            _runtime: runtime,
            script_started,
            active_script_limit,
        })
    }

    pub fn take_navigation_request(&mut self) -> Option<String> {
        self.context.with(|ctx| {
            let take = ctx
                .globals()
                .get::<_, Function>("__kilnTakeNavigationRequest")
                .ok()?;
            take.call::<_, Option<String>>(()).ok().flatten()
        })
    }

    pub fn run_inline_scripts(&mut self, doc: &mut Document) -> ScriptReport {
        self.run_script_pipeline(doc, false, &mut |_, _| {
            Err("external scripts are disabled in this context".to_string())
        })
    }

    /// Run classic scripts in tree order, loading eligible external sources through the caller.
    /// Ordinary external scripts run in place; `async` scripts run when their synchronous fetch
    /// completes; external `defer` and module-bundle scripts run after the tree walk.
    pub fn run_scripts_with_loader(
        &mut self,
        doc: &mut Document,
        mut load_external: impl FnMut(&Document, NodeId) -> Result<String, String>,
    ) -> ScriptReport {
        self.run_script_pipeline(doc, true, &mut load_external)
    }

    /// Load connected external classic scripts appended by page code, with strict count/byte caps.
    pub fn run_pending_dynamic_scripts_with_loader(
        &mut self,
        doc: &mut Document,
        mut load_external: impl FnMut(&Document, NodeId) -> Result<String, String>,
    ) -> ScriptReport {
        let mut report = ScriptReport::default();
        let mut processed = 0usize;
        let mut total_source_bytes = 0usize;
        while processed < MAX_DYNAMIC_EXTERNAL_SCRIPT_COUNT {
            let queue_json = self.context.with(|ctx| {
                ctx.eval::<String, _>("__kilnTakeDynamicScriptQueue()")
                    .map_err(|error| error.to_string())
            });
            let queue_json = match queue_json {
                Ok(value) => value,
                Err(error) => {
                    report.errors.push(format!("dynamic script queue: {error}"));
                    break;
                }
            };
            let script_ids: Vec<NodeId> = match serde_json::from_str(&queue_json) {
                Ok(value) => value,
                Err(error) => {
                    report.errors.push(format!("dynamic script queue: {error}"));
                    break;
                }
            };
            if script_ids.is_empty() {
                break;
            }

            for id in script_ids {
                if processed >= MAX_DYNAMIC_EXTERNAL_SCRIPT_COUNT {
                    report.skipped += 1;
                    break;
                }
                processed += 1;
                let is_loadable = connected_element(doc, id)
                    && classic_script(doc, id)
                    && doc
                        .attr(id, "src")
                        .is_some_and(|source| !source.trim().is_empty());
                if !is_loadable {
                    report.skipped += 1;
                    continue;
                }
                let source = match load_external(doc, id) {
                    Ok(value) => value,
                    Err(error) => {
                        report.skipped += 1;
                        report.errors.push(format!(
                            "dynamic external script load failed: {}",
                            error.chars().take(512).collect::<String>()
                        ));
                        let error_event = self.dispatch_event(doc, id, "error");
                        report.executed += error_event.executed;
                        report.skipped += error_event.skipped;
                        report.errors.extend(error_event.errors);
                        report.timeouts += error_event.timeouts;
                        continue;
                    }
                };
                if source.len() > MAX_SOURCE_BYTES
                    || total_source_bytes.saturating_add(source.len())
                        > MAX_DYNAMIC_SCRIPT_SOURCE_BYTES
                {
                    report.skipped += 1;
                    report
                        .errors
                        .push("dynamic external script source budget exceeded".into());
                    let error_event = self.dispatch_event(doc, id, "error");
                    report.executed += error_event.executed;
                    report.skipped += error_event.skipped;
                    report.errors.extend(error_event.errors);
                    report.timeouts += error_event.timeouts;
                    continue;
                }
                total_source_bytes = total_source_bytes.saturating_add(source.len());
                let script_limit = if source.len() >= LARGE_EXTERNAL_SCRIPT_BYTES {
                    BUNDLED_SCRIPT_LIMIT
                } else {
                    SCRIPT_LIMIT
                };
                let script_started = Arc::clone(&self.script_started);
                let active_script_limit = Arc::clone(&self.active_script_limit);
                let _active_document = ActiveDocumentGuard::install(doc);
                let requested = self.context.with(|ctx| {
                    eval_source(
                        &ctx,
                        &script_started,
                        &active_script_limit,
                        id,
                        &source,
                        script_limit,
                        &mut report,
                    )
                });
                drop(_active_document);
                let load_event = self.dispatch_event(doc, id, "load");
                report.executed += load_event.executed;
                report.skipped += load_event.skipped;
                report.errors.extend(load_event.errors);
                report.timeouts += load_event.timeouts;
                if requested {
                    return report;
                }
            }
        }
        report
    }

    fn run_script_pipeline(
        &mut self,
        doc: &mut Document,
        external_enabled: bool,
        load_external: &mut dyn FnMut(&Document, NodeId) -> Result<String, String>,
    ) -> ScriptReport {
        let mut report = ScriptReport::default();
        let mut scripts = scripts_in_order(doc);
        if scripts.len() > MAX_SCRIPT_COUNT {
            report.skipped += scripts.len() - MAX_SCRIPT_COUNT;
            scripts.truncate(MAX_SCRIPT_COUNT);
        }
        let _active_document = ActiveDocumentGuard::install(doc);
        let script_started = Arc::clone(&self.script_started);
        let active_script_limit = Arc::clone(&self.active_script_limit);
        let mut total_source_bytes = 0usize;
        let mut external_count = 0usize;
        let mut deferred_sources = Vec::new();
        let mut loaded_external_scripts = Vec::new();
        self.context.with(|ctx| {
            for id in scripts {
                let is_module = external_module_script(doc, id);
                if !classic_script(doc, id) && !is_module {
                    report.skipped += 1;
                    continue;
                }

                let source = if doc.attr(id, "src").is_some() {
                    if !external_enabled {
                        report.skipped += 1;
                        continue;
                    }
                    if external_count >= MAX_EXTERNAL_SCRIPT_COUNT {
                        report.skipped += 1;
                        report
                            .errors
                            .push("external script count limit exceeded".into());
                        continue;
                    }
                    external_count += 1;
                    match load_external(doc, id) {
                        Ok(source) => source,
                        Err(error) => {
                            report.skipped += 1;
                            report.errors.push(format!(
                                "external script load failed: {}",
                                error.chars().take(512).collect::<String>()
                            ));
                            continue;
                        }
                    }
                } else {
                    doc.text_content(id)
                };
                if source.len() > MAX_SOURCE_BYTES {
                    report.skipped += 1;
                    report.errors.push("script exceeds source limit".into());
                    continue;
                }
                if total_source_bytes.saturating_add(source.len()) > MAX_TOTAL_SCRIPT_SOURCE_BYTES {
                    report.skipped += 1;
                    report
                        .errors
                        .push("page script source budget exceeded".into());
                    continue;
                }
                total_source_bytes = total_source_bytes.saturating_add(source.len());
                let script_limit = if is_module
                    || (doc.attr(id, "src").is_some()
                        && source.len() >= LARGE_EXTERNAL_SCRIPT_BYTES)
                {
                    BUNDLED_SCRIPT_LIMIT
                } else {
                    SCRIPT_LIMIT
                };
                if is_module {
                    deferred_sources.push((id, source, script_limit));
                } else if doc.attr(id, "src").is_some() && doc.attr(id, "async").is_some() {
                    let requested = eval_source(
                        &ctx,
                        &script_started,
                        &active_script_limit,
                        id,
                        &source,
                        script_limit,
                        &mut report,
                    );
                    loaded_external_scripts.push(id);
                    if requested {
                        break;
                    }
                } else if doc.attr(id, "src").is_some() && doc.attr(id, "defer").is_some() {
                    deferred_sources.push((id, source, script_limit));
                } else {
                    let requested = eval_source(
                        &ctx,
                        &script_started,
                        &active_script_limit,
                        id,
                        &source,
                        script_limit,
                        &mut report,
                    );
                    if doc.attr(id, "src").is_some() {
                        loaded_external_scripts.push(id);
                    }
                    if requested {
                        break;
                    }
                }
            }
            for (id, source, script_limit) in deferred_sources {
                let requested = eval_source(
                    &ctx,
                    &script_started,
                    &active_script_limit,
                    id,
                    &source,
                    script_limit,
                    &mut report,
                );
                loaded_external_scripts.push(id);
                if requested {
                    break;
                }
            }
            if let Err(err) = ctx.eval::<(), _>(DUCKDUCKGO_HIDDEN_STATE_COMPAT) {
                report
                    .errors
                    .push(format!("DuckDuckGo hidden state compatibility: {err}"));
            }
        });
        for id in loaded_external_scripts {
            let load = self.dispatch_event(doc, id, "load");
            report.executed += load.executed;
            report.skipped += load.skipped;
            report.errors.extend(load.errors);
            report.timeouts += load.timeouts;
        }
        let dynamic = self.run_pending_dynamic_scripts_with_loader(doc, load_external);
        report.executed += dynamic.executed;
        report.skipped += dynamic.skipped;
        report.errors.extend(dynamic.errors);
        report.timeouts += dynamic.timeouts;
        report
    }

    /// Dispatch the supported document-only DOMContentLoaded event after classic scripts run.
    pub fn dispatch_document_content_loaded(&mut self, doc: &mut Document) -> ScriptReport {
        let mut report = ScriptReport::default();
        let _active_document = ActiveDocumentGuard::install(doc);
        let started = Instant::now();
        self.script_started.set(started);
        self.context.with(|ctx| {
            let globals = ctx.globals();
            let dispatch = match globals.get::<_, Function>("__kilnDispatchDOMContentLoaded") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("event setup: {err}"));
                    return;
                }
            };
            match dispatch.call::<_, usize>((MAX_EVENT_HANDLER_COUNT,)) {
                Ok(called) => report.executed = called,
                Err(err) => {
                    if started.elapsed() >= SCRIPT_LIMIT {
                        report.timeouts += 1;
                    } else {
                        report.errors.push(exception_summary(&ctx, &err));
                    }
                }
            }
            if let Ok(read_errors) = globals.get::<_, Function>("__kilnReadEventErrors") {
                if let Ok(errors) = read_errors.call::<_, String>(()) {
                    if !errors.is_empty() {
                        report.errors.extend(errors.split(" | ").map(str::to_owned));
                    }
                }
            }
            drain_pending_jobs(&ctx, started, SCRIPT_LIMIT, &mut report);
            if started.elapsed() >= SCRIPT_LIMIT && report.timeouts == 0 {
                report.timeouts += 1;
            }
        });
        report
    }

    /// Dispatch the one-shot window load event after connected classic scripts are processed.
    pub fn dispatch_window_load(&mut self, doc: &mut Document) -> ScriptReport {
        let mut report = ScriptReport::default();
        let _active_document = ActiveDocumentGuard::install(doc);
        let started = Instant::now();
        self.script_started.set(started);
        self.context.with(|ctx| {
            let globals = ctx.globals();
            let dispatch = match globals.get::<_, Function>("__kilnDispatchWindowLoad") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("event setup: {err}"));
                    return;
                }
            };
            match dispatch.call::<_, usize>((MAX_EVENT_HANDLER_COUNT,)) {
                Ok(called) => report.executed = called,
                Err(err) => {
                    if started.elapsed() >= SCRIPT_LIMIT {
                        report.timeouts += 1;
                    } else {
                        report.errors.push(exception_summary(&ctx, &err));
                    }
                }
            }
            if let Ok(read_errors) = globals.get::<_, Function>("__kilnReadEventErrors") {
                if let Ok(errors) = read_errors.call::<_, String>(()) {
                    if !errors.is_empty() {
                        report.errors.extend(errors.split(" | ").map(str::to_owned));
                    }
                }
            }
            drain_pending_jobs(&ctx, started, SCRIPT_LIMIT, &mut report);
            if started.elapsed() >= SCRIPT_LIMIT && report.timeouts == 0 {
                report.timeouts += 1;
            }
        });
        report
    }

    /// Dispatch a bounded viewport scroll event to the document and window targets.
    pub fn dispatch_viewport_scroll_event(
        &mut self,
        doc: &mut Document,
        scroll_y: f32,
    ) -> ScriptReport {
        let mut report = ScriptReport::default();
        if !scroll_y.is_finite() {
            report.errors.push("invalid scroll position".into());
            return report;
        }
        let _active_document = ActiveDocumentGuard::install(doc);
        let started = Instant::now();
        self.script_started.set(started);
        self.context.with(|ctx| {
            let globals = ctx.globals();
            let set_scroll_y = match globals.get::<_, Function>("__kilnSetScrollY") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("scroll setup: {err}"));
                    return;
                }
            };
            if let Err(err) = set_scroll_y.call::<_, ()>((f64::from(scroll_y.max(0.0)),)) {
                report.errors.push(format!("scroll setup: {err}"));
                return;
            }
            let dispatch = match globals.get::<_, Function>("__kilnDispatchViewportScroll") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("scroll setup: {err}"));
                    return;
                }
            };
            match dispatch.call::<_, usize>((MAX_EVENT_HANDLER_COUNT,)) {
                Ok(called) => report.executed = called,
                Err(err) => {
                    if started.elapsed() >= SCRIPT_LIMIT {
                        report.timeouts += 1;
                    } else {
                        report
                            .errors
                            .push(err.to_string().chars().take(512).collect());
                    }
                }
            }
            if let Ok(read_errors) = globals.get::<_, Function>("__kilnReadEventErrors") {
                if let Ok(errors) = read_errors.call::<_, String>(()) {
                    if !errors.is_empty() {
                        report.errors.extend(errors.split(" | ").map(str::to_owned));
                    }
                }
            }
            drain_pending_jobs(&ctx, started, SCRIPT_LIMIT, &mut report);
            if started.elapsed() >= SCRIPT_LIMIT && report.timeouts == 0 {
                report.timeouts += 1;
            }
        });
        report
    }

    /// Run currently due timer callbacks, bounded per browser-loop tick.
    pub fn dispatch_due_timers(&mut self, doc: &mut Document) -> ScriptReport {
        let mut report = ScriptReport::default();
        let _active_document = ActiveDocumentGuard::install(doc);
        let started = Instant::now();
        let previous_script_limit = self.active_script_limit.replace(TIMER_CALLBACK_LIMIT);
        self.script_started.set(started);
        self.context.with(|ctx| {
            let globals = ctx.globals();
            let run = match globals.get::<_, Function>("__kilnRunDueTimers") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("timer setup: {err}"));
                    return;
                }
            };
            let mut idle_ticks = 0;
            loop {
                let remaining = MAX_TIMER_CALLBACKS_PER_TICK.saturating_sub(report.executed);
                if remaining == 0 {
                    break;
                }
                let called = match run.call::<_, usize>((remaining,)) {
                    Ok(called) => called,
                    Err(err) => {
                        if started.elapsed() >= TIMER_CALLBACK_LIMIT {
                            report.timeouts += 1;
                        } else {
                            report.errors.push(exception_summary(&ctx, &err));
                        }
                        break;
                    }
                };
                report.executed += called;
                if let Ok(read_errors) = globals.get::<_, Function>("__kilnReadEventErrors") {
                    if let Ok(errors) = read_errors.call::<_, String>(()) {
                        if !errors.is_empty() {
                            report.errors.extend(errors.split(" | ").map(str::to_owned));
                        }
                    }
                }
                drain_pending_jobs(&ctx, started, TIMER_CALLBACK_LIMIT, &mut report);
                if started.elapsed() >= TIMER_CALLBACK_LIMIT {
                    break;
                }
                if called == 0 {
                    idle_ticks += 1;
                    if idle_ticks >= 2 {
                        break;
                    }
                } else {
                    idle_ticks = 0;
                }
            }
            if started.elapsed() >= TIMER_CALLBACK_LIMIT && report.timeouts == 0 {
                report.timeouts += 1;
            }
        });
        self.active_script_limit.set(previous_script_limit);
        report
    }

    /// Dispatch one bounded supported event; script `load` events are target-only.
    ///
    /// This is a small bubble-only subset, not a general DOM event implementation. DOM0 handlers
    /// run before listeners on each node; listeners on a node run in registration order.
    pub fn dispatch_event(
        &mut self,
        doc: &mut Document,
        target: NodeId,
        event_type: &str,
    ) -> ScriptReport {
        let mut report = ScriptReport::default();
        let event_type = event_type.to_owned();
        if !supported_user_event_type(&event_type) {
            report.errors.push("unsupported event type".into());
            return report;
        }
        if !connected_element(doc, target) {
            report
                .errors
                .push("event target is not a connected element".into());
            return report;
        }

        let bubbles = !matches!(event_type.as_str(), "invalid" | "load" | "error");
        let cancelable = !matches!(event_type.as_str(), "load" | "error");
        let mut path = vec![target];
        if bubbles {
            let mut current = doc.nodes.get(target).and_then(|node| node.parent);
            while let Some(id) = current {
                if doc.tag_name(id).is_some() {
                    path.push(id);
                }
                if id == doc.root {
                    break;
                }
                current = doc.nodes.get(id).and_then(|node| node.parent);
            }
            path.push(DOCUMENT_EVENT_TARGET_ID);
            path.push(WINDOW_EVENT_TARGET_ID);
        }

        let _active_document = ActiveDocumentGuard::install(doc);
        let started = Instant::now();
        self.script_started.set(started);
        self.context.with(|ctx| {
            let globals = ctx.globals();
            let target_object = match element_object(&ctx, target) {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("event target: {err}"));
                    return;
                }
            };
            let begin: Function = match globals.get("__kilnBeginEvent") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("event setup: {err}"));
                    return;
                }
            };
            if let Err(err) = begin.call::<_, ()>((
                event_type.as_str(),
                target_object.clone(),
                bubbles,
                cancelable,
            )) {
                report.errors.push(format!("event setup: {err}"));
                return;
            }
            let set_current: Function = match globals.get("__kilnSetCurrentTarget") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("event setup: {err}"));
                    return;
                }
            };
            let dispatch_at: Function = match globals.get("__kilnDispatchAt") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("event setup: {err}"));
                    return;
                }
            };
            let should_stop: Function = match globals.get("__kilnShouldStop") {
                Ok(value) => value,
                Err(err) => {
                    report.errors.push(format!("event setup: {err}"));
                    return;
                }
            };
            let mut source_bytes = 0usize;
            let mut attempted = 0usize;
            for id in path {
                if attempted >= MAX_EVENT_HANDLER_COUNT {
                    report.skipped += 1;
                    break;
                }
                let current_object = if id == target
                    || id == DOCUMENT_EVENT_TARGET_ID
                    || id == WINDOW_EVENT_TARGET_ID
                {
                    target_object.clone()
                } else {
                    match element_object(&ctx, id) {
                        Ok(value) => value,
                        Err(err) => {
                            report.errors.push(format!("event currentTarget: {err}"));
                            break;
                        }
                    }
                };
                let is_target = id == target;
                if let Err(err) =
                    set_current.call::<_, ()>((current_object.clone(), is_target, id))
                {
                    report.errors.push(format!("event currentTarget: {err}"));
                    break;
                }

                let dom0_handler = if id == DOCUMENT_EVENT_TARGET_ID
                    || id == WINDOW_EVENT_TARGET_ID
                {
                    None
                } else {
                    doc.attr(id, &format!("on{event_type}"))
                };
                if let Some(source) = dom0_handler {
                    let source = source.to_owned();
                    attempted += 1;
                    if source.len() > MAX_SOURCE_BYTES
                        || source_bytes.saturating_add(source.len()) > MAX_EVENT_SOURCE_BYTES
                    {
                        report.skipped += 1;
                        report.errors.push("inline event handler source limit exceeded".into());
                    } else {
                        source_bytes += source.len();
                        if let Err(err) = globals.set("event_current_target", current_object.clone()) {
                            report.errors.push(format!("event: {err}"));
                            break;
                        }
                        let wrapped = format!(
                            "(function(event){{\n{}\n}}).call(event_current_target, __kilnActiveEvent);",
                            source
                        );
                        match ctx.eval::<(), _>(wrapped.as_str()) {
                            Ok(()) => report.executed += 1,
                            Err(err) => {
                                if started.elapsed() >= SCRIPT_LIMIT {
                                    report.timeouts += 1;
                                    break;
                                }
                                report.errors.push(err.to_string().chars().take(512).collect());
                            }
                        }
                    }
                }

                let remaining = MAX_EVENT_HANDLER_COUNT.saturating_sub(attempted);
                if remaining > 0 {
                    match dispatch_at.call::<_, usize>((id, current_object.clone(), is_target, remaining)) {
                        Ok(called) => {
                            attempted += called;
                            report.executed += called;
                        }
                        Err(err) => {
                            if started.elapsed() >= SCRIPT_LIMIT {
                                report.timeouts += 1;
                                break;
                            }
                            report.errors.push(err.to_string().chars().take(512).collect());
                        }
                    }
                }
                if let Ok(read_errors) = globals.get::<_, Function>("__kilnReadEventErrors") {
                    if let Ok(errors) = read_errors.call::<_, String>(()) {
                        if !errors.is_empty() {
                            report.errors.extend(errors.split(" | ").map(str::to_owned));
                        }
                    }
                }
                match should_stop.call::<_, bool>(()) {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(err) => {
                        report.errors.push(format!("event propagation: {err}"));
                        break;
                    }
                }
            }
            if let Ok(end_event) = globals.get::<_, Function>("__kilnEndEvent") {
                if let Ok(default_prevented) = end_event.call::<_, bool>(()) {
                    report.default_prevented = default_prevented;
                }
            }
            drain_pending_jobs(&ctx, started, SCRIPT_LIMIT, &mut report);
        });
        report
    }
}

fn connected_element(doc: &Document, id: NodeId) -> bool {
    if !matches!(
        doc.nodes.get(id).map(|node| &node.kind),
        Some(NodeKind::Element { .. })
    ) {
        return false;
    }
    let mut current = Some(id);
    let mut steps = 0;
    while let Some(node_id) = current {
        if node_id == doc.root {
            return true;
        }
        let Some(node) = doc.nodes.get(node_id) else {
            return false;
        };
        current = node.parent;
        steps += 1;
        if steps > doc.nodes.len() {
            return false;
        }
    }
    false
}

fn queue_connected_dynamic_scripts(ctx: &Ctx<'_>, root: NodeId) -> JsResult<()> {
    let script_ids = with_doc(|doc| {
        let mut pending = vec![root];
        let mut script_ids = Vec::new();
        let mut scanned = 0usize;
        while let Some(id) = pending.pop() {
            if scanned >= MAX_DYNAMIC_SCRIPT_SCAN_NODES {
                break;
            }
            scanned += 1;
            if connected_element(doc, id)
                && classic_script(doc, id)
                && doc
                    .attr(id, "src")
                    .is_some_and(|source| !source.trim().is_empty())
            {
                script_ids.push(id);
            }
            if let Some(node) = doc.nodes.get(id) {
                pending.extend(node.children.iter().rev().copied());
            }
        }
        script_ids
    })
    .unwrap_or_default();
    if script_ids.is_empty() {
        return Ok(());
    }
    let Ok(queue) = ctx.globals().get::<_, Function>("__kilnQueueDynamicScript") else {
        return Ok(());
    };
    for id in script_ids {
        let _: bool = queue.call((id,))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    #[test]
    fn script_changes_live_dom() {
        let mut doc = html::parse(
            r#"<title>Old</title><p id="x">before</p><script>document.title='New'; document.getElementById('x').textContent='after';</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let p = doc.elements_by_tag("p")[0];
        assert_eq!(doc.text_content(p), "after");
        assert_eq!(doc.text_content(doc.elements_by_tag("title")[0]), "New");
        assert_eq!(report.executed, 1);
    }

    #[test]
    fn input_focus_and_selection_methods_update_active_element() {
        let mut doc = html::parse(
            r#"<input id="query"><textarea id="memo"></textarea><div id="plain"></div><script>
                const query = document.getElementById('query');
                const memo = document.getElementById('memo');
                const plain = document.getElementById('plain');
                const initiallyBody = document.activeElement === document.body;
                query.focus();
                const focusedQuery = document.activeElement === query;
                query.select();
                query.blur();
                const blurredToBody = document.activeElement === document.body;
                document.body.setAttribute('focus-apis', [
                    typeof query.focus, typeof query.blur, typeof query.select,
                    typeof memo.select, typeof plain.select,
                    initiallyBody, focusedQuery, blurredToBody
                ].join(','));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(
            doc.attr(body, "focus-apis"),
            Some("function,function,function,function,undefined,true,true,true")
        );
    }

    #[test]
    fn child_nodes_inner_html_and_document_fragments_expose_bounded_dom_semantics() {
        let mut doc = html::parse(
            r#"<div id="target"></div><script>
                const target = document.getElementById('target');
                target.innerHTML = '<i>one</i><b>two</b>';
                const nodes = target.childNodes;
                document.body.setAttribute('fragment-html', target.innerHTML);
                const reorder = document.createElement('div');
                const left = document.createElement('i');
                const right = document.createElement('b');
                reorder.appendChild(left);
                reorder.appendChild(right);
                reorder.insertBefore(right, left);
                reorder.insertBefore(left, null);
                document.body.setAttribute('insert-before', [
                    reorder.firstChild === right, reorder.lastChild === left
                ].join(','));
                const attributeProbe = document.createElement('div');
                attributeProbe.setAttribute('onsubmit', 't');
                document.body.setAttribute('attributes-map', [
                    attributeProbe.attributes.length, attributeProbe.attributes[0].name,
                    attributeProbe.attributes.onsubmit.expando === false,
                    attributeProbe.attributes.getNamedItem('onsubmit').value
                ].join(','));
                document.body.setAttribute('fragment-counts', [
                    nodes.length, nodes.item(1).nodeName, target.children.length,
                    target.childElementCount, target.firstChild.nodeName,
                    target.lastChild.nodeName, nodes.item(20) === null
                ].join(','));

                const fragment = document.createDocumentFragment();
                const text = document.createTextNode('text');
                const comment = document.createComment('note');
                fragment.appendChild(text);
                fragment.appendChild(comment);
                fragment.appendChild(target);
                document.body.setAttribute('fragment-node-types', [
                    fragment.nodeType, fragment.childNodes.length,
                    fragment.firstChild.nodeType, fragment.childNodes.item(1).nodeType,
                    fragment.lastChild === target, target.parentNode === fragment,
                    document.firstChild === document.documentElement
                ].join(','));
                const deepClone = fragment.cloneNode(true);
                const shallowClone = fragment.cloneNode(false);
                document.body.setAttribute('clone-node-semantics', [
                    deepClone.nodeType, deepClone.childNodes.length,
                    deepClone.firstChild.nodeType, deepClone.lastChild.textContent,
                    shallowClone.childNodes.length, deepClone !== fragment
                ].join(','));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];

        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.executed, 1, "{report:?}");
        assert_eq!(
            doc.attr(body, "fragment-html"),
            Some("<i>one</i><b>two</b>")
        );
        assert_eq!(doc.attr(body, "insert-before"), Some("true,true"));
        assert_eq!(doc.attr(body, "attributes-map"), Some("1,onsubmit,true,t"));
        assert_eq!(doc.attr(body, "fragment-counts"), Some("2,B,2,2,I,B,true"));
        assert_eq!(
            doc.attr(body, "fragment-node-types"),
            Some("11,3,3,8,true,true,true")
        );
        assert_eq!(
            doc.attr(body, "clone-node-semantics"),
            Some("11,3,3,onetwo,0,true")
        );
    }

    #[test]
    fn image_constructor_creates_a_dom_img_with_src_and_dimension_properties() {
        let mut doc = html::parse(
            r#"<base href="/media/"><script>
                const image = new Image(32, 24);
                image.src = "pixel.png";
                document.body.appendChild(image);
                document.body.setAttribute("image-global-aliases", String(
                    typeof Image === "function" && window.Image === Image && self.Image === Image
                ));
                document.body.setAttribute("image-is-instance", String(image instanceof Image));
                document.body.setAttribute("image-width", String(image.width));
                document.body.setAttribute("image-height", String(image.height));
                document.body.setAttribute("image-src-property", image.src);
                document.body.setAttribute("image-wrapper-identity", String(document.querySelector("img") === image));
            </script>"#,
        );
        let mut script = PageScript::new_with_url("https://kiln.invalid/page").unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        let image = doc.elements_by_tag("img")[0];

        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.executed, 1, "{report:?}");
        assert_eq!(doc.attr(body, "image-global-aliases"), Some("true"));
        assert_eq!(doc.attr(body, "image-is-instance"), Some("true"));
        assert_eq!(doc.attr(body, "image-width"), Some("32"));
        assert_eq!(doc.attr(body, "image-height"), Some("24"));
        assert_eq!(
            doc.attr(body, "image-src-property"),
            Some("https://kiln.invalid/media/pixel.png")
        );
        assert_eq!(doc.attr(body, "image-wrapper-identity"), Some("true"));
        assert_eq!(doc.attr(image, "src"), Some("pixel.png"));
        assert_eq!(doc.attr(image, "width"), Some("32"));
        assert_eq!(doc.attr(image, "height"), Some("24"));
    }

    #[test]
    fn classic_scripts_are_non_strict_unless_the_source_opts_in() {
        let mut doc = html::parse(
            r#"<script>
                classicImplicitGlobal = 42;
                document.body.setAttribute('classic-global', String(classicImplicitGlobal));
            </script>
            <script>
                "use strict";
                try { strictImplicitGlobal = 7; }
                catch (error) { document.body.setAttribute('strict-error', error.name); }
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.executed, 2);
        assert_eq!(doc.attr(body, "classic-global"), Some("42"));
        assert_eq!(doc.attr(body, "strict-error"), Some("ReferenceError"));
    }

    #[test]
    fn onbeforeload_and_fetch_feature_test_pass_and_fetch_jobs_update_dom() {
        let mut doc = html::parse(
            r#"<body><p id="target">pending</p><script>
                const probe = document.createElement('script');
                if (!("onbeforeload" in probe && window.fetch && probe instanceof Element &&
                      document instanceof Document && typeof DocumentFragment === 'function')) {
                    throw new Error('missing features');
                }
                const media = window.matchMedia('(orientation: portrait)');
                document.body.setAttribute('match-media', String(media.matches === false && media.media === '(orientation: portrait)'));
                fetch('/search-data').then(response => response.text()).then(text => {
                    document.getElementById('target').textContent = text;
                });
            </script></body>"#,
        );
        let mut script =
            PageScript::new_with_url_and_fetcher("https://example.test/search?q=hello", |_| {
                Ok(BrowserFetchResponse {
                    url: "https://example.test/search-data".into(),
                    status: 200,
                    body: "normal search results".into(),
                    content_type: Some("text/plain; charset=utf-8".into()),
                })
            })
            .unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let target = doc.elements_by_tag("p")[0];
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.executed, 1);
        assert_eq!(
            doc.attr(doc.elements_by_tag("body")[0], "match-media"),
            Some("true")
        );
        assert_eq!(doc.text_content(target), "normal search results");
    }

    #[test]
    fn css_style_set_property_coerces_numeric_values_to_dom_strings() {
        let mut doc = html::parse(
            r#"<body><div id="target"></div><script>
                const target = document.getElementById('target');
                target.style.setProperty('--theme-token', 7);
                document.body.setAttribute('theme-token', target.style.getPropertyValue('--theme-token'));
            </script></body>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let target = doc.elements_by_tag("div")[0];
        let body = doc.elements_by_tag("body")[0];
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(doc.attr(target, "style"), Some("--theme-token: 7"));
        assert_eq!(doc.attr(body, "theme-token"), Some("7"));
    }

    #[test]
    fn script_created_events_dispatch_and_report_cancellation() {
        let mut doc = html::parse(
            r#"<body><script>
                const target = document.documentElement;
                const event = new Event('ddg-theme-ready');
                document.body.setAttribute('event-constructor', String(
                    event instanceof Event && event.type === 'ddg-theme-ready' &&
                    event.bubbles === false && event.cancelable === false &&
                    event.target === null && event.currentTarget === null
                ));
                let delivered = false;
                target.addEventListener('ddg-theme-ready', received => {
                    delivered = received === event && received.target === target &&
                        received.currentTarget === target && received.eventPhase === 2;
                });
                document.body.setAttribute('dispatch-result', String(target.dispatchEvent(event)));
                document.body.setAttribute('event-delivered', String(delivered));
                document.body.setAttribute('current-target-cleared', String(event.currentTarget === null));

                const cancelable = new Event('cancel-me', { cancelable: true });
                target.addEventListener('cancel-me', received => received.preventDefault());
                document.body.setAttribute('cancel-dispatch-result', String(target.dispatchEvent(cancelable)));
                document.body.setAttribute('default-prevented', String(cancelable.defaultPrevented));

                const scriptElement = document.createElement('script');
                scriptElement.charset = 'utf-8';
                scriptElement.timeout = 120;
                scriptElement.src = '/lazy.js';
                document.body.setAttribute('script-src', scriptElement.src);
                const imageElement = document.createElement('img');
                imageElement.src = '/images/ddg.png';
                document.body.setAttribute('image-src', imageElement.src);
                document.body.appendChild(imageElement);
                document.body.setAttribute('script-properties', String(
                    scriptElement.charset === 'utf-8' && scriptElement.timeout === 120
                ));
                let loadCalls = 0;
                const loadHandler = () => loadCalls++;
                scriptElement.onload = loadHandler;
                document.body.setAttribute('onload-getter', String(scriptElement.onload === loadHandler));
                scriptElement.dispatchEvent(new Event('load'));
                document.body.setAttribute('onload-called', String(loadCalls === 1));
                let errorCalls = 0;
                const errorHandler = () => errorCalls++;
                scriptElement.onerror = errorHandler;
                document.body.setAttribute('onerror-getter', String(scriptElement.onerror === errorHandler));
                scriptElement.dispatchEvent(new Event('error'));
                scriptElement.onerror = null;
                document.body.setAttribute('onerror-called', String(errorCalls === 1));
                document.body.setAttribute('onerror-cleared', String(scriptElement.onerror === null));
            </script></body>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(doc.attr(body, "event-constructor"), Some("true"));
        assert_eq!(doc.attr(body, "dispatch-result"), Some("true"));
        assert_eq!(doc.attr(body, "event-delivered"), Some("true"));
        assert_eq!(doc.attr(body, "current-target-cleared"), Some("true"));
        assert_eq!(doc.attr(body, "cancel-dispatch-result"), Some("false"));
        assert_eq!(doc.attr(body, "default-prevented"), Some("true"));
        assert_eq!(
            doc.attr(body, "script-src"),
            Some("https://kiln.invalid/lazy.js")
        );
        assert_eq!(
            doc.attr(body, "image-src"),
            Some("https://kiln.invalid/images/ddg.png")
        );
        assert_eq!(
            doc.attr(doc.elements_by_tag("img")[0], "src"),
            Some("/images/ddg.png")
        );
        assert_eq!(doc.attr(body, "script-properties"), Some("true"));
        assert_eq!(doc.attr(body, "onload-getter"), Some("true"));
        assert_eq!(doc.attr(body, "onload-called"), Some("true"));
        assert_eq!(doc.attr(body, "onerror-getter"), Some("true"));
        assert_eq!(doc.attr(body, "onerror-called"), Some("true"));
        assert_eq!(doc.attr(body, "onerror-cleared"), Some("true"));
    }

    #[test]
    fn document_head_parent_node_and_remove_child_are_available() {
        let mut doc = html::parse(
            r#"<body><script>
                const parent = document.createElement('div');
                const child = document.createElement('span');
                parent.style.cssText = 'display: block;';
                parent.style.backgroundColor = 'red';
                parent.appendChild(child);
                document.body.appendChild(parent);
                const originalParent = child.parentNode;
                originalParent.removeChild(child);
                document.body.setAttribute('has-head', String(document.head === document.getElementsByTagName('head')[0]));
                document.body.setAttribute('window-document', String(window.document === document));
                document.body.setAttribute('document-node-type', String(document.nodeType));
                document.body.setAttribute('document-node-name', document.nodeName);
                document.body.setAttribute('element-node-type', String(document.documentElement.nodeType));
                document.body.setAttribute('element-node-name', document.documentElement.nodeName);
                document.body.setAttribute('element-owner-document', String(document.documentElement.ownerDocument === document));
                document.body.setAttribute('style-roundtrip', String(parent.style.backgroundColor === 'red'));
                document.body.setAttribute('computed-inline-display', getComputedStyle(parent).getPropertyValue('display'));
                document.body.setAttribute('computed-default-display', getComputedStyle(child).display);
                document.body.setAttribute('parent-identity', String(originalParent === parent));
                document.body.setAttribute('child-detached', String(child.parentNode === null));
            </script></body>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(doc.attr(body, "has-head"), Some("true"));
        assert_eq!(doc.attr(body, "window-document"), Some("true"));
        assert_eq!(doc.attr(body, "document-node-type"), Some("9"));
        assert_eq!(doc.attr(body, "document-node-name"), Some("#document"));
        assert_eq!(doc.attr(body, "element-node-type"), Some("1"));
        assert_eq!(doc.attr(body, "element-node-name"), Some("HTML"));
        assert_eq!(doc.attr(body, "element-owner-document"), Some("true"));
        assert_eq!(doc.attr(body, "style-roundtrip"), Some("true"));
        assert_eq!(doc.attr(body, "computed-inline-display"), Some("block"));
        assert_eq!(doc.attr(body, "computed-default-display"), Some("inline"));
        assert_eq!(doc.attr(body, "parent-identity"), Some("true"));
        assert_eq!(doc.attr(body, "child-detached"), Some("true"));
    }

    #[test]
    fn document_and_element_get_elements_methods_return_descendant_arrays() {
        let mut doc = html::parse(
            r#"<div id="outside" class="token other"><span class="token"></span></div><section id="scope" class="token"><span class="token other"></span><i class="other"></i></section><script>
                const scope = document.getElementById('scope');
                const classes = document.getElementsByClassName('token other');
                const spans = document.getElementsByTagName('SPAN');
                const scopedClasses = scope.getElementsByClassName('token');
                const scopedTags = scope.getElementsByTagName('*');
                document.body.setAttribute('collection-classes', String(classes.length));
                document.body.setAttribute('collection-first-id', classes[0].id);
                document.body.setAttribute('collection-spans', String(spans.length));
                document.body.setAttribute('collection-scoped-classes', String(scopedClasses.length));
                document.body.setAttribute('collection-scoped-tags', String(scopedTags.length));
                document.body.setAttribute('collection-empty', String(document.getElementsByClassName('   ').length));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(doc.attr(body, "collection-classes"), Some("2"));
        assert_eq!(doc.attr(body, "collection-first-id"), Some("outside"));
        assert_eq!(doc.attr(body, "collection-spans"), Some("2"));
        assert_eq!(doc.attr(body, "collection-scoped-classes"), Some("1"));
        assert_eq!(doc.attr(body, "collection-scoped-tags"), Some("2"));
        assert_eq!(doc.attr(body, "collection-empty"), Some("0"));
    }

    #[test]
    fn console_logging_methods_are_callable_in_page_scripts() {
        let mut doc = html::parse(
            r#"<script>
                console.log('hello', {test: true});
                console.warn('warning');
                console.error('error');
                console.assert(false, 'assert');
                document.body.setAttribute('console-ready', String(typeof console === 'object' && typeof console.info === 'function'));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.executed, 1);
        assert_eq!(doc.attr(body, "console-ready"), Some("true"));
    }

    #[test]
    fn appended_external_script_is_fetched_evaluated_and_fires_load_once() {
        let mut doc = html::parse(
            r#"<script>
                const dynamic = document.createElement('script');
                dynamic.src = '/chunks/results.js';
                dynamic.onload = event => document.body.setAttribute('dynamic-load-event', event.type);
                dynamic.onerror = event => document.body.setAttribute('dynamic-error-event', event.type);
                document.head.appendChild(dynamic);
            </script>"#,
        );
        let mut script = PageScript::new_with_url("https://search.example.test/").unwrap();
        let mut requested = Vec::new();
        let report = script.run_scripts_with_loader(&mut doc, |doc, id| {
            requested.push(doc.attr(id, "src").unwrap().to_owned());
            Ok("document.body.setAttribute('dynamic-code', 'ran');".into())
        });
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(requested, ["/chunks/results.js"]);
        assert_eq!(doc.attr(body, "dynamic-code"), Some("ran"));
        assert_eq!(doc.attr(body, "dynamic-load-event"), Some("load"));
        assert_eq!(doc.attr(body, "dynamic-error-event"), None);
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.executed >= 3, "{report:?}");
    }

    #[test]
    fn failed_dynamic_script_fetch_fires_error_handler_without_loading() {
        let mut doc = html::parse(
            r#"<script>
                const dynamic = document.createElement('script');
                dynamic.src = '/chunks/missing.js';
                dynamic.onload = () => document.body.setAttribute('unexpected-load', 'yes');
                dynamic.onerror = event => document.body.setAttribute('dynamic-error-event', event.type);
                document.head.appendChild(dynamic);
            </script>"#,
        );
        let mut script = PageScript::new_with_url("https://search.example.test/").unwrap();
        let report = script.run_scripts_with_loader(&mut doc, |_, _| Err("not found".into()));
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "dynamic-error-event"), Some("error"));
        assert_eq!(doc.attr(body, "unexpected-load"), None);
        assert!(report
            .errors
            .iter()
            .any(|error| error.contains("dynamic external script load failed")));
    }

    #[test]
    fn current_script_matches_external_and_inline_scripts_and_is_cleared_afterward() {
        let mut doc = html::parse(
            r#"<script src="external.js"></script>
               <script>
                 document.body.setAttribute('inline-current-src', document.currentScript.getAttribute('src') || 'inline');
                 document.addEventListener('DOMContentLoaded', function() {
                   document.body.setAttribute('after-current-is-null', String(document.currentScript === null));
                 });
               </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_scripts_with_loader(&mut doc, |_, _| {
            Ok("document.body.setAttribute('external-current-src', document.currentScript.getAttribute('src'));".into())
        });
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "external-current-src"), Some("external.js"));
        assert_eq!(doc.attr(body, "inline-current-src"), Some("inline"));
        assert_eq!(report.executed, 2, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let ready = script.dispatch_document_content_loaded(&mut doc);
        assert_eq!(ready.executed, 1, "{ready:?}");
        assert_eq!(doc.attr(body, "after-current-is-null"), Some("true"));
    }

    #[test]
    fn current_script_src_resolves_to_a_url_usable_by_the_url_constructor() {
        let mut doc = html::parse(
            r#"<base href="/assets/"><script id="analytics" src="https://analytics.example.test/js/analytics.js"></script>
               <script id="relative" src="js/app.js"></script>"#,
        );
        let mut script =
            PageScript::new_with_url("https://www.example.test/docs/index.html").unwrap();
        let report = script.run_scripts_with_loader(&mut doc, |_, _| {
            Ok(r#"(function() {
                const current = document.currentScript;
                const src = current.src;
                document.body.setAttribute(current.id + '-src', String(src));
                document.body.setAttribute(current.id + '-origin', new URL(src).origin);
            })();"#
                .into())
        });
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(report.executed, 2, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            doc.attr(body, "analytics-src"),
            Some("https://analytics.example.test/js/analytics.js")
        );
        assert_eq!(
            doc.attr(body, "analytics-origin"),
            Some("https://analytics.example.test")
        );
        assert_eq!(
            doc.attr(body, "relative-src"),
            Some("https://www.example.test/assets/js/app.js")
        );
        assert_eq!(
            doc.attr(body, "relative-origin"),
            Some("https://www.example.test")
        );
    }

    #[test]
    fn classic_script_type_parameters_suppress_execution() {
        let mut doc = html::parse(
            r#"<script type="text/javascript; charset=utf-8">document.body.setAttribute('ran','yes')</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(report.executed, 0, "{report:?}");
        assert_eq!(report.skipped, 1, "{report:?}");
        assert_eq!(doc.attr(body, "ran"), None);
    }

    #[test]
    fn classic_script_type_matches_exact_javascript_mime_essences() {
        let javascript_types = [
            "application/ecmascript",
            "application/javascript",
            "application/x-ecmascript",
            "application/x-javascript",
            "text/ecmascript",
            "text/javascript",
            "text/javascript1.0",
            "text/javascript1.1",
            "text/javascript1.2",
            "text/javascript1.3",
            "text/javascript1.4",
            "text/javascript1.5",
            "text/jscript",
            "text/livescript",
            "text/x-ecmascript",
            "text/x-javascript",
        ];
        for mime_type in javascript_types {
            let doc = html::parse(&format!(r#"<script type="{mime_type}"></script>"#));
            let script_id = doc.elements_by_tag("script")[0];
            assert!(classic_script(&doc, script_id), "{mime_type}");
        }

        for mime_type in [
            "TEXT/JAVASCRIPT",
            " \ttext/javascript\n",
            "text/javascript ",
        ] {
            let doc = html::parse(&format!(r#"<script type="{mime_type}"></script>"#));
            let script_id = doc.elements_by_tag("script")[0];
            assert!(classic_script(&doc, script_id), "{mime_type:?}");
        }

        for mime_type in [
            "text/javascript; charset=utf-8",
            "module",
            "importmap",
            "speculationrules",
            "application/json",
            "   ",
        ] {
            let doc = html::parse(&format!(r#"<script type="{mime_type}"></script>"#));
            let script_id = doc.elements_by_tag("script")[0];
            assert!(!classic_script(&doc, script_id), "{mime_type:?}");
        }

        for markup in ["<script></script>", "<script type=\"\"></script>"] {
            let doc = html::parse(markup);
            let script_id = doc.elements_by_tag("script")[0];
            assert!(classic_script(&doc, script_id), "{markup}");
        }
    }

    #[test]
    fn template_descendants_are_inert_for_scripts_queries_and_rendering() {
        let mut doc = html::parse(
            r#"<template style="display:block"><p id="hidden">hidden</p><script>document.body.setAttribute('bad','yes')</script></template><script>document.body.setAttribute('found',String(!!document.getElementById('hidden')))</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        let template = doc.elements_by_tag("template")[0];
        assert_eq!(report.executed, 1, "{report:?}");
        assert_eq!(doc.attr(body, "bad"), None);
        assert_eq!(doc.attr(body, "found"), Some("false"));
        assert_eq!(
            crate::css::compute_styles(&doc)[template].display,
            crate::model::Display::None
        );
    }

    #[test]
    fn external_and_module_scripts_are_skipped() {
        let mut doc = html::parse(
            r#"<script src="x.js"></script><script type="module">while(true){}</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 0);
        assert_eq!(report.skipped, 2);
        assert_eq!(report.timeouts, 0);
    }

    #[test]
    fn external_module_bundles_run_before_domcontentloaded() {
        let mut doc = html::parse(
            r#"<script type="module" src="/bundle.js"></script>
               <script>document.addEventListener('DOMContentLoaded', function() {
                 document.body.setAttribute('module-ready', String(window.moduleBundleReady));
               });</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_scripts_with_loader(&mut doc, |_, _| {
            Ok("window.moduleBundleReady = true;".to_owned())
        });
        assert_eq!(report.executed, 2, "{report:?}");
        assert_eq!(report.skipped, 0, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let ready = script.dispatch_document_content_loaded(&mut doc);
        assert_eq!(ready.executed, 1, "{ready:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "module-ready"), Some("true"));
    }

    #[test]
    fn self_alias_references_the_existing_window_global() {
        let mut doc = html::parse(
            r#"<script>
                document.body.setAttribute('self-is-window', String(self === window));
                document.body.setAttribute('self-is-global-this', String(self === globalThis));
                document.body.setAttribute('document-default-view-is-window', String(document.defaultView === window));
                document.body.setAttribute('dom-nodes-inherit-node', String(document.body instanceof Node && document instanceof Node));
                document.body.setAttribute('node-type-constants', String(Node.ELEMENT_NODE === 1 && Node.DOCUMENT_NODE === 9));
                const input = document.createElement('input');
                const button = document.createElement('button');
                const rectProbe = document.createElement('div');
                rectProbe.setAttribute('style', 'width:42px;height:13px');
                const rect = rectProbe.getBoundingClientRect();
                const image = document.createElement('img');
                const constructedImage = new Image();
                const svg = document.createElement('svg');
                const namespacedSvg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
                const namespacedPath = document.createElementNS('http://www.w3.org/2000/svg', 'path');
                const namespacedInput = document.createElementNS('http://www.w3.org/1999/xhtml', 'INPUT');
                namespacedSvg.appendChild(namespacedPath);
                document.body.setAttribute('input-specific-prototype', String(
                    input instanceof HTMLInputElement && input instanceof Element && input instanceof HTMLElement && !(input instanceof HTMLButtonElement)
                ));
                document.body.setAttribute('button-specific-prototype', String(
                    button instanceof HTMLButtonElement && !(button instanceof HTMLInputElement)
                ));
                document.body.setAttribute('bounding-rect', String(
                    rect.left === 0 && rect.top === 0 && rect.width === 42 && rect.height === 13 &&
                    rect.right === 42 && rect.bottom === 13
                ));
                document.body.setAttribute('image-specific-prototype', String(
                    image instanceof HTMLImageElement && image instanceof HTMLElement &&
                    constructedImage instanceof HTMLImageElement && constructedImage instanceof Image
                ));
                document.body.setAttribute('svg-specific-prototype', String(svg instanceof SVGElement && svg instanceof Element));
                document.body.setAttribute('svg-ns-creation', String(
                    namespacedSvg instanceof SVGElement && namespacedPath instanceof SVGElement &&
                    namespacedPath.localName === 'path' && namespacedPath.parentNode === namespacedSvg &&
                    namespacedSvg.namespaceURI === 'http://www.w3.org/2000/svg' &&
                    namespacedPath.namespaceURI === 'http://www.w3.org/2000/svg'
                ));
                document.body.setAttribute('html-ns-creation', String(
                    namespacedInput instanceof HTMLInputElement && !(namespacedInput instanceof SVGElement) &&
                    namespacedInput.namespaceURI === 'http://www.w3.org/1999/xhtml' &&
                    input.namespaceURI === 'http://www.w3.org/1999/xhtml'
                ));
                self.__kilnSelfAliasProbe = 42;
                document.body.setAttribute('self-property-is-global', String(
                    __kilnSelfAliasProbe === 42 &&
                    window.__kilnSelfAliasProbe === 42 &&
                    globalThis.__kilnSelfAliasProbe === 42
                ));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "self-is-window"), Some("true"));
        assert_eq!(doc.attr(body, "self-is-global-this"), Some("true"));
        assert_eq!(
            doc.attr(body, "document-default-view-is-window"),
            Some("true")
        );
        assert_eq!(doc.attr(body, "dom-nodes-inherit-node"), Some("true"));
        assert_eq!(doc.attr(body, "node-type-constants"), Some("true"));
        assert_eq!(doc.attr(body, "input-specific-prototype"), Some("true"));
        assert_eq!(doc.attr(body, "button-specific-prototype"), Some("true"));
        assert_eq!(doc.attr(body, "bounding-rect"), Some("true"));
        assert_eq!(doc.attr(body, "image-specific-prototype"), Some("true"));
        assert_eq!(doc.attr(body, "svg-specific-prototype"), Some("true"));
        assert_eq!(doc.attr(body, "svg-ns-creation"), Some("true"));
        assert_eq!(doc.attr(body, "html-ns-creation"), Some("true"));
        assert_eq!(doc.attr(body, "self-property-is-global"), Some("true"));
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn history_state_is_available_through_window_and_document_default_view() {
        let mut doc = html::parse(
            r#"<script>
                const history = window.history;
                history.replaceState({ idx: 7 }, "", location.href);
                document.body.setAttribute('history-aliases', String(
                    history === globalThis.history && history === document.defaultView.history
                ));
                document.body.setAttribute('history-initial-state', String(history.state.idx));
                history.pushState({ idx: 8 }, "", "/next");
                document.body.setAttribute('history-pushed-state', String(history.state.idx));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "history-aliases"), Some("true"));
        assert_eq!(doc.attr(body, "history-initial-state"), Some("7"));
        assert_eq!(doc.attr(body, "history-pushed-state"), Some("8"));
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn external_blocking_async_and_defer_scripts_follow_supported_schedule() {
        let mut doc = html::parse(
            r#"<script src="block.js"></script>
               <script>globalThis.order += 'B'; document.addEventListener('DOMContentLoaded', function() { document.body.setAttribute('ready', globalThis.order); });</script>
               <script defer src="later.js"></script>
               <script async defer src="async.js"></script>
               <script>globalThis.order += 'C';</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let mut fetched = Vec::new();
        let report = script.run_scripts_with_loader(&mut doc, |doc, id| {
            let src = doc.attr(id, "src").unwrap().to_string();
            fetched.push(src.clone());
            match src.as_str() {
                "block.js" => Ok("globalThis.order = 'A';".into()),
                "later.js" => Ok("globalThis.order += 'D';".into()),
                "async.js" => Ok("globalThis.order += 'X';".into()),
                _ => Err(format!("unexpected source {src}")),
            }
        });

        assert_eq!(fetched, ["block.js", "later.js", "async.js"]);
        assert_eq!(report.executed, 5, "{report:?}");
        assert_eq!(report.skipped, 0, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        let ready = script.dispatch_document_content_loaded(&mut doc);
        assert_eq!(ready.executed, 1, "{ready:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "ready"), Some("ABXCD"));
    }

    #[test]
    fn external_script_load_event_runs_dom0_and_registered_listeners_after_scripts() {
        let mut doc = html::parse(
            r#"<script id='resource' async src='resource.js' onload="document.body.setAttribute('dom0-load', globalThis.resource);"></script>
               <script>
                 document.getElementById('resource').addEventListener('load', function(event) {
                   document.body.setAttribute('listener-load', [globalThis.resource, event.target === this, event.bubbles, event.cancelable].join(':'));
                 });
                 document.body.addEventListener('load', function() { document.body.setAttribute('load-bubbled', 'yes'); });
               </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script
            .run_scripts_with_loader(&mut doc, |_, _| Ok("globalThis.resource = 'ready';".into()));

        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "dom0-load"), Some("ready"));
        assert_eq!(
            doc.attr(body, "listener-load"),
            Some("ready:true:false:false")
        );
        assert_eq!(doc.attr(body, "load-bubbled"), None);
        assert_eq!(report.executed, 4, "{report:?}");
        assert_eq!(report.skipped, 0, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn window_load_event_runs_once_on_the_window_target() {
        let mut doc = html::parse(
            r#"<script>
                window.addEventListener('load', function(event) {
                  document.body.setAttribute('window-load', String(
                    this === window && event.target === window &&
                    event.currentTarget === window && event.eventPhase === 2 &&
                    event.type === 'load'
                  ));
                });
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        let first = script.dispatch_window_load(&mut doc);
        let second = script.dispatch_window_load(&mut doc);
        let body = doc.elements_by_tag("body")[0];

        assert_eq!(doc.attr(body, "window-load"), Some("true"));
        assert_eq!(first.executed, 1, "{first:?}");
        assert_eq!(second.executed, 0, "{second:?}");
        assert!(initial.errors.is_empty(), "{initial:?}");
        assert!(first.errors.is_empty(), "{first:?}");
        assert!(second.errors.is_empty(), "{second:?}");
    }

    #[test]
    fn duckduckgo_hidden_state_compatibility_is_active_during_external_load_event() {
        let mut doc = html::parse(
            r#"<script async src="bundle.js" onload="document.body.setAttribute('hidden-load-state', String(state.clear('zero')) + ':' + Object.prototype.hasOwnProperty.call(state._vals, 'zero') + ':' + JSON.stringify(state));"></script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_scripts_with_loader(&mut doc, |_, _| {
            Ok("globalThis.DDG = { Models: { Hidden: function() { this._vals = { zero: 0 }; } } };\
                DDG.Models.Hidden.prototype.clear = function(key) { delete this._vals[key]; };\
                DDG.Models.Hidden.prototype.toJSON = function() { return this._vals; };\
                globalThis.state = new DDG.Models.Hidden();"
                .into())
        });

        let body = doc.elements_by_tag("body")[0];
        assert_eq!(
            doc.attr(body, "hidden-load-state"),
            Some("undefined:true:{}")
        );
        assert_eq!(report.executed, 2, "{report:?}");
        assert_eq!(report.skipped, 0, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.timeouts, 0, "{report:?}");
    }

    #[test]
    fn external_script_count_cap_allows_17th_and_skips_18th() {
        let mut markup = (1..=18)
            .map(|index| format!(r#"<script src="script-{index}.js"></script>"#))
            .collect::<String>();
        markup.push_str(
            "<script>document.body.setAttribute('loaded-external-count', String(globalThis.loaded));</script>",
        );
        let mut doc = html::parse(&markup);
        let mut script = PageScript::new().unwrap();
        let mut fetched = Vec::new();
        let report = script.run_scripts_with_loader(&mut doc, |doc, id| {
            let src = doc.attr(id, "src").unwrap().to_string();
            fetched.push(src);
            Ok("globalThis.loaded = (globalThis.loaded || 0) + 1;".into())
        });

        assert_eq!(fetched.len(), 17, "{report:?}");
        assert!(fetched.iter().any(|src| src == "script-17.js"));
        assert!(!fetched.iter().any(|src| src == "script-18.js"));
        assert_eq!(report.executed, 18, "{report:?}");
        assert_eq!(report.skipped, 1, "{report:?}");
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert!(report.errors[0].contains("external script count limit exceeded"));
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "loaded-external-count"), Some("17"));
    }

    #[test]
    fn failed_external_scripts_do_not_block_later_scripts_or_dom_content_loaded() {
        let mut doc = html::parse(
            r#"<script src="missing.js"></script>
               <script>document.addEventListener('DOMContentLoaded', function() { document.body.setAttribute('ready', 'yes'); });</script>
               <script defer src="also-missing.js"></script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report =
            script.run_scripts_with_loader(&mut doc, |_, _| Err("test fetch failure".to_string()));
        assert_eq!(report.executed, 1, "{report:?}");
        assert_eq!(report.skipped, 2, "{report:?}");
        assert_eq!(report.errors.len(), 2, "{report:?}");

        let ready = script.dispatch_document_content_loaded(&mut doc);
        assert_eq!(ready.executed, 1, "{ready:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "ready"), Some("yes"));
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        let mut doc = html::parse("<script>while (true) {}</script><p>later</p>");
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 0);
        assert_eq!(report.timeouts, 1);
    }

    #[test]
    fn later_script_runs_after_prior_timeout() {
        let mut doc = html::parse(
            "<p id='x'>before</p><script>while(true){}</script><script>document.getElementById('x').textContent='after'</script>",
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.timeouts, 1);
        assert_eq!(report.executed, 1);
        assert_eq!(doc.text_content(doc.elements_by_tag("p")[0]), "after");
    }

    #[test]
    fn events_bubble_through_document_and_window_with_correct_current_targets() {
        let mut doc = html::parse(
            r#"<script>
              document.addEventListener('click', function(event) {
                document.body.setAttribute('doc-event', String(this === document && event.currentTarget === document && event.target.getAttribute('id') === 'button' && event.eventPhase === 3));
              });
              window.addEventListener('click', function(event) {
                document.body.setAttribute('window-event', String(this === window && event.currentTarget === window && event.target.getAttribute('id') === 'button' && event.eventPhase === 3));
              });
            </script><button id="button">Go</button>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.executed, 2, "{report:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "doc-event"), Some("true"));
        assert_eq!(doc.attr(body, "window-event"), Some("true"));
    }

    #[test]
    fn event_listener_registration_accepts_bounded_custom_event_names() {
        let mut doc = html::parse(
            r#"<script>
                const listener = function() {};
                document.addEventListener('scroll', listener);
                window.addEventListener('load', listener);
                document.body.addEventListener('focus', listener);
                window.removeEventListener('unregistered-event', listener);
            </script><button>Go</button>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn event_listener_registration_rejects_overlong_event_names() {
        let mut doc = html::parse(
            r#"<script>window.addEventListener('x'.repeat(257), function() {});</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert!(
            report.errors[0].contains("event type limit exceeded"),
            "{report:?}"
        );
    }

    #[test]
    fn document_stop_propagation_prevents_window_listener() {
        let mut doc = html::parse(
            r#"<script>
              document.addEventListener('click', function(event) { event.stopPropagation(); });
              window.addEventListener('click', function(event) { document.body.setAttribute('window-ran', 'yes'); });
            </script><button id="button">Go</button>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.executed, 1, "{report:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "window-ran"), None);
    }

    #[test]
    fn dom_content_loaded_dispatches_once_on_document_without_bubbling() {
        let mut doc = html::parse(
            r#"<script>
              document.addEventListener('DOMContentLoaded', function(event) {
                document.body.setAttribute('ready', String(this === document && event.target === document && event.currentTarget === document && event.eventPhase === 2 && !event.bubbles && !event.cancelable));
              });
              window.addEventListener('DOMContentLoaded', function() { document.body.setAttribute('window-ready', 'yes'); });
            </script><body><p>Ready</p></body>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let ready = script.dispatch_document_content_loaded(&mut doc);
        assert_eq!(ready.executed, 1, "{ready:?}");
        assert!(ready.errors.is_empty(), "{ready:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "ready"), Some("true"));
        assert_eq!(doc.attr(body, "window-ready"), None);
    }

    #[test]
    fn viewport_scroll_dispatches_bubbling_generic_event_and_current_scroll_offset() {
        let mut doc = html::parse(
            r#"<script>
              let documentScrollEvent = null;
              document.addEventListener('scroll', function(event) {
                const matches = this === document && event.target === document &&
                  event.currentTarget === document && event.type === 'scroll' &&
                  event.eventPhase === 2 && event.bubbles && !event.cancelable &&
                  window.scrollY === 72 && window.pageYOffset === 72;
                documentScrollEvent = event;
                document.body.setAttribute('document-scroll', String(matches));
                event.preventDefault();
                document.body.setAttribute('scroll-not-canceled', String(!event.defaultPrevented));
              });
              window.addEventListener('scroll', function(event) {
                const matches = this === window && event === documentScrollEvent &&
                  event.target === document &&
                  event.currentTarget === window && event.type === 'scroll' &&
                  event.eventPhase === 3 && event.bubbles && !event.cancelable &&
                  !event.defaultPrevented && window.scrollY === 72;
                document.body.setAttribute('window-scroll', String(matches));
              });
            </script><p>Scroll target</p>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");

        let report = script.dispatch_viewport_scroll_event(&mut doc, 72.0);
        assert_eq!(report.executed, 2, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "document-scroll"), Some("true"));
        assert_eq!(doc.attr(body, "window-scroll"), Some("true"));
        assert_eq!(doc.attr(body, "scroll-not-canceled"), Some("true"));
    }

    #[test]
    fn viewport_scroll_stop_propagation_keeps_document_listeners_and_blocks_window() {
        let mut doc = html::parse(
            r#"<script>
              document.addEventListener('scroll', function(event) { event.stopPropagation(); });
              document.addEventListener('scroll', function() {
                document.body.setAttribute('second-document-listener', 'yes');
              });
              window.addEventListener('scroll', function() {
                document.body.setAttribute('window-listener', 'yes');
              });
            </script><p>Scroll target</p>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");

        let report = script.dispatch_viewport_scroll_event(&mut doc, 12.0);
        assert_eq!(report.executed, 2, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "second-document-listener"), Some("yes"));
        assert_eq!(doc.attr(body, "window-listener"), None);
    }

    #[test]
    fn document_element_exposes_html_root_and_receives_bubbling_events() {
        let mut doc = html::parse(
            r#"<script>
                document.documentElement.setAttribute('root-element', 'yes');
                document.documentElement.addEventListener('click', function() {
                    document.body.setAttribute('root-clicked', 'yes');
                });
            </script><button id="button">Go</button>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let root = doc.elements_by_tag("html")[0];
        assert_eq!(doc.tag_name(root), Some("html"));
        assert_eq!(doc.attr(root, "root-element"), Some("yes"));
        let button = doc
            .elements_by_tag("button")
            .into_iter()
            .next()
            .expect("button fixture");
        let event = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(event.executed, 1, "{event:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "root-clicked"), Some("yes"));
    }

    #[test]
    fn navigator_exposes_environment_values_and_allows_expando_properties() {
        let mut doc = html::parse(
            r#"<script>
                document.body.setAttribute('ua', navigator.userAgent);
                document.body.setAttribute('language', navigator.languages[0]);
                document.body.setAttribute('online', String(navigator.onLine));
                document.body.setAttribute('cookies', String(navigator.cookieEnabled));
                const userAgent = navigator.userAgent;
                try { navigator.userAgent = 'changed'; } catch (error) {}
                navigator.kilnFeature = 'available';
                document.body.setAttribute('extensible', String(Object.isExtensible(navigator)));
                document.body.setAttribute('readonly', String(navigator.userAgent === userAgent));
                document.body.setAttribute('expando', navigator.kilnFeature);
                document.body.setAttribute('window-link', String(window.navigator === navigator));
            </script><p>Navigator</p>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "ua"), Some(crate::USER_AGENT));
        assert_eq!(doc.attr(body, "language"), Some("en"));
        assert_eq!(doc.attr(body, "online"), Some("true"));
        assert_eq!(doc.attr(body, "cookies"), Some("true"));
        assert_eq!(doc.attr(body, "extensible"), Some("true"));
        assert_eq!(doc.attr(body, "readonly"), Some("true"));
        assert_eq!(doc.attr(body, "expando"), Some("available"));
        assert_eq!(doc.attr(body, "window-link"), Some("true"));
    }

    #[test]
    fn document_cookie_reads_writes_and_scopes_to_document_url() {
        let page_url = "https://document-cookie-test.kiln.invalid/path/page";
        let mut doc = html::parse(
            r#"<script>
                document.cookie = "GoogleLocal=enabled; Path=/; Secure";
                document.body.setAttribute('cookie-visible', document.cookie);
            </script>"#,
        );
        let mut script = PageScript::new_with_url(page_url).unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(
            doc.attr(body, "cookie-visible"),
            Some("GoogleLocal=enabled")
        );
        let page_url = Url::parse(page_url).unwrap();
        assert_eq!(
            crate::cookies::request_header(&page_url).as_deref(),
            Some("GoogleLocal=enabled")
        );
        assert!(crate::cookies::request_header(
            &Url::parse("https://other.document-cookie-test.kiln.invalid/path/page").unwrap()
        )
        .is_none());
    }

    #[test]
    fn timers_run_asynchronously_with_arguments_and_support_cancellation() {
        let mut doc = html::parse(
            r#"<script>
                setTimeout(function(value) {
                    document.body.setAttribute('timeout-value', value);
                    document.body.setAttribute('timeout-this', String(this === window));
                }, 0, 'ready');
                const cancelled = setTimeout(function() {
                    document.body.setAttribute('cancelled', 'no');
                }, 0);
                clearTimeout(cancelled);
                setTimeout(function() {
                    document.body.setAttribute('delayed', 'yes');
                }, 5000);
                let intervalId = setInterval(function() {
                    document.body.setAttribute('interval', 'yes');
                    clearInterval(intervalId);
                }, 1);
            </script><p>Timers</p>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "timeout-value"), None);

        std::thread::sleep(Duration::from_millis(5));
        let due = script.dispatch_due_timers(&mut doc);
        assert_eq!(due.executed, 2, "{due:?}");
        assert!(due.errors.is_empty(), "{due:?}");
        assert_eq!(doc.attr(body, "timeout-value"), Some("ready"));
        assert_eq!(doc.attr(body, "timeout-this"), Some("true"));
        assert_eq!(doc.attr(body, "interval"), Some("yes"));
        assert_eq!(doc.attr(body, "cancelled"), None);
        assert_eq!(doc.attr(body, "delayed"), None);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(script.dispatch_due_timers(&mut doc).executed, 0);
    }

    #[test]
    fn timer_pump_processes_nested_zero_delay_callbacks_and_microtasks() {
        let mut doc = html::parse(
            r#"<body><script>
                setTimeout(() => {
                    Promise.resolve().then(() => {
                        setTimeout(() => {
                            setTimeout(() => document.body.setAttribute('timer-chain', 'settled'), 0);
                        }, 0);
                    });
                }, 0);
            </script></body>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");

        let due = script.dispatch_due_timers(&mut doc);
        assert_eq!(due.executed, 3, "{due:?}");
        assert_eq!(due.timeouts, 0, "{due:?}");
        assert!(due.errors.is_empty(), "{due:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "timer-chain"), Some("settled"));
    }

    #[test]
    fn timer_callbacks_have_a_bounded_budget_for_large_ui_updates() {
        let mut doc = html::parse(
            r#"<script>
                setTimeout(function() {
                    const until = Date.now() + 350;
                    while (Date.now() < until) {}
                    document.body.setAttribute('long-timer', 'finished');
                }, 0);
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");

        let due = script.dispatch_due_timers(&mut doc);
        assert_eq!(due.executed, 1, "{due:?}");
        assert_eq!(due.timeouts, 0, "{due:?}");
        assert!(due.errors.is_empty(), "{due:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "long-timer"), Some("finished"));
    }

    #[test]
    fn timer_dispatch_respects_the_per_pump_callback_limit() {
        let mut doc = html::parse(
            r#"<script>
                for (let i = 0; i < 40; i++) {
                    setTimeout(function() {
                        const count = Number(document.body.getAttribute('fired') || 0) + 1;
                        document.body.setAttribute('fired', String(count));
                    }, 0);
                }
            </script><p>Timers</p>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let body = doc.elements_by_tag("body")[0];

        let first = script.dispatch_due_timers(&mut doc);
        assert_eq!(first.executed, MAX_TIMER_CALLBACKS_PER_TICK, "{first:?}");
        assert_eq!(doc.attr(body, "fired"), Some("32"));
        let second = script.dispatch_due_timers(&mut doc);
        assert_eq!(second.executed, 8, "{second:?}");
        assert_eq!(doc.attr(body, "fired"), Some("40"));
    }

    #[test]
    fn document_listener_dispatch_count_limit_is_enforced() {
        let mut doc = html::parse(
            r#"<script>for (let i = 0; i < 257; i++) document.addEventListener('click', function() {});</script><button>Go</button>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.executed, MAX_EVENT_HANDLER_COUNT, "{report:?}");
        assert!(
            report.skipped > 0,
            "the event dispatch budget must stop traversal: {report:?}"
        );
    }

    #[test]
    fn document_listener_registration_supports_more_than_two_thousand_listeners() {
        let mut doc = html::parse(
            r#"<script>for (let i = 0; i < 2050; i++) document.addEventListener('click', function() {});</script><button>Go</button>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.executed, MAX_EVENT_HANDLER_COUNT, "{report:?}");
        assert!(
            report.skipped > 0,
            "the dispatch cap remains enforced: {report:?}"
        );
    }

    #[test]
    fn event_handler_infinite_loop_is_interrupted() {
        let mut doc = html::parse(r#"<button id="button" onclick="while (true) {}">Go</button>"#);
        let mut script = PageScript::new().unwrap();
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.timeouts, 1, "{report:?}");
    }

    #[test]
    fn dispatches_input_and_click_handlers_with_event_context() {
        let mut doc = html::parse(
            r#"<div id="outer" onclick="this.setAttribute('clicked','yes')"><input id="field" value="old" oninput="event.target.value = 'new'; event.target.setAttribute('seen', event.currentTarget.getAttribute('id'));" /></div>"#,
        );
        let mut script = PageScript::new().unwrap();
        let field = doc.elements_by_tag("input")[0];
        let report = script.dispatch_event(&mut doc, field, "input");
        assert_eq!(report.executed, 1);
        assert_eq!(doc.attr(field, "value"), Some("new"));
        assert_eq!(doc.attr(field, "seen"), Some("field"));
        let outer = doc.elements_by_tag("div")[0];
        let report = script.dispatch_event(&mut doc, field, "click");
        assert_eq!(report.executed, 1);
        assert_eq!(doc.attr(outer, "clicked"), Some("yes"));
    }

    #[test]
    fn submit_listener_runs_and_prevent_default_is_reported() {
        let mut doc = html::parse(
            r#"<form id="form"><button id="submit">Send</button></form><script>
                document.getElementById('form').addEventListener('submit', function(event) {
                    this.setAttribute('submitted', String(event.target.getAttribute('id') === 'submit'));
                    event.preventDefault();
                });
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert!(initial.errors.is_empty(), "{initial:?}");
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "submit");
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.default_prevented, "{report:?}");
        let form = doc.elements_by_tag("form")[0];
        assert_eq!(doc.attr(form, "submitted"), Some("true"));
    }

    #[test]
    fn event_handlers_can_mutate_other_dom_nodes() {
        let mut doc = html::parse(
            r#"<input id="field" value="Ada" oninput="document.getElementById('preview').textContent = this.value"><button onclick="document.getElementById('preview').textContent = 'Button activated'">Update</button><p id="preview">before</p>"#,
        );
        let mut script = PageScript::new().unwrap();
        let field = doc.elements_by_tag("input")[0];
        let preview = doc.elements_by_tag("p")[0];
        let report = script.dispatch_event(&mut doc, field, "input");
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(doc.text_content(preview), "Ada");
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(doc.text_content(preview), "Button activated");
    }

    #[test]
    fn dispatch_bubbles_target_then_ancestors_and_rejects_invalid_targets() {
        let mut doc = html::parse(
            r#"<div id="parent" onclick="this.setAttribute('order', (this.getAttribute('order') || '') + 'p')"><button id="child" onclick="this.setAttribute('order', 'c')"></button></div>"#,
        );
        let mut script = PageScript::new().unwrap();
        let child = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, child, "click");
        assert_eq!(report.executed, 2);
        assert_eq!(doc.attr(doc.elements_by_tag("div")[0], "order"), Some("p"));
        assert_eq!(script.dispatch_event(&mut doc, child, "submit").executed, 0);
        let root = doc.root;
        assert!(!script
            .dispatch_event(&mut doc, root, "click")
            .errors
            .is_empty());
    }

    #[test]
    fn dispatch_enforces_handler_source_and_count_limits() {
        let mut doc = html::parse(&format!(
            r#"<button onclick="{}"></button>"#,
            "x".repeat(MAX_EVENT_SOURCE_BYTES + 1)
        ));
        let mut script = PageScript::new().unwrap();
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.executed, 0);
        assert_eq!(report.skipped, 1);
        assert!(!report.errors.is_empty());
    }

    #[test]
    fn selectors_are_safe_and_follow_tree_order() {
        let mut doc = html::parse(
            "<div id='parent'><span id='first' class='item'>1</span><span id='second' class='item'>2</span></div><script>document.querySelector(''); document.querySelector('é'); document.getElementById('parent').appendChild(document.getElementById('first')); document.querySelector('.item').setAttribute('data-selected','yes');</script>",
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1);
        let second = doc
            .nodes
            .iter()
            .enumerate()
            .find(|(id, node)| {
                matches!(node.kind, NodeKind::Element { .. })
                    && doc.attr(*id, "id") == Some("second")
            })
            .map(|(id, _)| id)
            .unwrap();
        assert_eq!(doc.attr(second, "data-selected"), Some("yes"));
    }

    #[test]
    fn query_selector_uses_supported_css_compounds_and_pseudos_in_tree_order() {
        let mut doc = html::parse(
            r#"<div id="first"></div><select><option id="target" selected>Selected</option><option>Other</option></select><ul><li id="marked-first" class="marked">First</li><li id="unmarked">Other</li><li id="marked-second" class="marked">Second</li></ul><script>document.querySelector('option#target:checked').setAttribute('data-matched', 'yes'); document.querySelector('div, option#target').setAttribute('data-list-first', 'yes'); document.querySelector('li:nth-child(2 of .marked)').setAttribute('data-nth-filter', 'yes'); document.querySelector(':scope').setAttribute('data-scope-root', 'yes'); document.querySelector(':scope > body').setAttribute('data-scope-body', 'yes');</script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let option = doc
            .elements_by_tag("option")
            .into_iter()
            .find(|&id| doc.attr(id, "id") == Some("target"))
            .unwrap();
        let div = doc.elements_by_tag("div")[0];
        let root = doc.elements_by_tag("html")[0];
        let body = doc.elements_by_tag("body")[0];
        let marked_second = doc
            .elements_by_tag("li")
            .into_iter()
            .find(|&id| doc.attr(id, "id") == Some("marked-second"))
            .unwrap();
        let unmarked = doc
            .elements_by_tag("li")
            .into_iter()
            .find(|&id| doc.attr(id, "id") == Some("unmarked"))
            .unwrap();
        assert_eq!(doc.attr(option, "data-matched"), Some("yes"));
        assert_eq!(doc.attr(div, "data-list-first"), Some("yes"));
        assert_eq!(doc.attr(option, "data-list-first"), None);
        assert_eq!(doc.attr(marked_second, "data-nth-filter"), Some("yes"));
        assert_eq!(doc.attr(unmarked, "data-nth-filter"), None);
        assert_eq!(doc.attr(root, "data-scope-root"), Some("yes"));
        assert_eq!(doc.attr(body, "data-scope-body"), Some("yes"));
    }

    #[test]
    fn query_selector_all_returns_static_ordered_array_for_scripts() {
        let mut doc = html::parse(
            r#"<main><p id="first" class="item"></p><span id="second" class="item"></span><p id="third" class="item"></p></main><script>
                const results = document.querySelectorAll('.item, #second');
                results.forEach(function (element, index) {
                    element.setAttribute('data-index', String(index));
                });
                const late = document.createElement('p');
                late.setAttribute('id', 'late');
                late.setAttribute('class', 'item');
                document.body.appendChild(late);
                document.querySelectorAll(':scope')[0].setAttribute('data-scope-root', 'yes');
                document.querySelectorAll(':scope > body')[0].setAttribute('data-scope-body', 'yes');
                document.body.setAttribute('data-first', results[0].getAttribute('id'));
                document.body.setAttribute('data-second', results[1].getAttribute('id'));
                document.body.setAttribute('data-third', results[2].getAttribute('id'));
                document.body.setAttribute('data-snapshot-length', String(results.length));
                document.body.setAttribute('data-fresh-length', String(document.querySelectorAll('p.item').length));
                document.body.setAttribute('data-invalid-length', String(document.querySelectorAll('p:not-real(').length));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "data-first"), Some("first"));
        assert_eq!(doc.attr(body, "data-second"), Some("second"));
        assert_eq!(doc.attr(body, "data-third"), Some("third"));
        assert_eq!(doc.attr(body, "data-snapshot-length"), Some("3"));
        assert_eq!(doc.attr(body, "data-fresh-length"), Some("3"));
        assert_eq!(doc.attr(body, "data-invalid-length"), Some("0"));
        assert_eq!(doc.attr(body, "data-scope-body"), Some("yes"));
        let root = doc.elements_by_tag("html")[0];
        assert_eq!(doc.attr(root, "data-scope-root"), Some("yes"));
        for (id, index) in [("first", "0"), ("second", "1"), ("third", "2")] {
            let node = doc
                .nodes
                .iter()
                .enumerate()
                .find(|(node_id, node)| {
                    matches!(node.kind, NodeKind::Element { .. })
                        && doc.attr(*node_id, "id") == Some(id)
                })
                .map(|(node_id, _)| node_id)
                .unwrap();
            assert_eq!(doc.attr(node, "data-index"), Some(index));
        }
    }

    #[test]
    fn over_budget_selector_queries_fail_closed_in_javascript() {
        let script = r#"
            const scope = document.getElementById('scope');
            const selector = '.initial-match, #missing ~ span';
            document.body.setAttribute('data-document-length', String(document.querySelectorAll(selector).length));
            document.body.setAttribute('data-element-length', String(scope.querySelectorAll(selector).length));
            document.body.setAttribute('data-document-first-null', String(document.querySelector('#missing ~ span') === null));
            document.body.setAttribute('data-element-first-null', String(scope.querySelector('#missing ~ span') === null));
        "#;
        let markup = format!(
            "<main id=\"scope\"><span class=\"initial-match\"></span>{}</main><script>{script}</script>",
            "<span></span>".repeat(300)
        );
        let mut doc = html::parse(&markup);
        let mut page_script = PageScript::new().unwrap();
        let report = page_script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "data-document-length"), Some("0"));
        assert_eq!(doc.attr(body, "data-element-length"), Some("0"));
        assert_eq!(doc.attr(body, "data-document-first-null"), Some("true"));
        assert_eq!(doc.attr(body, "data-element-first-null"), Some("true"));
    }

    #[test]
    fn element_selector_queries_scope_results_to_descendants() {
        let mut doc = html::parse(
            r#"<div id="outer"><section id="scope" class="item"><p id="first" class="item"></p><div><p id="nested" class="item"></p></div></section><p id="outside" class="item"></p></div><script>
                const scope = document.getElementById('scope');
                const ancestorContext = scope.querySelectorAll('#outer .item');
                const direct = scope.querySelectorAll(':scope > .item');
                const first = scope.querySelector('#outer .item');
                document.body.setAttribute('data-ancestor-count', String(ancestorContext.length));
                document.body.setAttribute('data-ancestor-first', ancestorContext[0].getAttribute('id'));
                document.body.setAttribute('data-ancestor-second', ancestorContext[1].getAttribute('id'));
                document.body.setAttribute('data-direct-count', String(direct.length));
                document.body.setAttribute('data-direct-id', direct[0].getAttribute('id'));
                document.body.setAttribute('data-first-id', first.getAttribute('id'));
                document.body.setAttribute('data-scope-only-count', String(scope.querySelectorAll(':scope').length));
                const late = document.createElement('p');
                late.setAttribute('class', 'item');
                scope.appendChild(late);
                document.body.setAttribute('data-snapshot-count', String(ancestorContext.length));
                document.body.setAttribute('data-fresh-count', String(scope.querySelectorAll('.item').length));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "data-ancestor-count"), Some("2"));
        assert_eq!(doc.attr(body, "data-ancestor-first"), Some("first"));
        assert_eq!(doc.attr(body, "data-ancestor-second"), Some("nested"));
        assert_eq!(doc.attr(body, "data-direct-count"), Some("1"));
        assert_eq!(doc.attr(body, "data-direct-id"), Some("first"));
        assert_eq!(doc.attr(body, "data-first-id"), Some("first"));
        assert_eq!(doc.attr(body, "data-scope-only-count"), Some("0"));
        assert_eq!(doc.attr(body, "data-snapshot-count"), Some("2"));
        assert_eq!(doc.attr(body, "data-fresh-count"), Some("3"));
    }

    #[test]
    fn element_matches_and_closest_use_receiver_scope() {
        let mut doc = html::parse(
            r#"<div id="outer" class="container"><section><p id="target" class="match"><span id="child"></span></p></section></div><script>
                const target = document.getElementById('target');
                const child = document.getElementById('child');
                document.body.setAttribute('data-matches-self', String(target.matches(':scope')));
                document.body.setAttribute('data-matches-ancestor-context', String(target.matches('#outer .match')));
                document.body.setAttribute('data-matches-outside-scope', String(target.matches(':scope .match')));
                document.body.setAttribute('data-matches-invalid', String(target.matches('p:not-real(')));
                document.body.setAttribute('data-document-query-null', String(document.querySelector('.missing') === null));
                document.body.setAttribute('data-document-id-null', String(document.getElementById('missing') === null));
                document.body.setAttribute('data-element-query-null', String(target.querySelector('.missing') === null));
                document.body.setAttribute('data-closest-self', target.closest(':scope').getAttribute('id'));
                document.body.setAttribute('data-closest-match', child.closest('.match').getAttribute('id'));
                document.body.setAttribute('data-closest-ancestor', child.closest('#outer').getAttribute('id'));
                document.body.setAttribute('data-closest-missing', String(child.closest('.missing') === null));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "data-matches-self"), Some("true"));
        assert_eq!(
            doc.attr(body, "data-matches-ancestor-context"),
            Some("true")
        );
        assert_eq!(doc.attr(body, "data-matches-outside-scope"), Some("false"));
        assert_eq!(doc.attr(body, "data-matches-invalid"), Some("false"));
        assert_eq!(doc.attr(body, "data-document-query-null"), Some("true"));
        assert_eq!(doc.attr(body, "data-document-id-null"), Some("true"));
        assert_eq!(doc.attr(body, "data-element-query-null"), Some("true"));
        assert_eq!(doc.attr(body, "data-closest-self"), Some("target"));
        assert_eq!(doc.attr(body, "data-closest-match"), Some("target"));
        assert_eq!(doc.attr(body, "data-closest-ancestor"), Some("outer"));
        assert_eq!(doc.attr(body, "data-closest-missing"), Some("true"));
    }

    #[test]
    fn element_attribute_methods_handle_presence_removal_and_selector_updates() {
        let mut doc = html::parse(
            r#"<div id="target" data-empty="" data-state="ready"></div><script>
                const target = document.getElementById('target');
                document.body.setAttribute('data-empty-present', String(target.hasAttribute('DATA-EMPTY')));
                document.body.setAttribute('data-empty-value', String(target.getAttribute('data-empty') === ''));
                document.body.setAttribute('data-missing-null', String(target.getAttribute('missing') === null));
                document.body.setAttribute('data-same-id-lookup', String(document.getElementById('target') === target));
                document.body.setAttribute('data-same-list-lookup', String(document.querySelectorAll('#target')[0] === target));
                document.body.setAttribute('data-same-body-lookup', String(document.body === document.body));
                document.body.setAttribute('data-same-closest-lookup', String(target.closest(':scope') === target));
                document.body.setAttribute('data-id-reflection', String(target.id === 'target'));
                target.id = 'renamed';
                document.body.setAttribute('data-id-query-update', String(document.querySelector('#renamed') === target));
                target.className = 'active selected';
                document.body.setAttribute('data-class-reflection', String(target.getAttribute('class') === 'active selected'));
                document.body.setAttribute('data-class-query-update', String(target.matches('.active.selected')));
                document.body.setAttribute('data-before-match', String(target.matches('[data-state="ready"]')));
                document.body.setAttribute('data-before-query', String(document.querySelector('[data-state="ready"]') === target));
                document.body.setAttribute('data-remove-undefined', String(target.removeAttribute('DATA-STATE') === undefined));
                document.body.setAttribute('data-after-present', String(target.hasAttribute('data-state')));
                document.body.setAttribute('data-after-match', String(target.matches('[data-state="ready"]')));
                document.body.setAttribute('data-after-query-null', String(document.querySelector('[data-state="ready"]') === null));
                target.removeAttribute('not-present');
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        for (attribute, expected) in [
            ("data-empty-present", "true"),
            ("data-empty-value", "true"),
            ("data-missing-null", "true"),
            ("data-same-id-lookup", "true"),
            ("data-same-list-lookup", "true"),
            ("data-same-body-lookup", "true"),
            ("data-same-closest-lookup", "true"),
            ("data-id-reflection", "true"),
            ("data-id-query-update", "true"),
            ("data-class-reflection", "true"),
            ("data-class-query-update", "true"),
            ("data-before-match", "true"),
            ("data-before-query", "true"),
            ("data-remove-undefined", "true"),
            ("data-after-present", "false"),
            ("data-after-match", "false"),
            ("data-after-query-null", "true"),
        ] {
            assert_eq!(doc.attr(body, attribute), Some(expected), "{attribute}");
        }
    }

    #[test]
    fn event_listeners_keep_closure_state_and_bubble_in_registration_order() {
        let mut doc = html::parse(
            r#"<div id="parent"><button id="button">Go</button></div><p id="result">0</p><script>
                let count = 0;
                let order = '';
                const button = document.getElementById('button');
                button.addEventListener('click', function(event) {
                    count += 1;
                    order += 'a';
                    document.getElementById('result').textContent = String(count);
                    event.target.setAttribute('target-id', event.target.getAttribute('id'));
                });
                button.addEventListener('click', function(event) { order += 'b'; });
                document.getElementById('parent').addEventListener('click', function(event) {
                    order += 'p';
                    this.setAttribute('event-info', event.target.getAttribute('id') + ':' + event.currentTarget.getAttribute('id') + ':' + event.eventPhase);
                    this.setAttribute('listener-order', order);
                });
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert_eq!(initial.executed, 1, "{initial:?}");
        assert!(initial.errors.is_empty(), "{initial:?}");
        let button = doc.elements_by_tag("button")[0];
        let first = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(first.executed, 3, "{first:?}");
        assert_eq!(doc.text_content(doc.elements_by_tag("p")[0]), "1");
        let parent = doc.elements_by_tag("div")[0];
        assert_eq!(doc.attr(parent, "event-info"), Some("button:parent:3"));
        assert_eq!(doc.attr(parent, "listener-order"), Some("abp"));

        let second = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(second.executed, 3, "{second:?}");
        assert_eq!(doc.text_content(doc.elements_by_tag("p")[0]), "2");
        assert_eq!(doc.attr(parent, "listener-order"), Some("abpabp"));
    }

    #[test]
    fn remove_event_listener_uses_callback_identity_and_stop_propagation_is_respected() {
        let mut doc = html::parse(
            r#"<div id="parent"><button id="button"></button></div><script>
                const button = document.getElementById('button');
                const parent = document.getElementById('parent');
                function removed() { button.setAttribute('removed-ran', 'yes'); }
                button.addEventListener('click', removed);
                button.removeEventListener('click', removed);
                button.addEventListener('click', function(event) { event.stopPropagation(); });
                parent.addEventListener('click', function() { parent.setAttribute('parent-ran', 'yes'); });
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let initial = script.run_inline_scripts(&mut doc);
        assert_eq!(initial.executed, 1, "{initial:?}");
        let button = doc.elements_by_tag("button")[0];
        let report = script.dispatch_event(&mut doc, button, "click");
        assert_eq!(report.executed, 1, "{report:?}");
        assert_eq!(doc.attr(button, "removed-ran"), None);
        assert_eq!(doc.attr(doc.elements_by_tag("div")[0], "parent-ran"), None);
    }

    #[test]
    fn url_resolves_relative_references_and_search_params_stay_live() {
        let mut doc = html::parse(
            r#"<script>
                const base = 'https://example.test/a/b/page?old=yes';
                const url = new URL('../items?q=one+two&q=second&empty=#top', base);
                const params = url.searchParams;
                document.body.setAttribute('url-instanceof', String(url instanceof URL));
                document.body.setAttribute('url-origin', url.origin);
                document.body.setAttribute('url-pathname', url.pathname);
                document.body.setAttribute('url-before', url.href);
                document.body.setAttribute('url-first-value', params.get('q'));
                document.body.setAttribute('url-duplicate-count', String(params.getAll('q').length));
                params.set('q', 'kept value');
                params.append('space', 'a b');
                params.delete('empty');
                params.sort();
                document.body.setAttribute('url-cache', String(url.searchParams === params));
                document.body.setAttribute('url-size', String(params.size));
                document.body.setAttribute('url-entries', JSON.stringify(Array.from(params.entries())));
                document.body.setAttribute('url-keys', JSON.stringify(Array.from(params.keys())));
                document.body.setAttribute('url-values', JSON.stringify(Array.from(params.values())));
                const receiver = {joined: ''};
                params.forEach(function(value, key, owner) {
                    if (owner !== params) throw new Error('forEach owner mismatch');
                    this.joined += key + ':' + value + ';';
                }, receiver);
                document.body.setAttribute('url-for-each', receiver.joined);
                document.body.setAttribute('url-after-mutation', url.href);
                url.search = '?next=ok';
                document.body.setAttribute('url-search-sync', params.get('next'));
                url.search = '';
                document.body.setAttribute('url-empty-sync', String(params.size === 0 && url.search === ''));
                params.append('again', 'a b');
                document.body.setAttribute('url-search-params-encoding', url.search);
                document.body.setAttribute('url-can-parse', String(URL.canParse('../x', base)));
                document.body.setAttribute('url-static-parse', URL.parse('../x', base).href);
                document.body.setAttribute('url-stringifier', String(String(url) === url.href && url.toJSON() === url.href));
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        for (attribute, expected) in [
            ("url-instanceof", "true"),
            ("url-origin", "https://example.test"),
            ("url-pathname", "/a/items"),
            (
                "url-before",
                "https://example.test/a/items?q=one+two&q=second&empty=#top",
            ),
            ("url-first-value", "one two"),
            ("url-duplicate-count", "2"),
            ("url-cache", "true"),
            ("url-size", "2"),
            ("url-entries", r#"[["q","kept value"],["space","a b"]]"#),
            ("url-keys", r#"["q","space"]"#),
            ("url-values", r#"["kept value","a b"]"#),
            ("url-for-each", "q:kept value;space:a b;"),
            (
                "url-after-mutation",
                "https://example.test/a/items?q=kept+value&space=a+b#top",
            ),
            ("url-search-sync", "ok"),
            ("url-empty-sync", "true"),
            ("url-search-params-encoding", "?again=a+b"),
            ("url-can-parse", "true"),
            ("url-static-parse", "https://example.test/a/x"),
            ("url-stringifier", "true"),
        ] {
            assert_eq!(doc.attr(body, attribute), Some(expected), "{attribute}");
        }
    }

    #[test]
    fn url_constructor_and_static_parsers_accept_a_missing_optional_base() {
        let mut doc = html::parse(
            r#"<script>
                const input = 'https://example.test/path?x=1';
                const constructed = new URL(input);
                const parsed = URL.parse(input);
                document.body.setAttribute('url-one-arg-constructor', constructed.href);
                document.body.setAttribute('url-one-arg-parse', parsed.href);
                document.body.setAttribute('url-one-arg-can-parse', String(URL.canParse(input)));
                const constructedUndefined = new URL(input, undefined);
                const parsedUndefined = URL.parse(input, undefined);
                document.body.setAttribute('url-undefined-base', String(
                    constructedUndefined.href === input && parsedUndefined.href === input &&
                    URL.canParse(input, undefined)
                ));
                const relative = new URL('../other', 'https://example.test/dir/page');
                document.body.setAttribute('url-relative-with-base', relative.href);
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        for (attribute, expected) in [
            ("url-one-arg-constructor", "https://example.test/path?x=1"),
            ("url-one-arg-parse", "https://example.test/path?x=1"),
            ("url-one-arg-can-parse", "true"),
            ("url-undefined-base", "true"),
            ("url-relative-with-base", "https://example.test/other"),
        ] {
            assert_eq!(doc.attr(body, attribute), Some(expected), "{attribute}");
        }
    }

    #[test]
    fn promise_jobs_drain_before_the_next_script_and_capture_navigation() {
        let mut doc = html::parse(
            r#"<script>
                Promise.resolve().then(function() {
                    document.body.setAttribute('promise-microtask', 'done');
                    location.replace('/retry?from=promise');
                });
            </script><script>document.body.setAttribute('following-script', 'ran');</script>"#,
        );
        let mut script =
            PageScript::new_with_url("https://promise-test.kiln.invalid/start").unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        let body = doc.elements_by_tag("body")[0];
        assert_eq!(doc.attr(body, "promise-microtask"), Some("done"));
        assert_eq!(doc.attr(body, "following-script"), None);
        assert_eq!(
            script.take_navigation_request(),
            Some("https://promise-test.kiln.invalid/retry?from=promise".to_string())
        );
    }

    #[test]
    fn location_is_shared_and_exposes_navigation_methods() {
        let mut doc = html::parse(
            r#"<base href="/assets/"><script>
                const current = location;
                document.body.setAttribute('location-aliases', String(
                    current === window.location && current === globalThis.location &&
                    current === self.location && current === document.location
                ));
                document.body.setAttribute('location-href', current.href);
                document.body.setAttribute('location-origin', current.origin);
                document.body.setAttribute('location-protocol', current.protocol);
                document.body.setAttribute('location-host', current.host);
                document.body.setAttribute('location-hostname', current.hostname);
                document.body.setAttribute('location-port', current.port);
                document.body.setAttribute('location-pathname', current.pathname);
                document.body.setAttribute('location-search', current.search);
                document.body.setAttribute('location-hash', current.hash);
                document.body.setAttribute('location-stringifier', String(String(current) === current.href && current.toString() === current.href));
                document.body.setAttribute('location-navigation-methods', String(Object.isFrozen(current) && typeof current.assign === 'function' && typeof current.replace === 'function' && typeof current.reload === 'function'));
                document.addEventListener('DOMContentLoaded', function() {
                    document.body.setAttribute('location-ready', location.href);
                });
                location.replace('/next?from=script');
            </script>"#,
        );
        let page_url = "https://example.test:8443/docs/index.html?mode=dev#top";
        let mut script = PageScript::new_with_url(page_url).unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let ready = script.dispatch_document_content_loaded(&mut doc);
        assert_eq!(ready.executed, 1, "{ready:?}");
        assert!(ready.errors.is_empty(), "{ready:?}");

        assert_eq!(
            script.take_navigation_request(),
            Some("https://example.test:8443/next?from=script".to_string())
        );
        let body = doc.elements_by_tag("body")[0];
        for (attribute, expected) in [
            ("location-aliases", "true"),
            ("location-href", page_url),
            ("location-origin", "https://example.test:8443"),
            ("location-protocol", "https:"),
            ("location-host", "example.test:8443"),
            ("location-hostname", "example.test"),
            ("location-port", "8443"),
            ("location-pathname", "/docs/index.html"),
            ("location-search", "?mode=dev"),
            ("location-hash", "#top"),
            ("location-stringifier", "true"),
            ("location-navigation-methods", "true"),
            ("location-ready", page_url),
        ] {
            assert_eq!(doc.attr(body, attribute), Some(expected), "{attribute}");
        }
    }

    #[test]
    fn top_level_parent_window_alias_supports_redirects() {
        let mut doc = html::parse(
            r#"<script>
                document.body.setAttribute('parent-is-window', String(parent === window.parent && window.parent === window));
                window.parent.location.replace('/redirect-target');
            </script>"#,
        );
        let mut script = PageScript::new_with_url("https://example.test/start").unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            doc.attr(doc.elements_by_tag("body")[0], "parent-is-window"),
            Some("true")
        );
        assert_eq!(
            script.take_navigation_request(),
            Some("https://example.test/redirect-target".to_string())
        );
    }

    #[test]
    fn url_search_params_accept_strings_sequences_and_records() {
        let mut doc = html::parse(
            r#"<script>
                const params = new URLSearchParams('?b=one&a=first&a=second&plus=%2B');
                document.body.setAttribute('params-size', String(params.size));
                document.body.setAttribute('params-has-value', String(params.has('a', 'second')));
                document.body.setAttribute('params-missing-null', String(params.get('missing') === null));
                document.body.setAttribute('params-iterable', String([...params].length === 4));
                params.set('a', 'updated');
                params.delete('a', 'not-updated');
                params.append('space', 'x y');
                params.sort();
                document.body.setAttribute('params-stable-sort', params.toString());
                document.body.setAttribute('params-final-size', String(params.size));
                const fromSequence = new URLSearchParams([['k', 1], ['k', 2]]);
                const fromRecord = new URLSearchParams({q: 'x y', n: 2});
                const copied = new URLSearchParams(fromSequence);
                document.body.setAttribute('params-sequence', fromSequence.toString());
                document.body.setAttribute('params-record', fromRecord.toString());
                document.body.setAttribute('params-copy', copied.toString());
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        for (attribute, expected) in [
            ("params-size", "4"),
            ("params-has-value", "true"),
            ("params-missing-null", "true"),
            ("params-iterable", "true"),
            ("params-stable-sort", "a=updated&b=one&plus=%2B&space=x+y"),
            ("params-final-size", "4"),
            ("params-sequence", "k=1&k=2"),
            ("params-record", "q=x+y&n=2"),
            ("params-copy", "k=1&k=2"),
        ] {
            assert_eq!(doc.attr(body, attribute), Some(expected), "{attribute}");
        }
    }

    #[test]
    fn dom_parser_decodes_html_and_supports_bounded_inert_document_operations() {
        let mut doc = html::parse(
            r#"<script>
                const parser = new DOMParser();
                const parsed = parser.parseFromString(
                  '<p id="p">A &amp; <span class="drop">B <b>C</b></span> end</p><iframe>not kept</iframe>',
                  'text/html'
                );
                document.body.setAttribute('parser-text', parsed.documentElement.textContent);
                document.body.setAttribute('parser-owner', String(parsed.body.ownerDocument === parsed));
                document.body.setAttribute('parser-first-match', String(
                  parsed.body.querySelectorAll('*').item(0) === parsed.body.querySelector('p')
                ));
                const elements = parsed.body.querySelectorAll('*');
                elements.forEach(element => {
                  if (element.classList.contains('drop')) {
                    while (element.firstChild) element.parentNode.insertBefore(element.firstChild, element);
                    element.remove();
                  } else if (element.localName === 'iframe') {
                    element.remove();
                  }
                });
                document.body.setAttribute('parser-html', parsed.body.innerHTML);
                document.body.setAttribute('parser-id-match', String(parsed.body.querySelector('#p') !== null));
                document.body.setAttribute('parser-attribute', parsed.body.querySelector('p').getAttribute('id'));
                try {
                  parser.parseFromString('<p>x</p>', 'text/xml');
                } catch (error) {
                  document.body.setAttribute('parser-unsupported-type', String(error instanceof TypeError));
                }
                try {
                  parser.parseFromString('x'.repeat(256 * 1024 + 1), 'text/html');
                } catch (error) {
                  document.body.setAttribute('parser-size-limit', String(error.message.includes('input size limit')));
                }
            </script>"#,
        );
        let mut script = PageScript::new().unwrap();
        let report = script.run_inline_scripts(&mut doc);
        assert_eq!(report.executed, 1, "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");

        let body = doc.elements_by_tag("body")[0];
        for (attribute, expected) in [
            ("parser-text", "A & B C endnot kept"),
            ("parser-owner", "true"),
            ("parser-first-match", "true"),
            ("parser-html", "<p id=\"p\">A &amp; B <b>C</b> end</p>"),
            ("parser-id-match", "true"),
            ("parser-attribute", "p"),
            ("parser-unsupported-type", "true"),
            ("parser-size-limit", "true"),
        ] {
            assert_eq!(doc.attr(body, attribute), Some(expected), "{attribute}");
        }
    }
}
