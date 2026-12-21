# Document-root `:scope` selector research

The [Selectors Level 4 `:scope` pseudo-class](https://www.w3.org/TR/selectors-4/#scope-pseudo) represents the selector's scoping root. For a document-level stylesheet, MDN states that `:scope` is equivalent to `:root`; in a regular HTML document both select the `<html>` element ([MDN reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:scope)).

The [DOM Standard's `querySelector()` algorithm](https://dom.spec.whatwg.org/#dom-parentnode-queryselector) scope-matches the selector against the node's root using that node as the scoping root. The Web Platform Test [`css/selectors/scope-selector.html`](https://github.com/web-platform-tests/wpt/blob/master/css/selectors/scope-selector.html) asserts that `document.querySelector(':scope')` returns `document.documentElement` when present.

Kiln supports the document-root case: `:scope` matches the document element for stylesheet selectors and document query methods, including the `:scope > body` relationship. On Element query methods, `:scope` matches the receiver. These are bounded subsets; `@scope`, shadow roots, document fragments, and dynamic scope changes remain unsupported. It is not full Selectors Level 4 or DOM conformance. See [`element-query-research.md`](element-query-research.md) for Element query behavior.

Focused parser, matcher, cascade, query API, and source-fixture checks cover the supported behavior.
