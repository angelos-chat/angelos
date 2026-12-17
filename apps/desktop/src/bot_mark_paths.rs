//! The GPUI-free half of the bot mark (`bot_mark.rs` paints it): the core's shared path tables
//! and animation replay. Legacy mask helpers are compiled only in tests.

use hermes_core::design::bot_mark::{
    FacePose, PathCmd, Transition, expression, face_pose,
};
use hermes_core::{BotMarkPalette, BotRowStatus};
#[cfg(test)]
use hermes_core::design::bot_mark::ball_path;
#[cfg(test)]
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
#[cfg(test)]
use std::io::Cursor;

/// Where a replayed path goes: GPUI's `PathBuilder` in the app, a recorder in tests.
pub trait PathSink {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32);
    fn close(&mut self);
}

/// The mark's 100 × 100 box in a view: the largest centred square, `scale` pixels per unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkFrame {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

impl MarkFrame {
    pub fn fit(x: f32, y: f32, width: f32, height: f32) -> Self {
        let side = width.min(height).max(0.);
        Self {
            x: x + (width - side) / 2.,
            y: y + (height - side) / 2.,
            scale: side / 100.,
        }
    }
}

/// Replays `path` into `sink`, placed in `frame`: one command in, one call out.
pub fn replay(path: &[PathCmd], frame: MarkFrame, sink: &mut impl PathSink) {
    let x = |v: f32| frame.x + v * frame.scale;
    let y = |v: f32| frame.y + v * frame.scale;
    for &command in path {
        match command {
            PathCmd::Move(px, py) => sink.move_to(x(px), y(py)),
            PathCmd::Line(px, py) => sink.line_to(x(px), y(py)),
            PathCmd::Quad(x1, y1, px, py) => sink.quad_to(x(x1), y(y1), x(px), y(py)),
            PathCmd::Cubic(x1, y1, x2, y2, px, py) => {
                sink.cubic_to(x(x1), y(y1), x(x2), y(y2), x(px), y(py))
            }
            PathCmd::Close => sink.close(),
        }
    }
}

pub fn clock_active(visible: bool, reduce: bool) -> bool {
    visible && !reduce
}

/// A steady frame time drives the easing. Unix milliseconds are used only for state deadlines.
#[derive(Default)]
pub struct FaceAnimation {
    last: Option<f64>,
    transition: Option<Transition>,
    working: bool,
    finished: i64,
    wake: Option<i64>,
}

impl FaceAnimation {
    pub fn update(
        &mut self,
        palette: &BotMarkPalette,
        status: BotRowStatus,
        time: f64,
        now: i64,
        reduce: bool,
        size: f64,
    ) -> (FacePose, Option<u64>) {
        if self.working && !status.working {
            self.finished = now;
        }
        self.working = status.working;
        let done = self.finished > 0 && now - self.finished < 1600;
        // Inactivity never changes the face: an idle bot keeps looking at you.
        let target = expression(status, done);
        let dt = time - self.last.unwrap_or(time);
        let next = Transition::advance(self.transition, target, status.working, dt, reduce);
        self.transition = Some(next);
        self.last = Some(time);
        // Reduced motion still needs a single wake when the "done" smile ends.
        let deadline = (reduce && !status.working && done).then_some(self.finished + 1600);
        let wake = deadline
            .filter(|_| deadline != self.wake)
            .map(|d| (d - now).max(0) as u64);
        self.wake = deadline;
        (
            face_pose(palette, time, next, status.working, true, reduce, size),
            wake,
        )
    }
}

/// Apply an affine projection to endpoints and controls alike.
pub fn transformed(path: &[PathCmd], project: impl Fn(f64, f64) -> (f64, f64)) -> Vec<PathCmd> {
    use PathCmd::*;
    let p = |x: f32, y: f32| {
        let (x, y) = project(x as f64, y as f64);
        (x as f32, y as f32)
    };
    path.iter()
        .map(|&cmd| match cmd {
            Move(x, y) => {
                let (x, y) = p(x, y);
                Move(x, y)
            }
            Line(x, y) => {
                let (x, y) = p(x, y);
                Line(x, y)
            }
            Quad(a, b, x, y) => {
                let (a, b) = p(a, b);
                let (x, y) = p(x, y);
                Quad(a, b, x, y)
            }
            Cubic(a, b, c, d, x, y) => {
                let (a, b) = p(a, b);
                let (c, d) = p(c, d);
                let (x, y) = p(x, y);
                Cubic(a, b, c, d, x, y)
            }
            Close => Close,
        })
        .collect()
}

