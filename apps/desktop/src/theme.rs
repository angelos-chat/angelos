//! The look shared by every screen, after the Swift app's `DesignSystem.swift`: macOS colours
//! that follow light and dark, its corner radii and content width, and Lucide icons in place of
//! SF Symbols.

use std::{
    borrow::Cow,
    cell::RefCell,
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use gpui::{
    AnchoredPositionMode, Animation, AnimationExt, AnyView, App, AssetSource, ElementId, Rgba,
    SharedString, Svg, Transformation, Window, anchored, deferred, div, ease_out_quint, percentage,
    point, prelude::*, px, rgb, rgba, svg,
};

/// `Theme.contentWidth` tuned for comfortable reading measure.
pub const CONTENT_WIDTH: f32 = 780.;

pub const FONT_UI: &str = "Google Sans";
pub const FONT_MONO: &str = "JetBrains Mono";

/// Registers bundled Google Sans and JetBrains Mono faces with GPUI's text system.
pub fn register_fonts(cx: &mut App) {
    let fonts = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/GoogleSans-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/GoogleSans-Italic.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/GoogleSans-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/GoogleSans-MediumItalic.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/GoogleSans-SemiBold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/GoogleSans-SemiBoldItalic.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/GoogleSans-Bold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf").as_slice()),
    ];
    let _ = cx.text_system().add_fonts(fonts);
}

static DARK: AtomicBool = AtomicBool::new(false);

/// Called by the window before it draws.
pub fn set_dark(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

fn pick(pair: crate::palette::Pair) -> Rgba {
    rgb(pair.pick(is_dark()))
}

fn pick_alpha(pair: crate::palette::Pair) -> Rgba {
    rgba(pair.pick(is_dark()))
}

macro_rules! colors {
    ($pick:ident: $($name:ident $const:ident;)*) => {
        $(pub fn $name() -> Rgba {
            $pick(crate::palette::$const)
        })*
    };
}

colors! { pick:
    window WINDOW;
    sidebar SIDEBAR;
    surface SURFACE;
    surface_alt SURFACE_ALT;
    text TEXT;
    muted MUTED;
    faint FAINT;
    border BORDER;
    accent ACCENT;
    on_accent ON_ACCENT;
    selected SELECTED;
    danger DANGER;
    warning WARNING;
    success SUCCESS;
    keyword KEYWORD;
    string STRING;
    number NUMBER;
}

colors! { pick_alpha:
    hover HOVER;
    accent_soft ACCENT_SOFT;
    accent_line ACCENT_LINE;
    danger_soft DANGER_SOFT;
    warning_soft WARNING_SOFT;
    code CODE;
    added ADDED;
    removed REMOVED;
    selection SELECTION;
    scrim SCRIM;
}

/// Whether macOS asks for less motion (Accessibility ▸ Display ▸ Reduce motion). Read again at
/// most once a second, so a change applies without a restart.
pub fn reduce_motion() -> bool {
    use std::{cell::Cell, time::Instant};
    thread_local! {
        static READ: Cell<Option<(Instant, bool)>> = const { Cell::new(None) };
    }
    READ.with(|read| {
        if let Some((at, reduce)) = read.get()
            && at.elapsed() < Duration::from_secs(1)
        {
            return reduce;
        }
        let reduce =
            objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        read.set(Some((Instant::now(), reduce)));
        reduce
    })
}

/// Announces a short message to macOS VoiceOver once (e.g. a newly arriving prompt toast).
/// No-op when not on the AppKit main thread or when no main window exists (headless tests).
#[cfg(target_os = "macos")]
pub fn announce(message: &str) {
    use objc2::{MainThreadMarker, runtime::AnyObject};
    use objc2_app_kit::{
        NSAccessibilityAnnouncementKey, NSAccessibilityAnnouncementRequestedNotification,
        NSAccessibilityPostNotificationWithUserInfo, NSApplication,
    };
    use objc2_foundation::{NSDictionary, NSString};

    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let Some(window) = NSApplication::sharedApplication(main).mainWindow() else {
        return;
    };
    let text = NSString::from_str(message);
    let value: &AnyObject = &text;
    let element: &AnyObject = &window;
    unsafe {
        let info = NSDictionary::from_slices(&[NSAccessibilityAnnouncementKey], &[value]);
        NSAccessibilityPostNotificationWithUserInfo(
            element,
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        );
    }
}

#[cfg(not(target_os = "macos"))]
pub fn announce(_message: &str) {}

pub use crate::motion::{MICRO, MOVE, QUICK, WORD};

/// Progressive, critically-damped Apple-style harmonic spring with an imperceptible settle
/// (ζ 0.88, ω 11.5, shared with the phone apps).
pub fn spring() -> impl Fn(f32) -> f32 {
    |t| crate::motion::SPRING.at(t)
}

/// The expressive spring (ζ 0.62, ω 13, about 8% overshoot), for signature moments only: the
/// send button's glyph and a finished tool's ✓.
pub fn bounce() -> impl Fn(f32) -> f32 {
    |t| crate::motion::BOUNCE.at(t)
}

/// Progressive quartic ease-out for drawers, expanded cards, and smooth settles.
pub fn smooth() -> impl Fn(f32) -> f32 {
    crate::motion::smooth
}

/// Comes in from `from` pixels away while it fades up. With Reduce motion on it only fades,
/// and quicker. The motion makes `element` position relative, so never pass an absolutely
/// positioned element: wrap the animated content in the absolute layer instead (an absolute
/// layer passed here falls into the flow, e.g. the empty chat landing on the composer).
pub fn arrive<E: Styled + IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    milliseconds: u64,
    easing: impl Fn(f32) -> f32 + 'static,
    from: gpui::Point<f32>,
) -> gpui::AnimationElement<E> {
    if reduce_motion() {
        return element.with_animation(
            id,
            Animation::new(Duration::from_millis(crate::motion::reduced(milliseconds))),
            |element, delta| element.opacity(delta),
        );
    }
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(milliseconds)).with_easing(easing),
        move |element, delta| {
            // Opacity glides progressively alongside the motion instead of snapping in early.
            element
                .opacity((delta * 1.45).clamp(0., 1.))
                .relative()
                .left(px(from.x * (1. - delta)))
                .top(px(from.y * (1. - delta)))
        },
    )
}

