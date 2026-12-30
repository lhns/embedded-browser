# Web APIs from the failure census

Roadmap node `js-missing-web-apis`. Modern sites failed on missing or stubbed web APIs; on the
desktop, BBC News and react.dev showed only their server HTML. This page says what blocked the
most sites, as measured, and what the JS host (`crates/embedded-browser-js`) now has for it.
Everything is generic, so the device and the desktop gain alike.

## Method

- 21 public sites, one load each in the simulator: headless, `--js`, 1280 x 760, with the
  desktop's limits (64 MB page heap, 32 MB JS heap, 10 s script and 3 s callback budgets, 4 MB
  JS stack; 1 s and 512 KB before the hydration fixes below) and
  the desktop's script features (the P4's plus `js-intl`, `js-shadow-dom`, `svg-path`). The
  page gets 5 s after its load, then a probe; 3 s between sites. No log-in, no forms.
- The build has `js-api-census` (measurement only, off on every board, and active only when
  `EB_API_CENSUS` is set, so `--all-features` test runs are unchanged). A proxy at the end of
  each host prototype chain logs every member read there and found nowhere, once per page
  (`api-census: missing Interface.name`), feature tests included. `console.error` of an
  `Error` shows its stack, since React and Next.js catch their errors and log them.
- Per site: the first uncaught error or unhandled rejection from the site's own scripts (ads,
  consent banners and analytics left out), the stub-and-log lines, whether the page went idle
  within 60 s, and on the React sites whether React attached (its fiber keys on the elements).
  "Works" means all of these hold.

## Results

Before is `main` at e1e9f70, after is this branch (all of it but the `[Replaceable]` setters,
which no census site needed). A module that fails to load (`module ... not run`) or that
MediaWiki's loader catches and logs (`Exception in module-execute`) counts as an error.

| Site | First blocker before | Fixed by | Before | After | What blocks it now |
|---|---|---|---|---|---|
| react.dev | `ownerDocument` missing (React's root listener), then `HTMLIFrameElement` | `ownerDocument`, element interfaces, `createElementNS`, `isEqualNode`, `measure('navigationStart')` | no | **yes** | hydrates without a mismatch now: the 418 was `nodeValue` missing (below) |
| Wikipedia (Rust) | `document.cookie`; its jQuery module failed (caught) on `document.implementation` | `document.cookie`, `createHTMLDocument` | no | no | jQuery and the modules on it run now; CentralNotice's code then calls something missing (not found), and its banner is a cross-origin request |
| docs.rs | `HTMLLinkElement` | element interfaces | no | **yes** | |
| GitHub (rust-lang/rust) | `performance.mark`; its module graph fails to load | user timing | no | no | the module graph (`core-*.js`) fails to load, before and after; the cause is not in the log |
| svelte.dev | `document.currentScript` | `currentScript`, `TextEncoder` | no | **yes** | |
| alpinejs.dev | `MutationObserver` stub's `takeRecords()` | `MutationObserver` (first an inert class, now real), `createEvent` | no | **yes** | |
| preview.tabler.io | `getElementsByTagName` | `getElementsBy*` | no | **yes** | |
| Hacker News | `getElementsByClassName` | `getElementsBy*` | no | **yes** | |
| lit.dev | `nextElementSibling` on a comment | element siblings on `CharacterData` | no | **yes** | |
| htmx.org | | | yes | yes | |
| BBC News | `getElementsByTagName`, then `document.currentScript` (Turbopack) | those, `performance.mark`, `delete dataset.x` | no | no | React hydrates now (`nodeValue`); with the desktop's 4 MB stack and 3 s callbacks it then sends the page to `www.bbc.co.uk/news`: it does so unless `www.bbc.co.uk/userinfo` says `notUkIp`, a cross-origin request ADR 0011 refuses. That edition is another stack and never goes idle |
| MDN | `document.cookie` | cookie, `Element.scrollTo`, `clientHeight`, `HTMLPreElement` | no | no | the next layer: `value is not iterable` in its code-block upgrade |
| vuejs.org | the module ran before the inline script that sets its data | deferred scripts after classic ones, `Storage`, `SVGElement` | no | no | the next layer: a call in Vue's `mount` |
| nextjs.org | `document.currentScript` (Turbopack) | `currentScript`, `TextEncoder` | no | no | **works** with the hydration fixes (`nodeValue`, `link.rel`, a live `attributes`, `getElementsByName`) and the desktop's 4 MB stack (it needs 1.1 to 1.5 MB with MSVC's frames) |
| tailwindcss.com | `document.currentScript` (Turbopack) | `currentScript`, `delete dataset.x` | no | no | `currentScript` read outside its script's run (Next's chunk runtime); not idle |
| The Verge | `document.cookie` (consent), Turbopack `currentScript` | both | no | no | not idle within 60 s; no first-party error left |
| angular.dev | `new EventTarget()` | `EventTarget`, `TextEncoder`, `baseURI` | no | no | not idle within 60 s; no first-party error left |
| The Guardian | `document.cookie` | cookie | no | no | cross-origin `fetch` refused (ADR 0011); not idle |
| CNN | `document.cookie` | cookie | no | no | an inline script's call; not idle |
| yr.no | `screen` | `screen` | no | no | no error; React does not attach (not found) |
| allbirds.com | `fetch` past 16 requests in flight | | no | no | the request cap (by design); Shopify's first inline script (`submitter` and the accessors around it) runs until its link guard reads `Range.prototype` (`Range is not defined`: no Range exists, by design); next: Vue's template compile hits the callback budget (`interrupted`) |
| **Works** | | | **1 / 21** | **8 / 21** | |

