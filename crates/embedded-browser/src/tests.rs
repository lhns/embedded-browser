//! Damage and limits tests against the engine (the public API has no DOM mutation yet).

use std::path::Path;

use blitz_dom::{BaseDocument, LocalName, Namespace, QualName};

use crate::*;

const W: usize = 1024;
const H: usize = 600;

fn page_url(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testpages")
        .join(name);
    url::Url::from_file_path(std::path::absolute(path).unwrap())
        .unwrap()
        .to_string()
}

fn settle<N: Net>(b: &mut Browser<N>) {
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return;
        }
    }
    panic!("page did not settle");
}

fn open(url: &str, config: Config) -> Browser<FileNet> {
    let mut b = Browser::new(config, FileNet::default());
    b.load(url);
    settle(&mut b);
    b
}

fn full_frame<N: Net>(b: &mut Browser<N>) -> Vec<u16> {
    b.invalidate();
    let mut fb = vec![0u16; W * H];
    b.render_raw(&mut fb, W);
    fb
}

fn qual(name: &str) -> QualName {
    QualName::new(None, Namespace::from(""), LocalName::from(name))
}

/// Render the dashboard (or `url`), mutate it, render incrementally, and check that the
/// updated framebuffer equals a fresh full render of the mutated page.
fn damage_case(mutate: impl FnOnce(&mut BaseDocument)) -> DamageRects {
    damage_case_on(&page_url("dashboard.html"), mutate)
}

fn damage_case_on(url: &str, mutate: impl FnOnce(&mut BaseDocument)) -> DamageRects {
    let mut b = open(url, Config::default());
    let mut fb = vec![0u16; W * H];
    let first = b.render_raw(&mut fb, W);
    assert_eq!(first.area(), (W * H) as u32, "first render is full");
    let before = fb.clone();

    mutate(b.engine.doc_mut());
    settle(&mut b);
    let damage = b.render_raw(&mut fb, W);
    let fresh = full_frame(&mut b);

    let changed = (0..W * H).filter(|&i| before[i] != fresh[i]).count();
    assert!(changed > 0, "the mutation changed no pixels");
    let missed: Vec<_> = (0..W * H)
        .filter(|&i| fb[i] != fresh[i])
        .map(|i| (i % W, i / W))
        .collect();
    assert!(
        missed.is_empty(),
        "{} pixels differ from a full render, first at {:?}; damage {damage:?}",
        missed.len(),
        missed.first()
    );
    // Every changed pixel lies in a reported rect.
    for i in (0..W * H).filter(|&i| before[i] != fresh[i]) {
        let (x, y) = ((i % W) as u16, (i / W) as u16);
        assert!(
            damage.iter().any(|r| r.contains(x, y)),
            "({x},{y}) not in damage"
        );
    }
    damage
}

#[test]
fn class_toggle_redraws_only_the_card() {
    let damage = damage_case(|doc| {
        let card = doc.get_element_by_id("card-1").expect("card-1");
        doc.mutate().set_attribute(card, qual("class"), "card on");
    });
    let share = f64::from(damage.area()) / (W * H) as f64;
    assert!(
        share < 0.25,
        "damage covers {share:.2} of the screen: {damage:?}"
    );
}

#[test]
fn text_edit_redraws_only_the_text() {
    let damage = damage_case(|doc| {
        let span = doc.get_element_by_id("temp-4").expect("temp-4");
        let text = doc.get_node(span).unwrap().children[0];
        doc.mutate().set_node_text(text, "25.0\u{a0}°C");
    });
    let share = f64::from(damage.area()) / (W * H) as f64;
    assert!(
        share < 0.05,
        "damage covers {share:.3} of the screen: {damage:?}"
    );
}

#[test]
fn list_insertion_redraws_everything_it_shifts() {
    // M0: the new <li> grows the sidebar and resizes cards that carry no restyle damage;
    // only the bounds diff catches them.
    damage_case(|doc| {
        let list = doc.get_element_by_id("status").expect("status");
        let mut m = doc.mutate();
        let li = m.create_element(
            QualName::new(
                None,
                Namespace::from("http://www.w3.org/1999/xhtml"),
                LocalName::from("li"),
            ),
            vec![],
        );
        let text = m.create_text_node("Doorbell rang");
        m.append_children(li, &[text]);
        m.append_children(list, &[li]);
    });
}

