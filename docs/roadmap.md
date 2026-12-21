## Text whitespace milestone

Kiln cascades inherited `white-space` modes for `normal`, `nowrap`, `pre`, `pre-wrap`, `break-spaces`, and `pre-line`, defaults `<pre>`/`<listing>` to preserved text, and drops the parser-defined first line break after `<pre>`, `<textarea>`, and `<listing>`. The local [`examples/whitespace.html`](../examples/whitespace.html) fixture exercises the modes. Tabs expand to eight spaces in preserved modes. `pre-wrap` and `break-spaces` share Kiln's bounded preserved-space wrapping path, so end-of-line hanging distinctions, complete Unicode line breaking, exact tab stops, and whitespace collapsing across adjacent inline nodes remain future work. See [`whitespace-research.md`](whitespace-research.md) for the W3C and WHATWG sources.

## Text-decoration milestone

Kiln supports `text-decoration` and `text-decoration-line` values `none`, `underline`, `overline`, and `line-through`, including combinations, with built-in underlines for links. It keeps local declarations separate from propagated lines, so `none` on a descendant does not erase an ancestor's decoration; nested lines combine. Decorated collapsed spaces receive layout fragments, and the software painter draws one-pixel strokes at approximate font-size-based positions. Decoration style/color/thickness, skip-ink, precise font metrics, atomic-inline behavior, and exact propagation across complex inline formatting remain future work. The [`examples/text-decoration.html`](../examples/text-decoration.html) fixture covers the supported lines and combinations. See [`text-decoration-research.md`](text-decoration-research.md) for the CSS Text Decoration Level 3 source and behavior details.

## Text-transform milestone

Kiln now applies inherited `text-transform: none|uppercase|lowercase|capitalize` before whitespace processing, font measurement, wrapping, and painting, so transformed text uses matching widths while the DOM text remains unchanged. `capitalize` uses an alphanumeric word-boundary approximation; language-specific and context-sensitive casing, complete Unicode word segmentation, `full-width`, and `full-size-kana` remain unsupported. The [`examples/text-transform.html`](../examples/text-transform.html) fixture covers the supported values and inheritance. See [`text-transform-research.md`](text-transform-research.md) for CSS Text Level 3 and MDN references.

## Text spacing milestone

Kiln now inherits `letter-spacing` and `word-spacing`, accepting `normal` and finite `px`, `em`, and `rem` lengths, including negative values. Spacing affects layout measurement, wrapping, painter pen advances, and native-control text. Per-scalar spacing and U+0020-only word spacing are approximations; grapheme clusters, script-specific shaping, percentages, and justification remain future work. The [`examples/text-spacing.html`](../examples/text-spacing.html) fixture covers positive/negative spacing, inheritance, and resets. See [`text-spacing-research.md`](text-spacing-research.md) for standards and MDN references.

## Line-height inheritance milestone

Kiln distinguishes unitless line-height numbers from absolute lengths. Unitless values continue to scale with each descendant's own font size; percentages and supported lengths resolve against the declaring element's font size and inherit as fixed pixels. `normal` remains an approximate 1.25 multiplier, and exact font metrics/full inline line-box behavior remain future work. The [`examples/line-height.html`](../examples/line-height.html) fixture contrasts inherited unitless, pixel, and percentage values. See [`line-height-research.md`](line-height-research.md) for CSS 2.2 and MDN sources.

## Logical text alignment milestone

Kiln accepts `text-align: start` and `end`, mapping them to left and right for its default left-to-right direction. It still supports physical `left`, `center`, and `right`. RTL-aware alignment, `direction`, writing modes, bidi text reordering, justification, and `match-parent` remain future work. The [`examples/text-align.html`](../examples/text-align.html) fixture demonstrates the default-LTR mapping. See [`text-align-research.md`](text-align-research.md) for CSS Text Level 3 and MDN sources.

## CSS text-indent milestone

Kiln inherits signed `text-indent` lengths and percentages and applies them to the first inline line of a block; wrapped lines and lines after `<br>` start without the indent. `initial`, `inherit`, and `unset` are supported. The `hanging` and `each-line` flags, `calc()`, vertical writing modes, and complex inline formatting edge cases remain future work. The [`examples/text-indent.html`](../examples/text-indent.html) fixture and focused cascade/layout tests cover this subset. See [`text-indent-research.md`](text-indent-research.md) for CSS Text Level 3 behavior and limits.