/// The colour `t` of the way from `a` to `b`.
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0., 1.);
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    }
}

/// How long a Copy button shows its ✓ "Copied" before returning to Copy (README §2: 1.5 s).
const COPIED_DURATION: Duration = Duration::from_millis(1500);

thread_local! {
    static COPIED: RefCell<HashMap<SharedString, Instant>> = RefCell::new(HashMap::new());
}

/// Marks a copy button as recently copied and schedules a window refresh so it reverts cleanly.
pub fn mark_copied(key: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let key = key.into();
    COPIED.with(|map| {
        let mut map = map.borrow_mut();
        map.retain(|_, at| at.elapsed() < COPIED_DURATION);
        map.insert(key, Instant::now());
    });
    window.refresh();
    window
        .spawn(cx, async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1550))
                .await;
            let _ = cx.update(|window, _| window.refresh());
        })
        .detach();
}

/// Whether `key` is within its post-copy confirmation flash.
pub fn is_copied(key: &str) -> bool {
    COPIED.with(|map| {
        map.borrow()
            .get(key)
            .is_some_and(|at| at.elapsed() < COPIED_DURATION)
    })
}

/// A crisp progressive pop-in animation for state flips such as Copy -> Check.
pub fn pop_in<E: Styled + IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    milliseconds: u64,
) -> gpui::AnimationElement<E> {
    if reduce_motion() {
        return element.with_animation(
            id,
            Animation::new(Duration::from_millis(milliseconds.min(MICRO))),
            |element, delta| element.opacity(0.4 + 0.6 * delta),
        );
    }
    element.with_animation(
        id,
        Animation::new(Duration::from_millis(milliseconds)).with_easing(spring()),
        |element, delta| {
            element
                .opacity((delta * 1.5).clamp(0., 1.))
                .relative()
                .top(px(-2.5 * (1. - delta)))
        },
    )
}

/// A turning ring for work under way (Settings).
pub fn spinner(size: f32, color: Rgba) -> gpui::AnyElement {
    let ring = icon("loader-circle", size, color);
    if reduce_motion() {
        return ring.into_any_element();
    }
    ring.with_animation(
        "spin",
        Animation::new(Duration::from_millis(crate::motion::BUSY_TURN)).repeat(),
        |ring, delta| ring.with_transformation(Transformation::rotate(percentage(delta))),
    )
    .into_any_element()
}

