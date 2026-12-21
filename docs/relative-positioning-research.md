# CSS relative positioning research

The CSS Positioned Layout Level 3 specification defines `top`, `right`, `bottom`, and `left` as physical inset properties. For `position: relative`, these offsets move a box relative to its normal position without resizing it; the shift does not change the placement of other boxes. Negative lengths and percentages are allowed, with percentages based on the containing block's size along the corresponding axis. If both opposing insets are specified, the start-side value controls in the default left-to-right horizontal mode; vertical over-constraint similarly uses the top side.

Sources: [W3C CSS Positioned Layout Level 3 — insets and relative positioning](https://www.w3.org/TR/css-position-3/#insets) and [MDN `position`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/position).

## Kiln's implemented slice

Kiln now supports `position: static|relative`, `top`/`right`/`bottom`/`left`, and the one-to-four-value physical `inset` shorthand. Insets accept `auto`, signed `px`/`em`/`rem` lengths, unitless zero, and signed percentages; `initial`, `inherit`, and `unset` are supported. The layout engine first computes normal flow, then translates relative boxes and their rendered subtrees, preserving sibling positions, the box dimensions, and page-flow height. Horizontal over-constraint follows the default LTR rule.

This implementation is intentionally bounded. It does not support absolute, fixed, or sticky positioning; logical inset properties; `calc()`; RTL/writing-mode-dependent precedence; complete inline-fragment positioning; positioned stacking contexts or `z-index`; or all CSS containing-block edge cases. Percentage bases use the engine's parent-box dimensions, which are an approximation of the specification's containing block.

The regression tests cover offset subtree movement, unchanged normal-flow siblings and page height, signed and percentage inset resolution, end-side offsets, and shorthand/cascade handling. [`examples/relative-position.html`](../examples/relative-position.html) is a runnable local demonstration.
