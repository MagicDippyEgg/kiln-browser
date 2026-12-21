//! A bounded WHATWG-style URL and URLSearchParams slice for the page JavaScript context.
//!
//! Parsing and URL component mutation use the existing `url` crate. Search-parameter pairs are
//! stored alongside the URL record so a `URL.searchParams` object remains live in both directions.

use rquickjs::{
    class::Trace, function::Opt, Array, Class, Ctx, Function, IntoJs, JsLifetime, Object,
    Result as JsResult, Value,
};
use std::cell::RefCell;
use std::rc::Rc;
use url::{form_urlencoded, Url as ParsedUrl};

const MAX_URL_BYTES: usize = 64 * 1024;
const MAX_SEARCH_PARAMS: usize = 16 * 1024;

struct UrlData {
    url: ParsedUrl,
    params: Vec<(String, String)>,
}

impl UrlData {
    fn from_url(url: ParsedUrl) -> JsResult<Self> {
        if url.as_str().len() > MAX_URL_BYTES {
            return Err(limit_error("URL limit exceeded"));
        }
        let params = parse_pairs(url.query().unwrap_or_default())?;
        Ok(Self { url, params })
    }

    fn standalone(params: Vec<(String, String)>) -> JsResult<Self> {
        let url = ParsedUrl::parse("https://kiln.invalid/").expect("fixed standalone URL is valid");
        let mut data = Self {
            url,
            params: Vec::new(),
        };
        commit_pairs(&mut data, params)?;
        Ok(data)
    }
}

fn limit_error(message: &'static str) -> rquickjs::Error {
    rquickjs::Error::new_from_js("URL", message)
}

fn invalid_url_error() -> rquickjs::Error {
    rquickjs::Error::new_from_js("URL", "Invalid URL")
}

fn parse_url(input: &str, base: Option<&str>) -> Result<ParsedUrl, ()> {
    if input.len() > MAX_URL_BYTES {
        return Err(());
    }
    let parsed = match base {
        Some(base) => {
            if base.len() > MAX_URL_BYTES {
                return Err(());
            }
            ParsedUrl::parse(base)
                .map_err(|_| ())?
                .join(input)
                .map_err(|_| ())?
        }
        None => ParsedUrl::parse(input).map_err(|_| ())?,
    };
    if parsed.as_str().len() > MAX_URL_BYTES {
        Err(())
    } else {
        Ok(parsed)
    }
}

fn parse_pairs(query: &str) -> JsResult<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if pairs.len() >= MAX_SEARCH_PARAMS {
            return Err(limit_error("URLSearchParams entry limit exceeded"));
        }
        pairs.push((key.into_owned(), value.into_owned()));
    }
    Ok(pairs)
}

fn serialize_pairs(pairs: &[(String, String)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            pairs
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )
        .finish()
}

fn commit_pairs(data: &mut UrlData, pairs: Vec<(String, String)>) -> JsResult<()> {
    if pairs.len() > MAX_SEARCH_PARAMS {
        return Err(limit_error("URLSearchParams entry limit exceeded"));
    }
    let serialized = serialize_pairs(&pairs);
    if serialized.len() > MAX_URL_BYTES {
        return Err(limit_error("URLSearchParams query limit exceeded"));
    }
    let mut next_url = data.url.clone();
    next_url.set_query(if serialized.is_empty() {
        None
    } else {
        Some(&serialized)
    });
    if next_url.as_str().len() > MAX_URL_BYTES {
        return Err(limit_error("URL limit exceeded"));
    }
    data.url = next_url;
    data.params = pairs;
    Ok(())
}

fn replace_url(data: &mut UrlData, url: ParsedUrl) -> JsResult<()> {
    if url.as_str().len() > MAX_URL_BYTES {
        return Err(limit_error("URL limit exceeded"));
    }
    let params = parse_pairs(url.query().unwrap_or_default())?;
    data.url = url;
    data.params = params;
    Ok(())
}

fn js_string<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> JsResult<String> {
    let string_constructor: Function<'js> = ctx.globals().get("String")?;
    string_constructor.call((value,))
}