/// The one busy indicator for chats (thread, headers, chat rows): a ring whose ink fades from
/// TEXT to nothing around it, one turn every 1.1 s. With Reduce motion on it is a still,
/// solid ring.
pub fn busy_ring(size: f32) -> gpui::AnyElement {
    if reduce_motion() {
        return still_ring(size).into_any_element();
    }
    turning_ring(size, 1.)
}

/// The busy ring as Reduce motion draws it: as thick as the turning ring's stroke (2.8 of its
/// 24 units).
fn still_ring(size: f32) -> gpui::Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .border(px((size * 2.8 / 24.).max(1.)))
        .border_color(text())
}

/// The busy ring turning, at `scale` of its size.
fn turning_ring(size: f32, scale: f32) -> gpui::AnyElement {
    icon("busy-ring", size, text())
        .with_animation(
            "busy-ring",
            Animation::new(Duration::from_millis(crate::motion::BUSY_TURN)).repeat(),
            move |ring, delta| {
                ring.with_transformation(
                    Transformation::rotate(percentage(delta))
                        .with_scaling(gpui::size(scale, scale)),
                )
            },
        )
        .into_any_element()
}

/// Vary only the ink, keeping the element's bounds fixed throughout the cycle.
pub fn breathe(id: &'static str, element: gpui::Div) -> gpui::AnyElement {
    if reduce_motion() {
        return element.into_any_element();
    }
    element
        .with_animation(
            id,
            Animation::new(Duration::from_millis(crate::motion::PULSE)).repeat(),
            |element, phase| element.opacity(crate::motion::breath_opacity(phase)),
        )
        .into_any_element()
}

pub fn pulse_dot(size: f32) -> gpui::AnyElement {
    breathe(
        "pulse-dot",
        div().size(px(size)).flex_none().rounded_full().bg(text()),
    )
}

/// Words with a light sweeping across them, MUTED → TEXT → MUTED, every 1.7 s ("Thinking").
/// With Reduce motion on the words stay MUTED.
pub fn shimmer(id: impl Into<ElementId>, words: impl Into<SharedString>) -> gpui::AnyElement {
    let words: SharedString = words.into();
    if reduce_motion() {
        return div().text_color(muted()).child(words).into_any_element();
    }
    div()
        .text_color(muted())
        .with_animation(
            id,
            Animation::new(Duration::from_millis(crate::motion::SHIMMER)).repeat(),
            move |line, phase| {
                let count = words.chars().count().max(1) as f32;
                let lit = words
                    .char_indices()
                    .enumerate()
                    .map(|(index, (byte, character))| {
                        let x = (index as f32 + 0.5) / count;
                        let light = crate::motion::shimmer(x, phase);
                        let style = gpui::HighlightStyle {
                            color: Some(mix(muted(), text(), light).into()),
                            ..Default::default()
                        };
                        (byte..byte + character.len_utf8(), style)
                    });
                line.child(gpui::StyledText::new(words.clone()).with_highlights(lit))
            },
        )
        .into_any_element()
}

/// Seconds as they tick ("4.2s"), in figures of one width so the row does not jitter.
pub fn tabular(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
            "tnum".into(),
            1,
        )])))
        .child(text.into())
}

/// An icon that springs in with `bounce()` over `QUICK`: from `turn` (a fraction of a turn,
/// negative is anticlockwise) and `scale` to upright and full size while it fades up. The send
/// button's glyphs and a finished tool's ✓. With Reduce motion on it only fades, and quicker.
pub fn glyph_in(
    id: impl Into<ElementId>,
    name: &'static str,
    size: f32,
    color: Rgba,
    turn: f32,
    scale: f32,
) -> gpui::AnimationElement<Svg> {
    if reduce_motion() {
        return icon(name, size, color).with_animation(
            id,
            Animation::new(Duration::from_millis(crate::motion::reduced(QUICK))),
            |glyph, delta| glyph.with_transformation(Transformation::alpha(delta)),
        );
    }
    icon(name, size, color).with_animation(
        id,
        Animation::new(Duration::from_millis(QUICK)).with_easing(bounce()),
        move |glyph, delta| {
            let grown = scale + (1. - scale) * delta;
            glyph.with_transformation(
                Transformation::rotate(percentage(turn * (1. - delta)))
                    .with_scaling(gpui::size(grown, grown))
                    .with_alpha(delta.clamp(0., 1.)),
            )
        },
    )
}

