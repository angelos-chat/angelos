//! GPUI face canvas. Only visible marks participate in the window's frame clock.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui::{
    AnyElement, App, Bounds, FillOptions, FillRule, LineCap, LineJoin, PathBuilder, PathStyle,
    Pixels, Rgba, SharedString, StrokeOptions, Window, canvas, div, point, prelude::*, px, rgb,
};
use hermes_core::{
    BotMarkPalette, BotRowStatus, RosterBot, bot_appearance, bot_mark_palette,
    design::bot_mark::{FacePose, PathCmd, ball_path},
    is_stock_default_bot,
};

use crate::bot_mark_paths::{
    FaceAnimation, MarkFrame, PathSink, clock_active, pill, replay, rotate, transformed,
};
use crate::theme;

#[derive(Clone, Default)]
pub struct FaceClock(Rc<Frame>);

#[derive(Default)]
struct Frame {
    time: Cell<Option<Instant>>,
}

impl FaceClock {
    fn time(&self, window: &Window, active: bool) -> f64 {
        static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
        if !active {
            return START.elapsed().as_secs_f64();
        }
        let now = self.0.time.get().unwrap_or_else(|| {
            let now = Instant::now();
            self.0.time.set(Some(now));
            let clock = self.clone();
            window.on_next_frame(move |_, _| clock.0.time.set(None));
            window.request_animation_frame();
            now
        });
        now.saturating_duration_since(*START).as_secs_f64()
    }
}

#[derive(Clone)]
pub struct BotMarkSpec {
    palette: BotMarkPalette,
    pub name: String,
    clock: FaceClock,
    pub status: BotRowStatus,
    pub key: SharedString,
}

impl BotMarkSpec {
    pub fn from_bot(bot: &RosterBot, status: BotRowStatus, clock: FaceClock) -> Self {
        Self {
            palette: bot_mark_palette(
                bot_appearance(bot.clone()),
                is_stock_default_bot(bot.clone()),
            ),
            name: hermes_core::bot_display_name(bot.clone(), false),
            clock,
            status,
            key: bot.id().into(),
        }
    }
}

pub fn bot_mark(spec: BotMarkSpec, size: f32) -> AnyElement {
    let key = SharedString::from(format!("face/{}/{size}", spec.key));
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            if !bounds.intersects(&window.content_mask().bounds) {
                return;
            }
            let reduce = theme::reduce_motion();
            let active = clock_active(window.is_visible(), reduce);
            let time = spec.clock.time(window, active);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            let state =
                window.use_keyed_state(key, cx, |_, _| RefCell::new(FaceAnimation::default()));
            let (pose, wake) = state.read(cx).borrow_mut().update(
                &spec.palette,
                spec.status,
                time,
                now,
                reduce,
                size as f64,
            );
            if let Some(ms) = wake {
                window
                    .spawn(cx, async move |cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(ms))
                            .await;
                        let _ = cx.update(|window, _| window.refresh());
                    })
                    .detach();
            }
            paint_mark(bounds, window, &spec.palette, &pose);
        },
    )
    .size(px(size))
    .flex_none()
    .into_any_element()
}

