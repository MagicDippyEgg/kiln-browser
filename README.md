# Kiln Browser

Kiln is a Linux browser prototype whose **HTML-to-pixels rendering engine is new code in this project**. It does not embed Chromium, WebKit, Gecko, Servo, Ladybird, or another browser engine. It uses ordinary libraries for HTTP/TLS, a lightweight X11 window, URL parsing, JavaScript execution, raster image decoding, and font rasterization; those libraries do not parse, lay out, or paint web pages.

## The browser shell

`cargo run --release` opens Kiln's tabbed browser window (`src/shell.rs`). The window can be resized, and the page reflows to fit.

- **Tabs.** Each tab has its own history and page state; back and forward use cached pages, so they are instant.
  - `Ctrl+T` opens a tab and `Ctrl+W` closes one. `Ctrl+Shift+T` reopens the last closed tab.
  - `Ctrl+Tab` / `Ctrl+Shift+Tab` and `Ctrl+PgDn` / `Ctrl+PgUp` cycle tabs; `Ctrl+1`–`Ctrl+9` jump to one.
  - The mouse wheel over the tab strip switches tabs. Middle-click a tab to close it.
  - Middle-click or `Ctrl`+click a link to open it in a new tab. `target="_blank"` links also open new tabs.
- **Loading never blocks the UI.** Pages load on a background thread. While one loads, the tab shows a spinner and an ember progress bar. `Esc` stops a load.
- **Address bar.** It works as a combined address and search box (`Ctrl+L`, `Alt+D`, `F6`, `Ctrl+K`, or `Ctrl+E` focus it). It supports cursor movement, selection, word jumps (`Ctrl+←/→`, `Ctrl+Backspace`) and the system clipboard (`wl-copy`, `xclip` or `xsel`). When it isn't focused, it shows the host emphasised with a lock icon for HTTPS.
- **Search.** Text that doesn't look like a URL is searched on [DuckDuckGo's HTML endpoint](https://html.duckduckgo.com/html/). The search is a form POST, because that endpoint answers GET queries with a bot challenge. A GET to `html.duckduckgo.com/html?q=…` is also rewritten to a POST.
- **Other UI.** Clear error pages, a new-tab page with quick links, site badges, and a status bubble that shows the hovered link's URL. There is also an overlay scrollbar you can drag, plus focus rings and a caret in page text fields.
- **Other shortcuts.** `F5`/`Ctrl+R` reload; `Alt+←/→` or `Backspace` go back and forward; `Alt+Home` opens the new-tab page; `Ctrl+Q` quits.

A headless driver scripts the same shell for testing and screenshots:

```sh
cargo run --release -- --shot 1280x820 "go:rust language" wait assert-text:rust-lang shot:/tmp/results.png
```

The available steps are:

- `go:` navigates, and `type:` types text.
- `key:`, `ctrl:`, `shift:` and `alt:` press keys.
- `click:x,y` clicks; `mclick:` middle-clicks and `cclick:` Ctrl-clicks.
- `hover:` moves the pointer and `wheel:n` scrolls.
- `wait` waits for the page to load.
- `resize:WxH` resizes the window and `tab:n` switches tabs.
- `shot:FILE.png` saves a screenshot, and `dump:FILE` writes the layout tree.
- `assert-url:` and `assert-text:` check the result.

## What works now

- A hand-written, error-tolerant HTML parser and DOM model for static documents. It keeps one `html`/`head`/`body` skeleton when those container tags are explicit or omitted, places common head elements and body content in the right container, recovers common omitted end tags, creates implied `tbody` elements, and uses bounded table foster parenting to place stray text and supported elements before a table. Text and attribute values decode named and numeric references with text/attribute-specific legacy semicolon handling. This remains a bounded subset, not a WHATWG-conforming parser.
- Browser-oriented byte decoding for HTML: a BOM overrides a supported `Content-Type` charset, followed by a bounded first-1,024-byte scan for `<meta charset>` or the legacy `http-equiv` form, then UTF-8 fallback. Common web labels such as `ISO-8859-1` map through the Encoding Standard. Script responses honor charset metadata or a BOM; stylesheets follow BOM, protocol charset, a strict initial CSS `@charset "label";` after an optional BOM (within the first 1,024 bytes), then UTF-8. `text/plain` responses use transport metadata/BOM without scanning their text as markup.
- A small CSS parser/cascade with tag, class, ID, attribute, descendant, child, adjacent-sibling (`+`), and general-sibling (`~`) selectors; inline styles; inherited text properties; common color, font, box, and display properties; static structural pseudo-classes (`:root`, document-root `:scope`, `:empty`, `:first-child`, `:last-child`, `:only-child`, and `:nth-child()`); and limited form-state `:checked`/`:disabled` matching. It honors `!important` across supported author declarations and shorthand expansions, with inline styles and selector specificity/source order as tie-breakers; cascade layers and distinct user/UA-important origins are not implemented. The non-inherited `box-sizing` property supports `content-box` and `border-box` for implemented width, height, min/max-width, and flex-basis calculations; unsupported intrinsic sizing interactions and min/max-height remain outside the subset. It evaluates matching `@media` groups and stylesheet `media` attributes for `all`/`screen`, comma alternatives, `and`/`not`, and width thresholds or Level 4 comparison ranges in px, em, and rem. The `border-radius` shorthand accepts one to four nonnegative `px`/`em`/`rem`/percentage radii, optionally with a slash-separated vertical list; corners may be elliptical. The four physical corner longhands accept one or two nonnegative length/percentage values each. Lengths resolve at computed font size and percentages against final border-box width/height. Backgrounds, borders, and decoded image pixels use rounded corners, with overlapping radii normalized to fit; `initial`, `inherit`, and `unset` are supported. Link, control, and label hit testing follows rounded border edges; rounded overflow clipping is not implemented. See [`docs/border-radius-research.md`](docs/border-radius-research.md). The `overflow` shorthand and axis longhands are supported: `visible` paints outside the element, while `hidden`, `clip`, `scroll`, `auto`, and `overlay` clip descendants for painting and hit-testing. The clip-box geometry is approximate; nested scrolling and scrollbar UI are not implemented.
- CSS backgrounds support colors and one `linear-gradient()` layer through `background-image` or the bounded color/gradient/`none`/CSS-wide forms of the `background` shorthand. The gradient subset accepts 2–8 supported CSS color stops, `currentColor`, optional percentage positions, omitted-stop distribution, cardinal directions, and `deg`/`rad`/`grad`/`turn` angles; gradients use alpha-premultiplied sRGB interpolation and rounded-box clipping. Multiple layers, URL backgrounds, repeating/radial/conic gradients, corner directions, color hints, length-valued stops, and explicit interpolation spaces are not implemented. See [`docs/gradient-research.md`](docs/gradient-research.md).
- A new block/inline layout pass with basic word wrapping, font measurement, link geometry, and percentage widths resolved against definite parent content widths. Adjacent positive vertical margins between ordinary block siblings collapse to the larger margin; negative and parent/child margin collapse are not implemented. Flex layout handles row/column directions, grow/shrink/basis, gaps, common alignment, `justify-content: space-evenly`, and percentage-width row items. Horizontal rows can wrap and use `wrap-reverse`; line collection and grow/shrink are handled per row, with `align-content` distribution (including `space-evenly`) for wrapped rows in fixed-height containers.
- A bounded CSS Grid formatter for element children, fixed/percentage/`fr`/`auto`/common `minmax()` tracks, integer `repeat()`, row/column gaps, positive integer line placement and spans (including starts derived from definite end lines), row or column auto-flow, basic track/item alignment, and nested Grid/Flex containers. Occupancy is capped at 64 tracks per axis; items that cannot be placed within that bound are omitted rather than overlaid on occupied cells. This is a practical subset, not full CSS Grid conformance.
- A bounded static layout for ordinary HTML tables: `table` with `thead`/`tbody`/`tfoot`, rows, and cells form columns; text and explicit cell widths inform column sizing; positive `colspan` values span up to 64 columns (later cells past that bound are omitted), with spanning-cell minimum/preferred width deficits split evenly across covered columns; cell text wraps; and each row takes the height of its tallest cell. Zero or invalid spans use one column. `rowspan` and the full CSS table algorithm remain unsupported. It reuses the original box layout and software painter.
- Static PNG, JPEG, WebP, GIF, ICO, and BMP images loaded through the browser's bounded HTTP(S)/local-file path; GIFs render their first frame only. Bounded `srcset` candidate selection supports density (`x`) and intrinsic-width (`w`) descriptors with basic viewport-aware `sizes` lengths/media conditions at a fixed 1× scale; width candidates default to `100vw` when `sizes` is absent. When `sizes` is present, density/descriptorless candidates and mixed descriptor sets fall back to `src`. `<picture>` checks preceding `<source>` elements for matching width media conditions and supported static image MIME hints, then uses their `srcset` and `sizes` before falling back to the `<img>`. The renderer handles intrinsic dimensions, CSS or HTML width/height, aspect-ratio sizing when one dimension is specified, inline/block placement, nearest-neighbor scaling, clipping, and source-alpha blending in its own RGB software painter. See [`docs/gif-image-research.md`](docs/gif-image-research.md) for decoder and animation boundaries.
- Bounded execution of inline and external classic JavaScript through QuickJS-NG using `rquickjs`, in one persistent context per page. External scripts are limited to HTTP(S) pages, resolve against the effective document base URL (the final document URL unless a valid `<base href>` is present), require a JavaScript MIME type, and share 512 KiB per-script, 4 MiB aggregate source, and 17-external-script limits. Ordinary external scripts run in document order; external `defer` scripts run in document order before `DOMContentLoaded`. External `async` scripts (including `async defer`) run when their synchronous fetch completes, after full-document parsing and before `DOMContentLoaded`; this approximation has no parallel fetch/task scheduling or network-completion ordering. Modules remain unsupported. See [`docs/script-loading-research.md`](docs/script-loading-research.md). A small live `window`/`document` façade can read and mutate Kiln's own DOM (`title`, `body`, CSS-subset `querySelector` and bounded `querySelectorAll` (a static JavaScript `Array`, see [`docs/query-selector-research.md`](docs/query-selector-research.md) and [`docs/query-selector-all-research.md`](docs/query-selector-all-research.md)), `getElementById`, `textContent`, attributes, `createElement`, and `appendChild`). The read-only `window.navigator` binding exposes a small set of read-only `userAgent`, `platform`, `language(s)`, `onLine`, and `cookieEnabled` values, while the Navigator object remains extensible for script-added properties; see [`docs/navigator-research.md`](docs/navigator-research.md). Script globals and closures persist until navigation; bounded `click`/`input`/`change` listeners are available on elements, `document`, and `window`, and `document` listeners can receive `DOMContentLoaded` after classic scripts. Script changes are applied before CSS computation, image loading, layout, and painting. The bounded `setTimeout`/`setInterval` subset accepts function callbacks, arguments, and shared clear operations; callbacks run after `DOMContentLoaded` and in interactive frames, with style recomputation and relayout after DOM mutations. See [`docs/javascript-timers-research.md`](docs/javascript-timers-research.md).
- A simple Linux window with an address bar, HTTP(S) navigation with up to 10 individually validated redirects, at most 24 eligible external stylesheet attempts (up to six inserted stylesheets) and 32 image elements per page, scrolling, fragment navigation, and link clicking. Distinct image and stylesheet resources are fetched in batches of up to four concurrent requests after parsing and script processing; stylesheets are applied and images decoded in document order. A shared ureq Agent reuses keep-alive connections while retaining at most 16 idle connections; this is connection pooling, not response caching. The final response URL is the fallback base for relative URLs. Documents, stylesheets, and images have byte caps and requests have timeouts.
- A bounded HTML document base URL: the first `<base href>` in tree order is resolved against the final response URL and applied to relative stylesheet, script, image, link, and explicit non-empty form-action URLs. Empty form actions still target the actual document URL; POST same-origin checks also use that actual URL. Base values are restricted to safe HTTP(S) URLs without credentials (or `file:` for local documents), and HTTPS documents reject HTTP base URLs. Classic-script mutations affect later script and post-script resource resolution during load; `<base target>`, nested browsing contexts, and post-load live base updates are not implemented.
- A local `file://` path for testing and viewing static pages, including relative raster images and bounded file-based stylesheets.
- Native text/search/email/URL inputs, `textarea`, and `select` support mouse activation, Tab focus, bounded text editing, and single-select stepping; selected options in multiple selects can be serialized, but interactive multiple-selection is not supported. Buttons, checkboxes, and radios support activation, radio exclusivity by form/name, labels, and disabled-control behavior. Basic `required`, email, and URL validation runs before `submit`; invalid controls receive a non-bubbling `invalid` event, and canceled submit events prevent navigation. GET forms serialize simple successful controls into a replacement query; URL-encoded POST forms have an 8 KiB body cap, same-origin and HTTPS-downgrade checks, request timeouts, and bounded responses. Controls may be associated with a form through `form=` IDs, including controls outside the form; they serialize in document tree order. Submitter method/action/encoding overrides are partly supported. POST redirects with 301/302/303 switch to GET; 307/308 are rejected rather than replaying entered data. Multipart/file uploads, reset behavior, and image-submit coordinates are not implemented. `examples/forms.html` demonstrates labels, select/textarea state, validation, an external `form=` control, GET submission, and event counters.

Image resource limits are 8 MiB per encoded image, 4,096 pixels per dimension, 16,777,216 pixels and 64 MiB of RGBA output per image, 32 image elements, 32 MiB encoded image data, and 128 MiB of retained decoded image data per page. Repeated image URLs share one decoded asset. As in browsers, the format is sniffed from the image bytes, so mislabelled image types still decode; responses with non-image types are rejected. An animated PNG shows its default image. Invalid, oversized, unsupported, or unavailable images fall back to `alt` text or a small broken-image marker without failing page navigation.

Classic scripts use exact, case-insensitive JavaScript MIME type essence matching: an absent or empty `type` is classic, while parameters in the element's `type` attribute suppress execution. External script response MIME parameters are ignored for eligibility; non-JavaScript or missing response types are rejected. `module`, `importmap`, `speculationrules`, and data-block types are not executed. The full recognized MIME list and boundaries are documented in [`docs/script-loading-research.md`](docs/script-loading-research.md).

## What does not work yet

- Encoding selection is intentionally limited: there is no user override, locale-specific default, XML declaration sniffing, post-parse encoding restart, or stylesheet fallback to the referring document’s encoding. Unrecognized or absent declarations fall back to UTF-8.
- Kiln is still an engine prototype, not a daily-use browser, and does not yet meet the goal of working well on most common websites. Its redirect handling is a bounded HTTP(S) resource policy, not the browser Fetch security model: cookies, CORS, CSP, caching, and broad navigation policy are absent; HTTPS pages reject insecure image and script URLs/redirects, but there is no comprehensive mixed-content policy. JavaScript support is a deliberately small inline/external classic-script slice: parallel async-script scheduling, modules, `requestAnimationFrame`, `fetch`, storage, and most browser APIs are absent; timers support only bounded function callbacks and do not provide the browser event loop; Navigator exposes only a small property subset. Event listeners support only bubble-phase `click`, `input`, `change`, and `submit` on elements/`document`/`window`, target-only `invalid`, plus document-only `DOMContentLoaded` and viewport `scroll` on `document` (bubbling to `window`); capture, listener options (`once`/`passive`/signals), trusted-event semantics, and most default actions are not implemented. Media-query support is limited to `all`/`screen`, comma alternatives, conjunctions and negation, and width thresholds/comparison ranges in px/em/rem; print rendering, other media features, and dynamic resize are unsupported. Border-radius paints rounded backgrounds, borders, and decoded image pixels from supported lengths, percentages, and slash-separated elliptical values; link, control, and label hit testing follows rounded border edges, while rounded overflow clipping remains unsupported. Flex wrapping currently applies to horizontal row containers only; column wrapping, full intrinsic/minimum sizing, percentage height/margins/padding, percentage flex-basis, and text-only flex items are not implemented. Grid remains bounded: named/negative lines and areas, subgrid, auto-fit/auto-fill, anonymous text items, full track sizing, and many intrinsic sizing rules are unsupported. Raster support includes static PNG/JPEG/WebP and only the first frame of GIF; `object-fit` supports `fill`/`contain`/`cover`/`none`/`scale-down` for raster images, and `object-position` supports one- and two-value keyword, percentage, and simple length positions; three/four-value edge offsets and `calc()` are not implemented. SVG, GIF/APNG/WebP animation playback, full `<picture>` behavior (including source dimension transfer), full `sizes` syntax, lazy loading, and color-managed interpolation remain unsupported; `srcset` and `<picture>` selection are limited to fixed 1× and a small viewport/length/type subset, with nearest-neighbor image sampling. Table layout is a small HTML-tag-based subset: `rowspan`, captions, column groups, CSS `display: table`, border collapsing/spacing, and full intrinsic sizing are not supported. Forms still omit multipart/file uploads, reset behavior, image-submit coordinates, many input types, the full constraint-validation API, and interactive multiple-select editing. Most interactive pseudo-classes, web fonts, complex-script shaping/bidi, and many HTML parsing rules are also missing. Many popular sites depend on these features and will remain incomplete or unusable.

Selected external stylesheet and image requests run in bounded concurrent batches of four, but the loader waits for those batches and sequential image decoding before the first paint. It has no parser-time preload scanner, streaming render, lazy loading, resource priorities, or shared HTTP cache. The JavaScript runtime has an 8 MiB heap limit, a 256 KiB stack limit, a 100 ms per-script or event-dispatch interrupt, a 512 KiB source limit per script, a 4 MiB aggregate source budget, a 17-external-script cap, a 256-listener cap, a 256-active-timer cap, a 32-callback-per-pump timer cap, and bounded DOM mutations. External script code runs in the page's context; the runtime exposes no filesystem, process, networking, or native-module APIs. This is **not an OS-level renderer sandbox or site isolation**; use only trusted pages until process isolation and broader browser security policy exist. The parser and selector subset are not advertised as WHATWG/CSS-conformant.

Form support is deliberately limited to bounded URL-encoded GET and same-origin POST with simple successful controls. It does not establish safe arbitrary-site browsing: the renderer has no process isolation, and cookies, credentials, broad navigation policy, and much of the HTML form model are absent. Many sites also need comprehensive async-script scheduling, modules, broad DOM APIs, storage, full HTML/CSS behavior, or site isolation, so this milestone does not make Kiln a daily-use browser or establish that most websites work. These limits reflect the size of the web platform, not a hidden dependency on another rendering engine: HTML parsing, CSS layout, text shaping, scripting, networking security, and browser APIs are each large projects. Kiln is an original, testable implementation with a growing subset, not a wrapper around a mature browser.

## Build and run

Kiln embeds DejaVu Sans as its primary text font in the Linux executable, so it runs without system font directories. The source package includes the font at [`assets/fonts/DejaVuSans.ttf`](assets/fonts/DejaVuSans.ttf) and its redistribution notice at [`LICENSES/DejaVuSans.txt`](LICENSES/DejaVuSans.txt). Installed sans-serif fonts are only a recovery fallback if the embedded font cannot be parsed.

Install Rust and the Linux X11 development headers (the window can run through XWayland on Wayland desktops), then:

```sh
cargo test
cargo run -- --check examples/smoke.html
cargo run -- --check examples/script.html
cargo run -- --check examples/responsive.html
cargo run -- --check examples/align-content.html
cargo run -- --check examples/images.html
cargo run -- --check examples/picture.html
cargo run -- --check examples/tables.html
cargo run -- --check examples/has-selector.html
cargo run -- --check examples/nth-child-filter.html
cargo run -- --check examples/scope-selector.html
cargo run -- --check examples/query-selector-all.html
cargo run -- --check examples/element-query-selectors.html
cargo run -- --check examples/forms.html
cargo run -- --check examples/default-selector.html
cargo run -- --check examples/form-validity.html
cargo run -- --check examples/whitespace.html
cargo run -- --check examples/grid.html
cargo run -- --check examples/box-sizing.html
cargo run -- --check examples/base-url.html
cargo run -- --check examples/text-decoration.html
cargo run -- --check examples/text-transform.html
cargo run -- --check examples/text-spacing.html
cargo run -- --check examples/line-height.html
cargo run -- --check examples/text-align.html
cargo run -- --check examples/text-indent.html
cargo run -- --check examples/font-styles.html
cargo run -- --check examples/font-sizes.html
cargo run -- --check examples/borders.html
cargo run -- --check examples/border-radius.html
cargo run -- --check examples/pointer-events.html
cargo run -- --check examples/keyboard-links.html
cargo run -- --check examples/keyboard-tabindex.html
cargo run -- --check examples/colors.html
cargo run -- --check examples/gradients.html
cargo run -- --check examples/space-evenly.html
cargo run -- --check examples/visibility.html
cargo run -- --check examples/opacity.html
cargo run -- --check examples/object-fit.html
cargo run -- --check-site https://example.com
cargo run -- https://example.com
```

[`examples/border-radius.html`](examples/border-radius.html) compares percentage-based circular and elliptical corners with asymmetric, mixed-unit radii and independent corner longhands.

The local `--check` command exercises relative images as well as parsing, layout, and painting; it computes CSS at an 800px viewport. `examples/base-url.html` demonstrates a base-relative image and hyperlink from a local file. `--check-site` uses the actual HTTP(S) loading pipeline and checks that a live page produces text and layout at an 800px viewport; it is a smoke check, not a broad compatibility or security certification. The image example includes PNG, JPEG, WebP, and GIF samples; GIF is displayed as a still first frame. `examples/box-sizing.html` demonstrates border-box sizing across a responsive wrapper, Grid cards, a native control, a table, and an important color override; `examples/opacity.html` demonstrates opacity on nested paint groups; `examples/object-fit.html` compares all five image-fit modes; `examples/gradients.html` shows the bounded linear-gradient directions, stops, and alpha behavior; and `examples/space-evenly.html` compares Flex and Grid spacing. Pass a URL or local file URL to open a page. Click the address bar (or press Ctrl+L, Alt+D, or F6) to select the current address; type to replace it, or press Ctrl+A to select it again, then press Enter to navigate. Use the wheel or Page Up/Page Down to scroll, and Home/End to jump to page edges. Use Alt+Left and Alt+Right, or the toolbar arrows, to move through navigation history. On a page, click a text field to edit it or press Tab to move focus; text edits fire bounded `input`/`oninput` handlers, and activating controls fires `click` handlers. The current window is fixed at 1080px wide. The address bar accepts basic ASCII input. Escape closes the window. To try the external-script example, serve the repository root with `python3 -m http.server 8000`, then open `http://127.0.0.1:8000/examples/external-scripts.html` in Kiln.

Global shortcuts are handled ahead of page input: `Ctrl+L`, `Alt+D`, or `F6` focuses the address field and selects its current text; clicking the field does the same. Typing replaces the selected address, and `Ctrl+A` selects it again after edits. `F5` or `Ctrl+R` reloads; `Alt+Left` / `Alt+Right` navigates history. Unmodified `Home` and `End` jump to the page top and bottom unless the address field, a text/textarea control, or a select has focus. See [`docs/browser-shortcuts-research.md`](docs/browser-shortcuts-research.md).

## Architecture

`src/html.rs` tokenizes markup into `src/model.rs`'s DOM. `src/main.rs` fetches linked stylesheets and bounded image resources, handles browser and page input, and routes trusted UI interactions to `src/script.rs`'s page-owned bounded context and event dispatcher. `src/encoding.rs` applies bounded, standards-informed byte decoding for documents and response text. `src/forms.rs` owns bounded successful-control collection, validation, and GET/POST request construction; the script bridge, form state, and text-control state operate on the same DOM. `src/image.rs` decodes only the selected raster formats and carries bounded RGBA assets into `src/layout.rs` and `src/paint.rs`. `src/css.rs` resolves supported styles against the current viewport; layout turns nodes and styles into document-space boxes, including row-flex lines, the basic HTML-table formatter, the bounded CSS Grid formatter, and native form controls; and the software painter rasterizes those boxes to an RGB buffer with supported alpha and group-opacity compositing. The `image` crate is used as a codec only: Kiln's HTML parser, cascade, layout, clipping, compositing, and painting remain authoritative and original.

The project follows the standards' separation of parsing, cascade, layout, and painting while implementing only a small subset. Useful references for future work are the [WHATWG HTML parsing model](https://html.spec.whatwg.org/multipage/parsing.html), [table model](https://html.spec.whatwg.org/multipage/tables.html), and [form-control infrastructure](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html), the [HTML image element](https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element), [CSS Cascade Level 5](https://www.w3.org/TR/css-cascade-5/), [CSS Display Level 3](https://www.w3.org/TR/css-display-3/), [CSS Grid Layout Level 1](https://www.w3.org/TR/css-grid-1/), [MDN's CSS Grid guide](https://developer.mozilla.org/en-US/docs/Web/CSS/Guides/Grid_layout), [CSS Tables Level 3](https://www.w3.org/TR/css-tables-3/), the [CSS Overflow Module Level 3](https://www.w3.org/TR/css-overflow-3/), and the [Web Platform Tests](https://web-platform-tests.org/) for differential compatibility testing.

Research notes and standards references: [`docs/research.md`](docs/research.md), [`docs/form-research.md`](docs/form-research.md), [`docs/base-url-research.md`](docs/base-url-research.md), [`docs/encoding-research.md`](docs/encoding-research.md), [`docs/entity-research.md`](docs/entity-research.md), [`docs/responsive-images-research.md`](docs/responsive-images-research.md), [`docs/grid-research.md`](docs/grid-research.md), [`docs/overflow-research.md`](docs/overflow-research.md), [`docs/box-sizing-research.md`](docs/box-sizing-research.md), [`docs/text-decoration-research.md`](docs/text-decoration-research.md), [`docs/text-transform-research.md`](docs/text-transform-research.md), [`docs/text-spacing-research.md`](docs/text-spacing-research.md), [`docs/font-rendering-research.md`](docs/font-rendering-research.md), [`docs/border-rendering-research.md`](docs/border-rendering-research.md), [`docs/color-rendering-research.md`](docs/color-rendering-research.md), [`docs/gradient-research.md`](docs/gradient-research.md), [`docs/space-evenly-research.md`](docs/space-evenly-research.md), [`docs/opacity-research.md`](docs/opacity-research.md), [`docs/object-fit-research.md`](docs/object-fit-research.md), [`docs/keyboard-links-research.md`](docs/keyboard-links-research.md), [`docs/resource-loading-research.md`](docs/resource-loading-research.md), and [`docs/compatibility-followups-research.md`](docs/compatibility-followups-research.md), [`docs/javascript-timers-research.md`](docs/javascript-timers-research.md), and [`docs/navigator-research.md`](docs/navigator-research.md). Development roadmap: [`docs/roadmap.md`](docs/roadmap.md).

Browser shortcut sources: [`docs/browser-shortcuts-research.md`](docs/browser-shortcuts-research.md).


## Responsive sizing and browser defaults

The built-in user-agent stylesheet now treats common structural elements such as `div`, `main`, `section`, `article`, `header`, `footer`, `nav`, `form`, and `fieldset` as block containers, and includes basic defaults for additional headings, lists, and open/closed dialogs. The layout engine supports `min-width` and `max-width` (including percentage bounds), and distributes horizontal `margin: auto` for regular block boxes, enabling common centered responsive wrappers such as `width: 90%; max-width: 1200px; margin: 0 auto`. Width constraints also apply to Flex/Grid containers, tables, native controls, and raster images; image aspect ratio is retained when the constrained dimension is automatic. Explicit `box-sizing: border-box` includes padding and borders in implemented width/height and min/max-width calculations, while the initial `content-box` behavior remains unchanged. Auto-margin distribution inside Flex/Grid, complete user-agent styles, and full intrinsic sizing remain unsupported.


## CSS white-space

The inherited `white-space` property supports `normal`, `nowrap`, `pre`, `pre-wrap`, `break-spaces`, and `pre-line`; `<pre>` and legacy `<listing>` default to `pre`. Parsing also drops one immediate initial line break after `<pre>`, `<textarea>`, and `<listing>`. Preserved-mode tabs are approximated as eight spaces. `pre-wrap` and `break-spaces` currently share a bounded wrapping path, so exact end-of-line hanging-versus-wrapping behavior is not distinguished. See [`docs/whitespace-research.md`](docs/whitespace-research.md) and the [`examples/whitespace.html`](examples/whitespace.html) fixture for details.

## CSS text-decoration

The CSS `text-decoration` and `text-decoration-line` properties support `none`, `underline`, `overline`, `line-through`, and combinations of those lines. Links are underlined by default; decorations propagate through descendant text, combine when nested, and are not canceled by a child's `none`. The software painter draws one-pixel strokes at approximate font-size-based positions. Decoration styling/color/thickness, skip-ink, and exact font metrics are not implemented. See [`docs/text-decoration-research.md`](docs/text-decoration-research.md) and [`examples/text-decoration.html`](examples/text-decoration.html).

## CSS text-transform

The inherited `text-transform` property supports `none`, `uppercase`, `lowercase`, and a bounded `capitalize` approximation. Case-transformed text is measured and painted without mutating the DOM. Capitalization uses alphanumeric boundaries; language-specific casing, contextual mappings, full Unicode word segmentation, `full-width`, and `full-size-kana` are not implemented. See [`docs/text-transform-research.md`](docs/text-transform-research.md) and [`examples/text-transform.html`](examples/text-transform.html).

## CSS letter and word spacing

The inherited `letter-spacing` and `word-spacing` properties support `normal` and finite `px`, `em`, or `rem` lengths, including negative values. They affect text measurement, wrapping, painting, and native text controls. Letter spacing is approximated per Unicode scalar and word spacing is applied to U+0020 spaces; percentages, grapheme-aware shaping, and language-specific spacing are unsupported. See [`docs/text-spacing-research.md`](docs/text-spacing-research.md) and the [`examples/text-spacing.html`](examples/text-spacing.html) fixture for details.

## CSS line-height

`line-height` supports `normal`, unitless numbers, nonnegative lengths, and percentages. Unitless numbers remain multipliers when inherited; lengths and percentages resolve against the element's font size and inherit as fixed lengths, matching the CSS computed-value rules. `normal` uses Kiln's approximate 1.25 multiplier, and exact font metrics and full inline line-box behavior are not implemented. See [`docs/line-height-research.md`](docs/line-height-research.md) and [`examples/line-height.html`](examples/line-height.html).

## CSS text-indent

The inherited `text-indent` property supports signed `px`, `em`, and `rem` lengths, percentages of the block's own content width, and `initial`, `inherit`, and `unset`. Indentation affects the first inline line; wrapped continuation lines and lines after `<br>` start normally. The `hanging` and `each-line` keywords, `calc()`, vertical writing modes, and exact first-line behavior across complex inline formatting are not implemented. See [`docs/text-indent-research.md`](docs/text-indent-research.md) and [`examples/text-indent.html`](examples/text-indent.html).

## CSS text alignment

`text-align` supports `left`, `center`, `right`, and the logical `start`/`end` values, mapped to left/right for Kiln's default LTR direction. `direction: rtl`, writing modes, bidirectional text reordering, `justify`, and `match-parent` are not implemented. See [`docs/text-align-research.md`](docs/text-align-research.md) and [`examples/text-align.html`](examples/text-align.html).

## CSS font weight and style

`font-weight` (100–900, plus `normal` and `bold`) and `font-style: normal|italic|oblique` inherit. In the default sans-serif family, weights of 600 or more use the embedded DejaVu Sans Bold face, including its wider advances. Other families still use a one-pixel synthetic dilation. Italic and oblique use a geometric shear. Weights below 600 use the regular face. Actual face matching, intermediate/variable weights, custom oblique angles, font loading, complex-script shaping, and bidirectional text remain unsupported. See [`docs/font-rendering-research.md`](docs/font-rendering-research.md) and [`examples/font-styles.html`](examples/font-styles.html).

## CSS font-size keywords

`font-size` supports the eight absolute-size keywords and `larger`/`smaller`, plus nonnegative `px`, `em`, `rem`, and percentage values with `initial`, `inherit`, and `unset`. `medium` is 16px; absolute sizes use CSS Fonts' suggested scaling factors, while relative sizes use a 1.2 ratio. The ratio and absolute table are bounded user-agent choices; `rem` uses Kiln's fixed 16px root reference, and user font preferences are not implemented. See [`docs/font-size-research.md`](docs/font-size-research.md) and [`examples/font-sizes.html`](examples/font-sizes.html).

## CSS borders

`border` and the four physical side shorthands support `solid`, `dotted`, `dashed`, `none`, and `hidden`, with `border-style` accepting one to four side values. Width keywords `thin`, `medium`, and `thick` map to 1, 3, and 5px; a visible style without a width uses 3px; supported lengths use the existing px/em/rem parser, and omitted colors resolve to `currentColor`. `none`/`hidden` make used widths zero. Dots and dashes use width-relative patterns; exact phase, corner symmetry, and joins are approximate. Per-side colors support one-to-four-value `border-color` shorthand distribution and the four physical side-color longhands; `currentColor` resolves from the computed text color. See [`docs/border-rendering-research.md`](docs/border-rendering-research.md) and [`examples/borders.html`](examples/borders.html).

## CSS colors

The color parser supports all 148 CSS named colors, `transparent`, `currentColor`, 3/4/6/8-digit hexadecimal, and legacy comma-separated or modern space/slash-alpha `rgb()`/`rgba()` and `hsl()`/`hsla()` forms. Alpha is composited by the software painter for text, backgrounds, rounded fills, and borders. Backgrounds accept colors and the bounded single-layer linear gradients described below; other image layers are not implemented. System colors, `hwb()`, Lab/LCH and OKLab/OKLCH, `color()`, and `color-mix()` are outside the supported subset. See [`docs/color-rendering-research.md`](docs/color-rendering-research.md) and [`examples/colors.html`](examples/colors.html).

## CSS linear gradients

`linear-gradient()` supports 2–8 color stops, `currentColor`, optional percentage positions, evenly distributed omitted positions, `to top|right|bottom|left`, and `deg`, `rad`, `grad`, or `turn` angles. The omitted direction defaults to `to bottom`; 0deg points up and positive angles rotate clockwise. Stop colors interpolate in alpha-premultiplied sRGB, and the gradient is clipped to supported rounded corners. `background-image` accepts a linear gradient or `none`; `background-color` supports colors and CSS-wide values. The bounded `background` shorthand accepts colors, one gradient, `none`, and CSS-wide `initial`/`inherit`/`unset`; color-only/`none` forms clear the image, gradient forms reset the color to transparent, and `inherit` copies the parent color and gradient. Multiple layers, `url()` backgrounds, repeating/radial/conic gradients, corner directions, color hints, length-valued or multi-position stops, interpolation color-space syntax, and the rest of the background shorthand are unsupported. See [`docs/gradient-research.md`](docs/gradient-research.md), [`examples/gradients.html`](examples/gradients.html), and the [CSS Images Level 3 specification](https://www.w3.org/TR/css-images-3/#linear-gradients).

## CSS distributed alignment

The existing Flex/Grid `justify-content` and `align-content` subsets now include `space-evenly`, distributing positive free space equally before, between, and after items or tracks; authored `gap` remains additional space between subjects. With no positive free space, the implementation uses safe start alignment. Other Box Alignment modes, baseline alignment, `safe`/`unsafe` syntax, and full sizing behavior remain outside the subset. See [`docs/space-evenly-research.md`](docs/space-evenly-research.md) and [`examples/space-evenly.html`](examples/space-evenly.html).

## CSS opacity

`opacity` supports finite numbers and percentages, clamped to `[0, 1]`, plus `initial`, `inherit`, and `unset`. It is non-inherited; partially opaque elements render their descendants as a group and are composited once, so overlapping children are faded together. Opacity does not change layout or hit-testing. Each active opacity group currently uses a framebuffer-sized temporary, so deep nesting increases paint-time memory and work. Animations, filters, blend modes, positioned stacking contexts, and full CSS painting order are not implemented. See [`docs/opacity-research.md`](docs/opacity-research.md) and [`examples/opacity.html`](examples/opacity.html).

## CSS object-fit

`object-fit` supports `fill`, `contain`, `cover`, `none`, and `scale-down` for decoded raster `<img>` content. The non-inherited `object-position` property defaults to `50% 50%` and supports one- or two-value combinations of `left`/`right`/`top`/`bottom`/`center`, percentages, and simple `px`/`em`/`rem` lengths, plus `initial`, `inherit`, and `unset`. Percentages offset the fitted object through the available space; lengths offset it from the content-box origin. Layout sizing is unchanged, uncovered areas reveal the element background, and positioned content remains clipped to the content box. Three/four-value edge-offset forms, `calc()`, video/SVG objects, and higher-quality interpolation are not supported; images use nearest-neighbor sampling. See [`docs/object-fit-research.md`](docs/object-fit-research.md) and [`examples/object-fit.html`](examples/object-fit.html).

## CSS visibility

`visibility` supports `visible`, `hidden`, `collapse`, and the inherited/global values `inherit`, `unset`, and `initial`. Hidden boxes retain their layout space but do not paint, receive pointer hits, or take keyboard focus; descendants may explicitly restore `visible`. `collapse` is currently hidden-like for every box, so table-row/column and flex-item space removal is not implemented. See [`docs/visibility-research.md`](docs/visibility-research.md) and [`examples/visibility.html`](examples/visibility.html).

## CSS pointer events

`pointer-events` supports the HTML-relevant inherited values `auto` and `none`, plus `initial`, `inherit`, and `unset`. `none` removes the element itself from pointer hit testing so content underneath can receive the hit; descendants may restore targeting with `auto`, while keyboard Tab focus remains unchanged. Link, control, and label hit testing use this subset. SVG-specific values, visual painting changes, and pointer-event APIs beyond Kiln's bounded interaction model are not implemented. See [`docs/pointer-events-research.md`](docs/pointer-events-research.md) and [`examples/pointer-events.html`](examples/pointer-events.html).

## HTML keyboard link navigation

Tab and Shift+Tab cycle through rendered links with `href`, enabled native controls, and visible generic elements with an explicit zero or positive integer `tabindex`, starting with the first or last target when focus is on the page. Positive values sort numerically before zero/default targets, with equal values retaining tree order. Clicking a visible generic zero/positive target can move focus to it. Focused targets receive a visible blue outline. Enter activates a focused link through the bounded click-event path, respecting `preventDefault()` and same-page fragment scrolling; generic elements have no new Enter activation behavior. Valid negative `tabindex` integers exclude supported links and controls from sequential navigation without changing their mouse hit testing. Supported focus-state changes update the current focused element, which can match bare `:focus`; programmatic focus and full platform focus conventions remain unsupported. See [`docs/keyboard-links-research.md`](docs/keyboard-links-research.md), [`examples/keyboard-links.html`](examples/keyboard-links.html), and [`examples/keyboard-tabindex.html`](examples/keyboard-tabindex.html).

## Browser keyboard shortcuts

`Ctrl+L`, `Alt+D`, or `F6` focuses the address field; `F5` or `Ctrl+R` reloads; and `Alt+Left` / `Alt+Right` traverses navigation history. These shortcuts are handled before page-focused key input, so a focused link or control does not consume them. Address focus does not select the existing text. A focused Rust unit test covers the mappings; the [shortcut research note](docs/browser-shortcuts-research.md) links Chrome and Firefox references.

## CSS type-relative selectors

`:first-of-type`, `:last-of-type`, and `:only-of-type` match by tag among element siblings. `:nth-child(An+B)` and `:nth-last-child(An+B)` count all element siblings from the beginning or end; `:nth-of-type(An+B)` and `:nth-last-of-type(An+B)` count same-tag siblings in either direction. `:nth-child()` and `:nth-last-child()` also accept a bounded `of <selector-list>` filter, which filters siblings before formula counting. Filter lists allow up to eight supported compound selectors and 1 KiB of source; combinators and `of` clauses on the type-relative variants are unsupported. Text and comments do not affect indexes. The bounded formula parser accepts `odd`, `even`, and finite integer formulas, including negative steps. Namespaces and XML type distinctions are not supported. See [`docs/type-relative-selectors-research.md`](docs/type-relative-selectors-research.md), [`docs/reverse-structural-selectors-research.md`](docs/reverse-structural-selectors-research.md), [`docs/nth-child-filter-research.md`](docs/nth-child-filter-research.md), and [`docs/compatibility-followups-research.md`](docs/compatibility-followups-research.md).

## CSS document-root `:scope`

In document-level stylesheets, `:scope` matches the document element just like `:root`. Document query APIs use the document element as their scope; `Element.querySelector()` and `Element.querySelectorAll()` use the receiver. `@scope`, shadow roots, document fragments, and dynamic scope changes are not implemented. See [`docs/scope-selector-research.md`](docs/scope-selector-research.md) and [`examples/scope-selector.html`](examples/scope-selector.html).

## Bounded `document.querySelectorAll()`

`document.querySelectorAll()` returns matches in document order as a static JavaScript `Array`, supporting indexed access, `length`, iteration, and `forEach()`. It is not a `NodeList` and does not implement `item()` or `instanceof NodeList`. Kiln caps selector input at 4 KiB, comma groups at 64, traversal at 10,000 DOM nodes, matcher attempts at 20,000, results at 4,096, and matching at 100,000 estimated work units per call shared across candidates and selector groups. Invalid, unsupported, or over-budget `querySelectorAll()` calls return an empty array rather than partial results; `querySelector()` returns JavaScript `null` when no result is found or its budget is exhausted. Template contents remain unsupported. See [`docs/query-selector-all-research.md`](docs/query-selector-all-research.md) and [`examples/query-selector-all.html`](examples/query-selector-all.html).

## Element-scoped selector queries

`Element.querySelector()` returns the first matching descendant, and `Element.querySelectorAll()` returns a static Array of matching descendants in tree order. Matching can use an ancestor outside the receiver; `:scope` refers to the receiver when you need to constrain the selector path. These methods share the bounded selector parser and one 100,000-unit estimated matching-work budget per call across all candidates and selector groups; exhaustion returns `null` or an empty array, never partial results. See [`docs/element-query-research.md`](docs/element-query-research.md) for the browser behavior and [`docs/query-selector-all-research.md`](docs/query-selector-all-research.md) for the Array-vs-NodeList boundary.

## Element matching and ancestor search

`Element.matches()` tests the receiver itself, and `Element.closest()` searches that element then its inclusive ancestors nearest-first. Both use the receiver as `:scope`; `closest()` retains that original scope while checking ancestors. An absent match from `closest()` is JavaScript `null`. Unsupported, invalid, or over-budget selectors fail closed (`false` for `matches()`, `null` for `closest()`) rather than throwing; the shared 4 KiB selector, 64-group, 10,000-node, 20,000-attempt, and 100,000 estimated matching-work-unit bounds apply per call. See [`docs/element-query-research.md`](docs/element-query-research.md).

## Element attributes and reflected properties

`Element.getAttribute()` returns JavaScript `null` when an attribute is absent; `hasAttribute()` distinguishes absent attributes from present empty values, and `removeAttribute()` removes a name without error when it is already absent. `setAttribute()` and the bounded attribute methods work with Kiln's case-insensitive HTML attribute-name lookup. The `id` and `className` properties reflect their corresponding attributes; changing them immediately affects supported selector matching. Repeated DOM lookups reuse the same JavaScript Element wrapper from a page-local cache capped at 10,000 entries. Namespace-aware attributes, mutation observers, SVG `className`, and document-wide duplicate-ID enforcement remain unsupported. See [`docs/element-attribute-research.md`](docs/element-attribute-research.md).

## CSS logical selector functions

`:not()` supports one compound selector and matches when the candidate does not match it. `:is()` and `:where()` accept forgiving comma-separated lists of supported compound selectors, discard unsupported alternatives, and match any surviving entry; an empty list matches nothing. Specificity is taken from the `:not()` argument, the most specific surviving `:is()` argument, or zero for `:where()`. Nested functional selectors are parsed with balanced parentheses, brackets, and quoted attribute values, with nesting capped at 32 levels. Combinators, pseudo-elements, `of <selector>`, and unsupported pseudo-classes are not implemented inside these arguments. This is a bounded subset, not full Selectors Level 4 support. See [`docs/negation-selector-research.md`](docs/negation-selector-research.md) and [`docs/logical-selector-research.md`](docs/logical-selector-research.md).

## CSS relational selector `:has()`

`:has()` evaluates supported relative selectors from the candidate element: an implicit descendant, direct child (`>`), next element sibling (`+`), or later element sibling (`~`). Each comma alternative must be one supported compound selector; specificity uses the most specific alternative. Arguments are capped at 1 KiB and eight alternatives, selectors at four `:has()` pseudos, and each match at 256 inspected DOM nodes across alternatives. Exhausted searches fail closed. Chained combinators, nested `:has()`, pseudo-elements, `:empty`, and structural child/type/nth pseudo-classes inside arguments are rejected to keep matching bounded. Aside from the supported focus-state changes described under HTML keyboard link navigation, styles are computed once after page-load scripts; other dynamic state changes do not trigger style invalidation. See [`docs/has-selector-research.md`](docs/has-selector-research.md) and [`examples/has-selector.html`](examples/has-selector.html).

## CSS hyperlink selectors

`:link` and `:any-link` match HTML `a[href]` and `area[href]` elements, including an empty-but-present `href`. Kiln has no visited-history model, so supported hyperlinks are treated as unvisited; `:visited`, SVG links, and other link relationships are not implemented. See [`docs/link-selector-research.md`](docs/link-selector-research.md).

## CSS form-state selectors

`:required` and `:optional` match eligible `input`, `select`, and `textarea` elements. `:enabled` and `:disabled` use each supported control's own `disabled` attribute. `:checked` follows checked/selected attributes, while `:default` marks checked checkbox/radio defaults, selected options, and the first submit button per form in tree order (including an external `form=` control). `:valid` and `:invalid` cover the implemented required, email/URL, and finite-number checks; `:in-range` and `:out-of-range` apply to enabled, non-readonly number inputs with a finite value and at least one valid finite `min`/`max` bound, using inclusive comparisons. Step mismatch and full HTML constraint validation are not implemented. Disabled fieldset propagation, option/optgroup enabled states, custom controls, and live checkedness/selectedness updates are also outside this static subset. See [`docs/form-state-selector-research.md`](docs/form-state-selector-research.md), [`examples/default-selector.html`](examples/default-selector.html), and [`examples/form-validity.html`](examples/form-validity.html).

## HTTP subresource response statuses

Kiln retains the final HTTP status for fetched resources. External stylesheets are inserted only for 2xx responses, so missing or failed CSS URLs do not consume the six-successful-sheet cap; external classic scripts with non-2xx status are rejected before execution, even when served with a JavaScript MIME type. Image decoding instead follows the response body and signature, so valid PNG bytes returned with HTTP 404 can still display while invalid bytes remain unavailable. Focused tests cover these status-specific paths. See [`docs/resource-loading-research.md`](docs/resource-loading-research.md).

## Latest verification

At 01:04 AEDT on 2026-12-17, after the 01:00 frozen cap-17 sweep completed, the current shared source—including bare `:focus`, the JavaScript `self` alias, and the README focus updates—passed `cargo fmt --all -- --check`, all 318 offline Rust tests, `cargo clippy --offline --all-targets --locked` (successful, with warnings), and locked offline debug and release builds. All 38 README-listed static `--check` fixtures passed against both debug and release executables. The frozen sweep reported 183 strict compatibility passes, a passing Rust unit suite, 3 expected compatibility gaps, 0 unexpected results, and 3 live pages that reached text/layout but were limited by the color-marker assertion. These live checks are bounded smoke probes, not visual-conformance or full-site usability results.

Before the focus and `self` updates, the 00:26 AEDT cap-17 baseline with bounded `colspan` placement and the 32-image page cap also passed formatting, 315 offline Rust tests, Clippy, locked debug and release builds, and all 38 README-linked fixtures in both profiles. A focused script-cap regression runs 18 external scripts, confirms the 17th executes, and confirms the 18th remains skipped. The one-slot increase can admit at most one additional 512 KiB script response; per-script source (512 KiB), aggregate source (4 MiB), QuickJS heap (8 MiB), stack (256 KiB), and interrupt (100 ms per script) limits are unchanged. A back-to-back Node.js headless check changed from 15 actions/2 skipped/16 errors with cap 16 to 16 actions/1 skipped/15 errors with cap 17; one count-limited script is admitted, while the remaining skip and errors are unresolved by this change. At 00:08, source-matched checks for Example.com, Wikipedia, MDN, Python.org, W3C, GNU, and Kernel.org all reached their text/layout checks; Wikipedia reported 24 loaded and 5 unavailable images. A back-to-back Wikipedia cap-24/cap-32 comparison returned 21 loaded/8 unavailable versus 24/5, with both runs reporting 15,515 DOM nodes and a 35,651px page height. Positive table spans are capped at 64 columns, zero or invalid spans use one column, and spanning-cell minimum/preferred width deficits are split evenly over the covered columns; `rowspan` remains unsupported. The image-element cap is 32 while per-image byte/dimension/pixel limits and the 32 MiB encoded and 128 MiB retained-decoded page budgets remain unchanged.


## Selector coverage note


## Selector coverage note


## Selector coverage note

Attribute selectors cover presence, exact, whitespace-token, hyphen-prefix, prefix, suffix, and substring matching, including the `i`/`s` case flags and HTML's default value-case rules. Bare `:focus` matches the current focused element after supported focus-state changes. `:not()` supports one compound argument; `:is()` and `:where()` use forgiving lists of supported compound selectors. Selector namespaces, complex functional arguments, pseudo-elements, and other interactive pseudo-classes remain outside the subset. See [attribute-selector research](docs/attribute-selector-research.md), [negation-selector research](docs/negation-selector-research.md), and [logical-selector research](docs/logical-selector-research.md).


## CSS relative positioning

The CSS positioning subset supports `position: static|relative`, physical `top`/`right`/`bottom`/`left` insets, and the one-to-four-value `inset` shorthand. Signed `px`, `em`, `rem`, unitless zero, and percentage offsets are accepted, along with `auto` and CSS-wide `initial`, `inherit`, and `unset`. Relative offsets move the box and its rendered subtree after normal flow, so following siblings keep their unshifted positions and page height remains unchanged. Conflicting horizontal offsets follow the default LTR rule. Absolute, fixed, and sticky positioning, logical insets, RTL/writing-mode handling, complete inline-fragment positioning, stacking contexts/`z-index`, and exact containing-block edge cases remain unsupported. See [`docs/relative-positioning-research.md`](docs/relative-positioning-research.md) and run `cargo run -- --check examples/relative-position.html` for the local fixture.


## HTML disabled fieldsets

A disabled `<fieldset>` now propagates disabled state to supported descendant controls, except descendants of its first `<legend>` child. This state drives CSS `:enabled`/`:disabled`, native-control focus and activation, form submission, validation, and default submitter selection; nested disabled fieldsets are checked independently. The broader HTML disabledness model, including complete option/optgroup handling, is not implemented. See [`docs/disabled-fieldset-research.md`](docs/disabled-fieldset-research.md).


## JavaScript URL support

The page context includes a bounded `URL`/`URLSearchParams` slice with relative resolution, URL component access, live query-parameter synchronization, iteration, and common query operations. Each URL/query string is capped at 64 KiB and each parameter list at 16,384 entries. See [`docs/url-api-research.md`](docs/url-api-research.md) for the implemented surface, standards references, and smoke-test boundaries.


## CSS custom properties

Kiln supports bounded `--*` custom properties with case-sensitive cascade, inheritance, nested `var()` fallbacks, cycle invalidation, and substitution in supported shorthands. See [`docs/custom-properties-research.md`](docs/custom-properties-research.md) for limits and standards references, and run `cargo run -- --check examples/custom-properties.html` for a local example. Registered `@property`, CSSOM mutation, and full CSS Syntax conformance remain unsupported.


## DOM and live-site compatibility follow-up

`document` and element objects expose bounded `getElementsByClassName()` and `getElementsByTagName()` descendant lookups. They return static JavaScript arrays with indexed access and `length`, not live `HTMLCollection`s. A page-global `console` provides common callable methods as no-ops; it does not display or retain messages. See [`docs/dom-collections-research.md`](docs/dom-collections-research.md) for the implemented subset and limits.

Element, document, and window listener registration accepts bounded event-name strings such as `load`, `scroll`, and `focus`, matching the general `EventTarget` registration model. This does not add new dispatch behavior; Kiln still dispatches only its existing bounded interaction and lifecycle events. See [`docs/compatibility-followups-research.md`](docs/compatibility-followups-research.md).

`--check-site` rejects non-2xx HTTP responses and the known DuckDuckGo human-verification challenge by inspecting decoded response source before parsing. For `html.duckduckgo.com/html`, it also requires actual DuckDuckGo result links rather than accepting any rendered interstitial. Other sites receive a bounded text/layout smoke check, not proof of full site or interaction compatibility. See [`docs/compatibility-followups-research.md`](docs/compatibility-followups-research.md) for the live audit and current boundaries.


## JavaScript page location

The script context exposes a frozen, read-only current-page `location` snapshot through the global scope, `window`, and `document`, using the final document URL rather than `<base href>`. It includes the common URL components and `toString()`, but no navigation, reload, or mutable setters. See [`docs/location-api-research.md`](docs/location-api-research.md).


## Viewport scroll-event slice

When the viewport's vertical offset changes, Kiln dispatches one non-cancelable generic `scroll` event targeted at `document`; it bubbles to `window`, where listeners receive the same event during the bubble phase. `window.scrollY` and `window.pageYOffset` expose the current bounded vertical offset. This slice does not cover element scroll events or the full Event/EventTarget API (including capture and `once`/`passive`/`signal` options or a native `Event` constructor). It reuses the existing 256-listener cap and 100 ms event-script timeout. The bubbling behavior follows [CSSOM View](https://www.w3.org/TR/cssom-view-1/) and the event-listener model in the [DOM Standard](https://dom.spec.whatwg.org/).
