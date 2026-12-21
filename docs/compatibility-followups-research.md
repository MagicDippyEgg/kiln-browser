# Research: compatibility follow-ups

## CSS sibling combinators

[Selectors Level 4 §14.3–14.4](https://www.w3.org/TR/selectors-4/#combinators) defines `E + F` as matching an `F` element immediately preceded by an `E` element, and `E ~ F` as matching an `F` element preceded by an `E` element. Both relationships are between element siblings with the same parent; intervening text or comment nodes do not count as element siblings. [MDN's subsequent-sibling reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/Subsequent-sibling_combinator) also emphasizes that `~` permits intervening elements. Kiln now supports bounded `+` and `~` matching alongside descendant and child combinators. Selector namespaces, pseudo-elements, and many pseudo-classes remain unsupported.

## Type-relative and reverse-index structural pseudo-classes

[Selectors Level 4's tree-structural rules](https://www.w3.org/TR/selectors-4/#nth-last-child-pseudo) define `:nth-child(An+B)` among element siblings in tree order and `:nth-last-child(An+B)` from the last element; standalone text and other non-element nodes are not counted. The same specification defines `:nth-of-type()` and `:nth-last-of-type()` using siblings of the same type, forward and backward respectively, plus `:first-of-type`, `:last-of-type`, and `:only-of-type`. [MDN's `:nth-of-type()`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:nth-of-type), [`:nth-last-child()`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:nth-last-child), and [`:nth-last-of-type()`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:nth-last-of-type) references describe the `An+B`, `odd`, and `even` forms. Kiln supports these static selectors with a bounded formula parser, counting only element siblings and comparing tag names for type-relative cases. Text and comments do not affect positions. Namespace/XML type distinctions and the Level 4 `of S` filtering syntax remain unsupported. See [`type-relative-selectors-research.md`](type-relative-selectors-research.md) and [`reverse-structural-selectors-research.md`](reverse-structural-selectors-research.md).

## Negation pseudo-class

[Selectors Level 4 §4.3](https://www.w3.org/TR/selectors-4/#negation-pseudo) defines `:not()` matching and argument-based specificity; [MDN's reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:not) notes that the full standard accepts complex selector lists. Kiln supports one compound argument using its existing selector matcher, with the argument's specificity replacing the pseudo-class specificity. Parentheses, brackets, and quoted attribute values are balanced; nested `:not()` is capped at 32 levels. Lists, combinators, pseudo-elements, unsupported pseudo-classes, and `of S` filters are rejected. See [`negation-selector-research.md`](negation-selector-research.md).

## Matches-any and specificity-adjustment pseudo-classes

[Selectors Level 4 §4.2](https://www.w3.org/TR/selectors-4/#matches) defines `:is()` matching against any surviving entry in a forgiving selector list, with specificity replaced by the maximum surviving argument specificity. [Section 4.4](https://www.w3.org/TR/selectors-4/#zero-matches) gives `:where()` the same matching behavior but zero specificity. [MDN's `:is()`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:is) and [`:where()`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:where) references describe the forgiving-list behavior and exclusion of pseudo-elements. Kiln accepts only supported compound-selector entries, discards unsupported entries, and treats an empty surviving list as matching nothing. Combinators and pseudo-elements remain outside the subset. See [`logical-selector-research.md`](logical-selector-research.md).

## Responsive image candidate validity

The [WHATWG HTML Standard's `srcset` rules](https://html.spec.whatwg.org/multipage/images.html#srcset-attributes) require width (`w`) descriptors when an `img` has a `sizes` attribute. A density (`x`) or descriptorless set combined with `sizes` is invalid; mixed width and density descriptor sets are invalid as well. Kiln now falls back to `src` for these unsupported or invalid combinations rather than selecting a candidate. Its `sizes` parser remains a bounded subset and unsupported forms such as `calc()` use the fallback.

## Table foster parenting

The [WHATWG HTML tree-builder's “in table” insertion mode](https://html.spec.whatwg.org/multipage/parsing.html#in-table) sends non-whitespace text and unsupported content through foster-parenting rules. Stray text such as `orphan` in `<table>orphan<tr>...` belongs before the nearest table, not inside its table formatting context. Kiln now performs bounded foster parenting for this stray text and supported non-table elements, with regression coverage; the tree builder is not a full HTML-conforming parser.

## Collapsing adjoining block margins

[CSS 2.1 §8.3.1](https://www.w3.org/TR/CSS21/box.html#collapsing-margins) specifies that adjoining vertical margins of in-flow block siblings collapse; for two positive margins, the larger value wins instead of adding both. Kiln now applies that positive-margin rule to adjacent blocks in ordinary flow. Negative margins, parent/child collapse, and the full formatting-context boundary rules are not implemented.


## Shared selector-query matching work budget

The [DOM Standard's `ParentNode` query algorithms](https://dom.spec.whatwg.org/#dom-parentnode-queryselectorall) match selector strings against nodes in scope; Kiln bounds this implementation with one 100,000-unit estimated matching-work allowance per query call, shared across candidate elements and selector groups. This is a Kiln-specific resource limit, not a browser-standard threshold. If it is exhausted, the call discards partial matches and fails closed: `querySelector()` returns `null`, while `querySelectorAll()` returns an empty array. The same rule applies to element-scoped query methods. Rust-level stress tests and JavaScript API tests exercise exhaustion across candidates and confirm that partial arrays are not exposed.

## Classic-script MIME compatibility

The [HTML Standard's script-type rules](https://html.spec.whatwg.org/multipage/scripting.html#attr-script-type) and [MIME Sniffing Standard's JavaScript MIME list](https://mimesniff.spec.whatwg.org/#javascript-mime-type) define classic-script recognition by exact JavaScript MIME type essence matching, not by parsing parameters from the element's `type` attribute. Kiln now treats absent/empty `type` and all 16 listed JavaScript MIME essences (ASCII case-insensitive, with surrounding ASCII whitespace trimmed) as classic. Parameters on the element attribute, `module`, `importmap`, `speculationrules`, and other data-block types do not execute as classic scripts. External response `Content-Type` parameters are ignored for eligibility; missing/non-JavaScript types and non-2xx responses are rejected. Focused tests cover the complete recognized essence list, case/whitespace handling, attribute-versus-header parameter behavior, and non-JavaScript types. See [`script-loading-research.md`](script-loading-research.md) for the exact list and remaining boundaries.

These are independently tested, bounded compatibility improvements, not a claim that Kiln implements the full HTML or CSS specifications.


## Timers and current live-site checks

The [WHATWG timer algorithms](https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html) define asynchronous callbacks, handler arguments, shared timeout/interval clearing, and nested timer clamping; [MDN's `setTimeout()` reference](https://developer.mozilla.org/en-US/docs/Web/API/Window/setTimeout) confirms that a zero delay schedules a later event cycle. Kiln's bounded timer subset and test coverage are detailed in [`javascript-timers-research.md`](javascript-timers-research.md).

A rebuilt live check of [Google's homepage](https://www.google.com/) completed with 8 JS actions and 3 remaining `TypeError: not a function` errors; timers removed the earlier `ReferenceError: setTimeout is not defined`. [Google Search](https://www.google.com/search?q=hello) still failed because text did not reach the layout tree. The [DuckDuckGo HTML query](https://html.duckduckgo.com/html/?q=hello) produced a smoke-check layout pass, but a separate HTTP response was 202 and contained DuckDuckGo's human-verification challenge, not search results; this remains unresolved in the current environment.


## Minimal `navigator` façade and Google Search follow-up

[MDN's Navigator reference](https://developer.mozilla.org/en-US/docs/Web/API/Navigator) documents the interface and its common identity/state properties. Kiln now exposes a minimal read-only subset while keeping the object extensible for feature-detection properties; exact values and absent APIs are recorded in [`navigator-research.md`](navigator-research.md). After the addition, Google Search no longer reports the initial missing-`navigator` error, but it still has no visible text in the layout tree. Its current HTTP 200 response has a `Google Search` title and only a short “If you're having trouble accessing Google Search” visible message once scripts/styles/noscript are excluded. The homepage remains paintable with 8 JS actions and 3 `TypeError: not a function` exceptions.


Final release recheck of [DuckDuckGo HTML search](https://html.duckduckgo.com/html/?q=hello) again laid out a page (220 nodes, 10 images), but a direct request using Kiln's exact outgoing user-agent returned HTTP 202 with the explicit “Please complete the following challenge to confirm this search was made by a human” message. The response had no `result__a` or `result-link` markers. Kiln's smoke check therefore reports a false positive for this challenge page; actual HTML search remains unverified in this environment.


## Cross-site recheck after DOM/console compatibility changes

The 2026-12-17 live audit found genuine content at Hacker News and MDN, while Google Search returned a JavaScript bootstrap/interstitial without visible results and DuckDuckGo HTML returned HTTP 202 with its explicit human-verification challenge. The previous `--check-site` check incorrectly accepted DuckDuckGo's rendered challenge page. The checker now rejects non-2xx response statuses and inspects decoded response source for the known human-verification phrase before parsing; it does not bypass the challenge.

Hacker News' served `hn.js` calls `getElementsByClassName()` and `getElementsByTagName()` on both `document` and elements. Kiln now supplies bounded descendant snapshots, removing the page's previously observed `TypeError: not a function`. MDN's landing-page script previously failed with `ReferenceError: console is not defined`; common `console` methods are now available as no-ops, and the error disappeared. After rebuilding, both checks completed with zero script errors. Google's homepage still loaded but reported three `TypeError: not a function` errors; Google Search still did not yield visible results, and Wikipedia still reported MediaWiki bootstrap errors in the initial audit. These remaining pages need separate, targeted investigation.

The updated Rust suite at this point passed 342 tests, including DOM collection behavior, callable console methods, non-success HTTP rejection, and the DuckDuckGo challenge regression. These live checks remain bounded fetch/parse/layout/paint probes; they do not prove full interaction or overall site compatibility.


## DuckDuckGo result verification and expanded site audit

The subsequent release check of [DuckDuckGo HTML search](https://html.duckduckgo.com/html/?q=hello) received a live result page: a raw response requested with Kiln's exact `KilnBrowser/0.1 (new HTML/CSS renderer prototype)` user-agent had the title “hello at DuckDuckGo” and ten `class="result__a"` links, with no challenge marker. `--check-site` now also requires a result link when checking this specific endpoint, so a rendered non-result interstitial cannot pass solely on layout. A regression test checks the endpoint forms, result-link marker, and challenge page whose marker appears only in an HTML comment.

A rebuilt-release sample of 12 public pages found: Google.com reached layout but reported three `TypeError: not a function` errors and one `TypeError: no setter for property`; Google Search still failed because page text did not reach layout. Hacker News, MDN, kernel.org, and gnu.org rendered with zero script errors. Wikipedia rendered its article with four MediaWiki/bootstrap errors and five unavailable images; Python.org rendered with nine script errors; W3C reported one error and six unavailable images; Mozilla.org reported four errors and eleven unavailable images; example.com rendered with one script error. These are bounded smoke-check outcomes, not full visual or interaction tests.

After the endpoint-specific result check was added, `cargo fmt --all`, the locked offline Rust suite (348 tests), and a locked offline release build succeeded. The live endpoint now has both a known-challenge rejection path and a real-result-link check; Google homepage/search remain the highest-priority compatibility gaps.


## Bounded event-name registration

The [WHATWG DOM Standard's `EventTarget` interface](https://dom.spec.whatwg.org/#interface-eventtarget) takes a `DOMString` event type for `addEventListener()` and `removeEventListener()`; [MDN](https://developer.mozilla.org/en-US/docs/Web/API/EventTarget/addEventListener) describes it as a case-sensitive string. Kiln now accepts event-name strings up to 256 bytes when registering or removing listeners on elements, `document`, and `window`, while the existing listener-count and callback-source limits still apply. This prevents initialization from failing just because a site registers names such as `load`, `scroll`, or `focus`; it does not add event dispatch behavior, which remains a separate bounded subset.


## Final release smoke check after event-name registration

On 2026-12-17, the rebuilt release passed the DuckDuckGo HTML `q=hello` check with a result page (731 DOM nodes, 8 images, 3 unavailable, and zero script errors); this endpoint check requires result-link markup and rejects the known challenge response. Hacker News laid out 1,197 DOM nodes with one JavaScript action and zero errors. Mozilla.org laid out 1,286 DOM nodes with six actions and two errors, both still `classList.add`/`classList.contains` calls on the unsupported `classList` property; 11 images were unavailable. Google.com reached layout with eight actions but retained four script errors (three `TypeError: not a function` and one `TypeError: no setter for property`). Google Search still failed the smoke check because no page text reached the layout tree. These results confirm event-name registration did not add dispatch support or resolve those separate DOM/API gaps.


## Normal DuckDuckGo React rendering (2026-12-20)

The regular [DuckDuckGo search page](https://duckduckgo.com/?q=hello) receives 11 organic records through [`links.duckduckgo.com/d.js`](https://links.duckduckgo.com/d.js). Early React failures were narrowed successively to absent `Element.focus()`/`blur()`, `document.activeElement`, and input/textarea `select()`, then to assigning `src` on image/media elements when Kiln only handled script `src`; these APIs are now implemented with regression coverage. The React 18.3.1 root is a valid HTML `DIV`.

The first exception blocking render was not React error #174: it was `TypeError: Error converting from js 'EventTarget' into type 'event listener limit exceeded'` while React completed a host element. Kiln's listener registry had reached its global 2,048-listener cap; the rejected `reset`/`abort` listeners were attempted at 115,998 bytes of callback-source text, far below the separate 512 KiB source-byte ceiling. The React root-context failure is a consequence of recovery after that rejected listener. The public [React error #174 page](https://react.dev/errors/174) describes “Expected host context to exist”; the [React 18.3.1 host-context source](https://raw.githubusercontent.com/facebook/react/v18.3.1/packages/react-reconciler/src/ReactFiberHostContext.old.js) shows the root-container and host-context cursor stacks, and DuckDuckGo's [shared WPMV bundle](https://duckduckgo.com/dist/wpmv.fa06927c0b6eba51b34c.js) was instrumented to trace their pushes and pops.

Raising Kiln's bounded page-wide listener-count ceiling to 8,192 while retaining the 512 KiB callback-source cap and 256-handler dispatch cap removes the React exception. The rendered normal page includes genuine external result anchors, including `https://www.youtube.com/watch?v=YQHsXMglC9A` (“Adele - Hello (Official Music Video) - YouTube”) and `https://en.wikipedia.org/wiki/Hello_(Adele_song)` (“Hello (Adele song) - Wikipedia”). The strict detector now accepts nonempty external HTTP(S) anchors only when they are inside `div[data-testid="web-vertical"]`, and retains its legacy `result__a` checks for older markup. The separate normal-page validation continues to reject a fallback to DuckDuckGo's HTML-only endpoint. The clean distributed release passed a live normal-page check with 54 JavaScript actions, 0 skipped, 0 errors, and 0 timeouts; the regular-page source was not replaced with the HTML-only endpoint.
