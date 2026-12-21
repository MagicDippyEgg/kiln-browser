# Research: the `:not()` pseudo-class

[Selectors Level 4 §4.3](https://www.w3.org/TR/selectors-4/#negation-pseudo) defines `:not()` as matching an element not represented by its argument. The current standard accepts a complex-selector list and replaces the pseudo-class's specificity with that of its most specific argument. [MDN's `:not()` reference](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Selectors/:not) documents the same matching and specificity behavior and notes that pseudo-elements are not valid arguments.

Kiln now implements a deliberately narrower subset: one supported compound selector is parsed and matched using the normal simple-selector rules, and its specificity replaces the `:not()` pseudo-class specificity. Balanced parentheses, brackets, quoted attribute values, and nested functional arguments are handled; nested `:not()` is capped at 32 levels. Selector lists, combinators, pseudo-elements, `of <selector>` syntax, and unsupported pseudo-classes are rejected instead of silently changing meaning.

Rust regressions cover compound and nested matching, argument specificity in the cascade, quoted parentheses and commas in attribute values, malformed and unsupported arguments, and the nesting bound. This subset is not full Selectors Level 4 conformance.
