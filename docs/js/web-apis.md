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
| alpinejs.dev | `MutationObserver` stub's `takeRecords()` | `MutationObserver` (first an inert class, now real), `createEvent` | no | **yes** | |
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
| `MutationObserver.takeRecords()` | 1 (alpine) | a real `MutationObserver` (first an inert class with empty records) |
| `clientHeight` and the other CSSOM View sizes | 1 (MDN) | from the border box |
| `Element.scrollTo` | 1 (MDN) | a logged stub (elements do not scroll their content here) |
| `Storage`, `createEvent`, `baseURI`, `document.implementation` | 1 each (vuejs, alpine, angular, Wikipedia) | |
| cross-origin `fetch` | 3 (Guardian, Verge, vuejs's banner) | not done: ADR 0011 refuses cross-origin requests |
| `ReadableStream` | 1 (Next.js) | not done: next in line, about a day |
| CSSOM (`sheet`, `styleSheets`) | 1 (BBC) | not done: `insertRule` into a `<style>`, about a day |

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

## Known limits and next items

- `document.implementation.createHTMLDocument()` is not inert: the DOM has one document, so
  its tree is a detached part of the page's (nothing in it renders, and `innerHTML` scripts
  never run, but it shares the page's budget and node limits).
- `IntersectionObserver` ignores ancestors' clipping.
- Next: a second
  document in the core, so `createHTMLDocument` is a real one; `ReadableStream`; CSSOM `sheet`.

## Memory

All JS objects these make (lists, observers, entries, timeline entries) are in the JS heap,
which the page budget already meters. What the host keeps outside it is charged to the JS meter
(`JsMeter`), so the ledger sees it, and is capped:

| Kept outside the JS heap | Charged | Most per page |
|---|---|---|
| an observation (`IntersectionObserver`, `ResizeObserver`) | 2 x its entry | 512 |
| an observer with observations | 2 x its entry | one per observation at most |
| a `MediaQueryList` kept for `change` | its handle | 32 |
| a `MutationObserver` registration (the target is held weakly; options, `attributeFilter`) | 2 x its entry, and the names | 1024 over the page; `attributeFilter` 64 names of 256 bytes, the rest ignored with a warning |
| a `MutationObserver` with registrations | 2 x its entry | one per registration at most |
| a queued `MutationRecord` (the object is in the JS heap) | 2 x its entry + 224 B for its object + 16 B per node it names | 1024 per observer, and 16 384 nodes named by an observer's queue; past either the oldest goes, with one warning until the queue is delivered |
| the core's log of changes (`Dom::take_mutations`), not charged: it holds one bound call's records | | 16 384 records and 1 MB of old values, past it dropped and counted |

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
`--stats`, about 20 KB.
The real `MutationObserver` adds the `MutationRecord` interface: 136 B of JS heap on a page of a few
scripts (338,506 to 338,642 B in the host's meter); the rest is made when a page observes.

## Flash

See the PR (#167) for the image sizes on the P4 and the S3; both stay under the 12 MiB gate.

## Tests

`host/tests/window.rs` (viewport, `matchMedia` and `change`, `resize`, idle callbacks,
`EventTarget`, cookies, `currentScript`, `getElementsBy*`, element interfaces, encoding, user
timing, `dataset`, geometry and namespaces, `createEvent`, `baseURI`, `createHTMLDocument`),
`host/tests/mutation.rs` (a matrix of the write paths and their records, the options, subtree
matching, order and batching of callbacks, `takeRecords`, `disconnect`, option errors, throwing
and looping callbacks, the caps, the meter, the stats, Alpine's pattern, the shim's and the
engine's shadow roots), the core's `dom/tests.rs` (the facade's records), `host/tests/observe.rs`
(first reports and crossings as the page scrolls, thresholds, margins, `unobserve` and
`disconnect`, option checks, resizes, a throwing callback, a change made by script seen without
an outside tick, the cap), and `host/module_tests.rs` (deferred scripts after classic ones).
