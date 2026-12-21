# DOM collection helpers and console compatibility

## `getElementsByClassName()` and `getElementsByTagName()`

The [WHATWG DOM Standard](https://dom.spec.whatwg.org/#dom-document-getelementsbyclassname) defines `getElementsByClassName()` on `Document` and `Element`, matching descendant elements that contain every requested class token. It defines the corresponding tag-name collection methods on both interfaces, with `*` matching every descendant element. The standard returns live `HTMLCollection` objects.

Kiln implements these methods on its page `document` and element façade. Class names are split on ASCII whitespace and matched case-sensitively; tag names are matched ASCII case-insensitively, and `*` is supported. Search is descendant-only (the receiver element itself is not included), bounded by the existing 10,000-node DOM cap, and skips the current model's template descendants.

For practical script compatibility, Kiln returns a static JavaScript `Array` snapshot with numeric indexing, `length`, iteration, and ordinary array methods. It is not a live `HTMLCollection` and does not implement `item()` or `namedItem()`. Re-query after DOM changes to see newly added descendants. The implementation intentionally reuses the existing cached element wrappers, so repeated lookups preserve element identity within a page.

## `console`

MDN documents `console` as available in browser global scopes and lists common methods such as `log()`, `warn()`, `error()`, `info()`, and `debug()` ([Console API](https://developer.mozilla.org/en-US/docs/Web/API/console)). Kiln installs a page-global `console` object with common methods callable as no-ops. This prevents sites from failing solely because they log diagnostics, but Kiln currently has no developer console and does not retain or display those messages; methods that ordinarily emit output (including `assert`, `time`, and `table`) are also no-ops.

## Regression coverage

Rust tests exercise document and element scopes, multiple class tokens, case-insensitive tag names, the `*` wildcard, empty class queries, indexed array results, and common `console` calls. Live checks of Hacker News and MDN verified that their previously observed `getElementsByClassName` and missing-`console` script errors were removed; those smoke checks do not establish full site or interaction compatibility.
