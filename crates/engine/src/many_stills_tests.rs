//! Importing and showing many photos: one undo step for the whole import, and a media pool that
//! keeps a bounded amount of decoded stills, opening an evicted one again on demand.

use std::path::{Path, PathBuf};

use filmcraft_media::FrameRequest;
use filmcraft_project::ItemId;
use serde_json::json;

use crate::Session;

/// The red channel of still `i`, distinct for every still the tests write.
fn red_of(i: usize) -> u8 {
    (i * 20 % 250) as u8
}

/// `n` flat-coloured `w`×`h` PNGs in `dir`, still `i` with red [`red_of`]`(i)`.
fn write_stills(dir: &Path, n: usize, w: u32, h: u32) -> Vec<PathBuf> {
    (0..n)
        .map(|i| {
            let p = dir.join(format!("photo-{i}.png"));
            image::RgbaImage::from_pixel(w, h, image::Rgba([red_of(i), 60, 120, 255])).save(&p).unwrap();
            p
        })
        .collect()
}

fn items(r: &serde_json::Value) -> Vec<ItemId> {
    r["items"].as_array().unwrap().iter().map(|v| ItemId(v.as_u64().unwrap())).collect()
}

/// The red channel of the picture the pool gives for `item`.
fn source_red(s: &Session, item: ItemId) -> u8 {
    let src = s.media.source_for(&s.project, item, &*s.services).unwrap();
    let f = src.video_frame(FrameRequest::full(filmcraft_time::Tick::ZERO)).unwrap();
    match &f.data {
        filmcraft_frame::PixelData::Rgba8(p) => p[0],
        _ => panic!("rgba frames"),
    }
}

#[test]
fn importing_many_stills_is_one_undo_step_and_keeps_no_decoded_pictures() {
    let dir = crate::media_test_util::tmp_dir("many-stills-import");
    let mut paths: Vec<String> = write_stills(&dir, 12, 8, 6).iter().map(|p| p.to_string_lossy().into_owned()).collect();
    // a file that fails is reported; the others still import
    paths.insert(5, dir.join("missing.png").to_string_lossy().into_owned());
    let mut s = Session::default();
    let steps = s.history.undo.len();
    let before = s.project.items.len();
    let r = s.execute("file.import", json!({ "paths": paths })).unwrap();
    let ids = items(&r);
    assert_eq!(ids.len(), 12, "{r}");
    assert_eq!(r["errors"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(s.history.undo.len(), steps + 1, "one undo step for the whole import");
    for (i, id) in ids.iter().enumerate() {
        let it = s.project.item(*id).unwrap();
        let m = it.as_media().unwrap();
        assert_eq!(m.info.kind, filmcraft_media::MediaKind::Still);
        assert_eq!(m.info.video.as_ref().map(|v| (v.width, v.height)), Some((8, 6)));
        // the import decoded the picture to read its properties but did not keep it
        assert!(s.media.cached(*id).is_none(), "{} kept its decoded picture", it.name);
        assert_eq!(source_red(&s, *id), red_of(i), "{} shows another picture", it.name);
    }
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.items.len(), before, "one undo takes the whole import back");
}

#[test]
fn the_pool_keeps_decoded_stills_under_its_limit_and_reopens_evicted_ones() {
    let dir = crate::media_test_util::tmp_dir("many-stills-cache");
    let (w, h) = (64, 48);
    let paths = write_stills(&dir, 10, w, h);
    let files: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    // each still on V1 in turn
    let (mut s, ids, _) = crate::media_test_util::session_with(&files);
    let one = u64::from(w * h * 4);
    let limit = 3 * one + one / 2;
    s.media.set_still_cache_limit(limit);
    // the middle of still i on V1
    let each = s.project.item(ids[0]).unwrap().duration();
    let rendered_red =
        |s: &mut Session, i: usize| s.render_program_at(1.0, filmcraft_time::Tick(each.0 * i as i64 + each.0 / 2)).unwrap().over_black_rgba8()[0];
    for i in 0..ids.len() {
        let got = rendered_red(&mut s, i);
        assert!(got.abs_diff(red_of(i)) <= 2, "still {i} rendered red {got}, not {}", red_of(i));
        assert!(s.media.still_cache_bytes() <= limit, "{} bytes held after {} stills", s.media.still_cache_bytes(), i + 1);
    }
    assert!(s.media.still_cache_bytes() > 0, "the stills in use are kept");
    let (first, last) = (ids[0], ids[ids.len() - 1]);
    assert!(s.media.cached(first).is_none(), "the least recently used still was not evicted");
    assert!(s.media.cached(last).is_some(), "the most recently used still was evicted");
    // the evicted still opens again from its file, with its own picture
    assert!(rendered_red(&mut s, 0).abs_diff(red_of(0)) <= 2);
    assert!(s.media.cached(first).is_some());
    assert!(s.media.still_cache_bytes() <= limit);
}

/// A float still (Radiance HDR decodes to 16 bytes a pixel) counts what its decoded picture
/// takes, not 4 bytes a pixel, so the limit holds for float pictures too.
#[test]
fn a_float_still_counts_its_decoded_bytes() {
    let dir = crate::media_test_util::tmp_dir("many-stills-hdr");
    let (w, h) = (4, 4);
    // flat RGBE pixels, from the public format description
    let mut hdr = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {h} +X {w}\n").into_bytes();
    hdr.extend([128u8, 64, 32, 129].repeat(w * h));
    let path = dir.join("sky.hdr");
    std::fs::write(&path, hdr).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({ "paths": [path.to_string_lossy()] })).unwrap();
    let id = items(&r)[0];
    let src = s.media.source_for(&s.project, id, &*s.services).unwrap();
    let frame = src.video_frame(FrameRequest::full(filmcraft_time::Tick::ZERO)).unwrap();
    assert!(matches!(frame.data, filmcraft_frame::PixelData::RgbaF32(_)), "a Radiance picture decodes to floats");
    let counted = s.media.still_cache_bytes();
    assert!(counted >= frame.byte_size() as u64, "{counted} bytes counted for a {} byte picture", frame.byte_size());
}