## Font weight and style milestone

Kiln now inherits `font-weight` and `font-style`; semantic bold/italic elements receive basic defaults. With one regular font face, weights from 600 use a one-pixel glyph dilation and italic/oblique use a geometric shear, without changing text advances. The [`examples/font-styles.html`](../examples/font-styles.html) fixture covers numeric weights, inheritance, resets, and semantic defaults. Matching real font faces, variable axes, weight interpolation, custom oblique angles, web-font loading, and script shaping remain future work. See [`font-rendering-research.md`](font-rendering-research.md) for CSS Fonts and MDN references.

## CSS font-size keyword milestone

Kiln computes the eight absolute-size keywords from a 16px `medium` reference using CSS Fonts' suggested factors, and resolves `larger`/`smaller` with an approximate 1.2 ratio. It also accepts nonnegative `px`, `em`, `rem`, and percentage values plus CSS-wide resets, and rejects nonzero unitless sizes. User font preferences, root-relative `rem` beyond the fixed 16px assumption, `calc()`, and exact platform-specific keyword tables remain future work. The [`examples/font-sizes.html`](../examples/font-sizes.html) fixture and cascade tests cover this subset; see [`font-size-research.md`](font-size-research.md) for sources.

## Border shorthand and solid style milestone

Kiln expands `border` and physical side shorthands into width, style, and color declarations so cascade priority and omitted-value resets apply. It paints `solid`, `dotted`, and `dashed`; `none`/`hidden` suppress an edge. `border-style` and `border-color` distribute one to four values across top/right/bottom/left, and physical side-color longhands work. `thin`/`medium`/`thick` map to 1/3/5px; a visible border style without an authored width uses 3px; omitted colors use computed `currentColor`. Dotted/dashed pattern phase, corner symmetry, and joins are approximate. Double/3D styles, border images, logical border properties, and exact rounded joins remain unsupported. The [`examples/borders.html`](../examples/borders.html) fixture covers common UI usage and per-side colors. Standards and MDN sources are summarized in [`border-rendering-research.md`](border-rendering-research.md).

## CSS border-radius milestone

Kiln parses one to four nonnegative `px`, `em`, `rem`, or percentage values, plus an optional slash-separated vertical list. Values expand to the four corners; each physical corner longhand also accepts one or two values. Percentages resolve against the final border-box width and height on their respective axes. Backgrounds, borders, and replaced-image pixels use elliptical rounded clipping, and overlapping radii are proportionally reduced to fit. Link, control, and label hit testing follows the rounded border edge. The shorthand and longhands support CSS-wide `initial`, `inherit`, and `unset`, with shorthand/longhand source order and `!important` cascade coverage. Exact curve antialiasing and rounded overflow clipping remain future work. The [`examples/border-radius.html`](../examples/border-radius.html) fixture demonstrates percentages, asymmetrical ellipses, and corner longhands; see [`border-radius-research.md`](border-radius-research.md) for the standards references and tested boundaries.

## CSS pointer-events milestone

Kiln supports the inherited HTML subset `pointer-events: auto|none` plus CSS-wide `initial`, `inherit`, and `unset`. `none` removes the element itself from link, control, and label hit testing while still allowing a descendant with `auto` to be targeted; keyboard focus order and painting do not change. Cascade tests cover inheritance, explicit overrides, invalid SVG-only values, and CSS-wide keywords; interaction tests cover pass-through, descendant overrides, controls, and labels. SVG-specific values and broader Pointer Events APIs remain future work. See [`pointer-events-research.md`](pointer-events-research.md) and the [`examples/pointer-events.html`](../examples/pointer-events.html) fixture.

## HTML keyboard link navigation milestone

Tab/Shift+Tab include rendered `a[href]` nodes, enabled native controls, and visible generic elements with zero or positive integer `tabindex`; positive values sort numerically before zero/default targets, with ties retaining tree order. Focused targets receive a visible blue outline. Valid negative `tabindex` integers exclude supported links and controls from sequential navigation without changing their mouse hit targets. Other rendered zero/positive `tabindex` elements can receive focus by mouse click. Enter activates focused hyperlinks through the bounded click dispatcher, including `preventDefault()` and same-document fragment scrolling; generic focusable elements have no new Enter activation behavior. Tests cover mixed focus order, negative-value exclusions, numeric positive-tabindex order and ties, generic zero/positive focus, mouse hit targets, wraparound, click cancellation, fragment scrolling, and outline pixels. Programmatic focus, dynamic `:focus` selector recomputation, and full platform conventions remain future work. See [`keyboard-links-research.md`](keyboard-links-research.md), [`examples/keyboard-links.html`](../examples/keyboard-links.html), and [`examples/keyboard-tabindex.html`](../examples/keyboard-tabindex.html).

