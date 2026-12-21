# Research: viewport media-query ranges

## What the standard defines

[Media Queries Level 4 §2.4.3](https://www.w3.org/TR/mediaqueries-4/#mq-range-context) allows numeric range features such as `width` to use mathematical comparison operators. For example, `(width >= 700px)` is inclusive, `(700px < width <= 1000px)` is exclusive at the lower edge and inclusive at the upper edge, and `(600px < width)` is a reversed-operand comparison. §2.4.4 specifies that `(min-width: 600px)` is equivalent to `(width >= 600px)` and `(max-width: 40em)` to `(width <= 40em)`. Negative range values remain meaningful rather than being rejected as malformed.

## Kiln's implementation

Kiln supports the `width` feature with `<`, `<=`, `=`, `>=`, and `>` comparisons, including reversed operands and one chained range. Supported threshold units are `px`, `em`, and `rem`, with `em`/`rem` evaluated using the current 16px initial-size assumption; negative values are accepted in range expressions. Queries can combine the existing `all`/`screen` media types and width conditions using top-level `and`, comma-separated alternatives, and a leading `not` modifier. The legacy `min-width`, `max-width`, and equality-style `(width: ...)` forms remain available.

This is intentionally a width-only subset. Height, orientation, resolution, print rendering, Media Queries `or`, boolean media features, escaped or malformed token edge cases, and recomputation after viewport resize are not implemented. Unsupported conditions evaluate false (and can therefore affect a negated query, as media-query logic requires).

## Regression coverage

The CSS tests cover inclusive and exclusive edges, reversed operands, chained bounds, conjunctions, comma alternatives, negation, negative values, unsupported features, and cascade behavior at exact breakpoints. These tests verify Kiln's stated subset; they are not a Web Platform Tests conformance result.

## References

- [Media Queries Level 4: Evaluating Media Features in a Range Context](https://www.w3.org/TR/mediaqueries-4/#mq-range-context)
- [Media Queries Level 4: Using “min-” and “max-” Prefixes On Range Features](https://www.w3.org/TR/mediaqueries-4/#mq-min-max)