pub fn rotate(x: f64, y: f64, angle: f64, oy: f64) -> (f64, f64) {
    let (s, c) = angle.to_radians().sin_cos();
    (
        50. + (x - 50.) * c - (y - oy) * s,
        oy + (x - 50.) * s + (y - oy) * c,
    )
}

/// A fully rounded pill, also used for the circular cutout of excited eyes.
pub fn pill(width: f64, height: f64) -> [PathCmd; 10] {
    use PathCmd::*;
    let (x, y) = (width as f32 / 2., height as f32 / 2.);
    let r = x.min(y);
    let d = r * 0.5522848;
    [
        Move(-x + r, -y),
        Line(x - r, -y),
        Cubic(x - r + d, -y, x, -y + r - d, x, -y + r),
        Line(x, y - r),
        Cubic(x, y - r + d, x - r + d, y, x - r, y),
        Line(-x + r, y),
        Cubic(-x + r - d, y, -x, y - r + d, -x, y - r),
        Line(-x, -y + r),
        Cubic(-x, -y + r - d, -x + r - d, -y, -x + r, -y),
        Close,
    ]
}

/// An uploaded avatar, upright (EXIF orientation applied, as GPUI's own decoder does).
#[cfg(test)]
pub fn decode_avatar(bytes: &[u8]) -> image::ImageResult<RgbaImage> {
    let mut decoder = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}

/// `image` cropped to its centred square (filling the ball, as the phones do) with everything
/// outside `shape`'s silhouette cleared and the edge anti-aliased.
#[cfg(test)]
pub fn clip_to_silhouette(image: &RgbaImage, shape: &str) -> RgbaImage {
    let side = image.width().min(image.height());
    let (left, top) = ((image.width() - side) / 2, (image.height() - side) / 2);
    let mut square = image::imageops::crop_imm(image, left, top, side, side).to_image();
    let mask = coverage(ball_path(shape), side);
    for (pixel, &cover) in square.pixels_mut().zip(&mask) {
        pixel[3] = ((u32::from(pixel[3]) * u32::from(cover) + 127) / 255) as u8;
    }
    square
}

/// GPUI only paints axis-aligned images. Rotate the crop about (50,75) and apply
/// the rolled and scaled mask independently, like the clipped foreignObject in the sketch.
#[cfg(test)]
pub fn posed_avatar(image: &RgbaImage, shape: &str, pose: &FacePose, side: u32) -> RgbaImage {
    let outline = transformed(ball_path(shape), |x, y| {
        let (x, y) = pose.project(x, y);
        rotate(x, y, pose.rotation, 75.)
    });
    let mask = coverage(&outline, side);
    let span = image.width().min(image.height()) as f64;
    let unit = 100. / side as f64;
    RgbaImage::from_fn(side, side, |x, y| {
        let cover = mask[(y * side + x) as usize];
        if cover == 0 {
            return image::Rgba([0; 4]);
        }
        let (u, v) = rotate(
            (x as f64 + 0.5) * unit,
            (y as f64 + 0.5) * unit,
            -pose.rotation,
            75.,
        );
        let coord = |p: f64, n: u32| (0.5 + (p - 50.) * span / 100. / n as f64) as f32;
        let mut pixel = image::imageops::sample_bilinear(
            image,
            coord(u, image.width()),
            coord(v, image.height()),
        )
        .unwrap_or(image::Rgba([0; 4]));
        pixel[3] = ((u32::from(pixel[3]) * u32::from(cover) + 127) / 255) as u8;
        pixel
    })
}

/// How much of each pixel of a `side` × `side` grid over the 100 box `path` fills (non-zero), as
/// 0–255, row by row: exact across each row, 5 samples down each pixel.
pub fn coverage(path: &[PathCmd], side: u32) -> Vec<u8> {
    const SAMPLES: usize = 5;
    let n = side as usize;
    let mut edges = Edges::default();
    replay(
        path,
        MarkFrame::fit(0., 0., side as f32, side as f32),
        &mut edges,
    );
    let edges = edges.finish();
    let mut area = vec![0f32; n * n];
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    for (row, cells) in area.chunks_mut(n.max(1)).enumerate() {
        for sample in 0..SAMPLES {
            let y = row as f32 + (sample as f32 + 0.5) / SAMPLES as f32;
            crossings.clear();
            for &[x0, y0, x1, y1] in &edges {
                if (y0 <= y) != (y1 <= y) {
                    let x = x0 + (y - y0) / (y1 - y0) * (x1 - x0);
                    crossings.push((x, if y1 > y0 { 1 } else { -1 }));
                }
            }
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for (index, &(x, direction)) in crossings.iter().enumerate() {
                winding += direction;
                if let Some(&(next, _)) = crossings.get(index + 1)
                    && winding != 0
                {
                    add_span(cells, x, next, 1. / SAMPLES as f32);
                }
            }
        }
    }
    area.iter()
        .map(|a| (a.clamp(0., 1.) * 255.).round() as u8)
        .collect()
}