/// An icon partway through popping in, as `(scale, opacity)` read from the clock (see
/// `motion::check_pop`). Its animation only keeps frames coming for the pop's length, so
/// losing that animation's state never replays the pop.
pub fn popping(
    id: impl Into<ElementId>,
    name: &'static str,
    size: f32,
    color: Rgba,
    (scale, opacity): (f32, f32),
) -> gpui::AnyElement {
    icon(name, size, color)
        .with_transformation(Transformation::scale(gpui::size(scale, scale)).with_alpha(opacity))
        .with_animation(
            id,
            Animation::new(Duration::from_millis(QUICK)),
            |glyph, _| glyph,
        )
        .into_any_element()
}

/// `content` under the same element ID it arrived or unfolded under, still and as it is. What
/// animates inside it keeps its state when the motion around it ends, instead of starting over.
pub fn settled<E: IntoElement + 'static>(
    id: impl Into<ElementId>,
    content: E,
) -> gpui::AnimationElement<E> {
    content.with_animation(
        id,
        Animation::new(Duration::from_millis(1)),
        |content, _| content,
    )
}

/// A chevron pointing right, or down when `open`. Just after a toggle (`turning`) it turns
/// there on `spring()` over `QUICK`; otherwise, and with Reduce motion on, it simply points.
pub fn disclosure(
    id: impl Into<SharedString>,
    open: bool,
    turning: bool,
    size: f32,
    color: Rgba,
) -> gpui::AnyElement {
    let chevron = icon("chevron-right", size, color);
    if !turning || reduce_motion() {
        let turned = if open { 0.25 } else { 0. };
        return chevron
            .with_transformation(Transformation::rotate(percentage(turned)))
            .into_any_element();
    }
    let id: SharedString = id.into();
    chevron
        .with_animation(
            SharedString::from(format!("{id}/{open}")),
            Animation::new(Duration::from_millis(QUICK)).with_easing(spring()),
            move |chevron, delta| {
                let turned = if open {
                    0.25 * delta
                } else {
                    0.25 * (1. - delta)
                };
                chevron.with_transformation(Transformation::rotate(percentage(turned)))
            },
        )
        .into_any_element()
}

/// A block that unfolds to its height (or folds away) on `spring()` over `MOVE`. `height` keeps
/// what the content measured on the last frame, so the first frame of a first opening starts
/// from nothing and the next ones know where to go. `id` must change with each fold or unfold.
/// With Reduce motion on it opens at once and fades in.
pub fn unfold(
    id: impl Into<ElementId>,
    opening: bool,
    height: std::rc::Rc<std::cell::Cell<f32>>,
    content: impl IntoElement,
) -> gpui::AnyElement {
    if reduce_motion() {
        if !opening {
            return div().into_any_element();
        }
        return div()
            .child(content)
            .with_animation(
                id,
                Animation::new(Duration::from_millis(crate::motion::reduced(MOVE))),
                |block, delta| block.opacity(delta),
            )
            .into_any_element();
    }
    let measured = height.clone();
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_children_prepainted(move |bounds, _, _| {
            if let Some(content) = bounds.first() {
                measured.set(f32::from(content.size.height));
            }
        })
        .child(div().flex_none().child(content))
        .with_animation(
            id,
            Animation::new(Duration::from_millis(MOVE)).with_easing(spring()),
            move |block, delta| {
                let shown = if opening { delta } else { 1. - delta };
                if opening && delta >= 1. {
                    block
                } else {
                    block.h(px(height.get() * shown.max(0.)))
                }
            },
        )
        .into_any_element()
}

/// A Lucide icon (ISC licence, `assets/icons/LICENSE`).
pub fn icon(name: &'static str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

struct Tip(SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .bg(surface())
            .border_1()
            .border_color(border())
            .shadow_md()
            .text_xs()
            .text_color(text())
            .child(self.0.clone())
    }
}

pub fn tooltip(
    label: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    move |_, cx| cx.new(|_| Tip(label.clone())).into()
}

/// A press on a control stays with it: the title areas around controls drag the window.
pub fn keep_press(_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

/// A toolbar button that is only an icon; its name shows on hover.
pub fn icon_button(
    id: impl Into<ElementId>,
    name: &'static str,
    label: &'static str,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .aria_selected(selected)
        .size(px(28.))
        .flex_none()
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .when(selected, |button| button.bg(selected_fill()))
        .when(enabled, |button| {
            button
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(accent()))
                .cursor_pointer()
                .hover(|button| button.bg(hover()))
                .active(|button| button.bg(selected_fill()))
        })
        .when(!enabled, |button| button.aria_description("Disabled"))
        .on_mouse_down(gpui::MouseButton::Left, keep_press)
        .tooltip(tooltip(label))
        .child(icon(
            name,
            15.,
            if !enabled {
                faint()
            } else if selected {
                accent()
            } else {
                muted()
            },
        ))
}

