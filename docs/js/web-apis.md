# Web APIs from the failure census

Roadmap node `js-missing-web-apis`. Modern sites failed on missing or stubbed web APIs; on the
desktop, BBC News and react.dev showed only their server HTML. This page says what blocked the
most sites, as measured, and what the JS host (`crates/embedded-browser-js`) now has for it.
Everything is generic, so the device and the desktop gain alike.

## Method

- 21 public sites, one load each in the simulator: headless, `--js`, 1280 x 760, with the
  desktop's limits (64 MB page heap, 32 MB JS heap, 10 s script and 1 s callback budgets) and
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
| react.dev | `ownerDocument` missing (React's root listener), then `HTMLIFrameElement` | `ownerDocument`, element interfaces, `createElementNS`, `isEqualNode`, `measure('navigationStart')` | no | **yes** | React reports a hydration mismatch (error 418) and renders the root again on the client; the page looks as before |
| Wikipedia (Rust) | `document.cookie`; its jQuery module failed (caught) on `document.implementation` | `document.cookie`, `createHTMLDocument` | no | no | jQuery and the modules on it run now; CentralNotice's code then calls something missing (not found), and its banner is a cross-origin request |
| docs.rs | `HTMLLinkElement` | element interfaces | no | **yes** | |
| GitHub (rust-lang/rust) | `performance.mark`; its module graph fails to load | user timing | no | no | the module graph (`core-*.js`) fails to load, before and after; the cause is not in the log |
| svelte.dev | `document.currentScript` | `currentScript`, `TextEncoder` | no | **yes** | |
| alpinejs.dev | `MutationObserver` stub's `takeRecords()` | inert `MutationObserver`, `createEvent` | no | **yes** | |
| preview.tabler.io | `getElementsByTagName` | `getElementsBy*` | no | **yes** | |
| Hacker News | `getElementsByClassName` | `getElementsBy*` | no | **yes** | |
| lit.dev | `nextElementSibling` on a comment | element siblings on `CharacterData` | no | **yes** | |
| htmx.org | | | yes | yes | |
| BBC News | `getElementsByTagName`, then `document.currentScript` (Turbopack) | those, `performance.mark`, `delete dataset.x` | no | no | `<style>.sheet` and `document.styleSheets` (CSSOM) |
| MDN | `document.cookie` | cookie, `Element.scrollTo`, `clientHeight`, `HTMLPreElement` | no | no | the next layer: `value is not iterable` in its code-block upgrade |
| vuejs.org | the module ran before the inline script that sets its data | deferred scripts after classic ones, `Storage`, `SVGElement` | no | no | the next layer: a call in Vue's `mount` |
| nextjs.org | `document.currentScript` (Turbopack) | `currentScript`, `TextEncoder` | no | no | `ReadableStream` (App Router's flight data) |
| tailwindcss.com | `document.currentScript` (Turbopack) | `currentScript`, `delete dataset.x` | no | no | `currentScript` read outside its script's run (Next's chunk runtime); not idle |
| The Verge | `document.cookie` (consent), Turbopack `currentScript` | both | no | no | not idle within 60 s; no first-party error left |
| angular.dev | `new EventTarget()` | `EventTarget`, `TextEncoder`, `baseURI` | no | no | not idle within 60 s; no first-party error left |
| The Guardian | `document.cookie` | cookie | no | no | cross-origin `fetch` refused (ADR 0011); not idle |
| CNN | `document.cookie` | cookie | no | no | an inline script's call; not idle |
| yr.no | `screen` | `screen` | no | no | no error; React does not attach (not found) |
| allbirds.com | `fetch` past 16 requests in flight | | no | no | the request cap (by design), an inline script's `submitter` |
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
| `MutationObserver.takeRecords()` | 1 (alpine) | an inert class with real empty records |
| `clientHeight` and the other CSSOM View sizes | 1 (MDN) | from the border box |
| `Element.scrollTo` | 1 (MDN) | a logged stub (elements do not scroll their content here) |
| `Storage`, `createEvent`, `baseURI`, `document.implementation` | 1 each (vuejs, alpine, angular, Wikipedia) | |
| cross-origin `fetch` | 3 (Guardian, Verge, vuejs's banner) | not done: ADR 0011 refuses cross-origin requests |
| `ReadableStream` | 1 (Next.js) | not done: next in line, about a day |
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
- **`getComputedStyle(el, pseudo?)`** (`host/views.rs`, `computed.rs` in the core): a new live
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
  (`createHTMLDocument` makes a detached `<html>` tree with `Document`'s members: the DOM has
  one document, so what it creates belongs to the page's; enough for jQuery's `parseHTML`).
- **Nodes and elements:** `new Text(data)`, `new Comment(data)` (petite-vue's `init` script
  mounts now that it sees `currentScript`, and builds with them), `ownerDocument`, `isEqualNode`, `previousElementSibling` and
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
- **`TextEncoder`, `TextDecoder`** (`host/encoding.rs`): UTF-8 only; another label is a
  `RangeError`, as for an encoding a browser lacks.
- **`performance`:** `mark`, `measure` (marks, numbers, an options object, and the Navigation
  Timing names, which all read as the time origin), `getEntries`, `getEntriesByName`,
  `getEntriesByType`, `clearMarks`, `clearMeasures`.
- **Events:** `initEvent`, `initCustomEvent`.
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
- **`MutationObserver`:** still not modelled, but an inert class now: logged once, it never
  reports, and `takeRecords()` is an empty array (the deep stub's broke Alpine's `length`
  test). Pages that rely on it to see DOM changes do not see them.

## Known limits and next items

- `document.implementation.createHTMLDocument()` is not inert: the DOM has one document, so
  its tree is a detached part of the page's (nothing in it renders, and `innerHTML` scripts
  never run, but it shares the page's budget and node limits).
- `MutationObserver` is inert (above); `IntersectionObserver` ignores ancestors' clipping.
- Next: a real `MutationObserver` (records from every DOM write, about a week); a second
  document in the core, so `createHTMLDocument` is a real one; `ReadableStream`.

## Memory

All JS objects these make (lists, observers, entries, timeline entries) are in the JS heap,
which the page budget already meters. What the host keeps outside it is charged to the JS meter
(`JsMeter`), so the ledger sees it, and is capped:

| Kept outside the JS heap | Charged | Most per page |
|---|---|---|
| an observation (`IntersectionObserver`, `ResizeObserver`) | 2 x its entry | 512 |
| an observer with observations | 2 x its entry | one per observation at most |
| a `MediaQueryList` kept for `change` | its handle | 32 |
| a CSSOM object (sheet, list, rule, declaration) | its class cell and its table entry (the one live twin of a rule, its list and its style), on the JS meter while it lives | the JS heap's |
| a rule the host holds an object for, or inserted (the core, `Dom::cssom_*`) | 96 B and 8 B a level of its path, until its rule is deleted or its sheet replaced (`cssRules[i]` and the like make it on first read, `RangeError` when the page budget has no room); an inserted rule also 790 B a selector (at least one) and its text, by its serialised text, refused (`RangeError`) when the page budget has no room. The charge is the rule's own: `deleteRule` gives back what that rule (and the rules in it) took, never an original rule's; a sheet replaced by new `<style>` text gives back all its rules' at its next use or recount, once. `RULE_COST` only: the cascade data of a document sheet is the engine's, not the shadow roots' `CASCADE_SELECTOR` | 16 384 top level rules a sheet (`insertRule` past it: `RangeError`); entries follow the rules |
| a rule's declarations (`setProperty`, `removeProperty`, `cssText`, camel-case writes) | the serialised block's growth, on the rule's entry, given back when it shrinks and with the rule | with the page budget |

A write the page budget refused is retried once after a collection; the retry is skipped for
the next refusals until the core's budget epoch moves (a write, a recount, a new host call) or
the scripts hold fewer bytes, so a loop of refused `insertRule`s does not collect or sweep per call.

Performance entries live in the JS heap (256 at most). An observer with nothing to observe is
only its JS object: the page may collect it.

The fixed cost is the new interfaces' prototypes and members, made for every page: the JS heap
of a trivial page (one paragraph, one script) went from 0.32 to 0.34 MB in the simulator's
`--stats`, about 20 KB.

## Flash

See the PR (#167) for the image sizes on the P4 and the S3; both stay under the 12 MiB gate.

## Tests

`host/tests/window.rs` (viewport, `matchMedia` and `change`, `resize`, idle callbacks,
`EventTarget`, cookies, `currentScript`, `getElementsBy*`, element interfaces, encoding, user
timing, `dataset`, geometry and namespaces, `createEvent`, `baseURI`, `createHTMLDocument`),
`host/tests/cssom.rs` (sheets, rules, `insertRule` and `deleteRule` restyling the page, errors, `document.styleSheets` and the Emotion lookup, text changes, `disabled`, the rule cap and the budget, rule identity and the JSS pattern of holding a rule, `rule.style` writes, a loop of refused inserts; with the core's tests in `dom/tests.rs` (ids, per-rule charges, the sheet list) and `script_tests.rs` (`@import` and `@font-face` through the page's limits)), `host/tests/observe.rs`
(first reports and crossings as the page scrolls, thresholds, margins, `unobserve` and
`disconnect`, option checks, resizes, a throwing callback, a change made by script seen without
an outside tick, the cap), and `host/module_tests.rs` (deferred scripts after classic ones).
