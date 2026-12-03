//! Inline `<svg>` icons through the Blitz fork's path-only painter (`svg-path`,
//! docs/m1/svg-icons.md): parsing, fill resolution, fallback to blank, and redraws.

use blitz_dom::{LocalName, Namespace, QualName};

use crate::*;

const W: usize = 1024;
const H: usize = 600;
const WHITE: u16 = 0xffff;
const RED: u16 = 0xf800;
const GREEN: u16 = 0x07e0;
const BLUE: u16 = 0x001f;

/// A page with `css` and `body`, a 100x100 icon box at the top left by default.
fn page(css: &str, body: &str) -> String {
    format!(
        "data:text/html,<style>body{{margin:0}}svg{{display:block;width:100px;height:100px}}\
         {css}</style>{body}"
    )
}

fn open(url: &str) -> Browser<FileNet> {
    let mut b = Browser::new(Config::default(), FileNet::default());
    b.load(url);
    settle(&mut b);
    b
}

fn settle(b: &mut Browser<FileNet>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn frame(b: &mut Browser<FileNet>) -> Vec<u16> {
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    fb
}

fn px(fb: &[u16], x: usize, y: usize) -> u16 {
    fb[y * W + x]
}

/// A full square, and a square with a same-direction hole (filled under nonzero, a hole under
/// evenodd), in a 24-unit viewBox.
const SQUARE: &str = "M0 0h24v24H0z";
const FRAME: &str = "M0 0h24v24H0zM6 6h12v12H6z";

fn icon(attrs: &str, content: &str) -> String {
    format!("<svg id=s viewBox='0 0 24 24' {attrs}>{content}</svg>")
}

#[test]
fn a_stylesheet_colour_fills_icons_without_fill() {
    let body = icon("", &format!("<path d='{SQUARE}'/>"));
    let fb = frame(&mut open(&page("svg{color:rgb(255,0,0)}", &body)));
    assert_eq!(px(&fb, 50, 50), RED);
    assert_eq!(px(&fb, 150, 50), WHITE, "nothing outside the box");
}

#[test]
fn fill_attribute_style_and_groups() {
    let body = [
        // The path's own attribute wins over the CSS colour.
        icon("", &format!("<path fill='rgb(0,0,255)' d='{SQUARE}'/>")),
        // Its style attribute wins over its attribute.
        icon(
            "",
            &format!("<path fill='rgb(0,0,255)' style='fill: rgb(0,255,0)' d='{SQUARE}'/>"),
        ),
        // Inherited from a <g> (and from the root), with a <title> and a comment around it.
        icon(
            "fill='rgb(0,255,0)'",
            &format!("<title>t</title><!-- c --><g fill='rgb(0,0,255)'><path d='{SQUARE}'/></g>"),
        ),
        // currentColor takes the CSS colour; fill='none' draws nothing.
        icon(
            "style='color:rgb(0,255,0)'",
            &format!(
                "<path fill='none' d='{SQUARE}'/><path fill='currentColor' d='M0 0h12v24H0z'/>"
            ),
        ),
    ]
    .concat();
    let fb = frame(&mut open(&page("svg{color:rgb(255,0,0)}", &body)));
    assert_eq!(px(&fb, 50, 50), BLUE);
    assert_eq!(px(&fb, 50, 150), GREEN);
    assert_eq!(px(&fb, 50, 250), BLUE);
    assert_eq!(px(&fb, 25, 350), GREEN);
    assert_eq!(px(&fb, 75, 350), WHITE, "the fill='none' path");
}

#[test]
fn fill_rule_and_opacity() {
    let body = [
        icon("", &format!("<path d='{FRAME}'/>")),
        icon("", &format!("<path fill-rule='evenodd' d='{FRAME}'/>")),
        icon("", &format!("<path fill-opacity='0.5' d='{SQUARE}'/>")),
        icon("", &format!("<g opacity='0.5'><path d='{SQUARE}'/></g>")),
    ]
    .concat();
    let fb = frame(&mut open(&page("svg{color:rgb(255,0,0)}", &body)));
    assert_eq!(px(&fb, 50, 50), RED, "nonzero fills the hole");
    assert_eq!(px(&fb, 10, 110), RED);
    assert_eq!(px(&fb, 50, 150), WHITE, "evenodd leaves the hole");
    // Half red over white: full red, half green and blue.
    for y in [250, 350] {
        let p = px(&fb, 50, y);
        let (r, g) = (p >> 11, (p >> 5) & 63);
        assert_eq!(r, 31, "{p:04x}");
        assert!((30..=33).contains(&g), "{p:04x}");
    }
}

#[test]
fn unsupported_content_stays_blank_but_sized() {
    for content in [
        "<circle cx='12' cy='12' r='12'/>".to_owned(),
        format!("<path stroke='red' d='{SQUARE}'/>"),
        format!("<path transform='scale(2)' d='{SQUARE}'/>"),
        format!("<g transform='scale(2)'><path d='{SQUARE}'/></g>"),
        format!("<path fill='url(%23g)' d='{SQUARE}'/>"),
        format!("<path d='{SQUARE}'/><text>x</text>"),
    ] {
        let mut b = open(&page("svg{color:rgb(255,0,0)}", &icon("", &content)));
        let fb = frame(&mut b);
        assert!(fb.iter().all(|&p| p == WHITE), "{content} drew");
        let doc = b.engine.doc_mut();
        let svg = doc.get_element_by_id("s").unwrap();
        let size = doc.get_node(svg).unwrap().final_layout().size;
        assert_eq!((size.width, size.height), (100.0, 100.0), "{content}");
    }
}

#[test]
fn intrinsic_size_from_attributes_and_view_box() {
    let body = "<svg id=a width='48' height='24'><path d='M0 0h48v24H0z'/></svg>\
                <svg id=b viewBox='0 0 24 12' style='width:100px'><path d='M0 0h24v12H0z'/></svg>";
    let mut b = open(&format!(
        "data:text/html,<style>body{{margin:0;color:rgb(255,0,0)}}svg{{display:block}}</style>{body}"
    ));
    let fb = frame(&mut b);
    let doc = b.engine.doc_mut();
    let size = |id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        let size = doc.get_node(node).unwrap().final_layout().size;
        (size.width, size.height)
    };
    assert_eq!(size("a"), (48.0, 24.0));
    assert_eq!(size("b"), (100.0, 50.0));
    // Without a viewBox, user units are CSS px.
    assert_eq!(px(&fb, 40, 20), RED);
    assert_eq!(px(&fb, 90, 50), RED);
}