## CSS color milestone

Kiln parses all 148 CSS named colors, `transparent`, `currentColor`, 3/4/6/8-digit hex, and comma-separated or modern space/slash-alpha RGB and HSL forms. Alpha is composited by the software painter across supported text, background, rounded-fill, and border drawing. The [`examples/colors.html`](../examples/colors.html) fixture covers representative color forms. System colors and advanced color functions such as `hwb()`, Lab/LCH, OKLab/OKLCH, `color()`, and `color-mix()` remain future work. See [`color-rendering-research.md`](color-rendering-research.md) for CSS Color Level 4 details.

## CSS linear-gradient milestone

Kiln supports one `linear-gradient()` layer through `background-image` and the bounded color/gradient/`none`/CSS-wide forms of the `background` shorthand; `background-color` also accepts supported CSS-wide values. It accepts 2–8 color stops, `currentColor`, optional percentage positions, omitted-stop distribution, cardinal directions, and `deg`/`rad`/`grad`/`turn` angles. The painter uses alpha-premultiplied sRGB interpolation and rounded-box clipping; focused tests cover direction, stop fixup, transparent color interpolation, shorthand resets/cascade, and native-control paint order. The [`examples/gradients.html`](../examples/gradients.html) fixture demonstrates the supported subset. Multiple layers, URL backgrounds, repeating/radial/conic gradients, corner directions, color hints, non-percentage or multi-position stops, explicit interpolation spaces, and the full background shorthand remain future work. Standards behavior and supported-syntax boundaries are in [`gradient-research.md`](gradient-research.md).

## CSS `space-evenly` alignment milestone

Kiln supports `space-evenly` for Flex and Grid `justify-content`, plus Flex/Grid `align-content`, dividing positive free space into equal outer and inter-item/track slots. Authored `gap` adds to the distributed inter-item spacing; when free space is not positive, layout falls back to start alignment. Focused tests cover Flex items and wrapped lines, Grid tracks, and parsing; [`examples/space-evenly.html`](../examples/space-evenly.html) demonstrates the subset. The rest of Box Alignment, baseline alignment, `safe`/`unsafe` syntax, and complete sizing behavior remain outside the subset. Standards behavior and implementation boundaries are in [`space-evenly-research.md`](space-evenly-research.md).

## Static GIF image milestone

Kiln recognizes GIF images by signature and MIME type and decodes them through the same bounded image path as PNG, JPEG, and WebP. Static and animated GIFs display a single first frame; animated playback and SVG remain unsupported. The [`examples/images.html`](../examples/images.html) fixture and `src/image.rs` tests cover the format and first-frame behavior. See [`gif-image-research.md`](gif-image-research.md) for decoder bounds and source references.

## CSS visibility milestone

Kiln supports inherited `visibility: visible|hidden|collapse` plus `initial`, `inherit`, and `unset`. Hidden boxes keep their layout geometry but are not painted, hit-tested, or focusable; descendants can restore visibility explicitly. The first `collapse` subset is hidden-like and does not remove table-row/column or flex-item space. The [`examples/visibility.html`](../examples/visibility.html) fixture and cascade/layout/paint/interaction tests cover the supported behavior. See [`visibility-research.md`](visibility-research.md) for CSS Display Level 3 and MDN references.

## CSS opacity milestone

Kiln supports finite unitless and percentage `opacity` values, clamped to `[0, 1]`, plus `initial`, `inherit`, and `unset`. Opacity is non-inherited and composites the full painted subtree once, so overlapping descendants are faded together; nested opacity groups compound. It does not affect layout or hit-testing. Each active group currently uses a framebuffer-sized temporary. Animations, filters, blend modes, positioned stacking contexts, and full CSS painting order remain future work. The [`examples/opacity.html`](../examples/opacity.html) fixture and focused cascade/pixel tests exercise the subset; see [`opacity-research.md`](opacity-research.md) for the CSS Color and Compositing references.

## CSS object-fit and object-position milestone