fn optional_base_string<'js>(
    ctx: &Ctx<'js>,
    base: Opt<Option<Value<'js>>>,
) -> JsResult<Option<String>> {
    base.0
        .flatten()
        .map(|value| js_string(ctx, value))
        .transpose()
}

fn collect_search_params<'js>(
    ctx: &Ctx<'js>,
    input: Value<'js>,
) -> JsResult<Vec<(String, String)>> {
    let collect: Function<'js> = ctx.globals().get("__kilnCollectSearchParams")?;
    let result: Object<'js> = collect.call((input,))?;
    if let Ok(source) = result.get::<_, String>("source") {
        let raw = source.strip_prefix('?').unwrap_or(&source);
        if raw.len() > MAX_URL_BYTES {
            return Err(limit_error("URLSearchParams query limit exceeded"));
        }
        return parse_pairs(raw);
    }

    let entries: Array<'js> = result.get("pairs")?;
    if entries.len() > MAX_SEARCH_PARAMS {
        return Err(limit_error("URLSearchParams entry limit exceeded"));
    }
    let mut pairs = Vec::with_capacity(entries.len());
    for index in 0..entries.len() {
        let pair: Array<'js> = entries.get(index)?;
        pairs.push((pair.get(0)?, pair.get(1)?));
    }
    Ok(pairs)
}

fn pair_array<'js>(ctx: &Ctx<'js>, pairs: &[(String, String)]) -> JsResult<Array<'js>> {
    let result = Array::new(ctx.clone())?;
    for (index, (key, value)) in pairs.iter().enumerate() {
        let pair = Array::new(ctx.clone())?;
        pair.set(0, key.as_str())?;
        pair.set(1, value.as_str())?;
        result.set(index, pair)?;
    }
    Ok(result)
}

fn string_array<'js>(
    ctx: &Ctx<'js>,
    values: impl IntoIterator<Item = String>,
) -> JsResult<Array<'js>> {
    let result = Array::new(ctx.clone())?;
    for (index, value) in values.into_iter().enumerate() {
        result.set(index, value)?;
    }
    Ok(result)
}

#[derive(Clone, Trace, JsLifetime)]
#[rquickjs::class(rename = "URL")]
struct UrlObject {
    #[qjs(skip_trace)]
    data: Rc<RefCell<UrlData>>,
}