/// Status badges sit above the silhouette.
pub fn bot_ball_with_status(
    mut spec: BotMarkSpec,
    size: f32,
    status: BotRowStatus,
    bg_cutout: Rgba,
) -> AnyElement {
    spec.status = status;
    div()
        .relative()
        .size(px(size))
        .flex_none()
        .child(bot_mark(spec, size))
        .when(status.unread, |ball| {
            ball.child(
                div()
                    .absolute()
                    .right(px(-2.))
                    .top(px(-1.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(theme::text())
                    .border(px(2.5))
                    .border_color(bg_cutout),
            )
        })
        .when(status.needs_you, |ball| {
            ball.child(
                div()
                    .absolute()
                    .right(px(-6.))
                    .bottom(px(-4.))
                    .px(px(5.))
                    .py(px(1.))
                    .rounded_full()
                    .bg(theme::text())
                    .text_color(theme::window())
                    .border_2()
                    .border_color(bg_cutout)
                    .text_size(px(10.))
                    .line_height(px(12.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("?"),
            )
        })
        .into_any_element()
}

fn paint_mark(
    bounds: Bounds<Pixels>,
    window: &mut Window,
    palette: &BotMarkPalette,
    pose: &FacePose,
) {
    use PathCmd::*;
    let frame = MarkFrame::fit(
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    );
    let (body, eye) = if palette.themed {
        (theme::text(), theme::window())
    } else {
        (rgb(palette.body), rgb(palette.eye))
    };
    let outer = |x, y| rotate(x, y, pose.rotation, 75.);
    let outline = transformed(ball_path(&palette.shape), |x, y| {
        let (x, y) = pose.project(x, y);
        outer(x, y)
    });
    // Every face is solid, the themed Hermes face included: lids and highlights cut back to
    // exactly the body colour, so the eyes stay crisp at full contrast.
    paint_path(window, &outline, None, frame, body);
    for e in pose.eyes {
        let p = e.params;
        let local = |x: f64, y: f64| {
            let (s, c) = e.tilt.to_radians().sin_cos();
            outer(e.x + x * c - y * s, e.y + x * s + y * c)
        };
        let open = 1. - p.arc as f32;
        let cut = Rgba {
            a: body.a * open,
            ..body
        };
        if open > 0. {
            paint_path(
                window,
                &transformed(&pill(p.w, p.h), local),
                None,
                frame,
                Rgba {
                    a: eye.a * open,
                    ..eye
                },
            );
            if p.hl > 0.001 {
                let d = 3.8 * p.hl;
                paint_path(
                    window,
                    &transformed(&pill(d, d), |x, y| local(x - p.w * 0.2, y - p.h * 0.22)),
                    None,
                    frame,
                    cut,
                );
            }
            if p.lid > 0.001 {
                let x = p.w as f32 / 2. + 2.;
                let y = ((p.lid - 0.5) * p.h) as f32;
                let slope = x * p.lid_angle.to_radians().tan() as f32;
                let lid = [
                    Move(-x, -p.h as f32),
                    Line(x, -p.h as f32),
                    Line(x, y + slope),
                    Line(-x, y - slope),
                    Close,
                ];
                paint_path(window, &transformed(&lid, local), None, frame, cut);
            }
        }
        if p.arc > 0. {
            let dx = 0.75 * p.w as f32;
            let arc = [Move(-dx, 2.), Quad(0., -0.62 * p.h as f32, dx, 2.)];
            paint_path(
                window,
                &transformed(&arc, local),
                Some(pose.arc_width as f32),
                frame,
                Rgba {
                    a: eye.a * p.arc as f32,
                    ..eye
                },
            );
        }
    }
}

impl PathSink for PathBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        PathBuilder::move_to(self, point(px(x), px(y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        PathBuilder::line_to(self, point(px(x), px(y)));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.curve_to(point(px(x), px(y)), point(px(x1), px(y1)));
    }

    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.cubic_bezier_to(
            point(px(x), px(y)),
            point(px(x1), px(y1)),
            point(px(x2), px(y2)),
        );
    }

    fn close(&mut self) {
        PathBuilder::close(self);
    }
}

/// One layer: filled non-zero (GPUI's default is even-odd), or stroked with round caps and joins.
fn paint_path(
    window: &mut Window,
    path: &[PathCmd],
    paint: Option<f32>,
    frame: MarkFrame,
    color: impl Into<gpui::Background>,
) {
    let style = match paint {
        None => PathStyle::Fill(FillOptions {
            fill_rule: FillRule::NonZero,
        }),
        Some(width) => PathStyle::Stroke(StrokeOptions {
            line_width: frame.scale * width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..StrokeOptions::default()
        }),
    };
    let mut builder = PathBuilder::fill().with_style(style);
    replay(path, frame, &mut builder);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}
