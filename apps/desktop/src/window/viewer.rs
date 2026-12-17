//! A chat's picture over the whole window. It opens fitted to the window (never larger than it
//! is); pinch, ⌘-scroll, the − and + buttons or a double click zoom it, and a drag or a scroll
//! moves a zoomed picture. A click beside the picture, the close button or Escape closes it.

use gpui::{
    AnyElement, Context, MouseButton, Pixels, Point, ScrollEvent, div, point, prelude::*, px,
};

use super::Desktop;
use crate::{media::Preview, theme};

pub struct Viewer {
    pub name: String,
    pub preview: Preview,
    /// Pixels drawn per pixel of the picture; `None` while fitted to the window.
    zoom: Option<f32>,
    /// How far a zoomed picture is moved from the middle.
    offset: Point<Pixels>,
    /// Where the pointer was on the last step of a drag.
    drag: Option<Point<Pixels>>,
}

/// Room around the picture, and the height of the bar above it.
const MARGIN: f32 = 28.;
const BAR: f32 = 32.;
const MOST: f32 = 8.;
const STEP: f32 = 1.25;

impl Viewer {
    pub fn new(name: String, preview: Preview) -> Self {
        Self {
            name,
            preview,
            zoom: None,
            offset: Point::default(),
            drag: None,
        }
    }

    /// The space the picture has in a window of `viewport`.
    fn room(viewport: gpui::Size<Pixels>) -> (f32, f32) {
        (
            (f32::from(viewport.width) - 2. * MARGIN).max(100.),
            (f32::from(viewport.height) - 2. * MARGIN - BAR - 12.).max(100.),
        )
    }

    fn fit(&self, viewport: gpui::Size<Pixels>) -> f32 {
        let (width, height) = Self::room(viewport);
        (width / self.preview.width)
            .min(height / self.preview.height)
            .min(1.)
    }

    fn scale(&self, viewport: gpui::Size<Pixels>) -> f32 {
        self.zoom.unwrap_or_else(|| self.fit(viewport))
    }

    fn set_zoom(&mut self, zoom: f32, viewport: gpui::Size<Pixels>) {
        let least = self.fit(viewport).min(0.1);
        let zoom = zoom.clamp(least, MOST);
        let old = self.scale(viewport);
        self.offset = self.offset * (zoom / old);
        self.zoom = Some(zoom);
        self.clamp(viewport);
    }

    /// Zoomed by `factor` from where it is.
    pub fn zoom_by(&mut self, factor: f32, viewport: gpui::Size<Pixels>) {
        self.set_zoom(self.scale(viewport) * factor, viewport);
    }

    pub fn fit_window(&mut self) {
        self.zoom = None;
        self.offset = Point::default();
    }

    /// Fitted, or larger: its real size, or twice that for a picture that fits as it is.
    fn toggle(&mut self, viewport: gpui::Size<Pixels>) {
        if self.zoom.is_some() {
            self.fit_window();
        } else if self.fit(viewport) < 1. {
            self.set_zoom(1., viewport);
        } else {
            self.set_zoom(2., viewport);
        }
    }

    fn pan(&mut self, by: Point<Pixels>, viewport: gpui::Size<Pixels>) {
        self.offset = self.offset + by;
        self.clamp(viewport);
    }

    /// A picture larger than its room moves only as far as its edges; a smaller one stays put.
    fn clamp(&mut self, viewport: gpui::Size<Pixels>) {
        let (width, height) = Self::room(viewport);
        let scale = self.scale(viewport);
        let reach = |picture: f32, room: f32| ((picture * scale - room) / 2.).max(0.);
        let x = reach(self.preview.width, width);
        let y = reach(self.preview.height, height);
        self.offset = point(
            px(f32::from(self.offset.x).clamp(-x, x)),
            px(f32::from(self.offset.y).clamp(-y, y)),
        );
    }
}

fn button(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    aria_label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(aria_label.into())
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.border_2().border_color(theme::accent()))
        .cursor_pointer()
        .px_2()
        .py(px(2.))
        .rounded(px(6.))
        .opacity(0.85)
        .hover(|button| button.opacity(1.).bg(gpui::rgba(0xffffff26)))
        .child(label.into())
}

trait ViewerOwner: Sized + 'static {
    fn viewer(&self) -> Option<&Viewer>;
    fn viewer_mut(&mut self) -> Option<&mut Viewer>;
    fn close_viewer(&mut self);
    fn viewport(&self) -> gpui::Size<Pixels>;
}

impl ViewerOwner for Desktop {
    fn viewer(&self) -> Option<&Viewer> {
        self.viewer.as_ref()
    }

    fn viewer_mut(&mut self) -> Option<&mut Viewer> {
        self.viewer.as_mut()
    }

