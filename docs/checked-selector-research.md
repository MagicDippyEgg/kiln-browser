# `:checked` selector research

[Selectors Level 4's input-state section](https://www.w3.org/TR/selectors-4/#checked) defines `:checked` for checked radio/checkbox inputs and selected options. The [WHATWG HTML Standard](https://html.spec.whatwg.org/multipage/semantics-other.html#selector-checked) specifies that the pseudo-class matches checked input states and options whose selectedness is true. [MDN's `:checked` reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:checked) describes the same categories.

Kiln matches checkbox/radio `input` elements with a `checked` attribute and now also matches `option` elements with a `selected` attribute. This is an initial-markup subset: it does not model an option's implicit default selectedness when no `selected` attribute is present, or update selector matching after script/user interaction changes live checkedness or selectedness. The rendered option-list model is also limited.
