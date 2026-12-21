# CSS `text-indent`

Kiln supports inherited first-line indentation for ordinary block containers. The supported values are finite signed `px`, `em`, and `rem` lengths, percentages resolved against the block's own content width, and the CSS-wide keywords `initial`, `inherit`, and `unset`. The indent applies to the first inline line in the block; soft-wrapped continuation lines and lines following `<br>` start at the normal inline edge. An empty indent does not add a phantom line before a block child.

The implementation follows the value and inheritance model in [CSS Text Module Level 3, §8.1](https://www.w3.org/TR/css-text-3/#text-indent-property): `text-indent` is inherited, applies to block containers, accepts lengths and percentages, and normally affects only the first formatted line. Percentage values use the block container's own inline size.

The supported subset deliberately excludes `hanging` and `each-line`, `calc()` and other functions, unsupported length units, vertical writing modes, and some complex first-formatted-line/anonymous-block edge cases. Exact bidi and line-box behavior remain outside the renderer's current layout model. The [`examples/text-indent.html`](../examples/text-indent.html) fixture and CSS/layout tests cover the implemented behavior.