#[rquickjs::methods]
impl UrlObject {
    #[qjs(constructor)]
    fn new<'js>(ctx: Ctx<'js>, input: Value<'js>, base: Opt<Option<Value<'js>>>) -> JsResult<Self> {
        let input = js_string(&ctx, input)?;
        let base = optional_base_string(&ctx, base)?;
        let parsed = parse_url(&input, base.as_deref()).map_err(|_| invalid_url_error())?;
        Ok(Self {
            data: Rc::new(RefCell::new(UrlData::from_url(parsed)?)),
        })
    }

    #[qjs(static, rename = "canParse")]
    fn can_parse<'js>(
        ctx: Ctx<'js>,
        input: Value<'js>,
        base: Opt<Option<Value<'js>>>,
    ) -> JsResult<bool> {
        let input = js_string(&ctx, input)?;
        let base = optional_base_string(&ctx, base)?;
        Ok(parse_url(&input, base.as_deref()).is_ok())
    }

    #[qjs(static, rename = "parse")]
    fn parse<'js>(
        ctx: Ctx<'js>,
        input: Value<'js>,
        base: Opt<Option<Value<'js>>>,
    ) -> JsResult<Value<'js>> {
        let input = js_string(&ctx, input)?;
        let base = optional_base_string(&ctx, base)?;
        match parse_url(&input, base.as_deref()) {
            Ok(url) => Class::instance(
                ctx.clone(),
                Self {
                    data: Rc::new(RefCell::new(UrlData::from_url(url)?)),
                },
            )?
            .into_js(&ctx),
            Err(()) => Ok(Value::new_null(ctx)),
        }
    }

    #[qjs(get, rename = "href")]
    fn href(&self) -> String {
        self.data.borrow().url.as_str().to_owned()
    }

    #[qjs(set, rename = "href")]
    fn set_href(&mut self, value: String) -> JsResult<()> {
        let base = self.data.borrow().url.clone();
        let parsed = base.join(&value).map_err(|_| invalid_url_error())?;
        replace_url(&mut self.data.borrow_mut(), parsed)
    }

    #[qjs(get, rename = "origin")]
    fn origin(&self) -> String {
        self.data.borrow().url.origin().ascii_serialization()
    }

    #[qjs(get, rename = "protocol")]
    fn protocol(&self) -> String {
        format!("{}:", self.data.borrow().url.scheme())
    }

    #[qjs(set, rename = "protocol")]
    fn set_protocol(&mut self, value: String) {
        let value = value.strip_suffix(':').unwrap_or(&value);
        let _ = self.data.borrow_mut().url.set_scheme(value);
    }

    #[qjs(get, rename = "username")]
    fn username(&self) -> String {
        self.data.borrow().url.username().to_owned()
    }

    #[qjs(set, rename = "username")]
    fn set_username(&mut self, value: String) {
        let _ = self.data.borrow_mut().url.set_username(&value);
    }

    #[qjs(get, rename = "password")]
    fn password(&self) -> String {
        self.data
            .borrow()
            .url
            .password()
            .unwrap_or_default()
            .to_owned()
    }

    #[qjs(set, rename = "password")]
    fn set_password(&mut self, value: String) {
        let _ = self.data.borrow_mut().url.set_password(Some(&value));
    }

    #[qjs(get, rename = "host")]
    fn host(&self) -> String {
        let url = &self.data.borrow().url;
        let raw = url.host_str().unwrap_or_default();
        let mut host = if raw.contains(':') && !raw.starts_with('[') {
            format!("[{raw}]")
        } else {
            raw.to_owned()
        };
        if let Some(port) = url.port() {
            host.push(':');
            host.push_str(&port.to_string());
        }
        host
    }

    #[qjs(set, rename = "host")]
    fn set_host(&mut self, value: String) {
        let _ = self.data.borrow_mut().url.set_host(Some(&value));
    }

    #[qjs(get, rename = "hostname")]
    fn hostname(&self) -> String {
        let url = &self.data.borrow().url;
        let raw = url.host_str().unwrap_or_default();
        if raw.contains(':') && !raw.starts_with('[') {
            format!("[{raw}]")
        } else {
            raw.to_owned()
        }
    }

    #[qjs(set, rename = "hostname")]
    fn set_hostname(&mut self, value: String) {
        let _ = self.data.borrow_mut().url.set_host(Some(&value));
    }

    #[qjs(get, rename = "port")]
    fn port(&self) -> String {
        self.data
            .borrow()
            .url
            .port()
            .map(|port| port.to_string())
            .unwrap_or_default()
    }

    #[qjs(set, rename = "port")]
    fn set_port(&mut self, value: String) {
        let port = if value.is_empty() {
            None
        } else {
            match value.parse::<u16>() {
                Ok(port) => Some(port),
                Err(_) => return,
            }
        };
        let _ = self.data.borrow_mut().url.set_port(port);
    }

    #[qjs(get, rename = "pathname")]
    fn pathname(&self) -> String {
        self.data.borrow().url.path().to_owned()
    }

    #[qjs(set, rename = "pathname")]
    fn set_pathname(&mut self, value: String) {
        self.data.borrow_mut().url.set_path(&value);
    }

    #[qjs(get, rename = "search")]
    fn search(&self) -> String {
        self.data
            .borrow()
            .url
            .query()
            .map(|query| format!("?{query}"))
            .unwrap_or_default()
    }

    #[qjs(set, rename = "search")]
    fn set_search(&mut self, value: String) -> JsResult<()> {
        let mut url = self.data.borrow().url.clone();
        if value.is_empty() {
            url.set_query(None);
        } else {
            url.set_query(Some(value.strip_prefix('?').unwrap_or(&value)));
        }
        replace_url(&mut self.data.borrow_mut(), url)
    }

    #[qjs(get, rename = "hash")]
    fn hash(&self) -> String {
        self.data
            .borrow()
            .url
            .fragment()
            .map(|fragment| format!("#{fragment}"))
            .unwrap_or_default()
    }

    #[qjs(set, rename = "hash")]
    fn set_hash(&mut self, value: String) {
        let value = if value.is_empty() {
            None
        } else {
            Some(value.strip_prefix('#').unwrap_or(&value))
        };
        self.data.borrow_mut().url.set_fragment(value);
    }

    #[qjs(rename = "__kilnGetSearchParams")]
    fn get_search_params<'js>(&self, ctx: Ctx<'js>) -> JsResult<Class<'js, UrlSearchParams>> {
        Class::instance(
            ctx,
            UrlSearchParams {
                data: Rc::clone(&self.data),
            },
        )
    }

    #[qjs(rename = "toString")]
    fn to_string(&self) -> String {
        self.href()
    }

    #[qjs(rename = "toJSON")]
    fn to_json(&self) -> String {
        self.href()
    }
}

