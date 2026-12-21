# Disabled fieldset research

The [WHATWG HTML `fieldset` definition](https://html.spec.whatwg.org/multipage/form-elements.html#the-fieldset-element) says a disabled fieldset disables its descendant form controls, except controls that are descendants of that fieldset's first `legend` child. The exception is scoped to that one ancestor: nested disabled fieldsets can still disable a control that is exempt from an outer fieldset. The [CSS Selectors Level 4 `:enabled` and `:disabled` states](https://www.w3.org/TR/selectors-4/#enableddisabled) reflect an element's actual enabled/disabled state, not only a local `disabled` attribute.

## Kiln's implemented slice

Kiln now computes effective disabledness for the supported `input`, `button`, `select`, `textarea`, and `fieldset` elements. It honors disabled ancestors and the first-legend exception, including nested fieldsets. The same check is used by CSS `:enabled`/`:disabled`, native-control focus and activation state, form successful-control serialization, validation, and default submitter selection.

This remains a bounded forms model: the fieldset propagation helper covers those supported element types. Kiln does not implement the entire HTML disabledness model, including all option/optgroup and newer form-associated element behaviors. The CSS selector subset also remains static; script changes to attributes are not followed by a full dynamic style/disabledness update in all contexts.

Regression tests cover direct fieldset matching, disabled descendants, descendants nested through wrapper elements, the first-legend exception, later legends, nested disabled fieldsets, and form validation/submission excluding disabled controls while retaining first-legend controls.
