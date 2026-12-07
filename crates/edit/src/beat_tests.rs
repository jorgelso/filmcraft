use filmcraft_project::{BeatSync, Bpm, TempoRegion, TempoRegionId};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick};
use proptest::prelude::*;

use super::{Slot, TempoMap, layout};

const TPS: i128 = TICKS_PER_SECOND as i128;

/// `num / den` seconds.
fn sec(num: i64, den: i64) -> Tick {
    Tick(TICKS_PER_SECOND * num / den)
}

fn ms(v: i64) -> Tick {
    sec(v, 1000)
}

fn sync(bpm: u32, offset: Tick, regions: &[(Tick, Tick, u32)]) -> BeatSync {
    BeatSync {
        bpm: Bpm(bpm),
        offset,
        regions: regions.iter().enumerate().map(|(i, &(start, end, bpm))| TempoRegion { id: TempoRegionId(i as u64 + 1), start, end, bpm: Bpm(bpm) }).collect(),
        ..BeatSync::default()
    }
}

fn ends(out: &[(Tick, Tick)]) -> Vec<(Tick, Tick)> {
    out.iter().map(|&(s, d)| (s, s + d)).collect()
}

/// Beat `k` of a grid, exact, rounded to the nearest tick.
fn exact_beat(anchor: Tick, milli_bpm: u32, k: i128) -> i128 {
    let m = i128::from(milli_bpm);
    let n = i128::from(anchor.0) * m + k * 60 * 1000 * TPS;
    (2 * n + m).div_euclid(2 * m)
}

fn snapped_beat(rate: FrameRate, anchor: Tick, milli_bpm: u32, k: i128) -> Tick {
    rate.snap_nearest(Tick(exact_beat(anchor, milli_bpm, k) as i64))
}

/// The boundary set in `[from, to)` straight from the rules, by enumerating every beat near it.
fn brute_boundaries(s: &BeatSync, rate: FrameRate, from: Tick, to: Tick) -> Vec<Tick> {
    let beat_index = |anchor: Tick, m: u32, t: Tick| (i128::from(t.0 - anchor.0) * i128::from(m)).div_euclid(60 * 1000 * TPS);
    let margin = sec(2, 1);
    let snapped: Vec<(Tick, Tick)> = s.regions.iter().map(|r| (rate.snap_nearest(r.start), rate.snap_nearest(r.end))).collect();
    let mut all = Vec::new();
    let (k0, k1) = (beat_index(s.offset, s.bpm.0, from - margin), beat_index(s.offset, s.bpm.0, to + margin) + 1);
    for k in k0..=k1 {
        let v = snapped_beat(rate, s.offset, s.bpm.0, k);
        if !snapped.iter().any(|&(a, b)| a < v && v < b) {
            all.push(v);
        }
    }
    for (r, &(a, b)) in s.regions.iter().zip(&snapped) {
        all.push(a);
        all.push(b);
        let k1 = beat_index(r.start, r.bpm.0, r.end + margin) + 1;
        for k in 0..=k1 {
            let v = snapped_beat(rate, r.start, r.bpm.0, k);
            if a <= v && v < b {
                all.push(v);
            }
        }
    }
    all.retain(|&v| from <= v && v < to);
    all.sort();
    all.dedup();
    all
}

#[test]
fn worked_example_120_bpm_at_30_fps() {
    let map = TempoMap::new(&sync(120_000, Tick::ZERO, &[]), FrameRate::FPS_30);
    let photos = layout(&map, Tick::ZERO, &[Slot::Auto; 3]);
    assert_eq!(ends(&photos), vec![(ms(0), ms(500)), (ms(500), ms(1000)), (ms(1000), ms(1500))]);

    let mixed = layout(&map, Tick::ZERO, &[Slot::Auto, Slot::Fixed(ms(1800)), Slot::Auto, Slot::Auto, Slot::Auto]);
    assert_eq!(ends(&mixed), vec![(ms(0), ms(500)), (ms(500), ms(2300)), (ms(2300), ms(3000)), (ms(3000), ms(3500)), (ms(3500), ms(4000))]);

    // A video that ends exactly on a beat: the next photo is one beat long.
    let on_beat = layout(&map, Tick::ZERO, &[Slot::Auto, Slot::Fixed(ms(1500)), Slot::Auto]);
    assert_eq!(ends(&on_beat)[2], (ms(2000), ms(2500)));
}