fn qual(name: &str) -> QualName {
    QualName::new(None, Namespace::from(""), LocalName::from(name))
}

/// Mutating the icon and re-rendering equals a fresh load of the mutated markup.
fn redraws_like_a_fresh_load(
    css: &str,
    before: &str,
    after: &str,
    mutate: impl FnOnce(&mut Browser<FileNet>),
) {
    let expected = frame(&mut open(&page(css, after)));
    let mut b = open(&page(css, before));
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    mutate(&mut b);
    settle(&mut b);
    b.render_raw(&mut fb, W);
    let differ = (0..W * H).filter(|&i| fb[i] != expected[i]).count();
    assert_eq!(differ, 0, "{differ} pixels differ from a fresh load");
}

#[test]
fn changing_d_fill_or_colour_redraws() {
    let css = "svg{color:rgb(255,0,0)}.g{color:rgb(0,255,0)}";
    let half = "M0 0h12v24H0z";
    let set = |id: &'static str, name: &'static str, value: &'static str| {
        move |b: &mut Browser<FileNet>| {
            let doc = b.engine.doc_mut();
            let node = doc.get_element_by_id(id).unwrap();
            doc.mutate().set_attribute(node, qual(name), value);
        }
    };
    redraws_like_a_fresh_load(
        css,
        &icon("", &format!("<path id=p d='{SQUARE}'/>")),
        &icon("", &format!("<path id=p d='{half}'/>")),
        set("p", "d", "M0 0h12v24H0z"),
    );
    redraws_like_a_fresh_load(
        css,
        &icon("", &format!("<path id=p d='{SQUARE}'/>")),
        &icon(
            "",
            &format!("<path id=p fill='rgb(0,0,255)' d='{SQUARE}'/>"),
        ),
        set("p", "fill", "rgb(0,0,255)"),
    );
    redraws_like_a_fresh_load(
        css,
        &icon("", &format!("<path id=p d='{SQUARE}'/>")),
        &icon("class=g", &format!("<path id=p d='{SQUARE}'/>")),
        set("s", "class", "g"),
    );
}

#[test]
fn appending_a_path_redraws() {
    let css = "svg{color:rgb(255,0,0)}";
    redraws_like_a_fresh_load(
        css,
        &icon("", "<path d='M0 0h12v24H0z'/>"),
        &icon("", "<path d='M0 0h12v24H0z'/><path d='M12 0h12v24H12z'/>"),
        |b| {
            let doc = b.engine.doc_mut();
            let svg = doc.get_element_by_id("s").unwrap();
            let mut m = doc.mutate();
            let path = m.create_element(
                QualName::new(
                    None,
                    Namespace::from("http://www.w3.org/2000/svg"),
                    LocalName::from("path"),
                ),
                vec![],
            );
            m.set_attribute(path, qual("d"), "M12 0h12v24H12z");
            m.append_children(svg, &[path]);
        },
    );
}
