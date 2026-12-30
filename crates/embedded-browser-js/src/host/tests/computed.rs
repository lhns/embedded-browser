//! `getComputedStyle`: resolved values from the style flush and the last layout (host/computed.rs,
//! and `computed.rs` in the core).

use super::Page;

const PAGE: &str = "<style>
    :root { --column-min-width: 300px; --inh: 12px }
    body { margin: 0 }
    #wrap { width: 200px; --own: 7px }
    #auto.x { padding-left: 33px }
    #pct { padding: 10% 5%; margin-left: 25%; background-color: red; color: rgba(0, 0, 255, 0.5);
           float: left }
    #auto { padding: 10px; border: 2px solid black }
    #bb { box-sizing: border-box; width: 100px; padding: 10px; border: 2px solid black; height: 40px }
    #grid { display: grid; gap: 5px 7px; grid-template-columns: 1fr 1fr }
    #hidden { display: none; width: 50px; --gone: 1px }
    #pseudo::before { content: 'x'; color: green; display: block; height: 11px }
    #inl { padding: 3px }
    #mw { width: 300px; max-width: 100px; height: 10px }
  </style>
  <body>
  <div id=wrap>
    <div id=pct></div>
    <div id=auto>a</div>
    <div id=bb></div>
    <div id=mw></div>
    <div id=grid><i>1</i><i>2</i></div>
    <div id=hidden><span id=under>u</span></div>
    <div id=pseudo>p</div>
    <span id=inl>i</span>
  </div>
  <script>0</script></body>";

fn run(js: &str) -> (Vec<String>, Page) {
    let mut p = Page::open(PAGE);
    let out = p.run(js);
    (out, p)
}

