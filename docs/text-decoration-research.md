# Text decoration subset

The [W3C CSS Text Decoration Module Level 3](https://www.w3.org/TR/css-text-decor-3/) defines line decorations such as underline, overline, and line-through. `text-decoration-line` defaults to `none` and is not inherited, but decorations propagate through the box tree to relevant in-flow descendants. Underlines can extend across text and intervening whitespace; leading/trailing line spacing and atomic inline content are not decorated.

## Kiln support

Kiln supports `text-decoration` and `text-decoration-line` values `none`, `underline`, `overline`, and `line-through`, including combinations of the three lines. Links are underlined by default. The cascade stores an element's local CSS value separately from a propagated decoration state, so a descendant's `text-decoration: none` does not cancel a line from an ancestor; nested lines are combined. Collapsed spaces inside a decorated text run are retained as layout fragments so the lines can cross those gaps.

The software painter draws one-pixel underline, overline, and line-through strokes after each text fragment, using the text color. Their positions are practical font-size-based approximations rather than font-specific CSS metrics.

## Boundaries

Decoration style/color/thickness controls, skip-ink behavior, decoration of atomic inline content, and Blink are not implemented. The shorthand accepts line names only. Collapsed whitespace across separate adjacent text nodes and inline-box boundaries may still leave gaps, and line placement can vary from a standards browser.