Kiln parses `object-fit: fill|contain|cover|none|scale-down` and applies it to decoded raster `<img>` content without changing the laid-out content box. The non-inherited `object-position` property defaults to centered `50% 50%` and accepts one- or two-value combinations of simple axis keywords, percentages, and `px`/`em`/`rem` lengths, plus `initial`, `inherit`, and `unset`. Percentage offsets track the free space between the object and content box; lengths offset from the content-box origin. Fitted content remains clipped to that box. Three/four-value edge-offset syntax, `calc()`, video/SVG content, and higher-quality interpolation remain future work. The [`examples/object-fit.html`](../examples/object-fit.html) fixture compares all five fit modes and asymmetric cover crops; focused cascade/pixel tests cover the implemented subset. See [`object-fit-research.md`](object-fit-research.md) for CSS Images Level 3 and MDN references.

## External async classic-script milestone

External classic scripts marked `async` now run when their synchronous fetch completes; when both `async` and `defer` are present, async takes precedence. This works within Kiln's existing full-parse-before-script-walk pipeline and remains subject to the external-script count, source-size, response-size, and execution-time budgets. It does not implement parallel fetches, task-queue scheduling, nondeterministic network-completion order, execution during parsing, or JavaScript modules. The [`script-loading-research.md`](script-loading-research.md) note compares this approximation with the WHATWG/MDN behavior.

## Bounded parallel subresource loading milestone

Kiln now fetches up to four selected image or stylesheet URLs concurrently, while retaining its URL/redirect checks, 8 MiB per-resource cap, 32 MiB encoded-image budget, and 128 MiB retained decoded-image budget. Identical raster URLs share one fetch even when their fragments differ; stylesheet responses are applied in original link order, and images are decoded in first-seen order. A shared ureq Agent reuses keep-alive connections with at most 16 idle connections; this is transport pooling, not response caching. The page still waits for all selected resource batches before its first paint; parsing and script execution happen first, so this is not a preload scanner, streaming renderer, lazy loading, priority scheduling, shared response cache, or parallel async-script implementation. At most 24 eligible stylesheet references are attempted, with at most six inserted, and 32 image elements are considered per page. Delayed loopback tests assert overlapping requests are capped at four and that out-of-order responses do not change the stylesheet cascade. See [`resource-loading-research.md`](resource-loading-research.md) for source references and implementation boundaries.

Fetched final HTTP statuses are retained for resource decisions. Non-2xx stylesheet responses are skipped without consuming the six-successful-sheet limit, and non-2xx external classic scripts are rejected before execution. Deterministic tests cover six 404 stylesheet responses followed by valid CSS and a 404 JavaScript body served with a JavaScript MIME type.

## CSS attribute-selector milestone

Kiln supports attribute presence and exact-value selectors plus `~=`, `|=`, `^=`, `$=`, and `*=` matching, with the ASCII case-insensitive `i` and case-sensitive `s` modifiers. HTML attribute names are matched after ASCII-lowercasing; values follow the WHATWG list of default case-insensitive HTML attribute names, otherwise matching exactly. Token matching uses CSS ASCII whitespace, and empty token/prefix/suffix/substring needles do not match. Namespaces, escaped names/unquoted identifiers, XML/SVG host-language rules, and the complete CSS Syntax grammar remain outside this subset. See [`attribute-selector-research.md`](attribute-selector-research.md) for standards references and tested boundaries.

## CSS hyperlink selector milestone

`:link` and `:any-link` match HTML `a[href]` and `area[href]` elements. With no visited-history model, Kiln treats those links as unvisited; `:visited`, SVG links, other link relationships, and privacy-constrained visited styling remain unsupported. See [`link-selector-research.md`](link-selector-research.md) for standards references and tested boundaries.

## CSS form-state selector milestone

`:required` and `:optional` match `input`, `select`, and `textarea` controls according to whether the `required` attribute applies and is present. Input-type applicability follows the HTML type-state list, including text-like, checkbox, radio, and file states while excluding hidden, range, color, button, submit, reset, and image. Invalid input-type tokens use the HTML text-state fallback. `:enabled` and `:disabled` cover `input`, `button`, `select`, and `textarea` based on the control's own `disabled` attribute. These selectors reflect static attribute state, not full live validity or user-interaction state. Disabled-fieldset propagation, option/optgroup rules, and custom controls remain unsupported. See [`form-state-selector-research.md`](form-state-selector-research.md) and [`enabled-disabled-selector-research.md`](enabled-disabled-selector-research.md) for standards references and boundaries.

