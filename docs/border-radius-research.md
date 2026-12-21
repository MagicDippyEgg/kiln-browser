# Research: CSS border-radius

## What the standard defines

[CSS Backgrounds and Borders Level 3 §4.1](https://www.w3.org/TR/css-backgrounds-3/#border-radius) defines the shorthand as one to four nonnegative length/percentage values, optionally followed by `/` and a second one-to-four-value list. The first list sets horizontal radii; the second sets vertical radii, or copies the first list when omitted. Each list expands in top-left, top-right, bottom-right, bottom-left order. Horizontal percentages resolve against border-box width and vertical percentages against border-box height. Each physical corner longhand accepts one circular value or a horizontal/vertical pair; the [MDN `border-top-left-radius` reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/border-top-left-radius) confirms that percentages use the corresponding border-box axis and negative values are invalid. §4.3 requires event handling to follow the curved border edge, and §4.5 requires proportionally scaling all corner radii by the smallest ratio needed to prevent adjacent curves overlapping.

## Kiln's implementation target

Kiln accepts one to four nonnegative `px`, `em`, `rem`, or percentage values (with unitless zero), plus an optional slash-separated vertical list. Each of the four physical corner longhands accepts one or two nonnegative supported lengths or percentages. Lengths resolve at the element's computed font size; percentages remain unresolved until painting, then use the final border-box width and height for their respective axes. The ellipse painter clips backgrounds, borders, and replaced-image pixels, and proportionally normalizes overlapping radii. Link, control, and label hit testing follows the rounded border edge using the same percentage-aware geometry. CSS-wide `initial`, `inherit`, and `unset` are handled for the shorthand and longhands. Exact CSS curve antialiasing and rounded overflow clipping remain unsupported.

## Regression coverage

Local tests cover shorthand one-to-four-value expansion on both axes, one/two-value corner longhands, mixed units, invalid and malformed forms, shorthand/longhand source order and `!important`, independent CSS-wide resets/inheritance, invalid-declaration fallback, overlap normalization, elliptical background geometry, replaced-image edge clipping, and rounded link/control hit targets. These tests verify only the documented subset and are not a CSS conformance result.

## References

- [CSS Backgrounds and Borders Level 3 §4.1: Curve Radii](https://www.w3.org/TR/css-backgrounds-3/#border-radius)
- [§4.2: Corner Shaping](https://www.w3.org/TR/css-backgrounds-3/#corner-shaping)
- [§4.3: Corner Clipping](https://www.w3.org/TR/css-backgrounds-3/#corner-clipping)
- [§4.5: Overlapping Curves](https://www.w3.org/TR/css-backgrounds-3/#overlapping-curves)
- [MDN: `border-radius`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/border-radius)
- [MDN: `border-top-left-radius`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/border-top-left-radius)
