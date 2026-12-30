//! Image plan tests: the reserve for held images and how a batch of them shares the room
//! (`plan_batch`, docs/m1/streaming-and-images.md, "Fair share"). The decode tests are in
//! `image_tests.rs`.

use crate::image_tests::{
    big_rgb, encode_png, file, grey_noise_png, img_sizes, open_imgs, page_base, webp_file,
};
use crate::*;

#[test]
fn the_reserve_for_held_images_is_their_rasters_and_the_largest_excess() {
    use crate::engine::images::held_reserve;
    assert_eq!(held_reserve([]), 0);
    // Sequential decodes: 4 + 5 + 7 kept, and the worst peak over its raster is 20 - 5.
    assert_eq!(held_reserve([(10, 4), (20, 5), (7, 7)]), 16 + 15);
    // A cost of usize::MAX saturates.
    assert_eq!(held_reserve([(usize::MAX, 0), (9, 9)]), usize::MAX);
}

// Held images share the room (`plan_batch`, docs/m1/streaming-and-images.md, "Fair share").

/// Rooms that straddle every cost of `bytes`, for sweeps.
fn edge_rooms(bytes: &[u8], limits: &Limits) -> Vec<usize> {
    use crate::engine::images::image_figures;
    let mut rooms = vec![0, usize::MAX];
    for div in [1, 2, 4, 8] {
        if let Some((peak, _)) = image_figures(bytes, limits, div) {
            rooms.extend([peak.saturating_sub(1), peak, peak + 1]);
        }
    }
    rooms
}

#[test]
fn a_single_held_image_is_planned_as_alone() {
    use crate::engine::images::{image_plan, plan_batch};
    let limits = Limits::default();
    let png = |w, h| {
        encode_png(
            w,
            h,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            &big_rgb(w, h),
        )
    };
    let fixtures = [
        std::fs::read(file("jpeg/split.jpg")).unwrap(),
        png(2000, 1000),
        grey_noise_png(40, 30),
        grey_noise_png(800, 600),
        webp_file("photo-lossy.webp"),
        webp_file("split-lossless.webp"),
    ];
    for bytes in &fixtures {
        for width in [8, 800, 1024] {
            for room in edge_rooms(bytes, &limits) {
                assert_eq!(
                    divs(plan_batch(&[bytes], &limits, room, width)),
                    [image_plan(bytes, &limits, room, width).map(|p| p.0)],
                    "room {room}, panel {width}"
                );
            }
        }
    }
}

/// The divisors of a batch plan.
pub(crate) fn divs(plan: Vec<(Option<u32>, usize)>) -> Vec<Option<u32>> {
    plan.into_iter().map(|p| p.0).collect()
}

/// Whether `divs` fit `room` for `bodies`, written plainly: each shown image's peak, with the
/// rasters before it and every later body, within the room.
fn batch_fits(bodies: &[&[u8]], divs: &[Option<u32>], room: usize) -> bool {
    use crate::engine::images::image_figures;
    let limits = Limits::default();
    let mut held = 0;
    for (k, div) in divs.iter().enumerate() {
        let Some(div) = div else { continue };
        let (peak, raster) = image_figures(bodies[k], &limits, *div).unwrap();
        let later: usize = bodies[k + 1..].iter().map(|b| b.len()).sum();
        if held + peak + later > room {
            return false;
        }
        held += raster;
    }
    true
}

#[test]
fn a_batch_plan_always_fits_the_room_with_the_waiting_bodies() {
    use crate::engine::images::plan_batch;
    let limits = Limits::default();
    let a = grey_noise_png(800, 600);
    let b = grey_noise_png(300, 200);
    let c = std::fs::read(file("jpeg/split.jpg")).unwrap();
    let bodies: [&[u8]; 3] = [&a, &b, &c];
    let mut shown = std::collections::BTreeSet::new();
    for body in bodies {
        for room in edge_rooms(body, &limits) {
            // The other bodies shift each edge by their sizes.
            for extra in [0, b.len(), a.len() + b.len() + c.len()] {
                let room = room.saturating_add(extra);
                let divs = divs(plan_batch(&bodies, &limits, room, 1024));
                assert!(batch_fits(&bodies, &divs, room), "room {room}: {divs:?}");
                shown.insert(divs.iter().flatten().count());
            }
        }
    }
    // The sweep covers rooms for none, some and all of them.
    assert!(shown.contains(&0) && shown.contains(&3), "{shown:?}");
}

#[test]
fn equal_held_images_share_the_room_level_by_level() {
    use crate::engine::images::plan_batch;
    let limits = Limits::default();
    // Small bodies (they compress): the bodies still waiting barely bear on the plan.
    let a = encode_png(
        800,
        600,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        &big_rgb(800, 600),
    );
    let bodies: [&[u8]; 3] = [&a, &a, &a];
    let mut uneven = false;
    for room in (0..60).map(|i| i * 150_000) {
        let divs = divs(plan_batch(&bodies, &limits, room, 1024));
        assert_eq!(
            divs,
            crate::image_plan_tests::divs(plan_batch(&bodies, &limits, room, 1024)),
            "deterministic"
        );
        // Shared level by level: shown, equal images are at most one scale apart (a later one
        // may be the sharper: fewer bodies wait behind its decode).
        let sharp: Vec<u32> = divs.iter().flatten().copied().collect();
        let (lo, hi) = (sharp.iter().min(), sharp.iter().max());
        assert!(
            sharp.len() < 3 || hi.unwrap() / lo.unwrap() <= 2,
            "{room}: {divs:?}"
        );
        uneven |= sharp.len() == 3 && lo != hi;
    }
    assert!(uneven, "no room split the images");
}

#[test]
fn a_hero_and_small_images_all_show() {
    use crate::engine::images::image_figures;
    let limits = Limits::default();
    let hero = encode_png(
        1000,
        1000,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        &big_rgb(1000, 1000),
    );
    let small = grey_noise_png(200, 150);
    let mut files: Vec<&[u8]> = vec![&hero];
    files.extend([&small[..]; 5]);
    let base = page_base(&files, "png");
    // Room for the hero whole and the small bodies, not for their rasters beside it.
    let (peak, _) = image_figures(&hero, &limits, 1).unwrap();
    let mut b = open_imgs(&files, "png", base + peak + 5 * small.len());
    assert_eq!(b.engine.image_counts(), (6, 0));
    let sizes = img_sizes(&mut b);
    assert!(sizes[0].0 < 1000, "{sizes:?}");
    assert_eq!(sizes[1..], [(200, 150); 5]);
}
