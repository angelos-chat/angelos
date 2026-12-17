use hermes_core::design::bot_mark::*;
use hermes_core::{BotMarkPalette, BotRowStatus, BOT_AVATAR_SHAPES};

// Polynomial checksums of every coordinate (in hundredths) in the approved JS pathOf output.
#[test]
fn closed_cubics_match_reference_and_stay_inside_box() {
    let expected = [
        3046704380, // circle
        592735612,  // pebble
        1337701628, // squircle
        1425952752, // capsule
        715126107,  // triangle
        2603666292, // hexagon
        2195675685, // cloud
        310845745,  // droplet
    ];
    assert_eq!(ball_paths().len(), 8);
    for ((shape, path), checksum) in ball_paths().iter().zip(expected) {
        assert!(BOT_AVATAR_SHAPES.contains(shape));
        assert_eq!(path.len(), 122);
        let PathCmd::Move(x, y) = path[0] else {
            panic!()
        };
        assert!(matches!(path[120],PathCmd::Cubic(_,_,_,_,a,b) if (a,b)==(x,y)));
        assert_eq!(path[121], PathCmd::Close);
        let mut hash = 0u32;
        let mut check = |v: f32| {
            assert!((0.0..=100.0).contains(&v));
            hash = hash
                .wrapping_mul(31)
                .wrapping_add((v * 100.).round() as u32);
        };
        check(x);
        check(y);
        for cmd in &path[1..121] {
            let &PathCmd::Cubic(a, b, c, d, e, f) = cmd else {
                panic!()
            };
            for v in [a, b, c, d, e, f] {
                check(v);
            }
        }
        assert_eq!(hash, checksum, "{shape}");
    }
    assert_eq!(ball_path("unknown"), ball_path("circle"));
}

fn face() -> BotMarkPalette {
    BotMarkPalette {
        shape: "circle".into(),
        seed: 0,
        gaze: 0,
        body: 0,
        eye: 0xffffff,
        themed: false,
    }
}

#[test]
fn state_expressions_and_priority() {
    let mut s = BotRowStatus::default();
    assert_eq!(expression(s, false), "neutral");
    s.unread = true;
    assert_eq!(expression(s, false), "excited");
    assert_eq!(expression(s, true), "happy");
    s.error = true;
    assert_eq!(expression(s, true), "sad");
    s.working = true;
    assert_eq!(expression(s, false), "attentive");
    s.needs_you = true;
    assert_eq!(expression(s, false), "confused");
    assert_eq!(EXPRESSIONS.len(), 11);
    for (name, eyes) in EXPRESSIONS {
        assert_eq!(
            Transition::advance(None, name, false, 0., false).eyes,
            *eyes
        );
    }
}

#[test]
fn a_bot_idle_for_hours_still_looks_at_you() {
    // No inactivity input exists: an idle bot keeps the centred, level, alert pose forever.
    let idle = BotRowStatus::default();
    let name = expression(idle, false);
    assert_eq!(name, "neutral");
    let neutral = Transition::advance(None, name, false, 0., false);
    for reduce in [false, true] {
        for hours in [0.5, 1., 6., 48.] {
            let t: f64 = hours * 3600.;
            // Step through a few frames so a blink can't hide the open pose.
            let pose = (0..40)
                .map(|i| face_pose(&face(), t + f64::from(i) * 0.05, neutral, false, true, reduce, 48.))
                .find(|p| p.eyes[0].params.lid == 0.)
                .expect("the eyes open between blinks");
            let [l, r] = pose.eyes;
            for e in [l, r] {
                assert_eq!((e.params.lid, e.params.arc, e.params.look), (0., 0., 0.));
                assert_eq!((e.params.w, e.params.h), (8.5, 16.5));
                assert_eq!(e.tilt, 0.);
            }
            assert_eq!(l.y, r.y, "level");
            assert!(((l.x + r.x) / 2. - 50.).abs() < 1e-9, "centred");
        }
    }
    // Reduce Motion: static, never blinking.
    let still = face_pose(&face(), 48. * 3600. + 3.3, neutral, false, true, true, 48.);
    assert_eq!(still.eyes[0].params.lid, 0.);
}

