# CSS visibility support

CSS Display Level 3 defines `visibility` as inherited, with an initial value of `visible`. A `hidden` box is not rendered but continues to affect layout; descendants can opt back in with `visibility: visible`. The `collapse` value has special space-removing behavior for table rows/columns and flex items, and is otherwise hidden-like.

Kiln supports `visible`, `hidden`, and `collapse`, plus the inherited/global values `inherit`, `unset`, and `initial`. Hidden boxes retain their layout geometry but do not paint or receive pointer hits or keyboard focus. A descendant whose computed value is `visible` can still paint and receive interaction. In this first subset, `collapse` is hidden-like for all elements: table-row/column and flex-item space removal is not implemented. Accessibility-tree exposure and dynamic style changes are also outside the current browser prototype.

The local [`visibility.html`](../examples/visibility.html) fixture demonstrates retained space, hidden links/controls, and an explicitly visible descendant. CSS cascade, layout, painter, and interaction tests cover inheritance, global values, retained geometry, painting, pointer targets, labels, and tab focus.

## Sources

- [CSS Display Module Level 3, §4 “Invisibility: the visibility property”](https://www.w3.org/TR/css-display-3/#visibility) defines the initial/inherited values, retained layout for invisible boxes, and visible descendant override.
- [MDN: `visibility`](https://developer.mozilla.org/en-US/docs/Web/CSS/visibility) summarizes hidden behavior and the table/flex-specific meaning of `collapse`.