#[test]
fn no_drift_over_ten_thousand_beats() {
    let rate = FrameRate::FPS_29_97;
    let offset = ms(1234);
    let map = TempoMap::new(&sync(153_000, offset, &[]), rate);
    let n = 10_500usize;
    let got = map.boundaries_in(offset, Tick::MAX, n);
    assert_eq!(got.len(), n);
    let half_frame = i128::from(rate.frame_duration().0) / 2 + 1;
    for (k, &b) in got.iter().enumerate() {
        // The exact rational time of beat k, independent of any rounding.
        let exact_num = i128::from(offset.0) * 153 + k as i128 * 60 * TPS;
        let err = (i128::from(b.0) * 153 - exact_num).abs();
        assert!(err <= half_frame * 153, "beat {k} drifted: {b:?}");
        assert_eq!(rate.snap(b), b, "beat {k} is off the frame grid");
    }
}

#[test]
fn tempo_regions_follow_their_own_tempo_from_their_start() {
    let rate = FrameRate::FPS_30;
    let s = sync(120_000, Tick::ZERO, &[(sec(10, 1), sec(20, 1), 240_000), (sec(30, 1), sec(45, 1), 60_000)]);
    let map = TempoMap::new(&s, rate);
    for t in [sec(10, 1), sec(20, 1), sec(30, 1), sec(45, 1)] {
        assert!(map.is_boundary(t), "region edge {t:?} is not a boundary");
    }
    // Inside 10..20 s every quarter second (240 BPM from 10 s), snapped to the nearest frame.
    let inside = map.boundaries_in(sec(10, 1), sec(20, 1), 1000);
    let expected: Vec<Tick> = (0..40).map(|k| rate.snap_nearest(sec(10, 1) + sec(k, 4))).collect();
    assert_eq!(inside, expected);
    // Inside 30..45 s one beat per second: the default grid's half-second beats are gone.
    assert_eq!(map.boundaries_in(sec(30, 1), sec(45, 1), 1000), (30..45).map(|s| sec(s, 1)).collect::<Vec<_>>());
    assert!(!map.is_boundary(ms(30_500)));
    // Between the regions, the default grid keeps its phase.
    assert!(map.is_boundary(ms(25_500)));
}

#[test]
fn a_photo_crossing_a_region_edge_takes_one_beat_of_the_grid_beyond_it() {
    let rate = FrameRate::FPS_30;
    let map = TempoMap::new(&sync(120_000, Tick::ZERO, &[(sec(10, 1), sec(20, 1), 60_000)]), rate);
    // From 9.9 s (off the grid after a 9.4 s video at 0.5 s): the remainder runs to the region
    // start at 10 s, then one beat of the region's 60 BPM, to 11 s.
    let out = layout(&map, ms(500), &[Slot::Fixed(ms(9_400)), Slot::Auto, Slot::Auto]);
    assert_eq!(ends(&out)[1], (ms(9_900), ms(11_000)));
    assert_eq!(ends(&out)[2], (ms(11_000), ms(12_000)));
    // Off the grid inside the region near its end: remainder to the region end, then one default beat.
    let out = layout(&map, ms(500), &[Slot::Fixed(ms(18_800)), Slot::Auto]);
    assert_eq!(ends(&out)[1], (ms(19_300), ms(20_500)));
}

#[test]
fn an_earlier_region_does_not_move_boundaries_after_a_later_region_starts() {
    let rate = FrameRate::FPS_23_976;
    let later = (ms(30_123), ms(41_777), 97_500);
    let before = TempoMap::new(&sync(128_000, ms(71), &[later]), rate);
    let after = TempoMap::new(&sync(128_000, ms(71), &[(ms(10_050), ms(19_990), 173_250), later]), rate);
    assert_eq!(before.boundaries_in(later.0, sec(90, 1), 10_000), after.boundaries_in(later.0, sec(90, 1), 10_000));
}

#[test]
fn tempo_faster_than_the_frame_rate_still_holds_each_photo_a_frame() {
    let rate = FrameRate::FPS_24;
    let map = TempoMap::new(&sync(2_000_000, ms(13), &[(sec(3, 1), sec(4, 1), 2_000_000)]), rate);
    let out = layout(&map, ms(13), &[Slot::Auto; 200]);
    for &(s, d) in &out {
        assert!(d >= rate.frame_duration(), "photo at {s:?} lasts {d:?}");
    }
}

fn arb_rate() -> impl Strategy<Value = FrameRate> {
    prop::sample::select(FrameRate::COMMON.to_vec())
}

