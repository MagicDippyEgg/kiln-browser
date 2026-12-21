# CSS opacity research

## What the standards specify

[CSS Color Level 4 §3.3](https://www.w3.org/TR/css-color-4/#transparency) defines `opacity` with an initial value of `1`, applies it to all elements, and marks it non-inherited. Its value is a number or percentage, and its computed value is clamped to `[0, 1]`. Rendering is conceptually performed into an offscreen image containing the element and its descendants, then composited with the chosen opacity. This means a parent’s opacity must affect overlapping descendants as one group rather than fading each primitive independently.

[Compositing and Blending Level 1 §8](https://www.w3.org/TR/compositing-1/#groups) describes compositing groups: render their contents together, then composite the resulting group onto the backdrop. Opacity also does not change layout geometry or hit-testing.

## Kiln’s supported subset

Kiln accepts finite unitless numbers and percentages, clamps the computed value to `[0, 1]`, and supports `initial`, `inherit`, and `unset`. Opacity is non-inherited in computed styles. During painting, an element with partial opacity renders into a copy of the current RGB framebuffer; the rendered group is then blended back once. Because the copy begins with the existing backdrop, this preserves ordinary source-over overlap and translucent-color behavior in the painter’s current model. Nested opacity groups compose in order.

The example fixture [`examples/opacity.html`](../examples/opacity.html) demonstrates a translucent container, nested opacity, and zero opacity. Focused cascade and pixel tests cover clamping, inheritance resets, overlap, and nested group composition.

This is bounded to the existing paint tree and normal source-over compositing. Animations, filters, blend modes, positioned stacking contexts, and the full CSS painting-order model are not implemented. Each active opacity group currently needs a framebuffer-sized temporary, so deeply nested or very large opacity groups can increase paint-time memory and work.