#[derive(Clone, Trace, JsLifetime)]
#[rquickjs::class(rename = "URLSearchParams")]
struct UrlSearchParams {
    #[qjs(skip_trace)]
    data: Rc<RefCell<UrlData>>,
}

#[rquickjs::methods]
impl UrlSearchParams {
    #[qjs(constructor)]
    fn new<'js>(ctx: Ctx<'js>, input: Option<Value<'js>>) -> JsResult<Self> {
        let pairs = match input {
            Some(input) => collect_search_params(&ctx, input)?,
            None => Vec::new(),
        };
        Ok(Self {
            data: Rc::new(RefCell::new(UrlData::standalone(pairs)?)),
        })
    }

    #[qjs(get, rename = "size")]
    fn size(&self) -> u32 {
        self.data.borrow().params.len() as u32
    }

    #[qjs(rename = "__kilnAppend")]
    fn append(&self, name: String, value: String) -> JsResult<()> {
        let mut data = self.data.borrow_mut();
        let mut pairs = data.params.clone();
        pairs.push((name, value));
        commit_pairs(&mut data, pairs)
    }

    #[qjs(rename = "__kilnDelete")]
    fn delete(&self, name: String, value: Option<String>) -> JsResult<()> {
        let mut data = self.data.borrow_mut();
        let pairs = data
            .params
            .iter()
            .filter(|(key, item_value)| {
                key != &name || value.as_ref().is_some_and(|value| item_value != value)
            })
            .cloned()
            .collect();
        commit_pairs(&mut data, pairs)
    }

    #[qjs(rename = "__kilnGet")]
    fn get<'js>(&self, ctx: Ctx<'js>, name: String) -> JsResult<Value<'js>> {
        match self
            .data
            .borrow()
            .params
            .iter()
            .find(|(key, _)| key == &name)
            .map(|(_, value)| value.clone())
        {
            Some(value) => value.into_js(&ctx),
            None => Ok(Value::new_null(ctx)),
        }
    }

    #[qjs(rename = "__kilnGetAll")]
    fn get_all<'js>(&self, ctx: Ctx<'js>, name: String) -> JsResult<Array<'js>> {
        string_array(
            &ctx,
            self.data
                .borrow()
                .params
                .iter()
                .filter(|(key, _)| key == &name)
                .map(|(_, value)| value.clone()),
        )
    }

    #[qjs(rename = "__kilnHas")]
    fn has(&self, name: String, value: Option<String>) -> bool {
        self.data.borrow().params.iter().any(|(key, item_value)| {
            key == &name && value.as_ref().is_none_or(|value| item_value == value)
        })
    }

    #[qjs(rename = "__kilnSet")]
    fn set(&self, name: String, value: String) -> JsResult<()> {
        let mut data = self.data.borrow_mut();
        let mut pairs = data.params.clone();
        let mut found = false;
        pairs.retain_mut(|(key, item_value)| {
            if key != &name {
                return true;
            }
            if found {
                false
            } else {
                found = true;
                *item_value = value.clone();
                true
            }
        });
        if !found {
            pairs.push((name, value));
        }
        commit_pairs(&mut data, pairs)
    }

    #[qjs(rename = "sort")]
    fn sort(&self) -> JsResult<()> {
        let mut data = self.data.borrow_mut();
        let mut pairs = data.params.clone();
        pairs.sort_by(|left, right| left.0.cmp(&right.0));
        commit_pairs(&mut data, pairs)
    }

    #[qjs(rename = "__kilnEntries")]
    fn entries_array<'js>(&self, ctx: Ctx<'js>) -> JsResult<Array<'js>> {
        pair_array(&ctx, &self.data.borrow().params)
    }

    #[qjs(rename = "__kilnKeys")]
    fn keys_array<'js>(&self, ctx: Ctx<'js>) -> JsResult<Array<'js>> {
        string_array(
            &ctx,
            self.data.borrow().params.iter().map(|(key, _)| key.clone()),
        )
    }

    #[qjs(rename = "__kilnValues")]
    fn values_array<'js>(&self, ctx: Ctx<'js>) -> JsResult<Array<'js>> {
        string_array(
            &ctx,
            self.data
                .borrow()
                .params
                .iter()
                .map(|(_, value)| value.clone()),
        )
    }

    #[qjs(rename = "toString")]
    fn to_string(&self) -> String {
        serialize_pairs(&self.data.borrow().params)
    }
}