/// A Beat Sync with sorted, non-overlapping regions near the offset.
fn arb_sync() -> impl Strategy<Value = BeatSync> {
    (Bpm::MIN.0..=Bpm::MAX.0, -600_000i64..600_000, prop::collection::vec((0i64..20_000, 1i64..20_000, Bpm::MIN.0..=Bpm::MAX.0), 0..4), -30_000i64..30_000)
        .prop_map(|(bpm, offset_ms, regions, first_ms)| {
            let mut at = ms(first_ms);
            let regions: Vec<(Tick, Tick, u32)> = regions
                .into_iter()
                .map(|(gap, len, bpm)| {
                    let start = at + Tick(gap * TICKS_PER_SECOND / 1000 + gap);
                    at = start + Tick(len * TICKS_PER_SECOND / 1000 + 7);
                    (start, at, bpm)
                })
                .collect();
            sync(bpm, Tick(offset_ms * TICKS_PER_SECOND / 1000), &regions)
        })
}

fn arb_slots() -> impl Strategy<Value = Vec<Slot>> {
    prop::collection::vec(prop_oneof![Just(Slot::Auto), (50i64..8_000).prop_map(|v| Slot::Fixed(Tick(v * TICKS_PER_SECOND / 1000 + v)))], 0..24)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn boundaries_match_the_rules(s in arb_sync(), rate in arb_rate(), from_ms in -40_000i64..60_000) {
        let map = TempoMap::new(&s, rate);
        let from = ms(from_ms);
        let to = from + sec(15, 1);
        prop_assert_eq!(map.boundaries_in(from, to, usize::MAX), brute_boundaries(&s, rate, from, to));
    }

    #[test]
    fn next_boundary_is_the_following_boundary(s in arb_sync(), rate in arb_rate(), t in -100_000_000_000_000i64..100_000_000_000_000, dt in 0i64..10_000_000_000) {
        let map = TempoMap::new(&s, rate);
        let (t, u) = (Tick(t), Tick(t + dt));
        let n = map.next_boundary(t);
        prop_assert!(n > t);
        prop_assert!(map.is_boundary(n));
        prop_assert_eq!(rate.snap(n), n);
        prop_assert!(map.next_boundary(u) >= n);
        prop_assert!(map.next_boundary(n) > n);
        // Nothing in between is a boundary.
        let mid = Tick(t.0 + (n.0 - t.0) / 2 + 1);
        prop_assert!(mid >= n || !map.is_boundary(mid));
    }

    #[test]
    fn layout_packs_without_gaps_and_is_stable(s in arb_sync(), rate in arb_rate(), slots in arb_slots(), change in any::<prop::sample::Index>(), replacement in prop_oneof![Just(Slot::Auto), Just(Slot::Fixed(ms(777)))]) {
        let map = TempoMap::new(&s, rate);
        let origin = s.offset;
        let out = layout(&map, origin, &slots);
        prop_assert_eq!(out.len(), slots.len());
        let mut cursor = origin;
        for (slot, &(start, dur)) in slots.iter().zip(&out) {
            prop_assert_eq!(start, cursor);
            prop_assert!(dur >= rate.frame_duration());
            match *slot {
                Slot::Fixed(d) => prop_assert_eq!(dur, d),
                Slot::Auto => {
                    // Rule 5: the next boundary from a boundary, else the second one (remainder + one beat).
                    let want = if map.is_boundary(start) { map.next_boundary(start) } else { map.next_boundary(map.next_boundary(start)) };
                    prop_assert!(map.is_boundary(start + dur));
                    if want - start >= rate.frame_duration() {
                        prop_assert_eq!(start + dur, want);
                    }
                }
            }
            cursor = start + dur;
        }
        // Changing one slot leaves every earlier slot where it was.
        if !slots.is_empty() {
            let i = change.index(slots.len());
            let mut edited = slots.clone();
            edited[i] = replacement;
            let again = layout(&map, origin, &edited);
            prop_assert_eq!(&again[..i], &out[..i]);
        }
    }

    #[test]
    fn extreme_inputs_do_not_panic(bpm in Bpm::MIN.0..=Bpm::MAX.0, offset in Tick::MIN.0..=Tick::MAX.0, t in any::<i64>(), rate in arb_rate()) {
        let map = TempoMap::new(&sync(bpm, Tick(offset), &[(Tick(Tick::MAX.0 - 1_000_000_000_000), Tick::MAX, bpm)]), rate);
        let n = map.next_boundary(Tick(t));
        let _ = map.is_boundary(n);
        let _ = map.boundaries_in(Tick(t), Tick(t).saturating_add(sec(5, 1)), 64);
        let _ = layout(&map, Tick(t), &[Slot::Auto, Slot::Fixed(sec(1, 1)), Slot::Auto]);
    }
}