#[test]
fn custom_properties_inherited_and_own() {
    let (out, p) = run("const $ = id => document.getElementById(id);
         const cs = getComputedStyle($('auto'));
         console.log(cs.getPropertyValue('--column-min-width'), cs.getPropertyValue('--own'),
                     getComputedStyle($('wrap')).getPropertyValue('--own'),
                     '[' + cs.getPropertyValue('--nope') + ']',
                     getComputedStyle($('wrap')).getPropertyValue('--inh'))");
    assert_eq!(out, ["300px 7px 7px [] 12px"], "{:?}", p.lines());
}

#[test]
fn percent_padding_and_margin_resolve_to_px_from_layout() {
    let (out, p) = run(
        "const cs = getComputedStyle(document.getElementById('pct'));
         console.log(cs.paddingLeft, cs.paddingTop, cs.paddingRight, cs.marginLeft, cs.padding,
                     cs.marginTop)",
    );
    // 10% of the 200px container is 20px; 5% is 10px; 25% is 50px.
    assert_eq!(
        out,
        ["10px 20px 10px 50px 20px 10px 0px"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn width_and_height_are_used_values() {
    let (out, p) = run("const $ = id => document.getElementById(id);
         const a = getComputedStyle($('auto')), b = getComputedStyle($('bb')),
               w = getComputedStyle($('wrap'));
         console.log(w.width, a.width, parseFloat(a.height) > 0, a.boxSizing, b.width, b.height, b.boxSizing,
                     getComputedStyle($('inl')).width, getComputedStyle($('hidden')).width)");
    // Auto block: 200 - 2*10 padding - 2*2 border; the content box of `auto`, the border box of
    // `#bb`. A non-replaced inline and a `display: none` box give the computed value.
    assert_eq!(
        out,
        ["200px 176px true content-box 100px 40px border-box auto 50px"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn camel_case_and_names_agree_and_values_serialise_like_stylo() {
    let (out, p) = run(
        "const cs = getComputedStyle(document.getElementById('pct'));
         console.log(cs.backgroundColor, cs.getPropertyValue('background-color'), cs.color,
                     cs.cssFloat, cs.getPropertyValue('float'), cs.display,
                     cs.getPropertyValue('Display'), cs.opacity, cs.cssText === '',
                     cs.getPropertyPriority('color') === '', cs.parentRule)",
    );
    assert_eq!(
        out,
        [
            "rgb(255, 0, 0) rgb(255, 0, 0) rgba(0, 0, 255, 0.5) left left block block 1 true true null"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn shorthands_serialise_from_their_longhands() {
    let (out, p) = run("const $ = id => document.getElementById(id);
         const g = getComputedStyle($('grid')), a = getComputedStyle($('auto'));
         console.log(g.gap, g.rowGap, g.columnGap, a.padding, a.border, a.borderWidth,
                     getComputedStyle($('pct')).padding, getComputedStyle($('pct')).margin)");
    assert_eq!(
        out,
        ["5px 7px 5px 7px 10px 2px solid rgb(0, 0, 0) 2px 20px 10px 0px 0px 0px 50px"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_read_after_a_change_sees_it_without_a_frame() {
    let (out, p) = run("const el = document.getElementById('auto');
         const cs = getComputedStyle(el);
         console.log(cs.color);
         el.style.color = 'rgb(1, 2, 3)';
         console.log(cs.color, getComputedStyle(el).paddingLeft);
         el.className = 'x';
         console.log(getComputedStyle(el).paddingLeft);
         el.style.setProperty('--live', '9px');
         console.log(getComputedStyle(el).getPropertyValue('--live'))");
    assert_eq!(
        out,
        ["rgb(0, 0, 0)", "rgb(1, 2, 3) 10px", "33px", "9px"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn objects_are_new_per_call_and_live() {
    let (out, p) = run("const el = document.getElementById('auto');
         const a = getComputedStyle(el);
         console.log(a !== getComputedStyle(el), a !== el.style, getComputedStyle(el) !== getComputedStyle(el));
         el.style.opacity = '0.5';
         console.log(a.opacity)");
    assert_eq!(out, ["true true true", "0.5"], "{:?}", p.lines());
}

#[test]
fn display_none_unstyled_descendants_and_detached_elements() {
    let (out, p) = run("const $ = id => document.getElementById(id);
         const h = getComputedStyle($('hidden')), u = getComputedStyle($('under'));
         console.log(h.display, h.width, h.getPropertyValue('--gone'), h.length > 100);
         console.log('[' + u.display + ']', '[' + u.color + ']', u.length > 100, '[' + u.getPropertyValue('--inh') + ']');
         const d = document.createElement('div');
         d.style.color = 'red';
         const c = getComputedStyle(d);
         console.log('[' + c.color + ']', c.length, '[' + c.getPropertyValue('--inh') + ']');
         document.body.appendChild(d);
         console.log(getComputedStyle(d).color, getComputedStyle(d).length > 100)");
    assert_eq!(
        out,
        [
            "none 50px 1px true",
            "[inline] [rgb(0, 0, 0)] true [12px]",
            "[] 0 []",
            "rgb(255, 0, 0) true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn pseudo_elements() {
    let (out, p) = run("const el = document.getElementById('pseudo');
         const b = getComputedStyle(el, '::before'), c = getComputedStyle(el, ':before');
         const af = getComputedStyle(el, '::after');
         console.log(b.content, b.color, c.color, b.display, b.height, '[' + af.content + ']',
                     af.length > 100, getComputedStyle(el, '::marker').length, getComputedStyle(el, '').color,
                     getComputedStyle(el, null).color, getComputedStyle(el, undefined).color,
                     getComputedStyle(el, '::first-line').color === '', b.length > 100)");
    assert_eq!(
        out,
        [
            "\"x\" rgb(0, 128, 0) rgb(0, 128, 0) block 11px [none] true 0 rgb(0, 0, 0) rgb(0, 0, 0) rgb(0, 0, 0) true true"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn writes_throw_and_length_and_item_list_the_names() {
    let (out, p) = run("const el = document.getElementById('wrap');
         const cs = getComputedStyle(el);
         const err = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         const names = [];
         for (let i = 0; i < cs.length; i++) names.push(cs.item(i));
         console.log(err(() => cs.setProperty('color', 'red')), err(() => cs.removeProperty('color')),
                     err(() => { cs.color = 'red'; }), err(() => { cs.cssText = 'color: red'; }),
                     err(() => { delete cs.color; }), cs.color);
         console.log(cs.length > 100, names.includes('color'), names.includes('width'),
                     names.includes('--own'), names.includes('--column-min-width'),
                     cs[0] === cs.item(0), cs.item(cs.length) === '', cs[cs.length], String(cs));");
    assert_eq!(
        out,
        [
            "NoModificationAllowedError NoModificationAllowedError NoModificationAllowedError NoModificationAllowedError NoModificationAllowedError rgb(0, 0, 0)",
            "true true true true true true true undefined [object CSSStyleDeclaration]"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_non_element_is_a_type_error() {
    let (out, p) = run("const err = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         console.log(err(() => getComputedStyle()), err(() => getComputedStyle(null)),
                     err(() => getComputedStyle({})), err(() => getComputedStyle(document)),
                     err(() => getComputedStyle(document.createTextNode('t'))),
                     err(() => getComputedStyle(document.body)), typeof getComputedStyle(document.body))");
    assert_eq!(
        out,
        ["TypeError TypeError TypeError TypeError TypeError ok object"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn a_resize_observer_callback_reads_the_computed_custom_properties_and_padding() {
    // What Home Assistant's sections view reads in its observer: the column minimum width and
    // the horizontal padding and gap of the container.
    let mut p = Page::open(
        "<style>:root { --column-min-width: 300px } body { margin: 0 }
           #c { --column-gap: 8px; padding: 0 16px; column-gap: 8px; width: 700px; height: 40px }</style>
         <div id=c></div><script>0</script>",
    );
    p.run(
        "new ResizeObserver(es => {
           const cs = getComputedStyle(es[0].target);
           console.log('ro', cs.getPropertyValue('--column-min-width'), cs.paddingLeft, cs.paddingRight,
                       cs.columnGap, parseFloat(cs.paddingLeft) + parseFloat(cs.paddingRight),
                       es[0].contentRect.width);
         }).observe(document.getElementById('c'))",
    );
    p.advance(5);
    assert!(p.has("ro 300px 16px 16px 8px 32 700"), "{:?}", p.lines());
}

#[test]
fn a_style_flush_keeps_the_damage_for_the_next_frame() {
    // Stylo adds the damage of each restyle to the node's, so a restyle made for a computed
    // read does not hide the change from the frame's repaint.
    let mut p = Page::open(
        "<style>body { margin: 0 } #b { width: 100px; height: 100px; background: rgb(255, 0, 0) }</style>
         <div id=b></div><script>0</script>",
    );
    let cfg = embedded_browser::Config::default();
    let (w, h) = (usize::from(cfg.width), usize::from(cfg.height));
    let mut fb = vec![0u16; w * h];
    p.b.render_raw(&mut fb, w);
    let before = fb.clone();
    p.b.host_mut().queue_eval(
        "const el = document.getElementById('b');
         el.style.background = 'rgb(0, 0, 255)';
         getComputedStyle(el).backgroundColor;
         getComputedStyle(el).backgroundColor;
         // A second restyle, with no damage of its own, before the frame's: it must add to the
         // first one's damage, not replace it.
         el.style.setProperty('--note', '1')",
    );
    p.b.tick();
    let damage = p.b.render_raw(&mut fb, w);
    p.b.invalidate();
    let mut fresh = vec![0u16; w * h];
    p.b.render_raw(&mut fresh, w);
    let changed: Vec<usize> = (0..w * h).filter(|&i| before[i] != fresh[i]).collect();
    assert!(!changed.is_empty(), "the change shows");
    let missed = (0..w * h).filter(|&i| fb[i] != fresh[i]).count();
    assert_eq!(
        missed, 0,
        "{missed} pixels differ from a full render; {damage:?}"
    );
    assert!(
        changed.iter().all(|&i| damage
            .iter()
            .any(|r| r.contains((i % w) as u16, (i / w) as u16))),
        "a changed pixel is outside the damage: {damage:?}"
    );
}

#[test]
fn a_missing_pseudo_element_has_the_initial_values_and_what_it_inherits() {
    let (out, p) = run("const el = document.getElementById('inl');
         const b = getComputedStyle(el, '::before');
         console.log(b.content, b.display, b.color, b.getPropertyValue('--inh'), b.length > 100)");
    assert_eq!(
        out,
        ["none inline rgb(0, 0, 0) 12px true"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn unknown_names_are_not_members_and_custom_names_are_exact() {
    let (out, p) = run("const el = document.getElementById('wrap');
         el.style.setProperty('--myVar', '5px');
         const cs = getComputedStyle(el);
         console.log(String(cs.fooBar), String(cs['']), String(cs[-1]), String(cs['-1']), String(cs.nope),
                     cs.hasOwnProperty('fooBar'), 'display' in cs, 'fooBar' in cs, 'color' in cs, 0 in cs, 100000 in cs,
                     cs['--myVar'], cs.getPropertyValue('--myVar'), '[' + cs['--myvar'] + ']',
                     '[' + cs.getPropertyValue('fooBar') + ']', cs.getPropertyValue('DISPLAY'),
                     cs.backgroundColor, cs['background-color'])");
    assert_eq!(
        out,
        [
            "undefined undefined undefined undefined undefined false true false true true false 5px 5px [] [] block rgba(0, 0, 0, 0) rgba(0, 0, 0, 0)"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn item_converts_its_argument_like_an_unsigned_long() {
    let (out, p) = run("const cs = getComputedStyle(document.body);
         const first = cs.item(0);
         console.log(first !== '', cs.item(NaN) === first, cs.item('x') === first, cs.item(undefined) === first,
                     cs.item(1.9) === cs.item(1), cs.item(-1) === '', cs.item(4294967296) === first)");
    assert_eq!(
        out,
        ["true true true true true true true"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn length_and_item_index_a_long_list_of_custom_properties_in_linear_time() {
    let mut p = Page::open("<body><div id=e></div><script>0</script></body>");
    let t = std::time::Instant::now();
    let out = p.run(
        "const e = document.getElementById('e');
         let css = ''; for (let i = 0; i < 1000; i++) css += '--p' + i + ':' + i + 'px;';
         e.style.cssText = css;
         const cs = getComputedStyle(e);
         const n = cs.length; let seen = 0, last = '';
         for (let i = 0; i < n; i++) { const name = cs[i]; if (name.startsWith('--p')) { seen++; last = name; } }
         console.log(n > 1000, seen, cs.item(n - 1).startsWith('--p'), cs[n] === undefined)",
    );
    assert_eq!(out, ["true 1000 true true"], "{:?}", p.lines());
    // Building the whole list at each read takes minutes; a read that indexes takes under a second.
    assert!(t.elapsed().as_secs() < 20, "{:?}", t.elapsed());
}

#[test]
fn a_width_written_in_the_same_call_is_read_back_not_the_last_layouts() {
    let (out, p) = run("const el = document.getElementById('bb');
         const before = getComputedStyle(el).width;
         el.style.width = '123px';
         const w1 = getComputedStyle(el).width;
         el.style.width = '77px';
         console.log(before, w1, getComputedStyle(el).width);
         el.style.width = '50%';
         console.log(getComputedStyle(el).width)");
    // `#bb` has a 100px border box laid out; a percentage is not a definite length, so the
    // last layout's value stays until the next frame.
    assert_eq!(out, ["100px 123px 77px", "100px"], "{:?}", p.lines());
}

#[test]
fn transform_is_none_or_a_matrix() {
    let (out, p) = run("const el = document.getElementById('bb');
         const t = v => { el.style.transform = v; return getComputedStyle(el).transform; };
         console.log(t('none'), '|', t('translate(10px, 20px)'), '|', t('scale(2)'), '|',
                     t('translate(50%, 0) scale(0.5, 2)'), '|', t('translateZ(5px)'), '|', t('rotate(90deg)'));");
    let got = &out[0];
    let parts: Vec<_> = got.split(" | ").collect();
    assert_eq!(parts[0], "none", "{got}");
    assert_eq!(parts[1], "matrix(1, 0, 0, 1, 10, 20)", "{got}");
    assert_eq!(parts[2], "matrix(2, 0, 0, 2, 0, 0)", "{got}");
    // The `#bb` border box is 100 by 40 px: 50% is 50 px.
    assert_eq!(parts[3], "matrix(0.5, 0, 0, 2, 50, 0)", "{got}");
    assert_eq!(
        parts[4], "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 5, 1)",
        "{got}"
    );
    assert!(
        parts[5].starts_with("matrix(") && parts[5].contains(", 1, -1, "),
        "{got}"
    );
    let _ = p;
}

#[test]
fn members_fall_through_to_the_prototype_and_in_tells_properties_from_unset_custom_ones() {
    let (out, p) = run("const el = document.getElementById('wrap');
         const cs = getComputedStyle(el);
         const t = f => { try { return String(f()); } catch (e) { return 'E ' + e.name; } };
         console.log(t(() => cs.hasOwnProperty('display')), t(() => cs.hasOwnProperty('fooBar')),
                     t(() => cs.hasOwnProperty('--own')), t(() => cs.hasOwnProperty('--nope')),
                     t(() => cs.hasOwnProperty(0)), t(() => cs.hasOwnProperty('getPropertyValue')),
                     t(() => typeof cs.constructor), t(() => cs.valueOf() === cs), t(() => cs.toString()),
                     t(() => Object.prototype.isPrototypeOf.call(Object.prototype, cs)));
         console.log('getPropertyValue' in cs, 'item' in cs, 'length' in cs, 'cssText' in cs, 'parentRule' in cs,
                     'hasOwnProperty' in cs, '--own' in cs, '--nope' in cs, 'display' in cs, 'fooBar' in cs)");
    assert_eq!(
        out,
        [
            "true false true false true false function true [object CSSStyleDeclaration] true",
            "true true true true true true true false true false"
        ],
        "{:?}",
        p.lines()
    );
}

#[test]
fn only_custom_properties_with_a_value_are_listed_and_length_agrees_with_item() {
    let (out, p) = run("const el = document.getElementById('wrap');
         el.style.cssText = '--ok: 1px; --bad: var(--missing); --also: 2px';
         const cs = getComputedStyle(el);
         const names = [];
         for (let i = 0; i < cs.length; i++) names.push(cs[i]);
         const customs = names.filter(n => n.startsWith('--'));
         console.log(names.length === cs.length, names.every(n => typeof n === 'string' && n !== ''),
                     cs[cs.length] === undefined, customs.includes('--ok'), customs.includes('--also'),
                     customs.includes('--bad'), '--bad' in cs, '[' + cs.getPropertyValue('--bad') + ']')");
    assert_eq!(
        out,
        ["true true true true true false false []"],
        "{:?}",
        p.lines()
    );
}

#[test]
fn only_layout_damage_makes_a_written_px_width_win() {
    let (out, p) = run("const el = document.getElementById('mw');
         const w = () => getComputedStyle(el).width;
         const laid = w();
         el.style.color = 'red';
         const repaint = w();
         el.style.width = '400px';
         console.log(laid, repaint, w())");
    // `max-width` makes the used width 100px under a specified 300px; a color change leaves it.
    // A written width is read back as written, even where `max-width` would clamp it (a gap).
    assert_eq!(out, ["100px 100px 400px"], "{:?}", p.lines());
}

#[test]
fn a_cascade_made_on_demand_is_kept_by_its_object_until_a_write_and_is_counted() {
    use embedded_browser::{ScriptHost, style_cascades};
    let mut p = Page::open(PAGE);
    // What the meter holds beside the JS heap: the heap itself moves by tables doubling.
    let held = |p: &Page| {
        let host = p.b.host();
        host.meter().expect("a page").used() - host.heap_bytes().expect("a page")
    };
    let used0 = held(&p);
    let c0 = style_cascades();
    let out = p.run(
        "window.under = document.getElementById('under');
         window.cs = getComputedStyle(under);
         console.log(cs.color, cs.display, cs.getPropertyValue('--inh'), cs.length > 100);
         window.after = getComputedStyle(document.getElementById('inl'), '::after');
         console.log(after.content, after.content)",
    );
    assert_eq!(
        out,
        ["rgb(0, 0, 0) inline 12px true", "none none"],
        "{:?}",
        p.lines()
    );
    // One cascade for `under`, one for the missing `::after` of `inl`: the repeated reads hit.
    assert_eq!(style_cascades() - c0, 2, "{:?}", p.lines());
    let used1 = held(&p);
    assert!(used1 >= used0 + 2 * 2048, "{used0} {used1}");
    // A write makes the cascade stale: the next read makes it again, and sees the write.
    let c1 = style_cascades();
    let out = p.run(
        "under.style.color = 'red';
         console.log(cs.color, cs.color)",
    );
    assert_eq!(out, ["rgb(255, 0, 0) rgb(255, 0, 0)"], "{:?}", p.lines());
    assert_eq!(style_cascades() - c1, 1, "{:?}", p.lines());
    // The bytes go with the objects. Measured from here: the write's script grew the heap by a
    // few KB of its own, which hid the release when compared with the reading before it.
    let used_w = p.b.host().meter().expect("a page").used();
    p.run("window.cs = null; window.after = null");
    p.b.host_mut().gc();
    p.advance(10_001);
    let used2 = p.b.host().meter().expect("a page").used();
    assert!(
        used2 + 2 * 2048 <= used_w,
        "{used0} {used1} {used_w} {used2}"
    );
}
