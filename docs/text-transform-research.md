# Text-transform subset

The [W3C CSS Text Module Level 3](https://www.w3.org/TR/css-text-3/#text-transform-property) defines `text-transform` as an inherited text property whose initial value is `none`. `uppercase` and `lowercase` transform all letters for presentation only; the underlying DOM text remains unchanged. The standard requires full Unicode case mappings, including conditional and language-specific rules when the content language is known. It also defines `capitalize`, but word-boundary handling is UA-dependent and Unicode text segmentation is suggested.

MDN's [text-transform reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/text-transform) documents common values and examples of language-sensitive differences such as Turkish dotted/dotless I, Greek final sigma, German sharp S, and Dutch IJ.

A practical Kiln subset can support `none`, `uppercase`, `lowercase`, and a clearly bounded `capitalize` approximation using Rust's Unicode character mappings and alphanumeric word boundaries. Local regression tests should verify rendered layout text changes while DOM `textContent` remains unchanged. Language-specific mappings, contextual Unicode casing, full Unicode word segmentation for capitalization, `full-width`, `full-size-kana`, and other advanced values remain outside the subset.