    fn close_viewer(&mut self) {
        self.viewer = None;
    }

    fn viewport(&self) -> gpui::Size<Pixels> {
        self.viewport
    }
}

fn render_viewer_for<V: ViewerOwner>(this: &V, cx: &mut Context<V>) -> Option<AnyElement> {
    let viewer = this.viewer()?;
    let viewport = this.viewport();
    let scale = viewer.scale(viewport);
    let file = viewer.preview.file.clone();
    let white = gpui::rgb(0xffffff);
    let zoom = |factor: f32| {
        cx.listener(move |this: &mut V, _: &gpui::ClickEvent, _, cx| {
            cx.stop_propagation();
            let viewport = this.viewport();
            if let Some(viewer) = this.viewer_mut() {
                viewer.zoom_by(factor, viewport);
            }
            cx.notify();
        })
    };
    let bar = div()
        .id("viewer-bar")
        .h(px(BAR))
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .text_color(white)
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(div().flex_1().min_w_0().truncate().child(viewer.name.clone()))
        .child(button("viewer-out", "−", "Zoom out").on_click(zoom(1. / STEP)))
        .child(
            button(
                "viewer-size",
                format!("{:.0}%", scale * 100.),
                format!("Zoom {:.0} percent", scale * 100.),
            )
            .min_w(px(52.))
            .flex()
            .justify_center()
            .on_click(cx.listener(|this: &mut V, _, _, cx| {
                cx.stop_propagation();
                let viewport = this.viewport();
                if let Some(viewer) = this.viewer_mut() {
                    viewer.toggle(viewport);
                }
                cx.notify();
            })),
        )
        .child(button("viewer-in", "+", "Zoom in").on_click(zoom(STEP)))
        .child(
            button("viewer-fit", "Fit", "Fit to window").on_click(cx.listener(
                |this: &mut V, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(viewer) = this.viewer_mut() {
                        viewer.fit_window();
                    }
                    cx.notify();
                },
            )),
        )
        .child(div().w(px(8.)))
        .child(
            button("viewer-open", "Open in Preview", "Open in Preview").on_click(
                move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_with_system(&file);
                },
            ),
        )
        .child(
            button("viewer-close", "", "Close viewer")
                .child(theme::icon("x", 16., white))
                .on_click(cx.listener(|this: &mut V, _, _, cx| {
                    cx.stop_propagation();
                    this.close_viewer();
                    cx.notify();
                })),
        );
    // Keep `.occlude()` only on the outer `"picture-viewer"` overlay so mouse-move, mouse-up,
    // scroll, and pinch events still reach `"picture-viewer"` while the pointer is over the
    // picture, while nothing behind the overlay can receive pointer or scroll events.
    let picture = div()
        .id("viewer-picture")
        .flex_none()
        .relative()
        .left(viewer.offset.x)
        .top(viewer.offset.y)
        .w(px(viewer.preview.width * scale))
        .h(px(viewer.preview.height * scale))
        .when(viewer.zoom.is_some(), |picture| picture.cursor_grab())
        .when(viewer.drag.is_some(), |picture| picture.cursor_grabbing())
        .child(
            gpui::img(viewer.preview.picture.clone())
                .id("viewer-picture-img")
                .size_full()
                .object_fit(gpui::ObjectFit::Fill),
        )
        .on_click(cx.listener(|this: &mut V, _, _, cx| {
            if let Some(viewer) = this.viewer_mut()
                && viewer.drag.take().is_some()
            {
                cx.notify();
            }
            cx.stop_propagation();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this: &mut V, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let viewport = this.viewport();
                if let Some(viewer) = this.viewer_mut() {
                    if event.click_count == 2 {
                        viewer.toggle(viewport);
                    } else {
                        viewer.drag = Some(event.position);
                    }
                }
                cx.notify();
            }),
        );
    Some(
        div()
            .id("picture-viewer")
            .role(gpui::Role::Dialog)
            .aria_label(format!("Picture viewer: {}", viewer.name))
            .occlude()
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x000000e0))
            .flex()
            .flex_col()
            .gap_3()
            .p(px(MARGIN))
            .on_click(cx.listener(|this: &mut V, _, _, cx| {
                cx.stop_propagation();
                this.close_viewer();
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this: &mut V, event: &gpui::MouseMoveEvent, _, cx| {
                let viewport = this.viewport();
                let Some(viewer) = this.viewer_mut() else {
                    return;
                };
                let Some(last) = viewer.drag else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    viewer.drag = None;
                } else {
                    viewer.pan(event.position - last, viewport);
                    viewer.drag = Some(event.position);
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this: &mut V, _, _, cx| {
                    if let Some(viewer) = this.viewer_mut()
                        && viewer.drag.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this: &mut V, _, _, cx| {
                    if let Some(viewer) = this.viewer_mut()
                        && viewer.drag.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .on_pinch(cx.listener(|this: &mut V, event: &gpui::PinchEvent, _, cx| {
                cx.stop_propagation();
                let viewport = this.viewport();
                if let Some(viewer) = this.viewer_mut() {
                    viewer.zoom_by(1. + event.delta, viewport);
                }
                cx.notify();
            }))
            .on_scroll(cx.listener(|this: &mut V, event: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let viewport = this.viewport();
                let Some(viewer) = this.viewer_mut() else {
                    return;
                };
                let delta = event.delta.pixel_delta(px(20.));
                if event.modifiers.platform || event.modifiers.control {
                    viewer.zoom_by((f32::from(delta.y) / 200.).exp(), viewport);
                } else {
                    viewer.pan(delta, viewport);
                }
                cx.notify();
            }))
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(picture),
            )
            .into_any_element(),
    )
}

impl Desktop {
    pub(super) fn render_viewer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        render_viewer_for(self, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    fn viewer(width: f32, height: f32) -> Viewer {
        Viewer::new(
            "a.png".into(),
            Preview {
                file: "a.png".into(),
                picture: "a.png".into(),
                pages: None,
                bytes: 42,
                width,
                height,
            },
        )
    }

    #[test]
    fn a_large_picture_opens_fitted_and_zooms_to_its_real_size_and_back() {
        let window = size(px(1056.), px(800.));
        let mut picture = viewer(4000., 2000.);
        assert!((picture.scale(window) - 0.25).abs() < 1e-3);
        picture.toggle(window);
        assert_eq!(picture.scale(window), 1.);
        picture.toggle(window);
        assert!(picture.zoom.is_none());
    }

    #[test]
    fn a_zoomed_picture_moves_no_further_than_its_edges() {
        let window = size(px(1056.), px(800.));
        let mut picture = viewer(4000., 2000.);
        picture.set_zoom(1., window);
        picture.pan(point(px(-10_000.), px(10_000.)), window);
        assert_eq!(picture.offset, point(px(-1500.), px(1000. - (800. - 56. - 44.) / 2.)));
        picture.fit_window();
        picture.pan(point(px(50.), px(50.)), window);
        assert_eq!(picture.offset, Point::default());
    }

    #[test]
    fn zoom_stays_within_its_bounds() {
        let window = size(px(1056.), px(800.));
        let mut picture = viewer(400., 300.);
        assert_eq!(picture.scale(window), 1.);
        picture.zoom_by(1000., window);
        assert_eq!(picture.scale(window), MOST);
        picture.zoom_by(0.0001, window);
        assert!((picture.scale(window) - 0.1).abs() < 1e-6);
    }

    struct ViewerHarness {
        viewer: Option<Viewer>,
        viewport: gpui::Size<Pixels>,
        background_clicks: usize,
        background_scrolls: usize,
    }

    impl ViewerOwner for ViewerHarness {
        fn viewer(&self) -> Option<&Viewer> {
            self.viewer.as_ref()
        }

        fn viewer_mut(&mut self) -> Option<&mut Viewer> {
            self.viewer.as_mut()
        }

        fn close_viewer(&mut self) {
            self.viewer = None;
        }

        fn viewport(&self) -> gpui::Size<Pixels> {
            self.viewport
        }
    }

    impl gpui::Render for ViewerHarness {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            self.viewport = window.viewport_size();
            div()
                .id("viewer-harness-root")
                .relative()
                .size_full()
                .child(
                    div()
                        .id("behind-viewer")
                        .size_full()
                        .on_click(cx.listener(|this, _, _, _| {
                            this.background_clicks += 1;
                        }))
                        .on_scroll(cx.listener(|this, _, _, _| {
                            this.background_scrolls += 1;
                        })),
                )
                .children(render_viewer_for(self, cx))
        }
    }

    #[gpui::test]
    fn picture_interactions_pan_zoom_release_and_block_background_leaks(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, window_cx) = cx.add_window_view(|window, _| ViewerHarness {
            viewer: Some(viewer(4000., 2000.)),
            viewport: window.viewport_size(),
            background_clicks: 0,
            background_scrolls: 0,
        });

        let viewport = window_cx.update(|window, _| window.viewport_size());
        let picture_center = point(
            viewport.width / 2.,
            px(MARGIN + BAR + 12.) + (viewport.height - px(2. * MARGIN + BAR + 12.)) / 2.,
        );
        // Inside `"picture-viewer"` outer padding: dark backdrop, outside bar and picture.
        let backdrop_corner = point(px(10.), px(10.));

        // Single click over the picture keeps the viewer open, clears drag, and never leaks behind.
        window_cx.simulate_click(picture_center, gpui::Modifiers::none());
        view.read_with(window_cx, |harness, _| {
            let v = harness.viewer.as_ref().expect("picture click must not close viewer");
            assert!(v.drag.is_none(), "drag must clear on mouse-up over picture");
            assert_eq!(harness.background_clicks, 0);
        });

        // Double-click zooms to 100% so the 4000x2000 image overflows the window and can pan.
        window_cx.simulate_event(gpui::MouseDownEvent {
            position: picture_center,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        window_cx.simulate_event(gpui::MouseUpEvent {
            position: picture_center,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        view.read_with(window_cx, |harness, _| {
            let v = harness.viewer.as_ref().expect("viewer still open");
            assert_eq!(v.zoom, Some(1.));
            assert!(v.drag.is_none());
        });

        // Drag-pan and release while staying over `"viewer-picture"`.
        let dragged_to = point(picture_center.x + px(40.), picture_center.y + px(25.));
        window_cx.simulate_mouse_down(picture_center, MouseButton::Left, gpui::Modifiers::none());
        window_cx.simulate_mouse_move(dragged_to, MouseButton::Left, gpui::Modifiers::none());
        window_cx.simulate_mouse_up(dragged_to, MouseButton::Left, gpui::Modifiers::none());
        view.read_with(window_cx, |harness, _| {
            let v = harness.viewer.as_ref().expect("drag-pan must keep viewer open");
            assert_eq!(v.offset, point(px(40.), px(25.)));
            assert!(v.drag.is_none(), "drag must clear on mouse-up over picture");
            assert_eq!(harness.background_clicks, 0);
        });

        // Drag starting on the picture and releasing on the backdrop must clear drag without closing.
        window_cx.simulate_mouse_down(picture_center, MouseButton::Left, gpui::Modifiers::none());
        window_cx.simulate_mouse_move(backdrop_corner, MouseButton::Left, gpui::Modifiers::none());
        window_cx.simulate_mouse_up(backdrop_corner, MouseButton::Left, gpui::Modifiers::none());
        view.read_with(window_cx, |harness, _| {
            let v = harness
                .viewer
                .as_ref()
                .expect("releasing a drag on backdrop must not close viewer");
            assert!(v.drag.is_none(), "drag must clear on mouse-up over backdrop");
            assert_eq!(harness.background_clicks, 0);
        });

        // Wheel scroll over the picture pans it; nothing leaks to the background.
        let before_scroll = view.read_with(window_cx, |harness, _| {
            harness.viewer.as_ref().unwrap().offset
        });
        window_cx.simulate_event(ScrollEvent {
            position: picture_center,
            delta: gpui::ScrollDelta::Pixels(point(px(15.), px(-12.))),
            modifiers: gpui::Modifiers::none(),
            ..Default::default()
        });
        view.read_with(window_cx, |harness, _| {
            let v = harness.viewer.as_ref().unwrap();
            assert_ne!(v.offset, before_scroll, "wheel scroll over picture must pan");
            assert_eq!(harness.background_scrolls, 0);
        });

        // Cmd-scroll over the picture zooms in.
        let before_cmd_scroll = view.read_with(window_cx, |harness, _| {
            harness.viewer.as_ref().unwrap().scale(viewport)
        });
        window_cx.simulate_event(ScrollEvent {
            position: picture_center,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(80.))),
            modifiers: gpui::Modifiers::command(),
            ..Default::default()
        });
        let after_cmd_scroll = view.read_with(window_cx, |harness, _| {
            assert_eq!(harness.background_scrolls, 0);
            harness.viewer.as_ref().unwrap().scale(viewport)
        });
        assert!(
            after_cmd_scroll > before_cmd_scroll,
            "Cmd-scroll over picture must zoom in"
        );

        // Pinch gesture over the picture zooms in further.
        window_cx.simulate_event(gpui::PinchEvent {
            position: picture_center,
            delta: 0.25,
            modifiers: gpui::Modifiers::none(),
            ..Default::default()
        });
        let after_pinch = view.read_with(window_cx, |harness, _| {
            harness.viewer.as_ref().unwrap().scale(viewport)
        });
        assert!(
            after_pinch > after_cmd_scroll,
            "pinch over picture must zoom in"
        );

        // Clicking the dark backdrop closes the viewer and still blocks clicks behind the overlay.
        window_cx.simulate_click(backdrop_corner, gpui::Modifiers::none());
        view.read_with(window_cx, |harness, _| {
            assert!(harness.viewer.is_none(), "backdrop click must close viewer");
            assert_eq!(
                harness.background_clicks, 0,
                "closing viewer via backdrop click must not leak to background"
            );
        });
    }
}