/// Install the URL globals and the JavaScript iterable/callback surface on one page context.
pub(crate) fn install<'js>(ctx: &Ctx<'js>) -> JsResult<()> {
    let globals = ctx.globals();
    Class::<UrlObject>::define(&globals)?;
    Class::<UrlSearchParams>::define(&globals)?;
    ctx.eval::<(), _>(
        r#"
        (function() {
          const maxEntries = 16384;
          Object.defineProperty(globalThis, "__kilnCollectSearchParams", {
            configurable: false,
            value: function(input) {
              if (typeof input === "string" || input === null ||
                  (typeof input !== "object" && typeof input !== "function")) {
                return {source: String(input)};
              }
              if (typeof input[Symbol.iterator] === "function") {
                const pairs = [];
                for (const entry of input) {
                  if (pairs.length >= maxEntries) throw new RangeError("URLSearchParams entry limit exceeded");
                  const pair = Array.from(entry);
                  if (pair.length !== 2) throw new TypeError("Each query pair must contain exactly two items");
                  pairs.push([String(pair[0]), String(pair[1])]);
                }
                return {pairs};
              }
              const keys = Object.keys(input);
              if (keys.length > maxEntries) throw new RangeError("URLSearchParams entry limit exceeded");
              return {pairs: keys.map(key => [key, String(input[key])])};
            }
          });

          const params = URLSearchParams.prototype;
          Object.defineProperties(params, {
            append: {configurable: true, value: function(name, value) { return this.__kilnAppend(String(name), String(value)); }},
            delete: {configurable: true, value: function(name, value) { return this.__kilnDelete(String(name), arguments.length > 1 ? String(value) : undefined); }},
            get: {configurable: true, value: function(name) { return this.__kilnGet(String(name)); }},
            getAll: {configurable: true, value: function(name) { return this.__kilnGetAll(String(name)); }},
            has: {configurable: true, value: function(name, value) { return this.__kilnHas(String(name), arguments.length > 1 ? String(value) : undefined); }},
            set: {configurable: true, value: function(name, value) { return this.__kilnSet(String(name), String(value)); }},
            entries: {configurable: true, value: function() { return this.__kilnEntries()[Symbol.iterator](); }},
            keys: {configurable: true, value: function() { return this.__kilnKeys()[Symbol.iterator](); }},
            values: {configurable: true, value: function() { return this.__kilnValues()[Symbol.iterator](); }},
            forEach: {configurable: true, value: function(callback, thisArg) {
              if (typeof callback !== "function") throw new TypeError("callback must be a function");
              for (const [key, value] of this.__kilnEntries()) callback.call(thisArg, value, key, this);
            }}
          });
          Object.defineProperty(params, Symbol.iterator, {configurable: true, value: params.entries});

          const searchParamsCache = new WeakMap();
          Object.defineProperty(URL.prototype, "searchParams", {
            configurable: true,
            enumerable: true,
            get: function() {
              let result = searchParamsCache.get(this);
              if (result === undefined) {
                result = this.__kilnGetSearchParams();
                searchParamsCache.set(this, result);
              }
              return result;
            }
          });
        })();
        "#,
    )?;
    Ok(())
}
