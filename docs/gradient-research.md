# CSS linear-gradient research

## What the standards specify

[CSS Images Module Level 3 §3.1](https://www.w3.org/TR/css-images-3/#linear-gradients) defines `linear-gradient()` as an image over a gradient line with at least two color stops. An omitted direction defaults to `to bottom`; `0deg` points up and positive angles rotate clockwise. Cardinal directions map to `to top` = 0°, `to right` = 90°, `to bottom` = 180°, and `to left` = 270°. The gradient line is centered, with its start and end projected from the box corners along lines perpendicular to the gradient direction. Stop fixup first defaults the first and last positions to 0% and 100%, then clamps descending specified positions to the largest earlier specified position, then distributes remaining omitted positions evenly between their neighbors ([CSS Images §3.4.3](https://www.w3.org/TR/css-images-3/#color-stop-fixup)).

Gradient colors interpolate in premultiplied RGBA space ([CSS Images §3.4.2](https://www.w3.org/TR/css-images-3/#coloring-the-gradient-line)). For this subset’s fully specified legacy CSS colors, the interpolation space is gamma-encoded sRGB; [CSS Color Module Level 4](https://www.w3.org/TR/css-color-4/) identifies named, hexadecimal, and complete legacy RGB/HSL colors as sRGB-interpolating values and requires compatibility interpolation in sRGB. MDN also summarizes alpha premultiplication in its [`<gradient>` reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Values/gradient).

## Planned Kiln subset

Kiln’s bounded renderer supports one `linear-gradient()` layer in `background-image` or the supported color/gradient/`none`/CSS-wide forms of the `background` shorthand, with 2–8 supported CSS colors, optional percentage stop positions, omitted-stop distribution, and cardinal directions or angles. The angle subset includes `deg`, `rad`, `grad`, and `turn`. Color stops use alpha-premultiplied sRGB interpolation and the existing rounded-box clip. A gradient shorthand resets the background color to transparent; color-only and `none` shorthands clear the gradient image; and `initial`, `inherit`, or `unset` reset or copy the supported background color/image values.

Multiple background layers, `url()` backgrounds, corner directions, color hints, multi-position stops, length-valued stops, repeating/radial/conic gradients, explicit interpolation color spaces, and full background shorthand parsing remain outside this subset. See the implementation and tests for the final supported behavior.