/// Adds `weight` × how much of each cell `from..to` covers.
fn add_span(cells: &mut [f32], from: f32, to: f32, weight: f32) {
    let (from, to) = (from.max(0.), to.min(cells.len() as f32));
    if to <= from {
        return;
    }
    let last = (to.ceil() as usize).min(cells.len());
    for (column, cell) in cells.iter_mut().enumerate().take(last).skip(from as usize) {
        let left = from.max(column as f32);
        let right = to.min(column as f32 + 1.);
        *cell += (right - left).max(0.) * weight;
    }
}

/// A path flattened into straight edges `[x0, y0, x1, y1]`, every subpath closed (as a fill is).
#[derive(Default)]
struct Edges {
    edges: Vec<[f32; 4]>,
    start: (f32, f32),
    at: (f32, f32),
}

impl Edges {
    /// Straight segments every ~2 px along a curve through `points` (its start first).
    fn curve(&mut self, points: &[(f32, f32)]) {
        let length: f32 = points
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
            .sum();
        let steps = (length / 2.).ceil().clamp(1., 256.) as usize;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let mut p = points.to_vec();
            while p.len() > 1 {
                p = p
                    .windows(2)
                    .map(|w| {
                        (
                            w[0].0 + (w[1].0 - w[0].0) * t,
                            w[0].1 + (w[1].1 - w[0].1) * t,
                        )
                    })
                    .collect();
            }
            self.line_to(p[0].0, p[0].1);
        }
    }

    fn finish(mut self) -> Vec<[f32; 4]> {
        self.close();
        self.edges
    }
}

impl PathSink for Edges {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.start = (x, y);
        self.at = (x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        if (x, y) != self.at {
            self.edges.push([self.at.0, self.at.1, x, y]);
        }
        self.at = (x, y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.curve(&[self.at, (x1, y1), (x, y)]);
    }

    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.curve(&[self.at, (x1, y1), (x2, y2), (x, y)]);
    }

    fn close(&mut self) {
        let start = self.start;
        self.line_to(start.0, start.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::BOT_AVATAR_SHAPES;
    use hermes_core::{bot_auto_color, bot_default_shape, bot_gaze_index, bot_name_hash};

    /// Records what a replay asks of its sink.
    #[derive(Default)]
    struct Recorder(Vec<String>);

    impl PathSink for Recorder {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push(format!("M {x} {y}"));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push(format!("L {x} {y}"));
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.push(format!("Q {x1} {y1} {x} {y}"));
        }
        fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.push(format!("C {x1} {y1} {x2} {y2} {x} {y}"));
        }
        fn close(&mut self) {
            self.0.push("Z".into());
        }
    }

    fn kinds(calls: &[String]) -> String {
        calls.iter().map(|call| &call[..1]).collect()
    }

    #[test]
    fn replay_emits_one_call_per_core_command_placed_in_the_frame() {
        for shape in BOT_AVATAR_SHAPES {
            let mut recorder = Recorder::default();
            replay(
                ball_path(shape),
                MarkFrame::fit(10., 20., 50., 50.),
                &mut recorder,
            );
            assert_eq!(kinds(&recorder.0), format!("M{}Z", "C".repeat(120)));
            if *shape == "circle" {
                assert_eq!(recorder.0[0], "M 35 24.5");
            }
        }
        let mut recorder = Recorder::default();
        replay(
            &pill(8., 15.),
            MarkFrame::fit(0., 0., 100., 100.),
            &mut recorder,
        );
        assert_eq!(kinds(&recorder.0), "MLCLCLCLCZ");
    }

