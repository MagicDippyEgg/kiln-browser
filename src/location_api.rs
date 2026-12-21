//! A bounded `location` view with captured top-level navigation requests.
//!
//! The JavaScript facade exposes the current URL and lets scripts request a new HTTP(S) location.
//! The browser host validates and performs the request after the current script turn completes.

use rquickjs::{Ctx, Result as JsResult};

/// Install one page-scoped location object backed by the page's initial absolute URL.
pub(crate) fn install<'js>(ctx: &Ctx<'js>, initial_url: &str) -> JsResult<()> {
    let globals = ctx.globals();
    globals.set("__kilnInitialLocationHref", initial_url)?;
    ctx.eval::<(), _>(
        r#"
        (function() {
          const url = new URL(globalThis.__kilnInitialLocationHref, undefined);
          delete globalThis.__kilnInitialLocationHref;
          let requestedNavigation = null;

          function requestNavigation(value) {
            const target = new URL(String(value), url.href);
            if (target.protocol !== "http:" && target.protocol !== "https:") {
              throw new TypeError("Kiln only supports HTTP(S) navigation");
            }
            requestedNavigation = target.href;
          }

          const locationObject = {};
          for (const property of [
            "origin", "protocol", "host", "hostname", "port",
            "pathname", "search", "hash"
          ]) {
            Object.defineProperty(locationObject, property, {
              configurable: false,
              enumerable: true,
              get: function() { return url[property]; }
            });
          }
          Object.defineProperty(locationObject, "href", {
            configurable: false,
            enumerable: true,
            get: function() { return url.href; },
            set: requestNavigation
          });
          Object.defineProperties(locationObject, {
            assign: {configurable: false, enumerable: false, value: requestNavigation},
            replace: {configurable: false, enumerable: false, value: requestNavigation},
            reload: {
              configurable: false,
              enumerable: false,
              value: function() { requestNavigation(url.href); }
            },
            toString: {
              configurable: false,
              enumerable: false,
              value: function() { return url.href; }
            }
          });
          Object.freeze(locationObject);

          Object.defineProperty(globalThis, "location", {
            configurable: false,
            enumerable: true,
            get: function() { return locationObject; },
            set: requestNavigation
          });
          Object.defineProperty(globalThis, "__kilnHasNavigationRequest", {
            configurable: false,
            value: function() { return requestedNavigation !== null; }
          });
          Object.defineProperty(globalThis, "__kilnTakeNavigationRequest", {
            configurable: false,
            value: function() {
              const requested = requestedNavigation;
              requestedNavigation = null;
              return requested;
            }
          });
        })();
        "#,
    )?;
    Ok(())
}