#[test]
fn idle_page_renders_nothing() {
    let mut b = open(&page_url("dashboard.html"), Config::default());
    let mut fb = vec![0u16; W * H];
    assert!(!b.render_raw(&mut fb, W).is_empty());
    assert!(!b.tick());
    assert!(b.render_raw(&mut fb, W).is_empty());
}

struct Target(Vec<u16>);

impl embedded_graphics_core::geometry::OriginDimensions for Target {
    fn size(&self) -> embedded_graphics_core::prelude::Size {
        embedded_graphics_core::prelude::Size::new(W as u32, H as u32)
    }
}

impl embedded_graphics_core::draw_target::DrawTarget for Target {
    type Color = embedded_graphics_core::pixelcolor::Rgb565;
    type Error = std::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = embedded_graphics_core::Pixel<Self::Color>>,
    {
        use embedded_graphics_core::prelude::IntoStorage;
        for embedded_graphics_core::Pixel(p, c) in pixels {
            self.0[p.y as usize * W + p.x as usize] = c.into_storage();
        }
        Ok(())
    }
}

#[test]
fn draw_target_matches_raw_framebuffer() {
    let mut b = open(&page_url("links.html"), Config::default());
    let raw = full_frame(&mut b);
    b.invalidate();
    let mut t = Target(vec![0; W * H]);
    let damage = b.render(&mut t).unwrap();
    assert_eq!(
        damage.as_slice().len(),
        1,
        "full-width bands merge into one rect"
    );
    assert_eq!(t.0, raw);
    assert!(raw.iter().any(|&p| p != raw[0]), "blank frame");
}

fn document_text(b: &mut Browser<FileNet>) -> String {
    let doc = b.engine.doc_mut();
    doc.tree()
        .iter()
        .filter_map(|(_, n)| n.text_data().map(|t| t.content.to_string()))
        .collect()
}

#[test]
fn oversized_document_is_cut_not_refused() {
    let mut config = Config::default();
    config.limits.document_bytes = 1024;
    let mut b = open(&page_url("dashboard.html"), config);
    let text = document_text(&mut b);
    assert!(text.contains("Page cut short"));
    assert!(!text.contains("larger than"));
    assert_eq!(*b.load_status(), LoadStatus::Loaded);
}

#[test]
fn oversized_images_become_placeholders() {
    // article.html embeds three 160x110 PNGs as data: URLs. Over a cap of 100 x 100 they are
    // decoded at 1/2 (80 x 55); under 1/8 of them (20 x 14), placeholders.
    let sizes = |pixels: u64| {
        let mut config = Config::default();
        config.limits.image_pixels = pixels;
        let mut b = open(&page_url("article.html"), config);
        img_sizes(&mut b)
    };
    let scaled = sizes(100 * 100);
    assert!(!scaled.is_empty());
    assert!(scaled.iter().all(|&s| s == (80, 55)), "{scaled:?}");
    let grey = sizes(200);
    assert!(!grey.is_empty());
    assert!(grey.iter().all(|&s| s == (1, 1)), "{grey:?}");
}

fn img_sizes(b: &mut Browser<FileNet>) -> Vec<(u32, u32)> {
    let doc = b.engine.doc_mut();
    doc.tree()
        .iter()
        .filter(|(_, n)| n.data.is_element_with_tag_name(&LocalName::from("img")))
        .filter_map(|(_, n)| {
            n.element_data()?
                .raster_image_data()
                .map(|i| (i.width, i.height))
        })
        .collect()
}

#[test]
fn missing_page_shows_an_error_page() {
    let mut b = open(&page_url("does-not-exist.html"), Config::default());
    assert!(document_text(&mut b).contains("could not be loaded"));
}

#[test]
fn data_url_document_loads_without_net() {
    let mut b = open(
        "data:text/html,<p style='background:rgb(255,0,0);height:600px'>x</p>",
        Config::default(),
    );
    let fb = full_frame(&mut b);
    assert_eq!(fb[100 * W + 500], 0xf800, "red");
}

/// A table with a caption and a paragraph after it (our Blitz fork lays captions out).
const CAPTION_PAGE: &str = "data:text/html,<style>body{margin:0}table{border:1px solid;    width:200px}caption{padding:4px}p{margin:0}</style><table id=t><caption id=c>Lindmoor    </caption><tr><td>Country</td><td>Northland</td></tr></table><p id=after>after</p>";