fn selected_fill() -> Rgba {
    selected()
}

/// The icons, built into the binary.
pub struct Assets;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        fn icon_bytes(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("icons/", $name, ".svg") => {
                    Some(include_bytes!(concat!("../assets/icons/", $name, ".svg")).as_slice())
                })*
                _ => None,
            }
        }

        #[cfg(test)]
        const ICON_NAMES: &[&str] = &[$($name),*];
    };
}
icons!(
    "archive",
    "archive-restore",
    "arrow-down",
    "arrow-down-to-line",
    "arrow-left",
    "arrow-right",
    "arrow-up",
    "bot",
    "busy-ring",
    "check",
    "chevron-down",
    "chevron-right",
    "chevron-up",
    "chevrons-up-down",
    "circle",
    "circle-alert",
    "circle-check",
    "circle-dashed",
    "circle-help",
    "circle-x",
    "clipboard",
    "clipboard-paste",
    "calendar",
    "clock",
    "mail",
    "code",
    "command",
    "copy",
    "corner-down-right",
    "cpu",
    "download",
    "ellipsis",
    "eye-off",
    "file",
    "file-text",
    "folder",
    "folder-input",
    "folder-kanban",
    "folder-plus",
    "gauge",
    "git-branch",
    "git-fork",
    "globe",
    "hash",
    "image",
    "inbox",
    "info",
    "list-checks",
    "loader-circle",
    "lock-keyhole",
    "message-square",
    "messages-square",
    "octagon-alert",
    "panel-left",
    "panel-right",
    "paperclip",
    "pause",
    "pencil",
    "pin",
    "pin-off",
    "play",
    "plus",
    "refresh-cw",
    "reply",
    "rotate-ccw",
    "scissors",
    "search",
    "send",
    "server",
    "settings",
    "settings-about",
    "settings-billing",
    "settings-bot-relay",
    "settings-capabilities",
    "settings-configuration",
    "settings-delegation",
    "settings-gateways",
    "settings-general",
    "settings-memory-and-curator",
    "settings-messaging",
    "settings-models",
    "settings-notifications",
    "settings-permissions",
    "settings-profiles",
    "settings-providers-and-keys",
    "settings-scheduled-jobs",
    "settings-ssh-host-keys",
    "settings-status-and-usage",
    "settings-storage",
    "settings-trusted-sites",
    "settings-vault",
    "settings-webhooks",
    "shield",
    "shrink",
    "sparkles",
    "square",
    "square-split-horizontal",
    "square-check",
    "square-kanban",
    "stop",
    "terminal",
    "text-select",
    "trash-2",
    "triangle-alert",
    "undo-2",
    "upload",
    "user",
    "users",
    "users-round",
    "wifi-off",
    "wrench",
    "x",
    "zap",
);

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(icon_bytes(path).map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// A floating menu beside the control that opened it. A press anywhere outside closes it.
/// Place the result right where the control is; `anchor` says which corner of the menu sits there.
pub fn popover(
    viewport: gpui::Size<gpui::Pixels>,
    anchor: gpui::Anchor,
    offset: gpui::Point<gpui::Pixels>,
    menu: gpui::Div,
    dismiss: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
) -> gpui::Div {
    let backdrop = anchored()
        .position_mode(AnchoredPositionMode::Window)
        .position(point(px(0.), px(0.)))
        .child(
            div()
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, dismiss),
        );
    floating(anchor, offset, menu).child(deferred(backdrop).priority(1))
}

