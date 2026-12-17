//! Approved face geometry in a 100 × 100 box. The two phone tables are generated from
//! these same cubics, shape metrics, gazes and expressions.
use crate::{BotMarkPalette, BotRowStatus, BOT_AVATAR_SHAPES};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCmd {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

pub const GAZES: [(f64, f64); 6] = [
    (10., -14.),
    (-10., -14.),
    (12., -6.),
    (-12., -6.),
    (0., -10.),
    (6., -4.),
];

pub fn metrics(shape: &str) -> (f64, f64) {
    match shape {
        "pebble" => (49., 1.),
        "capsule" => (50., 0.8),
        "triangle" => (64., 0.6),
        "cloud" => (54., 1.),
        "droplet" => (63., 0.6),
        _ => (48., 1.),
    }
}

const N: usize = 120;
fn outline(shape: &str) -> Vec<PathCmd> {
    let mut pts: [(f64, f64); N] = std::array::from_fn(|i| {
        let t = TAU * i as f64 / N as f64;
        let a = t - FRAC_PI_2;
        let (s, c) = a.sin_cos();
        let polar = |r: f64, cy: f64| (50. + r * c, cy + r * s);
        match shape {
            "pebble" => (
                50. + 42. * (1. - 0.1 * (2. * a + 0.5).cos()) * c,
                52. + 38. * (1.04 + 0.07 * (2. * a).sin()) * s,
            ),
            "squircle" => polar(41. / (c.abs().powi(5) + s.abs().powi(5)).powf(0.2), 50.),
            "capsule" => polar(44. / (c.powi(4) + (s / 0.76).powi(4)).powf(0.25), 50.),
            "triangle" => {
                let sec = ((a + FRAC_PI_2 + TAU) % TAU / (TAU / 3.)).fract();
                polar(33. / ((sec - 0.5) * 1.9).cos().max(0.46), 57.)
            }
            "hexagon" => {
                let seg = PI / 3.;
                polar(
                    43. * (seg / 2.).cos()
                        / (a - FRAC_PI_2 - seg * ((a - FRAC_PI_2) / seg).round()).cos(),
                    50.,
                )
            }
            "cloud" => polar(
                37. + 5.5 * (4. * (a + FRAC_PI_2)).cos().max(0.) * if s < 0.3 { 1. } else { 0.25 },
                54.,
            ),
            "droplet" => (
                50. + 41. * t.sin() * (t / 2.).sin().powf(1.15),
                54. - 42. * t.cos(),
            ),
            _ => polar(41., 50.),
        }
    });
    let passes = match shape {
        "pebble" | "squircle" => 1,
        "capsule" => 2,
        "triangle" => 7,
        "hexagon" => 5,
        "cloud" | "droplet" => 3,
        _ => 0,
    };
    for _ in 0..passes {
        pts = std::array::from_fn(|i| {
            let (a, p, b) = (pts[(i + N - 1) % N], pts[i], pts[(i + 1) % N]);
            ((a.0 + 2. * p.0 + b.0) / 4., (a.1 + 2. * p.1 + b.1) / 4.)
        });
    }
    // Closed Catmull-Rom spline. Round only the final controls, as in pathOf.
    let q = |v: f64| ((v * 100.).round() / 100.) as f32;
    let mut path = vec![PathCmd::Move(q(pts[0].0), q(pts[0].1))];
    for i in 0..N {
        let (a, b, c, d) = (
            pts[(i + N - 1) % N],
            pts[i],
            pts[(i + 1) % N],
            pts[(i + 2) % N],
        );
        path.push(PathCmd::Cubic(
            q(b.0 + (c.0 - a.0) / 6.),
            q(b.1 + (c.1 - a.1) / 6.),
            q(c.0 - (d.0 - b.0) / 6.),
            q(c.1 - (d.1 - b.1) / 6.),
            q(c.0),
            q(c.1),
        ));
    }
    path.push(PathCmd::Close);
    path
}

type Outline = (&'static str, Vec<PathCmd>);
pub fn ball_paths() -> &'static [Outline] {
    static PATHS: LazyLock<Vec<Outline>> = LazyLock::new(|| {
        BOT_AVATAR_SHAPES
            .iter()
            .map(|&name| (name, outline(name)))
            .collect()
    });
    &PATHS
}
pub fn ball_path(shape: &str) -> &'static [PathCmd] {
    let paths = ball_paths();
    &paths
        .iter()
        .find(|(s, _)| *s == shape)
        .unwrap_or(&paths[0])
        .1
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eye {
    pub w: f64,
    pub h: f64,
    pub lid: f64,
    pub lid_angle: f64,
    pub arc: f64,
    pub hl: f64,
    pub dy: f64,
    pub look: f64,
}
const BASE: Eye = Eye {
    w: 8.,
    h: 15.,
    lid: 0.,
    lid_angle: 0.,
    arc: 0.,
    hl: 0.,
    dy: 0.,
    look: 1.,
};
const fn sym(eye: Eye) -> [Eye; 2] {
    [
        eye,
        Eye {
            lid_angle: -eye.lid_angle,
            ..eye
        },
    ]
}
pub const EXPRESSIONS: &[(&str, [Eye; 2])] = &[
    (
        "neutral",
        sym(Eye {
            w: 8.5,
            h: 16.5,
            look: 0.,
            ..BASE
        }),
    ),
    (
        "attentive",
        sym(Eye {
            w: 9.,
            h: 17.5,
            look: 0.45,
            ..BASE
        }),
    ),
    (
        "excited",
        sym(Eye {
            w: 11.,
            h: 17.,
            hl: 1.,
            look: 0.5,
            ..BASE
        }),
    ),
    (
        "confused",
        [
            Eye {
                lid: 0.42,
                lid_angle: 16.,
                h: 14.,
                ..BASE
            },
            Eye {
                w: 9.,
                h: 17.,
                dy: -1.5,
                ..BASE
            },
        ],
    ),
    (
        "curious",
        [
            Eye {
                w: 7.5,
                h: 12.5,
                lid: 0.2,
                ..BASE
            },
            Eye {
                w: 9.5,
                h: 17.5,
                dy: -1.,
                ..BASE
            },
        ],
    ),
    ("happy", sym(Eye { arc: 1., ..BASE })),
    (
        "sad",
        sym(Eye {
            lid: 0.34,
            lid_angle: -22.,
            dy: 2.,
            look: 0.6,
            ..BASE
        }),
    ),
    (
        "angry",
        sym(Eye {
            lid: 0.36,
            lid_angle: 24.,
            ..BASE
        }),
    ),
    (
        "surprised",
        sym(Eye {
            w: 12.,
            h: 12.,
            look: 0.3,
            ..BASE
        }),
    ),
    (
        "sleepy",
        sym(Eye {
            w: 9.,
            lid: 0.64,
            dy: 2.,
            look: 0.4,
            ..BASE
        }),
    ),
    (
        "unimpressed",
        sym(Eye {
            w: 10.,
            h: 14.,
            lid: 0.5,
            look: 0.5,
            ..BASE
        }),
    ),
];

/// The face for a bot's state. Inactivity never changes it: an idle bot keeps the centred,
/// alert "neutral" pose (looking at you, waiting for your command), however long it has been.
pub fn expression(status: BotRowStatus, done: bool) -> &'static str {
    if status.needs_you {
        "confused"
    } else if status.working {
        "attentive"
    } else if status.error {
        "sad"
    } else if done {
        "happy"
    } else if status.unread {
        "excited"
    } else {
        "neutral"
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transition {
    pub blend: f64,
    idle: bool,
    pub eyes: [Eye; 2],
}
impl Transition {
    pub fn advance(
        previous: Option<Self>,
        target: &str,
        working: bool,
        dt: f64,
        reduce: bool,
    ) -> Self {
        let idle = target == "neutral";
        let mut eyes = EXPRESSIONS
            .iter()
            .find(|(s, _)| *s == target)
            .unwrap_or(&EXPRESSIONS[0])
            .1;
        let Some(old) = previous.filter(|_| !reduce) else {
            return Self {
                idle,
                blend: if working { 1. } else { 0. },
                eyes,
            };
        };
        let dt = dt.clamp(0., 0.05);
        let k = 1. - (-dt / 0.08).exp();
        let mix = |a: f64, b: f64| a + (b - a) * k;
        for (p, a) in eyes.iter_mut().zip(old.eyes) {
            *p = Eye {
                w: mix(a.w, p.w),
                h: mix(a.h, p.h),
                lid: mix(a.lid, p.lid),
                lid_angle: mix(a.lid_angle, p.lid_angle),
                arc: mix(a.arc, p.arc),
                hl: mix(a.hl, p.hl),
                dy: mix(a.dy, p.dy),
                look: mix(a.look, p.look),
            };
        }
        Self {
            idle,
            blend: (old.blend + if working { dt } else { -dt } / 0.45).clamp(0., 1.),
            eyes,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyePose {
    pub x: f64,
    pub y: f64,
    pub tilt: f64,
    pub params: Eye,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FacePose {
    pub sx: f64,
    pub sy: f64,
    pub oy: f64,
    pub roll: f64,
    pub rotation: f64,
    pub eyes: [EyePose; 2],
    pub arc_width: f64,
}
impl FacePose {
    pub fn project(&self, x: f64, y: f64) -> (f64, f64) {
        let (s, c) = self.roll.to_radians().sin_cos();
        let (dx, dy) = (x - 50., y - self.oy);
        (
            50. + (dx * c - dy * s) * self.sx,
            self.oy + (dx * s + dy * c) * self.sy,
        )
    }
}

/// Idle blink interval range: 3.2–6.3 s, seeded per face in 0.1 s steps.
pub const IDLE_BLINK_MIN_SECS: f64 = 3.2;
pub const IDLE_BLINK_STEP_SECS: f64 = 0.1;
pub const IDLE_BLINK_BUCKETS: u32 = 32;

pub fn idle_blink_interval(seed: u32) -> f64 {
    IDLE_BLINK_MIN_SECS + f64::from(seed % IDLE_BLINK_BUCKETS) * IDLE_BLINK_STEP_SECS
}

/// Seconds on the window clock. Apply rotation about (50,75) to the entire result.
/// Only the silhouette and eye centres use the inner projection.
pub fn face_pose(
    palette: &BotMarkPalette,
    t: f64,
    transition: Transition,
    working: bool,
    idle_life: bool,
    reduce: bool,
    size: f64,
) -> FacePose {
    let seed = palette.seed;
    let t = t + f64::from(seed % 997) / 97.;
    let f = transition.blend;
    let w = if reduce {
        0.
    } else if f < 0.5 {
        4. * f * f * f
    } else {
        1. - (-2. * f + 2.).powi(3) / 2.
    };
    let life = if idle_life && !reduce { 1. - w } else { 0. };
    let br = (1.7 * t).sin() * life;
    let turn = (-14. + (1.3 * t).sin() * 16.) * w;
    let tilt = (1.1 * t).sin() * 12. * w;
    let mut pose = FacePose {
        sx: (0.72 + 0.28 * turn.to_radians().cos().abs()) * (1. + 0.018 * br),
        sy: (0.82 + 0.18 * tilt.to_radians().cos().abs()) * (1. - 0.03 * br),
        roll: (1.7 * t).sin() * 7. * w,
        rotation: (1.1 * t).sin() * 5. * w,
        oy: 55. + 30. * life,
        eyes: [EyePose {
            x: 0.,
            y: 0.,
            tilt: 0.,
            params: BASE,
        }; 2],
        arc_width: if size < 30. { 5.5 } else { 4.2 },
    };
    let (eye_y, gk) = metrics(&palette.shape);
    let look = (transition.eyes[0].look + transition.eyes[1].look) / 2.;
    let (x, y) = GAZES[palette.gaze as usize];
    let (mut gx, mut gy) = (x * gk * look, y * gk * look);
    let period = f64::from(6 + seed % 5);
    let u = t % period;
    let b = (u / 0.25).min((1.25 - u) / 0.25).clamp(0., 1.);
    let b = if transition.idle {
        0.
    } else {
        b * b * (3. - 2. * b)
    };
    let dir = if ((t / period).floor() + f64::from(seed)) % 2. == 1. {
        1.
    } else {
        -1.
    };
    gx += (dir * 10. * gk - gx * 0.7) * b * life;
    gy -= 2. * b * life;
    gx += (11. * (t * 1.3).sin() * gk - gx) * w;
    gy += ((-6. + 5. * (t * 0.9).sin()) * gk - gy) * w;
    let blink = !reduce
        && if transition.idle {
            let period = idle_blink_interval(seed);
            idle_life && t % period > period - 0.15
        } else if working {
            t % 2.1 > 1.96
        } else {
            t % 3.7 > 3.56
        };
    let scale = if size < 32. {
        1.3
    } else if size < 48. {
        1.12
    } else {
        1.
    };
    for (i, mut params) in transition.eyes.into_iter().enumerate() {
        let (x, y) = pose.project(
            50. + gx + if i == 0 { -10.5 } else { 10.5 },
            eye_y + gy + params.dy,
        );
        params.w *= scale * (1. - 0.012 * gx.abs());
        params.h *= scale;
        if blink {
            params.lid = 1.;
        }
        pose.eyes[i] = EyePose {
            x,
            y,
            tilt: -1.1 * gx,
            params,
        };
    }
    pose
}