Ranked by the sites each blocked first (a site can count twice when two blockers came in
sequence), with what the fix cost:

| Blocker | Sites | Fix |
|---|---|---|
| `document.cookie` | 5 (Wikipedia, MDN, Guardian, CNN, The Verge's consent script) | the cookie jar through the host (non-`HttpOnly` cookies, `Set-Cookie` lines from script) |
| `document.currentScript` | 5 (svelte, Next.js, Tailwind, BBC, Verge) | the running classic script, for page, inserted and `src` scripts |
| `getElementsByTagName`, `getElementsByClassName` | 4 (BBC, tabler, HN, CNN) | static lists from `querySelectorAll` |
| `TextEncoder` / `TextDecoder` | 3 (svelte, Next.js, angular) | UTF-8 only, with `encodeInto` and streaming decode |
| element interfaces for `instanceof` | 4 (react.dev, docs.rs, MDN, vuejs) | 20 more names, 19 of them mapped from tags |
| `performance.mark` / `measure` | 3 (GitHub, BBC, react.dev) | user timing, 256 entries at most |
| `ownerDocument`, element siblings on text and comments | 2 (react.dev, lit) | |
| `delete el.dataset.x` | 2 (Tailwind, BBC) | `delete` and `in` on `dataset` |
| `screen`, viewport geometry | 1 (yr) | `innerWidth`, `scrollY`, `screen` and the rest from the viewport |
| `new EventTarget()` | 1 (angular) | constructible and extendable |
| module order | 1 (vuejs) | modules and `defer` scripts run after the classic ones, as HTML has it |
| `MutationObserver.takeRecords()` | 1 (alpine) | a real `MutationObserver` (first an inert class with empty records) |
| `clientHeight` and the other CSSOM View sizes | 1 (MDN) | from the border box |
| `Element.scrollTo` | 1 (MDN) | a logged stub (elements do not scroll their content here) |
| `Storage`, `createEvent`, `baseURI`, `document.implementation` | 1 each (vuejs, alpine, angular, Wikipedia) | |
| cross-origin `fetch` | 3 (Guardian, Verge, vuejs's banner) | not done: ADR 0011 refuses cross-origin requests |
| `ReadableStream` | 1 (Next.js) | the readable half, native (below); `Response.body` |
| CSSOM (`sheet`, `styleSheets`) | 1 (BBC) | `<style>.sheet`, `document.styleSheets`, `insertRule` and the rules (below) |

`matchMedia`, `IntersectionObserver` and `ResizeObserver` blocked no site first, but every
React, Lit and Next.js site calls them, and a stub that never reports leaves lazy content
unloaded; they are real now too (below).

## What the host has now

- **Window:** `innerWidth`, `innerHeight`, `outerWidth`, `outerHeight`, `scrollX`, `scrollY`,
  `pageXOffset`, `pageYOffset`, `devicePixelRatio` (1), `screen` (the panel), `top`,
  `parent`, `frames` (the window), `frameElement` (null), `origin`, `name`.
- **`matchMedia(query)`:** a `MediaQueryList` (an `EventTarget`) evaluated by Stylo as an
  `@media` rule is, against the document's device. At each tick whose viewport size changed,
  the window gets `resize` and every kept list whose answer changed gets `change` (also
  `addListener`, `onchange`). The page keeps 32 lists, the newest, those with listeners
  first.
- **`IntersectionObserver`, `ResizeObserver`** (`host/observe.rs`): at the start of a tick,
  outside JS, each observed element's border box from the last layout is compared with what
  its observer last reported; only a change enters JS, one callback per observer with its
  entries in order. Intersections are against the viewport or the `root` element's box, grown
  by `rootMargin` (px or %), with `threshold` lists (128 at most, a longer list thinned
  evenly; WebIDL's number conversion, so `'0.5'` works); `root: document` is the viewport.
  Ancestors' clipping is not modelled: an element scrolled out of an `overflow` box still
  counts as visible. `ResizeObserver` compares and reports the content box (`borderBoxSize`
  is the border box), so copying `contentRect.width` back settles.
- **`getComputedStyle(el, pseudo?)`** (`host/computed.rs`, `computed.rs` in the core): a new live
  read-only declaration per call that resolves each read. Styles are flushed first (Stylo
  `resolve_stylist`, once per host call and after each write; the restyle damage stays for the
  next frame), layout is not run. Values are Stylo's resolved values (colors as `rgb()`,
  custom properties from the inherited and non-inherited maps, `transform` as `matrix()` or
  `matrix3d()`); shorthands serialise from their longhands. `width`/`height` of a rendered box
  and percentage or `auto` margins and paddings are the last layout's used values, except a
  definite px `width`/`height` written since that layout (layout damage pending), which is read
  back as written.
  Members are the real properties only (`cs.fooBar` is `undefined`, `getPropertyValue('fooBar')`
  is `""`); a custom property is read by its exact name. An element inside `display: none` is
  resolved on demand (nothing is stored); a pseudo-element with no box (`::before` without
  `content`) has the initial values and what it inherits (`content: none`); detached elements
  and other pseudo-elements give empty values (length 0). Such an on-demand cascade is kept by
  its object (about 2 KB, counted on the JS meter and released with the object) and dropped at
  the next write or host call. `length`/`item(i)` list Stylo's longhands, then the custom
  properties that have a value; the custom names are listed once per object and generation
  (Stylo reaches the i-th only by walking), so a loop over `item` is linear. `item` converts its
  argument as an `unsigned long`. Members that are not properties fall through to the methods
  and `Object.prototype` (`hasOwnProperty`, `toString`); `'--x' in cs` is true when set. Gaps: `top`/`left`... stay the computed value (no used px for
  `%`/`auto`), a px `width` written in the same call is read as written where `max-width` or a
  flex item would clamp it, a missing pseudo-element's style ignores `::placeholder` rules that target the
  element, and a used value is a frame old. Writes throw `NoModificationAllowedError`.
- **Pacing and safety of the observers:** checks come at most once per frame (16 ms of the
  engine clock), so callbacks that keep resizing what they observe cannot spin the CPU. A
  record counts as reported before its entry is made, so a failure there is not retried in a
  loop. No host state stays borrowed while entries are made or callbacks run, and the host
  defines its objects' properties instead of assigning them, so a page's setters on
  `Object.prototype` or `Array.prototype` do not run inside a binding (`table::put`).
  A tick where JS ran asks for one more tick, so a change a script made is seen after the
  layout it causes; a layout change with no JS behind it (a late stylesheet, image or font)
  is seen at the next tick that comes for another reason. 512 observations at most per page; at the cap, observations of elements
  out of the document go first.
- **`requestIdleCallback`**, `cancelIdleCallback`: at the next tick, with a 50 ms deadline.
- **`EventTarget`:** constructible and extendable (`class Bus extends EventTarget`).
- **Document:** `cookie`, `currentScript`, `referrer` (empty), `defaultView`,
  `visibilityState` (visible), `hidden`, `getElementsByTagName`, `getElementsByClassName`,
  `createElementNS`, `createEvent`, `scripts`, `baseURI`, `implementation`
  (`createHTMLDocument`; see made documents below).
- **Made documents** (`createHTMLDocument(title)`, `new DOMParser().parseFromString(s,
  "text/html")`; `host/document.rs`): an inert tree, not a second document. The core has one
  document (a second would need its own stylist and cascade data), so a made document is a
  detached root in the page's arena: a fragment node over `<html>` with `<head>` and `<body>`
  (`createHTMLDocument` adds `<title>` when given a title). `parseFromString` parses the markup
  with `<html>` as the context, so head content lands in `<head>` and the rest in `<body>`; the
  attributes of the source's own `<html>` start tag are read back from the markup (the
  parser drops them in that context; `html_start_tag`/`copy_attrs`; `<head>`'s and `<body>`'s
  survive the parse). Its
  wrapper has `Document`'s members scoped to its tree: `nodeType` 9, `nodeName`,
  `documentElement`, `head`, `body`, `title` (get and set), `getElementById`, `querySelector(All)`,
  `getElementsByTagName` and `ByClassName`, `createElement`, `createElementNS`, `createTextNode`,
  `createComment`, `createDocumentFragment`, `importNode`, `adoptNode` (with `js-dom-traversal`),
  `URL` and `documentURI` (`about:blank`), `readyState` (`complete`), `defaultView`, `location`,
  `currentScript`, `activeElement` (null) and an empty `cookie`. `ownerDocument` of a node in its
  tree is the made document (its root's wrapper stays reachable from the nodes' anchors), and
  `isConnected` of those nodes (and of the made document) is true: it is what JS reads, the core
  still treats them as detached (nothing loads, lays out or runs). Inert
  while in its tree: no `<img>`, `<picture>`, `<link>` or `<script src>` request, its `<style>`
  sheets are disabled while detached (nor do they fetch fonts), scripts parsed into it never run, custom
  elements are not upgraded (`createElement` ignores the page's registry). Once a node moves
  into the page (`appendChild`, `importNode`, `adoptNode`) it behaves as any page node: images
  load, styles apply, a script made by `createElement` runs. Appending a made document is a
  `HierarchyRequestError`; `importNode`/`adoptNode` of one is `NotSupportedError`. Other
  `DOMParser` types (XML, SVG, none) are parsed as HTML, with a one-time console warning.
  The detached-sheet rule lives in the core (`quiet_detached`): every write that can register a
  detached `<style>` (text, children, a child moved out, parse, clone, template contents) disables its sheet, and
  every restyle first disables any detached owner's sheet again (`disable_detached_sheets`), so
  nothing re-enables it before it joins the page, where Blitz makes a fresh sheet. A disabled sheet still belongs to
  its owner in Blitz (`node_has_stylesheet`, `stylesheet_owner_nodes`): CSSOM must treat an
  owner outside the document as having no sheet (`sheet` null, not in `styleSheets`).
- **Nodes and elements:** `new Text(data)`, `new Comment(data)` (petite-vue's `init` script
  mounts now that it sees `currentScript`, and builds with them), `ownerDocument`, `lang`, `isEqualNode`, `previousElementSibling` and
  `nextElementSibling` on text and comments, `offsetWidth`/`Height`/`Top`/`Left`,
  `offsetParent`, `clientWidth`/`Height`/`Top`/`Left`, `scrollWidth`/`Height`,
  `scrollTop`/`Left` (the page's for the root and the body; setting them does nothing),
  `namespaceURI` (SVG inside `<svg>`, MathML inside `<math>`), `scrollTo` and `scrollBy`
  (logged stubs), `delete` and `in` on `dataset`.
- **Interfaces:** `HTMLIFrameElement`, `HTMLLinkElement`, `HTMLImageElement`,
  `HTMLDivElement`, `HTMLSpanElement`, `HTMLParagraphElement`, `HTMLPreElement`,
  `HTMLHeadingElement`, `HTMLUListElement`, `HTMLOListElement`, `HTMLLIElement`,
  `HTMLStyleElement`, `HTMLMetaElement`, `HTMLBodyElement`, `HTMLHtmlElement`,
  `HTMLHeadElement`, `HTMLLabelElement`, `HTMLVideoElement`, `HTMLCanvasElement` (from the
  tag), `SVGElement` (a name only: SVG elements are `HTMLElement`s here), `MediaQueryList`,
  `Storage`, `IntersectionObserverEntry`, `ResizeObserverEntry`.
- **CSSOM** (`host/cssom.rs`, `Dom::cssom_*` in the core): `HTMLStyleElement.sheet` and
  `HTMLLinkElement.sheet` (null while the element is not connected, has no sheet yet, is not a
  stylesheet link or sits in a shadow tree; the same object while it has one) and
  `document.styleSheets` (a `StyleSheetList` of the document's sheets in tree order; adopted
  sheets are not in it), which CSS-in-JS libraries use to find their tag's sheet and
  `insertRule` into it. One `CSSStyleSheet` interface exists in every build: `ownerNode`, `href`
  (a link's absolute URL, else null), `type`, `title`, `media` (a read-only `MediaList` of the
  owner's `media`), `disabled` (get and set), `parentStyleSheet`, `ownerRule`, `cssRules` and
  `rules`, `insertRule(rule, index = 0)`, `deleteRule(index)`, throwing `SyntaxError`,
  `IndexSizeError` or `HierarchyRequestError` as the CSSOM does; with the shadow features the same members serve a
  constructed sheet, which keeps its own behaviour (`new CSSStyleSheet()`, `replaceSync`).
  `CSSRuleList` (`length`, `item`, indexes, iterable) is live; a rule is a `CSSStyleRule`,
  `CSSMediaRule`, `CSSSupportsRule`, `CSSImportRule`, `CSSFontFaceRule`, `CSSKeyframesRule` or
  `CSSKeyframeRule` (other kinds are `CSSRule`, or `CSSGroupingRule` when they hold rules) with
  `type`, `cssText`, `parentRule`, `parentStyleSheet`, `selectorText`, `conditionText`, `name`,
  `keyText`, `cssRules` with `insertRule` and `deleteRule`, and a `style`
  (`CSSStyleDeclaration` over the rule: `cssText` (get and set), `length`, `item`,
  `getPropertyValue`, `getPropertyPriority`, `setProperty(name, value, priority)`,
  `removeProperty`, and camel-case names both ways: `style.backgroundColor = 'red'` for a
  property the engine has, any other name is an expando; `rule.style = text` sets `cssText`).
  A change restyles the page at the next tick; changing a `<style>`'s text replaces its sheet
  (the rules inserted before go).
  A rule is one object with its `style` and its `cssRules`: `sheet.cssRules[i] ===
  sheet.cssRules[i]`, and a held rule names its rule, not its slot (JSS and MUI keep the rules
  they insert and write to them later): the core gives a rule an id (`Dom::cssom_rule_id`)
  whose path follows `insertRule` and `deleteRule` before it, in nested lists too. A rule that
  was deleted, or whose sheet was replaced by new `<style>` text, has no sheet: `parentStyleSheet`
  null, empty reads, writes to its `style` change nothing (a removed rule's block is no one's),
  `insertRule` and `deleteRule` on a removed grouping rule are an `InvalidStateError`.
  Gaps: a sheet whose owner leaves the document reads as empty and a new object is not made when the text
  changes (the old one reads the new rules); `selectorText` writes, `media` writes,
  `CSSStyleSheet.replace` on an element's sheet, `@import`'s `styleSheet`,
  `HTMLStyleElement.disabled` and the `style` of other rule kinds (`@page`) are missing; a
  property the engine lacks (vendor prefixes it does not know) is an expando, not a declaration.
  `document.styleSheets` lists the owners once per sheet generation and structural write (a
  move of a tree holding a `<style>` is one), not on every `length` or `item`.
  An `@import` or `@font-face` inserted loads through the page's subresource count, size limits
  and initiator (never to a private address from a public page), like those of a `<link>`;
  what an imported sheet holds is charged to the page when it arrives. With `js-shadow-shim`
  (not `js-shadow-dom`) the `<style>`
  elements that adopted sheets become in the head are in `document.styleSheets` too.
- **What React's hydration reads** (nextjs.org, BBC News, react.dev): `Node.nodeValue` (the
  data of a text or comment, `null` elsewhere; setting it sets the data, `null` as `""`).
  React compares each server text's `nodeValue` with its own and commits text by assigning
  it, so without it every text mismatched (errors 418/425) and React threw the server HTML
  away and rendered the whole root again on the client: twice the work, a deeper commit, and
  on nextjs.org a clear of the document that read `link.rel`. `HTMLLinkElement` reflects
  `href` (resolved against the document's base URL), `rel`, `media`, `type` and `as`;
  `HTMLAnchorElement` `href`, `target` and `rel`. `element.attributes` is a live
  `NamedNodeMap` (one per element: `length`, canonical indexes, `item`, `getNamedItem`,
  iterable, read-only: writes to `length` and the indexes are ignored, also in strict code,
  as the engine's set hook gets no strictness flag; an `Attr` is the host class `AttrNode`
  (it holds its owner element and name), new on each read, with `name` (qualified, so `xlink:href` is not `href`),
  `localName`, `prefix`, `namespaceURI`, `specified`, `ownerElement`, and a live
  `value`/`nodeValue`: writes go to the attribute while it is on the element), since React 19 empties `<html>` and `<body>` with
  `for (a = el.attributes; a.length;) el.removeAttributeNode(a[0])` (a snapshot never
  shrinks). `removeAttributeNode` (a `TypeError` for anything but one of these `Attr`s, a `NotFoundError` for another element's or one already removed) and
  `document.getElementsByName` (Next.js's route announcer).
- **`TextEncoder`, `TextDecoder`** (`host/encoding.rs`): UTF-8 only; another label is a
  `RangeError`, as for an encoding a browser lacks.
- **`performance`:** `mark`, `measure` (marks, numbers, an options object, and the Navigation
  Timing names, which all read as the time origin), `getEntries`, `getEntriesByName`,
  `getEntriesByType`, `clearMarks`, `clearMeasures`.
- **Events:** `initEvent`, `initCustomEvent`; `cancelBubble`; `MouseEvent`'s `button`, `ctrlKey`,
  `metaKey`, `shiftKey`, `altKey` are accessors on the prototype (they were own properties);
  without `js-shadow-dom`, `composed` is `false` and `composedPath()` is empty.
- **Forms** (`host/form.rs`): `form.submit()` queues the form's navigation (the core's
  `Dom::submit_form`, GET with the query or POST, performed after the script entry that
  asked, like a click's); no event, no validation. `form.requestSubmit(submitter?)` checks the
  submitter (a `<button>` that is not `type=reset|button`, or `<input type=submit|image>`:
  else `TypeError`; owned by another form: `NotFoundError`), fires a bubbling, cancelable
  `SubmitEvent` `submit` (`submitter` or `null`) and submits unless it was prevented. A
  `requestSubmit` from inside that form's own `submit` handlers does nothing (the spec's
  "firing submission events" flag, `DomState::submitting`, at most one entry per nested form);
  the same for a `submit` the core fires (a tap on a button, Enter). A script's form
  navigation (`submit()`, `requestSubmit()`, `click()` on a submit button) has the page as its
  initiator, like `location.href`: a public page cannot reach a private address that way, and
  SameSite cookies follow the page. The core keeps one queued navigation and the newest
  wins: `form.submit(); location.href = x` ends at `x`, the reverse at the form's.
  A form outside the document does not submit. Constraint validation is not modelled
  (`checkValidity` is a stub that says true), so `requestSubmit` never stops on an invalid
  control. `SubmitEvent.prototype.submitter` is an accessor; events the core fires carry its
  `DomEvent::submitter` (the clicked submit button, or the default button of an Enter; `null`
  when the form has none), and `new SubmitEvent('submit', { submitter })` takes the init
  dictionary (a non-element is a `TypeError`). `el.click()` fires `click`, then submits for a
  submit button or navigates for a link without a foreign `target`; checkboxes do not toggle.
  On a disabled `button`, `input`, `select` or `textarea` (its own `disabled`, or inside a
  disabled `<fieldset>` and outside its first `<legend>`) it does nothing; a `click()` of an
  element inside its own click event does nothing (`DomState::clicking`, the spec's "click in
  progress flag").
  The Blitz fork leaves an `<input type=submit>`'s own name and value out of the entry list,
  even as the submitter (a `<button>`'s is in).
- **Names a link and form guard script reads off prototypes** (Shopify's, on allbirds.com):
  `Document.URL`, `Element.getAttributeNS`, `File.prototype.name` (`""`), `NodeList`
  (`length`, `item`, for the arrays the host returns; they are not `instanceof NodeList`; kept
  because that script reads `NodeList.prototype` unguarded),
  `HTMLInputElement.files` (null), `document.implementation.createDocument` (an `<html>` tree,
  as `createHTMLDocument`). There is no `Range` global (no `createRange` either: a name
  that cannot be made would fool feature detection), so that script's `Range.prototype`
  reads throw. Without the shadow shim
  `Element.shadowRoot`, `assignedSlot` (also on `Text`), `ShadowRoot.host` and `mode` exist as
  null and empty accessors.
- **Script order:** the page's classic scripts run first in tree order, then the deferred
  ones (modules, and `src` scripts with `defer` and without `async`: `async` wins) in tree
  order, with and without `js-modules`.
- **Cookies from scripts** follow the document's URL now (its path after `pushState`, same
  origin only). The jar rejects `SameSite=None` without `Secure`, and an `http` page (or
  response) cannot replace or shadow a `Secure` cookie of the same name (RFC 6265bis).
- **A panic in a binding** (a host bug) no longer takes the browser down where panics unwind
  (the desktop and the simulator): the page's scripts stop with "a host binding failed" in
  the log (tests still see the panic). The boards build with `panic = "abort"`, so there it
  still ends the firmware.
- **`MutationObserver`** (`host/mutation.rs`): `observe` with the spec's option rules (a
  `TypeError` when none of `childList`, `attributes`, `characterData` is on, or an old-value
  or filter option has its kind off; `attributeOldValue`, `attributeFilter` and
  `characterDataOldValue` switch their kind on when it is omitted), `disconnect`,
  `takeRecords`, `MutationRecord` (own properties: `type`, `target`, `addedNodes`,
  `removedNodes`, `previousSibling`, `nextSibling`, `attributeName`, `attributeNamespace`
  (null), `oldValue`). Observing a target again replaces its options; an observer with two
  matching registrations gets a record once. **The core records, the host matches:** the
  facade's `Dom::record_mutations` turns recording on while a registration exists, and every
  write that changes the tree, an attribute or character data logs a `Mutation`:
  `set_attr` (also to the same value), `remove_attr` (if present), `set_style_property` and
  `remove_style_property` (`style`, with the style text before, if it changed), `insert_before`
  (a node with a parent leaves it with a record first; then one record for all the nodes
  inserted, a fragment's children together), `detach`, `set_text` (character data, or on an
  element one record with the removed children and the new text node) and `set_inner_html`
  (one record). Creating, cloning and parsing detached nodes records nothing, nor do `set_value`
  (the value is not the attribute), the selected state, a `<template>`'s `innerHTML`, the shim's
  containers and styles (`mutation::quiet`), `attachShadow` and writes inside a shadow root
  (not seen by observers of the light tree). At the end of every bound call (`wc::reactions`,
  the trampolines' choke point; one flag check without observers) the host takes the records,
  matches each to the registrations (the target, or with `subtree` an ancestor) and queues a
  `MutationRecord` for each interested observer. One microtask (the page's own `queueMicrotask`)
  delivers: observers in creation order, one callback each with its records. Each observer
  takes its queue at its own turn: one an earlier callback disconnected gets nothing, the
  records an earlier callback made join a later observer's batch, and `takeRecords()` in a
  callback returns the current queue; an observer's own records made in its callback go in
  the next microtask. Records are capped while they are made (an observer's oldest are not
  built at all), the entry's deadline and the meter are checked as they are made, and a
  drain that fails (out of time or memory) loses its records with one warning but is not an
  error of the binding whose DOM change had happened (the interrupt surfaces at the page's
  next JS operation). A registration holds its target weakly, as in the spec: the sweep that
  frees a removed target nothing references drops its registrations. A native shadow root
  ends a `subtree` registration (the host's registration does not see the shadow tree). A throwing callback is reported and the next observer
  runs. A callback that mutates its target forever is stopped by the entry's budget (the
  interrupt ends the microtask loop, and the queued records are dropped). Gaps: no transient
  registrations (a node moved out of an observed subtree is not followed until delivery);
  `append`, `prepend`, `before`, `after`, `replaceChild`, `replaceWith` and `replaceChildren`
  make a record for each node they move or remove, where the spec has one; changes the engine
  makes itself (the network parser, a user's typing into a field) are not recorded.
- **`ReadableStream`** (`host/net/readable.rs`): `new ReadableStream(source, strategy)` with
  `start` (a promise holds `pull` back), `pull` (never re-entrant: the spec's pulling and
  pull-again flags), `cancel(reason)`, `type: 'bytes'` (the default controller, `byobRequest`
  null; another type is a `RangeError`), `highWaterMark` and `size`; the controller's
  `enqueue`, `close`, `error`, `desiredSize`; `locked`, `getReader()`, `cancel()`, `values()`
  and `for await` (an early `break` cancels unless `preventCancel`); the default reader's
  `read`, `releaseLock`, `cancel`, `closed`. Not there, so feature tests see them missing:
  `tee`, `pipeTo`, `pipeThrough`, `TransformStream`, `WritableStream`; a BYOB reader
  (`getReader({mode: 'byob'})`) is a `TypeError`, as React's flight client expects.
  The source's `pull` and `cancel` are looked up when called, not at construction; a getter
  that throws errors the stream (`pull`) or rejects the cancel. `cancel()` never throws: a
  locked or foreign stream or reader gives a rejected `TypeError`.
- **`Response.body`:** `null` for a 204, 205 or 304, else one `ReadableStream`, made on first
  use, over the bytes the response already holds (64 KiB a chunk as `Uint8Array`, copied one
  chunk at a time, so they are not held twice). The net layer delivers whole responses, so
  this is not streaming from the network. Reading from it sets `bodyUsed`; `text()`, `json()`
  and `arrayBuffer()` reject with a `TypeError` once the body is locked or disturbed, and
  after one of them `body` is locked and finished. When the stream ends (read out, cancelled
  or errored) the response drops its bytes and their charge. XHR is unchanged.

## Known limits and next items

- Made documents share the page's arena, budget and node limits (no second document in the
  core). A node made by a made document's `createElement` reports the page's document as
  `ownerDocument` until it is inserted into the made tree, and one taken out of it reports
  the page's again. `DOMParser` has no XML parser; the made document has no `doctype`,
  `documentElement.parentNode` aside from the root, or `contentType`.
- Document members a made document answers like the page's document, not its own: `referrer`,
  `visibilityState`, `hidden` (constants), `evaluate` (the XPath stub, page-wide), `createEvent`.
  `adoptedStyleSheets` throws a `HierarchyRequestError` on it (it cannot adopt a sheet; it
  never reaches the page). Absent on every document, made or not: `forms`, `images`, `links`,
  `anchors`, `styleSheets`, `elementFromPoint`, `hasFocus`, `doctype`,
  `contentType`, `characterSet`.
- `IntersectionObserver` ignores ancestors' clipping.
- Next: a second
  document in the core, so made documents are real ones; `tee`/`pipeTo`/`pipeThrough` and `TransformStream` if a site needs them.

## Memory

All JS objects these make (lists, observers, entries, timeline entries) are in the JS heap,
which the page budget already meters. What the host keeps outside it is charged to the JS meter
(`JsMeter`), so the ledger sees it, and is capped:

| Kept outside the JS heap | Charged | Most per page |
|---|---|---|
| an observation (`IntersectionObserver`, `ResizeObserver`) | 2 x its entry | 512 |
| an observer with observations | 2 x its entry | one per observation at most |
| a `MediaQueryList` kept for `change` | its handle | 32 |
| a stream's queued chunks and waiting reads | nothing: JS arrays in the heap | 4 096 chunks, 1 024 reads |
| the Rust box of a stream, a reader, an iterator | 2 x its size | one each per JS object |
| a response's bytes read through `body` | released when the stream ends | the response's own charge |
| a `MutationObserver` registration (the target is held weakly; options, `attributeFilter`) | 2 x its entry, and the names | 1024 over the page; `attributeFilter` 64 names of 256 bytes, the rest ignored with a warning |
| a `MutationObserver` with registrations | 2 x its entry | one per registration at most |
| a queued `MutationRecord` (the object is in the JS heap) | 2 x its entry + 224 B for its object + 16 B per node it names | 1024 per observer, and 16 384 nodes named by an observer's queue; past either the oldest goes, with one warning until the queue is delivered |
| the core's log of changes (`Dom::take_mutations`), not charged: it holds one bound call's records | | 16 384 records and 1 MB of old values, past it dropped and counted |
| a made document | 4 detached nodes (root, `html`, `head`, `body`) and its content, as detached nodes; one wrapper | the page budget (a clean `RangeError`); the sweep frees it once no wrapper reaches it |
| a detached `<style>` | nothing: Blitz's sheet for it is disabled at once | the page budget |
| a CSSOM object (sheet, list, rule, declaration) | its class cell and its table entry (the one live twin of a rule, its list and its style), on the JS meter while it lives | the JS heap's |
| a rule the host holds an object for, or inserted (the core, `Dom::cssom_*`) | 96 B and 8 B a level of its path, until its rule is deleted or its sheet replaced (`cssRules[i]` and the like make it on first read, `RangeError` when the page budget has no room); an inserted rule also 790 B a selector (at least one) and its text, by its serialised text, refused (`RangeError`) when the page budget has no room. The charge is the rule's own: `deleteRule` gives back what that rule (and the rules in it) took, never an original rule's; a sheet replaced by new `<style>` text gives back all its rules' at its next use or recount, once. `RULE_COST` only: the cascade data of a document sheet is the engine's, not the shadow roots' `CASCADE_SELECTOR` | 16 384 top level rules a sheet (`insertRule` past it: `RangeError`); entries follow the rules |
| a rule's declarations (`setProperty`, `removeProperty`, `cssText`, camel-case writes) | the serialised block's growth, on the rule's entry, given back when it shrinks and with the rule | with the page budget |
| a form whose `submit` event is firing: 8 bytes, not metered | removed when the event ends | the JS stack's depth (tested at 6 nested forms; deeper nesting ends in a stack error) |
| an element whose `click()` is running: 8 bytes, not metered | removed when the click ends | the JS stack's depth |

A stream past 4 096 queued chunks errors with a `RangeError` (the `enqueue` throws it; "ReadableStream: more than 4096 chunks queued without being read (host limit)"); a
reader past 1 024 waiting reads gets a rejected `TypeError` ("... more than 1024 reads waiting (host limit)"). The queues are FIFOs with a head index (no `Array.prototype.shift`), and
the machinery calls the `Promise.prototype.then` and `Function.prototype.bind` kept at install, so a page that replaces them
still reads streams. Promise handlers of a stream are
functions bound to it, not closures: a closure's captures are invisible to the collector, and a
pending read that the page's own source reaches would leak the stream.

A write the page budget refused is retried once after a collection; the retry is skipped for
the next refusals until the core's budget epoch moves (a write, a recount, a new host call) or
the scripts hold fewer bytes, so a loop of refused `insertRule`s does not collect or sweep per call.

Performance entries live in the JS heap (256 at most). An observer with nothing to observe is
only its JS object: the page may collect it. A `MutationObserver` is kept alive by its
registrations, as the spec has it: its object is a property of each target wrapper's data
(a live target's wrapper is held by its tree's anchor), so a removed target nothing references
is collected together with the observer and its callback (which often closes over the target),
and its registration goes with the node at the next sweep. The host roots the object only while
records wait for delivery (a delivery is in progress or the queue is non-empty), and with them
the nodes the records name: the sweep waits until they are delivered. An observer left with no
registration and nothing queued is dropped, with its charge. Past the registration cap `observe`
logs once and is ignored; at the cap (or short of room) a paced GC and the sweep run first, so
registrations of removed targets nothing references go (and their charge), and re-observing a target checks the meter like a new registration. The simulator's `--stats` pressure line
ends with the counts: `mutation observers N, registrations N, records delivered N, records dropped N`.

The fixed cost is the new interfaces' prototypes and members, made for every page: the JS heap
of a trivial page (one paragraph, one script) went from 0.32 to 0.34 MB in the simulator's
`--stats`, about 20 KB. The streams add 14 objects and 49 memory blocks to it (the meter reads 0.32 MB before
and after, `malloc` 0.24 MB both): about 1.5 KB.
The real `MutationObserver` adds the `MutationRecord` interface: 136 B of JS heap on a page of a few
scripts (338,506 to 338,642 B in the host's meter); the rest is made when a page observes.

## Flash

See the PR (#167) for the image sizes on the P4 and the S3; both stay under the 12 MiB gate.

## Tests

`host/tests/window.rs` (viewport, `matchMedia` and `change`, `resize`, idle callbacks,
`EventTarget`, cookies, `currentScript`, `getElementsBy*`, element interfaces, encoding, user
timing, `dataset`, geometry and namespaces, `createEvent`, `baseURI`, `createHTMLDocument`),
`host/tests/cssom.rs` (sheets, rules, `insertRule` and `deleteRule` restyling the page, errors, `document.styleSheets` and the Emotion lookup, text changes, `disabled`, the rule cap and the budget, rule identity and the JSS pattern of holding a rule, `rule.style` writes, a loop of refused inserts; with the core's tests in `dom/tests.rs` (ids, per-rule charges, the sheet list) and `script_tests.rs` (`@import` and `@font-face` through the page's limits)),
`host/tests/mutation.rs` (a matrix of the write paths and their records, the options, subtree
matching, order and batching of callbacks, `takeRecords`, `disconnect`, option errors, throwing
and looping callbacks, the caps, the meter, the stats, Alpine's pattern, the shim's and the
engine's shadow roots), the core's `dom/tests.rs` (the facade's records), `host/tests/documents.rs` (made documents: shape, placement, inertness, the hostile loops),
`host/tests/streams.rs` (readers, sources, caps) and `net_tests.rs` (`Response.body`), `host/tests/observe.rs`
(first reports and crossings as the page scrolls, thresholds, margins, `unobserve` and
`disconnect`, option checks, resizes, a throwing callback, a change made by script seen without
an outside tick, the cap), and `host/module_tests.rs` (deferred scripts after classic ones).
