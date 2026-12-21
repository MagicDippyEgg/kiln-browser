# Wikipedia rendering research

## Current public page sources

- Homepage: https://www.wikipedia.org/
- English Main Page: https://en.wikipedia.org/wiki/Main_Page
- English article stylesheets (linked by the Main Page response): `/w/load.php?lang=en&modules=ext.readingLists.bookmark.icons%2Cstyles%7Cext.uls.interlanguage%7Cext.visualEditor.desktopArticleTarget.noscript%7Cext.wikimediamessages.styles%7Cmediawiki.skins.legacy%7Cskins.vector.icons%2Cstyles%7Cskins.vector.search.codex.styles%7Cwikibase.client.init&only=styles&skin=vector-2022` and `/w/load.php?lang=en&modules=site.styles&only=styles&skin=vector-2022` on `https://en.wikipedia.org`.

## Homepage layout facts

The live homepage styles `.central-featured` as `position:relative`, centered, about `54.6rem` wide and `32.5rem` high. Its ten `.central-featured-lang` children use `position:absolute`, `width:15.6rem`, with explicit `top` and left/right offsets; a mobile `@media (max-width:480px)` rule changes them to relative, floated, one-third-width blocks. The wordmark uses a 270px centered box and a serif stack (`Linux Libertine, Hoefler Text, Georgia, Times New Roman, Times, serif`); `.localized-slogan` also requests the serif generic.

## Baseline observations from the current Kiln build

The browser's home-page screenshot shows language links stacked instead of positioned, some CJK labels as missing-glyph boxes, and the English slogan wrapping its final letter. The English Main Page smoke check returns 4,043 DOM nodes and a 20,319px layout height; the initial screen is mostly empty, while the article body appears after extensive scrolling. Article prose also loses spaces at some inline/anchor boundaries. These are Kiln renderer defects rather than evidence that Wikipedia is unreachable.