#[test]
fn table_caption_sits_above_the_table_box() {
    let mut b = open(CAPTION_PAGE, Config::default());
    let doc = b.engine.doc_mut();
    let layout = |id: &str| {
        let node = doc.get_element_by_id(id).expect(id);
        *doc.get_node(node).unwrap().final_layout()
    };
    let (table, caption, after) = (layout("t"), layout("c"), layout("after"));
    assert!(caption.size.height > 10.0, "caption laid out: {caption:?}");
    // The caption is positioned relative to the table box, above it.
    assert_eq!(caption.location.y, -caption.size.height);
    assert_eq!(caption.size.width, table.size.width);
    // The table box starts below the caption, and what follows starts below the table.
    assert_eq!(table.location.y, caption.size.height);
    assert_eq!(after.location.y, table.location.y + table.size.height);
}

#[test]
fn caption_edit_redraws_like_a_full_render() {
    damage_case_on(CAPTION_PAGE, |doc| {
        let caption = doc.get_element_by_id("c").expect("caption");
        let text = doc.get_node(caption).unwrap().children[0];
        doc.mutate()
            .set_node_text(text, "A caption long enough to wrap onto a second line");
    });
}

#[test]
fn text_inputs_are_size_characters_wide() {
    let mut b = open(
        "data:text/html,<style>input{font-size:10px;padding:0;border:0}</style>\
         <input id=a><input id=b size=5>",
        Config::default(),
    );
    let doc = b.engine.doc_mut();
    let width = |id: &str| {
        let node = doc.get_element_by_id(id).expect(id);
        doc.get_node(node).unwrap().final_layout().size.width
    };
    // 0.6em per character, 20 characters by default (our Blitz fork).
    assert_eq!(width("a"), 120.0);
    assert_eq!(width("b"), 30.0);
}

#[test]
fn empty_input_shows_its_placeholder() {
    let non_white = |input: &str| {
        let page = format!(
            "data:text/html,<style>body{{margin:0}}input{{font-size:20px;border:0;             background:white}}</style>{input}"
        );
        let mut b = open(&page, Config::default());
        let fb = full_frame(&mut b);
        (0..40 * W).filter(|&i| fb[i] != 0xffff).count()
    };
    assert_eq!(non_white("<input>"), 0);
    // The placeholder paints in grey (Chromium's #757575), via our Blitz fork.
    let placeholder = non_white("<input placeholder=MMMMMMMM>");
    assert!(placeholder > 50, "{placeholder} non-white pixels");
}

#[test]
fn angled_linear_gradient_matches_the_spec() {
    let mut b = open(
        "data:text/html,<style>body{margin:0}div{width:300px;height:200px;\
         background:linear-gradient(160deg,red,blue 60%)}</style><div></div>",
        Config::default(),
    );
    let fb = full_frame(&mut b);
    // Expected sRGB values from the css-images gradient line for a 300x200 box at 160deg;
    // RGB565 rounds each channel to within 4 (red, blue) of them.
    for (x, y, (r, b)) in [
        (5, 5, (245, 10)),
        (295, 5, (100, 155)),
        (150, 100, (42, 213)),
    ] {
        let p = fb[y * W + x];
        let (pr, pb) = (
            u32::from(p >> 11) * 255 / 31,
            u32::from(p & 0x1f) * 255 / 31,
        );
        assert!(
            pr.abs_diff(r) <= 5 && pb.abs_diff(b) <= 5 && (p >> 5) & 0x3f == 0,
            "({x},{y}): {pr},{pb} vs {r},{b}"
        );
    }
}

#[test]
fn a_restyled_list_item_paints_its_own_marker() {
    // Our Blitz fork shares one marker layout between items of the same style; the marker
    // must still take its colour from the item painted.
    let page = |b_class: &str| {
        format!(
            "data:text/html,<style>body{{margin:0;font-size:40px}}ul{{margin:0}}li{{color:black}}\
             li.r{{color:red}}</style><ul><li id=a>one</li><li id=b class='{b_class}'>two</li></ul>"
        )
    };
    let mut fresh = open(&page("r"), Config::default());
    let expected = full_frame(&mut fresh);
    let mut b = open(&page(""), Config::default());
    let id = b.engine.doc_mut().get_element_by_id("b").expect("b");
    b.engine
        .doc_mut()
        .mutate()
        .set_attribute(id, qual("class"), "r");
    settle(&mut b);
    let actual = full_frame(&mut b);
    // The second bullet (left of the text, second line) is red in both.
    let red = (0..W * H).filter(|&i| expected[i] == 0xf800).count();
    assert!(red > 100, "red text and bullet drawn");
    let differ = (0..W * H).filter(|&i| actual[i] != expected[i]).count();
    assert_eq!(differ, 0, "{differ} pixels differ from a fresh load");
}