/// The same floating panel with nothing behind it: the rest of the window stays live, so typing
/// goes on while it shows (completions).
pub fn floating(
    anchor: gpui::Anchor,
    offset: gpui::Point<gpui::Pixels>,
    menu: gpui::Div,
) -> gpui::Div {
    // Menus come in from the control that opened them rather than snap on.
    let from = match anchor {
        gpui::Anchor::BottomLeft | gpui::Anchor::BottomRight | gpui::Anchor::BottomCenter => {
            point(0., 6.)
        }
        gpui::Anchor::LeftCenter => point(-6., 0.),
        gpui::Anchor::RightCenter => point(6., 0.),
        _ => point(0., -6.),
    };
    let panel = anchored()
        .anchor(anchor)
        .offset(offset)
        .snap_to_window_with_margin(px(8.))
        .child(arrive(
            menu.occlude()
                .on_mouse_down(gpui::MouseButton::Left, keep_press)
                .p_1()
                .rounded(px(10.))
                .border_1()
                .border_color(border())
                .bg(surface())
                .shadow_lg()
                .flex()
                .flex_col()
                .text_sm()
                .text_color(text()),
            "float-in",
            180,
            ease_out_quint(),
            from,
        ));
    div().w(px(0.)).h(px(0.)).child(deferred(panel).priority(2))
}

/// A row of a popover: an icon, its words, and whether it is the current choice.
pub fn menu_row(
    id: impl Into<ElementId>,
    name: Option<&'static str>,
    label: impl Into<SharedString>,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let color = if enabled { muted() } else { faint() };
    let label = label.into();
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .px_2()
        .py(px(5.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .gap_2()
        .when(!enabled, |row| {
            row.aria_description("Disabled").text_color(faint())
        })
        .when(enabled, |row| {
            row.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.bg(accent_soft()))
                .cursor_pointer()
                .hover(|row| row.bg(hover()))
                .active(|row| row.bg(selected()))
        })
        .child(match name {
            Some(name) => icon(name, 13., color).into_any_element(),
            None => div().w(px(13.)).flex_none().into_any_element(),
        })
        .child(div().flex_1().min_w_0().truncate().child(label))
}

// MARK: - Right-click menu

/// What a row of the right-click menu does.
pub type MenuRun = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

/// One row; a `run` of `None` is shown but cannot be chosen.
#[derive(Clone)]
pub struct MenuEntry {
    pub icon: &'static str,
    pub label: SharedString,
    pub run: Option<MenuRun>,
}

pub fn entry(
    icon: &'static str,
    label: impl Into<SharedString>,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> MenuEntry {
    MenuEntry {
        icon,
        label: label.into(),
        run: Some(std::rc::Rc::new(run)),
    }
}

impl MenuEntry {
    pub fn enabled(mut self, enabled: bool) -> Self {
        if !enabled {
            self.run = None;
        }
        self
    }
}

#[derive(Default)]
struct OpenMenu {
    /// Where the press was, and the rows in groups.
    menu: Option<(gpui::Point<gpui::Pixels>, Vec<Vec<MenuEntry>>)>,
}

impl gpui::Global for OpenMenu {}

/// Opens the menu for a right press. Handlers further out (a message around its text) that see
/// the same press add their rows as another group.
pub fn open_menu(
    position: gpui::Point<gpui::Pixels>,
    entries: Vec<MenuEntry>,
    window: &mut Window,
    cx: &mut App,
) {
    if entries.is_empty() {
        return;
    }
    let open = cx.default_global::<OpenMenu>();
    match &mut open.menu {
        Some((at, groups)) if *at == position => groups.push(entries),
        menu => *menu = Some((position, vec![entries])),
    }
    window.refresh();
}

pub fn has_open_menu(cx: &App) -> bool {
    cx.try_global::<OpenMenu>()
        .is_some_and(|open| open.menu.is_some())
}

pub fn close_menu(window: &mut Window, cx: &mut App) -> bool {
    let closed = cx.default_global::<OpenMenu>().menu.take().is_some();
    if closed {
        window.refresh();
    }
    closed
}

/// The open menu, to be drawn over the window.
pub fn context_menu(viewport: gpui::Size<gpui::Pixels>, cx: &mut App) -> Option<gpui::Div> {
    let (position, groups) = cx.default_global::<OpenMenu>().menu.clone()?;
    let mut rows = Vec::new();
    let mut index: usize = 0;
    for (group, entries) in groups.into_iter().enumerate() {
        if group > 0 {
            rows.push(div().my_1().h(px(1.)).bg(border()).into_any_element());
        }
        for entry in entries {
            index += 1;
            let run = entry.run.clone();
            rows.push(
                menu_row(
                    ("context-menu", index),
                    Some(entry.icon),
                    entry.label,
                    run.is_some(),
                )
                .min_h(px(30.))
                .when_some(run, |row, run| {
                    row.on_click(move |_, window, cx| {
                        close_menu(window, cx);
                        run(window, cx);
                    })
                })
                .into_any_element(),
            );
        }
    }
    let backdrop = anchored()
        .position_mode(AnchoredPositionMode::Window)
        .position(point(px(0.), px(0.)))
        .child(
            div()
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    close_menu(window, cx);
                })
                .on_mouse_down(gpui::MouseButton::Right, |_, window, cx| {
                    cx.stop_propagation();
                    close_menu(window, cx);
                }),
        );
    let panel = anchored()
        .position_mode(AnchoredPositionMode::Window)
        .position(position)
        .snap_to_window_with_margin(px(8.))
        .child(arrive(
            div()
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, keep_press)
                .min_w(px(190.))
                .max_w(px(320.))
                .p_1()
                .rounded(px(10.))
                .border_1()
                .border_color(border())
                .bg(surface_alt())
                .shadow_lg()
                .flex()
                .flex_col()
                .text_size(px(13.))
                .text_color(text())
                .children(rows),
            // README §1 Motion "Menu": it fades in over QUICK at the pointer (GPUI scales no
            // element, so the .92 → 1 scale is left out); a new place plays it again.
            SharedString::from(format!("menu-in/{position:?}")),
            QUICK,
            smooth(),
            point(0., 0.),
        ));
    Some(
        div()
            .absolute()
            .w(px(0.))
            .h(px(0.))
            .child(deferred(backdrop).priority(3))
            .child(deferred(panel).priority(4)),
    )
}