## CSS checked-state selector milestone

`:checked` matches checkbox/radio inputs with a `checked` attribute and `option` elements with a `selected` attribute in initial markup. Implicit first-option selection and dynamic checkedness/selectedness changes are not modeled; see [`checked-selector-research.md`](checked-selector-research.md) for the standards definition and tested boundaries.

## CSS relational `:has()` milestone

Kiln evaluates bounded `:has()` relative compound alternatives from the candidate element, supporting implicit descendants and explicit child, next-element-sibling, and later-element-sibling relations. Specificity uses the most specific alternative. Argument length, alternative count, pseudo count, selector-list size, and traversal work are capped; searches share a 256-node budget and fail closed. Chained combinators, nested `:has()`, pseudo-elements, and structural/empty pseudos in arguments are excluded to keep work bounded. Static style computation does not update after interactive state changes. The [`examples/has-selector.html`](../examples/has-selector.html) fixture and focused selector/cascade/budget tests cover the implemented subset; see [`has-selector-research.md`](has-selector-research.md) for the standards links and exact limits.

## Bounded `document.querySelector()` milestone

`document.querySelector()` uses Kiln's shared CSS selector parser and matcher for supported selectors and comma-separated selector groups, returning the first match in document order. Input is capped at 4 KiB, groups at 64 alternatives, traversal at 10,000 nodes, and matcher attempts at 20,000. Invalid or unsupported selectors return `null` rather than throwing. Template contents remain unsupported. See [`query-selector-research.md`](query-selector-research.md) for the DOM Standard contract and tested limits.

## Bounded `document.querySelectorAll()` milestone

`document.querySelectorAll()` returns matching elements in document order as a static JavaScript `Array`, with indexing, `length`, iteration, and `forEach()`. It shares the supported CSS selector subset and caps selector input at 4 KiB, groups at 64, traversal at 10,000 nodes, matcher attempts at 20,000, and results at 4,096. Invalid, unsupported, or over-budget selectors return an empty array rather than a partial result or DOM exception. This is not a `NodeList`: `item()`, `instanceof NodeList`, and template contents remain unsupported. Integration and limit tests plus [`examples/query-selector-all.html`](../examples/query-selector-all.html) cover the behavior. See [`query-selector-all-research.md`](query-selector-all-research.md) for the standards contract and compatibility boundary.

## Bounded Element query methods

`Element.querySelector()` and `Element.querySelectorAll()` search the receiver's descendants in tree order, while selector matching may use ancestors outside the receiver. `:scope` refers to the receiver, allowing selectors such as `:scope > .child`. The same parser, traversal, matcher-attempt, and result bounds apply; `querySelectorAll()` returns the static Array subset, not a `NodeList`. The [`element-query-research.md`](element-query-research.md) note records the DOM/MDN semantics; focused JavaScript integration tests cover descendant filtering, ancestor context, `:scope`, and snapshots.

## Element.matches and closest milestone

Kiln exposes bounded `Element.matches()` and `Element.closest()` through the same selector subset. `matches()` tests the receiver with itself as `:scope`; `closest()` checks the receiver and inclusive ancestors nearest-first while retaining the original receiver as the scope root. An unmatched `closest()` returns JavaScript `null`; invalid or unsupported selectors fail closed (`false`/`null`) rather than raising `SyntaxError`. Integration regressions cover direct matches, outside ancestor context, scoping, nearest-ancestor behavior, and absent-match nulls. See [`element-query-research.md`](element-query-research.md).

## Element attribute and wrapper-identity milestone

Kiln's Element wrapper exposes `hasAttribute()`, `removeAttribute()`, `id`, and `className`; `getAttribute()` returns actual JavaScript `null` for an absent attribute. Attribute mutations update selector results, and repeated lookups reuse the same JavaScript wrapper from a page-local cache capped at 10,000 entries. Tests cover case-insensitive names, present-empty values, removal, selector changes, reflected properties, strict object identity, and a constructed comment ancestor in `closest()`. Over-budget selectors fail closed after bounded sibling-search work. Namespace-aware attributes, SVG className, mutation observers, document-wide duplicate-ID enforcement, and complete DOM object identity beyond the cache cap remain outside the subset; see [`element-attribute-research.md`](element-attribute-research.md) and [`element-query-research.md`](element-query-research.md).