#[test]
fn the_table_conversion_equals_the_dither_formula() {
    use crate::pixel::{BAYER, to_rgb565};
    use embedded_graphics_core::pixelcolor::Rgb565;
    // Every alpha and channel value at every threshold position, as premultiplied pixels.
    let mut line = Vec::new();
    for a in 0..=255u32 {
        for c in 0..=255u32 {
            line.extend([c.min(a), (c * 7 % 256).min(a), (255 - c).min(a), a].map(|v| v as u8));
        }
    }
    // Not a multiple of 4 pixels, as a damage rect can be: the remainder path too.
    line.truncate(line.len() - 4);
    for y in 0..4 {
        for x0 in 0..4 {
            let mut out = Vec::new();
            Rgb565::convert_row(&line, x0, y, &mut out);
            for (col, (p, got)) in line.chunks_exact(4).zip(out).enumerate() {
                let over = |c: u8| u32::from(c) + 255 - u32::from(p[3]);
                let t = BAYER[y as usize][(x0 as usize + col) & 3];
                assert_eq!(
                    got,
                    to_rgb565(over(p[0]), over(p[1]), over(p[2]), t),
                    "{p:?}"
                );
            }
        }
    }
}

#[test]
fn images_are_charged_for_the_raster_peak() {
    // article.html embeds three 160x110 PNGs: RGBA plus vello's copy is 8 B per pixel
    // (docs/m1/streaming-and-images.md); at 4 B the APOD pages passed the ledger and peaked
    // at 11.4-12 MB.
    let b = open(&page_url("article.html"), Config::default());
    assert_eq!(b.engine.image_bytes(), 3 * 160 * 110 * 8);
}

/// A browser drawing in gray format `P` (ADR 0012), with `url` loaded.
fn open_gray<P: PanelPixel>(url: &str) -> Browser<FileNet, NoStore, NoScripts, P> {
    let mut b = Browser::new(Config::default(), FileNet::default()).with_format::<P>();
    b.load(url);
    for _ in 0..1000 {
        b.tick();
        if b.is_idle() {
            return b;
        }
    }
    panic!("page did not settle");
}

#[test]
fn gray_damage_equals_a_full_render() {
    use embedded_graphics_core::pixelcolor::{BinaryColor, Gray2, Gray4};
    fn case<P: PanelPixel<Px = u8>>() {
        let mut b = open_gray::<P>(&page_url("dashboard.html"));
        let mut fb = vec![0u8; W * H];
        b.render_raw(&mut fb, W);
        assert!(fb.iter().all(|&v| v <= P::WHITE));
        let before = fb.clone();
        let doc = b.engine.doc_mut();
        let card = doc.get_element_by_id("card-1").expect("card-1");
        doc.mutate().set_attribute(card, qual("class"), "card on");
        for _ in 0..1000 {
            b.tick();
            if b.is_idle() {
                break;
            }
        }
        let damage = b.render_raw(&mut fb, W);
        b.invalidate();
        let mut fresh = vec![0u8; W * H];
        b.render_raw(&mut fresh, W);
        assert_ne!(before, fresh, "the mutation changed no pixels");
        assert!(fb == fresh, "damage {damage:?} differs from a full render");
        assert!(f64::from(damage.area()) / ((W * H) as f64) < 0.25);
    }
    case::<Gray4>();
    case::<Gray2>();
    case::<BinaryColor>();
}

#[test]
fn gray_scrolled_frame_equals_a_full_render() {
    use embedded_graphics_core::pixelcolor::Gray4;
    let mut b = open_gray::<Gray4>(&page_url("scroll.html"));
    let mut fb = vec![0u8; W * H];
    b.render_raw(&mut fb, W);
    for dy in [37, 563, 1001, -400] {
        assert!(b.scroll_by(dy));
        for _ in 0..100 {
            b.tick();
        }
        b.render_raw(&mut fb, W);
        let expected = b.engine.reference_frame(&mut b.raster);
        // vello_cpu's 4-row tiles can round an edge differently by one level (see
        // scroll_tests' `assert_close`).
        let bad: Vec<_> = (0..W * H).filter(|&i| fb[i] != expected[i]).collect();
        assert!(
            bad.len() <= 16 && bad.iter().all(|&i| fb[i].abs_diff(expected[i]) <= 1),
            "at {}: {} pixels differ",
            b.scroll_y(),
            bad.len()
        );
    }
}