    #[test]
    fn the_frame_is_the_centred_square() {
        assert_eq!(
            MarkFrame::fit(0., 0., 60., 40.),
            MarkFrame {
                x: 10.,
                y: 0.,
                scale: 0.4
            }
        );
        assert_eq!(
            MarkFrame::fit(5., 5., 42., 42.),
            MarkFrame {
                x: 5.,
                y: 5.,
                scale: 0.42
            }
        );
    }

    #[test]
    fn coverage_fills_the_silhouette_and_anti_aliases_its_edge() {
        // The circle (r 41 about the middle) at 100 px: its area, a full centre, empty corners.
        let circle = coverage(ball_path("circle"), 100);
        let area: f32 = circle.iter().map(|&c| f32::from(c) / 255.).sum();
        let expected = std::f32::consts::PI * 41. * 41.;
        assert!(
            (area - expected).abs() / expected < 0.002,
            "{area} vs {expected}"
        );
        assert_eq!(circle[50 * 100 + 50], 255);
        assert_eq!(circle[0], 0);
        assert_eq!(circle[99 * 100 + 99], 0);
        // Its top edge (y = 9) runs through row 9: covered rows below, empty above, partial between.
        assert_eq!(circle[100 + 50], 0);
        assert_eq!(circle[10 * 100 + 50], 255);
        // Every shape: inside the box, its outline's points half-covered within a pixel.
        for shape in BOT_AVATAR_SHAPES {
            let mask = coverage(ball_path(shape), 200);
            assert_eq!(mask.len(), 200 * 200);
            assert_eq!(mask[100 * 200 + 100], 255, "{shape}: the centre is inside");
            assert!(
                mask.iter().any(|&c| c > 0 && c < 255),
                "{shape}: a soft edge"
            );
        }
        // The triangle leaves the top corners empty; the squircle fills them more than the circle.
        let triangle = coverage(ball_path("triangle"), 100);
        assert_eq!(triangle[10 * 100 + 10], 0);
        let squircle = coverage(ball_path("squircle"), 100);
        assert_eq!((squircle[16 * 100 + 16], circle[16 * 100 + 16]), (255, 0));
        assert!(coverage(ball_path("circle"), 0).is_empty());
    }

    #[test]
    fn an_uploaded_avatar_is_clipped_to_the_ball_silhouette() {
        // An opaque 120 × 80 red picture: cropped to its centred 80 × 80 square, then clipped.
        let picture = RgbaImage::from_pixel(120, 80, image::Rgba([200, 30, 30, 255]));
        for shape in BOT_AVATAR_SHAPES {
            let clipped = clip_to_silhouette(&picture, shape);
            assert_eq!(clipped.dimensions(), (80, 80));
            let mask = coverage(ball_path(shape), 80);
            for (pixel, &cover) in clipped.pixels().zip(&mask) {
                assert_eq!(
                    pixel[3], cover,
                    "{shape}: alpha is the silhouette's coverage"
                );
                assert_eq!(&pixel.0[..3], &[200, 30, 30], "{shape}: colour untouched");
            }
            assert_eq!(clipped.get_pixel(40, 40)[3], 255, "{shape}: centre shows");
        }
        // The silhouette, not a rounded square: the triangle's top corners and the drop's
        // rounded bottom-right are cleared, the droplet narrows towards the top.
        let triangle = clip_to_silhouette(&picture, "triangle");
        assert_eq!(triangle.get_pixel(8, 8)[3], 0);
        assert_eq!(triangle.get_pixel(71, 8)[3], 0);
        let drop = clip_to_silhouette(&picture, "droplet");
        assert_eq!(drop.get_pixel(76, 76)[3], 0);
        assert_eq!(drop.get_pixel(4, 4)[3], 0);
        let circle = clip_to_silhouette(&picture, "circle");
        assert_eq!(circle.get_pixel(4, 4)[3], 0);
        // An unknown shape clips to the circle, as the mark draws it.
        assert_eq!(clip_to_silhouette(&picture, "sigil-3"), circle);
        // Translucent pixels stay as translucent inside.
        let ghost = RgbaImage::from_pixel(10, 10, image::Rgba([0, 0, 0, 128]));
        assert_eq!(
            clip_to_silhouette(&ghost, "squircle").get_pixel(5, 5)[3],
            128
        );
    }

