# HTML and CSS character encoding support

## Standards behavior that matters

The [WHATWG HTML Standard’s input-byte-stream section](https://html.spec.whatwg.org/multipage/parsing.html#the-input-byte-stream) defines encoding selection for HTML. A byte-order mark (BOM) takes precedence over a transport-layer charset such as `Content-Type: text/html; charset=...`; if neither selects a usable encoding, a bounded prescan can find a `<meta charset>` declaration or the older `http-equiv="Content-Type"` form. The standard encourages scanning the first 1,024 bytes because conforming declarations belong there. Invalid byte sequences must be decoded according to the Encoding Standard.

For stylesheets, [CSS Syntax Level 3](https://www.w3.org/TR/css-syntax-3/#input-byte-stream) uses a protocol-provided encoding label when available, otherwise a strict legacy `@charset "label";` byte sequence at the beginning of the file (within the first 1,024 bytes), then UTF-8 as the fallback. The normal decode algorithm gives a BOM precedence over the selected fallback. [MDN’s `@charset` reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/At-rules/@charset) notes that it is a precise byte sequence, not an ordinary whitespace-tolerant CSS rule.

[encoding_rs](https://docs.rs/encoding_rs/) implements the browser-oriented [Encoding Standard](https://encoding.spec.whatwg.org/), including web-compatible label lookup, BOM-aware decoding, and replacement of malformed input with U+FFFD. In HTML meta declarations, UTF-16 labels are treated as UTF-8.

## What Kiln now does

For complete bounded HTML responses, Kiln applies BOM, supported `Content-Type` charset, a first-1,024-byte HTML meta prescan, then UTF-8. The prescan recognizes direct `charset` and the legacy `http-equiv`/`content` form, ignores comments and common raw-text elements, and maps aliases such as `ISO-8859-1` through the web Encoding Standard. External classic scripts honor response charset metadata or a BOM.

Stylesheets use BOM, supported response charset, an exact leading CSS `@charset` declaration within the first 1,024 bytes, then UTF-8. `text/plain` responses use transport metadata or BOM and remain text rather than treating embedded markup as an encoding declaration.

## Limits

This is bounded decoding of complete resources, not a full incremental HTML parser with encoding restarts. Kiln does not expose a user encoding override, infer a locale-specific default, or sniff XML declarations. Stylesheets do not inherit an encoding from the referring document. Unknown or absent labels fall back to UTF-8.
