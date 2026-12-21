# Form support: standards notes

## Behaviors guiding this milestone

- A form’s successful controls are serialized in tree order; disabled or unnamed controls are excluded, unchecked checkbox/radio controls are excluded, and only the activated submitter contributes its name/value. See the [HTML form-control infrastructure](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constructing-the-entry-list).
- Listed form-associated controls may use `form="id"` to associate with a form anywhere in the same tree. The first element in tree order with that ID must be a form; an explicit `form` attribute overrides ancestor ownership, even when it finds no form. These controls participate in validation and serialization in document tree order. See the [form-owner reset algorithm](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#reset-the-form-owner).
- Interactive constraint validation precedes the cancelable `submit` event unless `novalidate` or submitter `formnovalidate` is present. See the [form submission algorithm](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-submission-algorithm) and [constraint validation](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#the-constraint-validation-api).
- A label’s `for` points to its first matching labelable element; without `for`, it labels the first labelable descendant. Label activation should reuse the control’s existing click/default-action path to avoid double toggles or submissions. See the [label element](https://html.spec.whatwg.org/multipage/forms.html#the-label-element).
- Select submission uses selected options, option `value` or fallback text, and excludes disabled options/disabled optgroups. Multiple select entries are serialized in option order. See the [select](https://html.spec.whatwg.org/multipage/form-elements.html#the-select-element) and [option](https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element) definitions.
- A textarea’s initial value comes from its text content; its edited value is live control state. Newlines are normalized for submission. See the [textarea element](https://html.spec.whatwg.org/multipage/form-elements.html#the-textarea-element).
- URL-encoded POST keeps the action query and sends fields in the body; it is distinct from GET’s query replacement. See [URL-encoded form data](https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#url-encoded-form-data).

## Initial compatibility and safety boundaries

Kiln implements only a bounded subset: ancestor and explicit `form=` ownership, single-select keyboard changes, bounded textarea editing, `required` plus basic email/URL checks, and same-origin URL-encoded POST. The [Fetch redirect algorithm](https://fetch.spec.whatwg.org/#http-redirect-fetch) switches POST to GET for 301/302 and non-GET/HEAD methods to GET for 303; 307/308 preserve the method and body. Kiln follows the first three as GET transitions and deliberately rejects 307/308 instead of replaying form data, a conservative prototype policy rather than full redirect conformance. Multipart/file submission, cookies, credentials, full validation APIs, and process/site isolation remain absent. These constraints are important because a form POST can transmit user-entered data and mutate a remote service.

## Focused test references

- [Label behavior in WPT](https://github.com/web-platform-tests/wpt/tree/master/html/semantics/forms/the-label-element)
- [Select behavior in WPT](https://github.com/web-platform-tests/wpt/tree/master/html/semantics/forms/the-select-element)
- [Validation behavior in WPT](https://github.com/web-platform-tests/wpt/tree/master/html/semantics/forms/constraints)
- [Form submission and encoding in WPT](https://github.com/web-platform-tests/wpt/tree/master/html/semantics/forms/form-submission-0)
