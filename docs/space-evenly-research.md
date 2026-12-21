# CSS `space-evenly` research

[CSS Box Alignment Level 3 §4.3](https://www.w3.org/TR/css-align-3/#distribution-values) defines `space-evenly` for `justify-content` and `align-content`. It distributes the available positive free space into equal slots: one before the first alignment subject, one between each adjacent pair, and one after the last. With `n` subjects and free space `F`, each slot is `F / (n + 1)`; any authored `gap` remains additional space between subjects. The default fallback is `safe center`; when there is no distributable free space, start alignment avoids overflowing content at the start edge.

MDN’s [`justify-content` reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/justify-content) confirms that the start edge, inter-item gaps, and end edge use the same spacing.

## Implemented Kiln subset

Kiln adds `space-evenly` to its existing bounded `justify-content` and `align-content` support. The values distribute positive free space in Flex and Grid axes where those existing properties already apply; when space is not available, the implementation uses safe start alignment. This does not add other Box Alignment values, baseline alignment, `safe`/`unsafe` syntax, or a broader Grid sizing model. Regression tests cover CSS parsing and computed values, Flex item placement, wrapped Flex line placement, and Grid track offsets.