#[test]
fn pose_blinks_glances_sways_and_scales() {
    let idle = Transition::advance(None, "neutral", false, 0., false);
    let at = |t, size| face_pose(&face(), t, idle, false, true, false, size);
    let p = at(0., 48.);
    assert_eq!((p.eyes[0].x, p.eyes[0].y, p.eyes[0].tilt), (39.5, 48., 0.));
    assert_eq!(p.eyes[0].params.h, 16.5);
    assert_eq!(at(0., 31.).eyes[0].params.h, 16.5 * 1.3);
    assert_eq!(at(0., 32.).eyes[0].params.h, 16.5 * 1.12);
    assert_eq!(at(0.5, 48.).eyes[0].tilt, 0.);
    assert_eq!(at(3.1, 48.).eyes[0].params.lid, 1.);
    let excited = Transition::advance(None, "excited", false, 0., false);
    assert_ne!(
        face_pose(&face(), 0.5, excited, false, true, false, 48.).eyes[0].tilt,
        0.
    );
    let working = Transition::advance(None, "attentive", true, 0., false);
    let p = face_pose(&face(), 2., working, true, true, false, 48.);
    assert_eq!(p.eyes[0].params.lid, 1.);
    assert!((p.rotation - 4.0424820191).abs() < 1e-8);
    assert!((p.roll + 1.7887877142).abs() < 1e-8);
    assert!((p.eyes[0].tilt + 6.2375665996).abs() < 1e-7);
}

#[test]
fn transition_and_reduce_motion() {
    let idle = Transition::advance(None, "neutral", false, 0., false);
    let mut cur = Transition::advance(Some(idle), "attentive", true, 0.04, false);
    assert!((cur.eyes[0].w - 8.69673467).abs() < 1e-8);
    for _ in 0..8 {
        cur = Transition::advance(Some(cur), "attentive", true, 0.05, false);
    }
    assert!((cur.blend - 0.44 / 0.45).abs() < 1e-8);
    let still = Transition::advance(Some(idle), "attentive", true, 0., true);
    assert_eq!(still.eyes[0].w, 9.);
    let at = |t| face_pose(&face(), t, still, true, true, true, 48.);
    assert_eq!(at(0.), at(2.));
    let p = at(2.);
    assert_eq!(
        (p.sx, p.sy, p.rotation, p.roll, p.eyes[0].params.lid),
        (1., 1., 0., 0., 0.)
    );
}

#[test]
fn idle_blink_phase_and_interval_are_seeded_and_reduce_motion_is_static() {
    let at = |seed, t, reduce| {
        face_pose(
            &BotMarkPalette { seed, ..face() },
            t,
            Transition::advance(None, "neutral", false, 0., reduce),
            false,
            true,
            reduce,
            48.,
        )
    };
    for seed in [0, 1, 7, 42] {
        assert_eq!(at(seed, 0., true), at(seed, 3.1, true));
        assert_eq!(at(seed, 3.1, true).eyes[0].params.lid, 0.);
        for i in 0..700 {
            let [l, r] = at(seed, i as f64 / 100., false).eyes;
            assert_eq!((l.y, l.tilt, r.tilt), (r.y, 0., 0.));
            assert!((l.x + r.x - 100.).abs() < 1e-8);
        }
    }
    assert_eq!(at(0, 3.15, false).eyes[0].params.lid, 1.);
    assert_eq!(at(7, 3.15, false).eyes[0].params.lid, 0.);
    // seed 1 -> interval 3.3 s (t + 1/97 ≈ 3.2603 > 3.15); seed 31 -> max interval 6.3 s (t + 31/97 ≈ 6.2695 > 6.15).
    assert!((hermes_core::design::bot_mark::idle_blink_interval(0) - 3.2).abs() < 1e-9);
    assert!((hermes_core::design::bot_mark::idle_blink_interval(31) - 6.3).abs() < 1e-9);
    assert_eq!(at(1, 3.25, false).eyes[0].params.lid, 1.);
    assert_eq!(at(0, 3.25, false).eyes[0].params.lid, 0.);
    assert_eq!(at(31, 5.95, false).eyes[0].params.lid, 1.);
    assert_eq!(at(31, 5.5, false).eyes[0].params.lid, 0.);
}
