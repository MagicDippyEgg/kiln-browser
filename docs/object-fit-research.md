# CSS object-fit and object-position research

## What the standards specify

[CSS Images Module Level 3 §4.5](https://www.w3.org/TR/css-images-3/#the-object-fit) defines `object-fit` for replaced elements. Its initial value is `fill`, and it is non-inherited. `fill` stretches content to the used content-box size; `contain` preserves aspect ratio while fitting inside; `cover` preserves the ratio while covering the box and cropping overflow; `none` uses the natural object size; and `scale-down` chooses the smaller of `none` and `contain`.

[CSS Images Module Level 3 §4.6](https://www.w3.org/TR/css-images-3/#the-object-position) defines `object-position`. Its initial value is `50% 50%`, it is non-inherited, and percentages refer to the element’s dimensions. Positioning resolves the concrete object size against the content box; uncovered areas show the element background. [MDN’s `object-fit`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/object-fit) and [`object-position`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/object-position) references provide author-facing examples, including keyword, percentage, and length positions.

## Kiln’s supported subset

`object-fit` parses `fill`, `contain`, `cover`, `none`, and `scale-down`, plus `initial`, `inherit`, and `unset`. The paint stage uses a decoded raster image’s intrinsic dimensions to compute its concrete object rectangle inside the already-laid-out content box. `contain` leaves uncovered space showing the element background; `cover` and `none` can crop at the box edges; and `scale-down` never enlarges a smaller source. Layout sizing is unchanged.

`object-position` defaults to centered `50% 50%` and is non-inherited unless explicitly set to `inherit`. Kiln supports one- and two-value forms with `left`, `right`, `top`, `bottom`, and `center`, percentages, simple `px`/`em`/`rem` lengths, and unitless zero. Percentages offset across the remaining space between the content box and fitted object; lengths offset from the content-box origin. Negative and greater-than-100% values may move the object beyond the box, where the existing content-box clip applies. `initial`, `inherit`, and `unset` are supported.

The supported syntax does not include three/four-value edge-offset forms, `calc()`, logical positioning keywords, or CSS-wide `revert`/`revert-layer`. Painting applies to the prototype’s static raster `<img>` path; video, SVG, full replaced-element sizing rules, and higher-quality interpolation remain unsupported. The [`examples/object-fit.html`](../examples/object-fit.html) fixture compares all five fit modes and left/right cover alignment using one local PNG. Cascade tests cover defaults, inheritance, CSS-wide values, percentages, lengths, and invalid declaration recovery; painter tests cover letterboxing, crop selection, non-upscaling, and asymmetric positioning.