## Home/End page-edge scrolling milestone

Unmodified `Home` and `End` now move the page to its top or bottom, including when a link or generic focusable element has keyboard focus. The address field, text/textarea controls, and selects retain their editing or selection context. Tests cover top/bottom targets and short-page clamping; full browser key-editing and platform focus behavior remain outside the current subset. See [`browser-shortcuts-research.md`](browser-shortcuts-research.md) for Mozilla's current-page shortcut reference.

## Filtered nth-child selector milestone

Kiln supports the optional `of` selector list in `:nth-child()` and `:nth-last-child()`: supported element siblings are filtered first, then the bounded `An+B` formula counts from the selected end. Specificity includes the pseudo-class and the most-specific filter alternative. The strict filter subset allows up to eight compound selectors within 1 KiB; combinators, invalid alternatives, and `of` clauses on the type-relative variants remain unsupported. Focused tests cover filtered forward/reverse indexes and cascade priority, and [`examples/nth-child-filter.html`](../examples/nth-child-filter.html) shows the subset. See [`nth-child-filter-research.md`](nth-child-filter-research.md) for standards references and exact limits.

## Document-root `:scope` milestone

Kiln treats `:scope` as the document element for document-level stylesheet matching and document query APIs; on Element query methods it matches the receiver. Parser, specificity, cascade, selector-query, and JavaScript integration regressions cover the subset. `@scope`, shadow roots, document fragments, and dynamic scope roots remain future work. See [`scope-selector-research.md`](scope-selector-research.md) and the [`examples/scope-selector.html`](../examples/scope-selector.html) fixture.


## Bounded JavaScript timers milestone

Kiln now queues function-only `setTimeout`/`setInterval` callbacks in each page's persistent QuickJS context, supports shared timeout/interval clearing, passes callback arguments with global `this`, and pumps due callbacks after `DOMContentLoaded` and in interactive frames. It caps active timers at 256 and dispatches at most 32 callbacks per pump; timer callback DOM mutations recompute styles and layout. Regression tests cover deferred zero-delay execution, arguments, `this`, clear operations, delayed callbacks, interval self-cancellation, and the per-pump cap. This is not a standards-complete browser event loop: string handlers, task queues, microtasks, `requestAnimationFrame`, nested 4 ms clamping, and background throttling remain future work. See [`javascript-timers-research.md`](javascript-timers-research.md).


## Minimal JavaScript Navigator milestone

Kiln now exposes a non-writable `window.navigator` binding with read-only `userAgent`, `platform`, `language`, `languages`, `onLine`, and `cookieEnabled` values. The object remains extensible so page code can attach compatibility properties. The HTTP user-agent is reflected accurately; cookie support is reported as unavailable. This remains far short of the full Navigator interface. Google Search advanced past its initial missing-`navigator` error but still produced no visible layout text; the homepage still has three TypeErrors. See [`navigator-research.md`](navigator-research.md).


## CSS relative-positioning milestone

Kiln supports `position: static|relative`, physical inset longhands, and the one-to-four-value `inset` shorthand. Signed `px`/`em`/`rem` lengths, unitless zero, percentages, `auto`, and CSS-wide reset/inherit values are covered by CSS parsing and cascade tests. A post-flow layout pass moves a relatively positioned box and its rendered descendants without changing sibling flow or page height; percentages resolve against the parent box's corresponding dimension, and over-constrained axes use the top/left side in the engine's default LTR mode. Absolute/fixed/sticky positioning, logical insets, RTL/writing modes, inline-fragment fidelity, stacking contexts/`z-index`, and exact containing-block edge cases remain future work. See [`relative-positioning-research.md`](relative-positioning-research.md), the [`../examples/relative-position.html`](../examples/relative-position.html) fixture, and the W3C/MDN sources there.


## HTML disabled-fieldset milestone

A shared disabledness check now propagates disabled fieldset state to supported `input`, `button`, `select`, `textarea`, and nested `fieldset` elements, honoring the exception for descendants of each fieldset's first `legend` child. CSS `:enabled`/`:disabled`, native-control state, successful form controls, validation, and default submitter selection use the same result. Tests cover wrapped legend descendants, later legends, nested fieldsets, serialization, and validation. The full HTML disabledness model for option/optgroup and other form-associated elements remains future work; see [`disabled-fieldset-research.md`](disabled-fieldset-research.md) for WHATWG and W3C sources.