/// Shared Grok Mono confirmation card for gateway model-switch notices.
pub fn model_switch_notice_card(
    id_prefix: &'static str,
    notice: &hermes_core::design::ModelSwitchNotice,
    can_confirm: bool,
    on_cancel: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    on_confirm: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Div {
    let layout = crate::notice::format_notice_card(notice);
    let rows = layout.rows.into_iter().enumerate().map(|(index, item)| {
        let glyph = match item.glyph {
            crate::notice::NoticeGlyph::Icon(name) => {
                icon(name, crate::notice::NOTICE_ICON_SIZE, muted()).into_any_element()
            }
            crate::notice::NoticeGlyph::Text(symbol) => div()
                .text_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(muted())
                .child(symbol)
                .into_any_element(),
        };
        let leading = div()
            .size(px(crate::notice::NOTICE_ICON_CIRCLE_SIZE))
            .rounded_full()
            .bg(surface_alt())
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .child(glyph);

        let link_el = item.link.as_ref().map(|url| {
            let open_target = url.clone();
            div()
                .id(SharedString::from(format!("{id_prefix}-link-{index}")))
                .role(gpui::Role::Link)
                .cursor_pointer()
                .text_xs()
                .text_color(text())
                .underline()
                .on_click(move |_, _, cx| cx.open_url(&open_target))
                .child(url.clone())
        });

        div()
            .flex()
            .items_start()
            .gap_3()
            .child(leading)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .flex_1()
                    .when_some(item.headline, |col, headline| {
                        col.child(
                            div()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(text())
                                .child(headline),
                        )
                    })
                    .when(!item.body.is_empty(), |col| {
                        col.child(div().text_color(text()).child(item.body))
                    })
                    .when_some(item.footnote, |col, footnote| {
                        col.child(div().text_xs().text_color(faint()).child(footnote))
                    })
                    .children(link_el),
            )
    });

    div()
        .p_3()
        .rounded(px(crate::notice::NOTICE_CARD_RADIUS))
        .border_1()
        .border_color(border())
        .bg(surface())
        .flex()
        .flex_col()
        .gap_3()
        .text_sm()
        .text_color(text())
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(text())
                .child(layout.title),
        )
        .children(rows)
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-cancel")))
                        .role(gpui::Role::Button)
                        .px_3()
                        .py(px(6.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .text_color(text())
                        .hover(|s| s.bg(hover()))
                        .active(|s| s.bg(selected()))
                        .on_click(on_cancel)
                        .child("Cancel"),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-confirm")))
                        .role(gpui::Role::Button)
                        .px_3()
                        .py(px(6.))
                        .rounded(px(8.))
                        .bg(accent())
                        .text_color(on_accent())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .when(can_confirm, |b| {
                            b.cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(on_confirm)
                        })
                        .when(!can_confirm, |b| b.opacity(0.5))
                        .child(layout.confirm_label),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_icon_loads() {
        for name in ICON_NAMES {
            assert!(icon_bytes(&format!("icons/{name}.svg")).is_some(), "{name}");
        }
    }
}
