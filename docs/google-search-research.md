# Google Search compatibility research

## Current behavior

Google's [Search Help community thread](https://support.google.com/websearch/thread/318978583/google-search-does-not-work-without-javascript-enabled?hl=en) records that Search began redirecting non-JavaScript browsers to a “Turn on JavaScript to keep searching” page in January 2025. The thread's suggested Lynx user-agent workaround is dated; a current live request from Kiln's user-agent returned a JavaScript recovery page, while Lynx, w3m, and ELinks user agents returned an “Update your browser” notice without search results.

Google's current [browser-upgrade guidance](https://support.google.com/websearch/answer/16515119?hl=en) says Search works best in a supported, up-to-date browser and links to Chrome, Firefox, Edge, Safari, and Opera. It does not document a no-JavaScript results endpoint.

## Live response checks (19 December 2026)

A direct request to [`https://www.google.com/search?q=hello`](https://www.google.com/search?q=hello) using Kiln's outgoing `KilnBrowser/0.1` user-agent returned HTTP 200 and a page titled “Google Search,” but its HTML was a JavaScript recovery/bootstrap page, not results. The page has no result links or result cards and contains a “If you're having trouble accessing Google Search” message. `gbv=1`, `udm=14`, `output=rss`, Chrome 131, and Firefox 128 user-agent variants all produced the same recovery response in this environment.

Using the Lynx user-agent published in the support-thread discussion now returns a 2.4 KB page titled “hello - Google Search” that says “Your browser isn't supported any more. To continue your search, upgrade to a recent version.” It contains a help link but no results. This does not provide a viable fallback for Kiln.

Google's current [Search page](https://www.google.com/search?q=hello) can return actual results when loaded by a full modern browser/runtime, but that response is not available in the HTML response served to Kiln. The current Kiln release therefore still fails `--check-site https://www.google.com/search?q=hello` with “page text did not reach the layout tree.”

## Live check with rebuilt Kiln release (20 December 2026, AEST)

The rebuilt optimized binary, which includes the new cookie transport/script access, Promise-job draining, and captured JavaScript location navigation, requested the same real Google Search URL. Google returned HTTP 429 with a verification page stating that its systems detected unusual traffic and containing a CAPTCHA form. No search results were returned, so this run does not establish whether the browser changes are sufficient for a normal Google results page; the observed blocker is Google’s network verification response. The check command now includes a bounded response-text excerpt for non-success HTTP responses to make this distinction visible.

## Engineering implication

Do not treat HTTP 200 as proof that a search succeeded, spoof a crawler, or render the recovery message as results. A result-bearing response was not found through the tested no-JavaScript user agents or legacy query parameters. Making the live Google page work in Kiln would require substantially broader modern browser/JavaScript compatibility (and possibly session/cookie behavior), or an explicitly chosen, credentialed Google Search API integration. A Google-specific result parser cannot extract results that are absent from the received response.

## Sources

- [Google Search Help Community: “Google Search does not work without JavaScript enabled”](https://support.google.com/websearch/thread/318978583/google-search-does-not-work-without-javascript-enabled?hl=en)
- [Google Search Help: “Upgrade your browser to use Search”](https://support.google.com/websearch/answer/16515119?hl=en)
- [Google Search query used for the live comparison](https://www.google.com/search?q=hello)
