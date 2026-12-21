# Bounded page `location` view

The [HTML Standard's Location interface](https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-location-interface) represents the URL of the associated `Document`; the [URL Standard](https://url.spec.whatwg.org/) defines URL parsing and serialization. Kiln already uses the Rust `url` crate for its bounded JavaScript `URL` implementation.

Kiln exposes one frozen, read-only `location` object through the global scope, `window`, and `document`. It provides `href`, `origin`, `protocol`, `host`, `hostname`, `port`, `pathname`, `search`, and `hash`, plus `toString()` returning `href`. All three aliases reference the same object. The view is initialized from the final document response URL, not the effective `<base href>` used for relative resources.

This slice is intentionally read-only. `assign`, `replace`, `reload`, and URL component setters are absent because Kiln does not currently route script-requested navigation into its page/history loader. Exposing silent no-op navigation or mutable URL fields disconnected from the displayed document would be misleading. The view is a compatibility aid for scripts that inspect the current address; it is not a full browser `Location` implementation.

## Python.org smoke check

On the same latest shared-source snapshot, `cargo run --locked -- --check-site https://www.python.org/` went from 1 JavaScript action and 10 script errors to 2 actions and 9 errors. The errors `TypeError: cannot read property 'search' of undefined` and `ReferenceError: location is not defined` disappeared. The later script then reached `TypeError: Error calling function with 1 argument(s) while 2 where expected` at `eval_script:1:2791`; this is beyond the read-only location view. Eight other DOM/jQuery-related errors remained: undefined `removeChild` and `style` reads, two `TypeError: not a function` errors, two `jQuery is not defined` errors, one unsupported event type conversion, and `$ is not defined`.

The smoke runner passed its text/layout/paint checks both before and after; after the change it reported 2023 DOM nodes, 4 stylesheets, 1 image, 7471px page height, and 464128 visible pixels. This is evidence for this one site check only, not broad site compatibility. `cargo test --locked` on the rebased copy passed all 343 tests, including the new location regression; `rustfmt --edition 2021 --check src/main.rs src/script.rs src/location_api.rs` passed.