    #[test]
    fn working_photo_uses_the_projected_clip() {
        let photo = RgbaImage::from_pixel(100, 100, image::Rgba([255, 0, 0, 255]));
        let palette = BotMarkPalette {
            shape: "triangle".into(),
            seed: 0,
            gaze: 0,
            themed: false,
            body: 0,
            eye: 0xffffff,
        };
        let transition = Transition::advance(None, "attentive", true, 0., false);
        let pose = face_pose(&palette, 1., transition, true, true, false, 42.);
        let image = posed_avatar(&photo, "triangle", &pose, 100);
        let path = transformed(ball_path("triangle"), |x, y| {
            let (x, y) = pose.project(x, y);
            rotate(x, y, pose.rotation, 75.)
        });
        let mask = coverage(&path, 100);
        assert_ne!(mask, coverage(ball_path("triangle"), 100));
        assert_eq!(image.pixels().map(|p| p[3]).collect::<Vec<_>>(), mask);
    }

    #[test]
    fn avatars_decode_upright_from_their_bytes() {
        let mut png = Vec::new();
        RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let decoded = decode_avatar(&png).unwrap();
        assert_eq!(decoded.dimensions(), (3, 2));
        assert_eq!(decoded.get_pixel(2, 1).0, [1, 2, 3, 255]);
        assert!(decode_avatar(b"not an image").is_err());
    }

    #[test]
    fn face_name_vectors() {
        for (name, shape, gaze, body) in [
            ("Angelos", "hexagon", 2, "#c5e84a"),
            ("Atlas", "capsule", 3, "#3b82f6"),
            ("Musa", "cloud", 2, "#66d1ff"),
            ("Ledger", "pebble", 3, "#3b82f6"),
            ("Nimbus SEO", "capsule", 5, "#4de0c0"),
            ("Lumi", "hexagon", 0, "#ff8fb1"),
            ("Reviewer", "hexagon", 4, "#4de0c0"),
            ("default", "pebble", 4, "#c5e84a"),
            ("", "circle", 0, "#66d1ff"),
            ("é", "pebble", 5, "#4de0c0"),
            ("🐴", "hexagon", 1, "#c5e84a"),
            ("research", "capsule", 5, "#3b82f6"),
            ("writer", "capsule", 0, "#c5e84a"),
            ("coder", "hexagon", 2, "#ff5f6d"),
        ] {
            let h = bot_name_hash(name);
            assert_eq!(bot_default_shape(name.into()), shape);
            assert_eq!(bot_gaze_index(h), gaze);
            assert_eq!(bot_auto_color(name.into()), body);
        }
    }

    #[test]
    fn reduced_motion_stops_frames_but_wakes_for_expressions() {
        assert!(!clock_active(true, true));
        assert!(!clock_active(false, false));
        assert!(clock_active(true, false));
        let palette = BotMarkPalette {
            shape: "circle".into(),
            seed: 0,
            gaze: 0,
            themed: false,
            body: 0,
            eye: 0xffffff,
        };
        let mut animation = FaceAnimation::default();
        let mut status = BotRowStatus {
            working: true,
            ..Default::default()
        };
        let mut tick = |s, ms| animation.update(&palette, s, ms as f64 / 1000., ms, true, 42.);
        assert_eq!(tick(status, 1), tick(status, 2000));
        status.working = false;
        let (happy, wake) = tick(status, 2001);
        assert_eq!(wake, Some(1600));
        assert_eq!(happy.eyes[0].params.arc, 1.);
        assert_eq!(tick(status, 3601).0.eyes[0].params.arc, 0.);
        // Idle for hours: still the open, centred pose, and no further wake-ups.
        let (idle, wake) = tick(status, 6 * 3_600_000);
        assert_eq!(wake, None);
        assert_eq!(
            (idle.eyes[0].params.lid, idle.eyes[0].params.look),
            (0., 0.)
        );
    }

    #[test]
    fn an_idle_bot_never_turns_sleepy() {
        let palette = BotMarkPalette {
            shape: "circle".into(),
            seed: 0,
            gaze: 0,
            themed: true,
            body: 0,
            eye: 0,
        };
        let status = BotRowStatus {
            activity_ms: 1,
            ..Default::default()
        };
        let mut animation = FaceAnimation::default();
        for hours in [0, 1, 6, 48] {
            let now = 1 + hours * 3_600_000;
            let (pose, wake) = animation.update(&palette, status, now as f64 / 1000., now, true, 42.);
            assert_eq!(wake, None);
            for e in pose.eyes {
                assert_eq!((e.params.lid, e.params.look, e.tilt), (0., 0., 0.), "{hours}h");
            }
        }
    }
}
