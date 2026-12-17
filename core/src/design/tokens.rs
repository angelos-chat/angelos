//! The Grok Mono design tokens (design spec §1 colours, §2 motion, §7 shapes): the one table the
//! three apps draw from. The desktop uses these consts as they are; `scripts/generate-design-kit.sh`
//! writes them out as plain constants for Android (`MonoTokens.kt` in `:designsystem`) and iOS
//! (`Angelos/Model/Generated/MonoTokens.swift`), so neither app needs the core to draw: previews,
//! `:designsystem` and `DesignTokens.swift` stay free of the bindings. Not exported through UniFFI.
//!
//! Only values two or more apps share, or that the spec states, live here. Per-platform sizes, fonts,
//! Material You and SF / Dynamic Type stay in each app.

/// One colour in one mode: sRGB `0xRRGGBB` at a whole-percent opacity, as the spec writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba {
    pub rgb: u32,
    /// 100 is opaque.
    pub alpha_percent: u8,
}

impl Rgba {
    pub const fn solid(rgb: u32) -> Self {
        Self { rgb, alpha_percent: 100 }
    }

    pub const fn alpha(rgb: u32, percent: u8) -> Self {
        Self { rgb, alpha_percent: percent }
    }

    pub const fn is_opaque(self) -> bool {
        self.alpha_percent == 100
    }

    /// The opacity as an 8-bit channel, rounded half up: 4 % is `0x0A`, 43 % is `0x6E`.
    pub const fn alpha_byte(self) -> u8 {
        ((self.alpha_percent as u32 * 255 + 50) / 100) as u8
    }

    /// `0xAARRGGBB`, as Compose's `Color(Long)` takes it.
    pub const fn argb(self) -> u32 {
        (self.alpha_byte() as u32) << 24 | self.rgb
    }

    /// `0xRRGGBBAA`, as GPUI's `rgba` takes it.
    pub const fn rgba(self) -> u32 {
        self.rgb << 8 | self.alpha_byte() as u32
    }
}

/// A colour token: its light and its dark value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorToken {
    pub light: Rgba,
    pub dark: Rgba,
}

impl ColorToken {
    pub const fn pick(self, dark: bool) -> Rgba {
        if dark {
            self.dark
        } else {
            self.light
        }
    }
}

/// A token by name, for the generator and the tests: the const's name, its value and its doc lines.
#[derive(Clone, Copy, Debug)]
pub struct Token<T: 'static> {
    pub name: &'static str,
    pub value: T,
    pub doc: &'static [&'static str],
}

/// Declares each token as a `pub const` and lists them all, in order, in `$list`.
macro_rules! tokens {
    ($list:ident: $ty:ty; $($(#[doc = $doc:literal])* $name:ident = $value:expr;)*) => {
        $($(#[doc = $doc])* pub const $name: $ty = $value;)*

        /// Every token of this kind, in the order declared (the generated files keep it).
        pub const $list: &[Token<$ty>] = &[$(Token { name: stringify!($name), value: $name, doc: &[$($doc),*] }),*];
    };
}

const fn solid(light: u32, dark: u32) -> ColorToken {
    ColorToken { light: Rgba::solid(light), dark: Rgba::solid(dark) }
}

const INK: u32 = 0x0A0A0B;
const WHITE: u32 = 0xFFFFFF;
const BLACK: u32 = 0x000000;

/// The ink in light mode and white in dark mode, at an opacity.
const fn tint(light_percent: u8, dark_percent: u8) -> ColorToken {
    ColorToken { light: Rgba::alpha(INK, light_percent), dark: Rgba::alpha(WHITE, dark_percent) }
}

// Spec §1, in its order: black and white, with a graphite dark mode whose layers stay visible
// (window < sidebar < surface < surface alt). The accent is the ink; only the semantic colours keep
// a hue.
tokens! { COLORS: ColorToken;
    /// The chat's background: graphite in dark mode, not pure black.
    WINDOW = solid(0xFFFFFF, 0x141416);
    SIDEBAR = solid(0xF4F4F5, 0x1C1C1F);
    /// Cards, tool calls, the composer.
    SURFACE = solid(0xF4F4F5, 0x26262A);
    /// The owner's bubble and raised controls.
    SURFACE_ALT = solid(0xE7E7EA, 0x323237);
    TEXT = solid(INK, 0xF4F4F5);
    MUTED = solid(0x52525B, 0xA6A6AE);
    FAINT = solid(0x5F5F68, 0x9C9CA5);
    BORDER = solid(0xE4E4E7, 0x36363C);
    /// The primary action, selection and links: the text colour, so links are underlined instead.
    ACCENT = solid(INK, 0xF4F4F5);
    /// Glyphs and words drawn on an ACCENT fill.
    ON_ACCENT = solid(0xFFFFFF, 0x0B0B0C);
    DANGER = solid(0xB91C1C, 0xF08080);
    WARNING = solid(0x92400E, 0xE5B353);
    SUCCESS = solid(0x166534, 0x52C597);
    HOVER = tint(4, 5);
    /// A selected list row: solid, not tinted.
    SELECTED = solid(0xE4E4E7, 0x2C2C31);
    ACCENT_SOFT = tint(6, 8);
    ACCENT_LINE = tint(18, 22);
    /// Selected text.
    SELECTION = tint(16, 22);
    /// Inline code's background.
    CODE = tint(6, 8);
    SCRIM = ColorToken { light: Rgba::alpha(BLACK, 22), dark: Rgba::alpha(BLACK, 43) };
}

// Spec §2, §4 and §7, in milliseconds.
tokens! { DURATIONS: u64;
    /// Hover, press, colour.
    MICRO_MS = 120;
    /// Chips, icon swaps.
    QUICK_MS = 220;
    /// Arrivals, sheets, expansions.
    MOVE_MS = 420;
    /// The empty state, a first send.
    HERO_MS = 700;
    /// Each streamed chunk's fade in.
    WORD_MS = 280;
    /// The longest anything may take under Reduce motion: a fade, nothing travelling or turning.
    REDUCED_MS = 150;
    /// One turn of the busy ring.
    BUSY_TURN_MS = 1100;
    /// One sweep of the light across "Thinking".
    SHIMMER_MS = 1700;
    /// One beat of a running tool's dot.
    PULSE_MS = 1600;
    /// Between the empty state's chips.
    STAGGER_MS = 60;
}

// Spec §2 (springs, the smooth curve) and §7 (arrivals, shapes). Lengths are in the platform's unit
// (px, dp, pt); opacities are 0…1.
tokens! { NUMBERS: f32;
    /// Arrivals, sheets, expanding cards, chevrons: damping ratio ζ.
    SPRING_DAMPING = 0.88;
    /// Angular frequency ω, normalised over MOVE (desktop's curve).
    SPRING_OMEGA = 11.5;
    /// Compose's stiffness, (ω / 0.42 s)², as the spec rounds it.
    SPRING_STIFFNESS = 750.;
    /// SwiftUI's response, 2π / (ω / 0.42 s), as the spec rounds it.
    SPRING_RESPONSE = 0.23;
    /// Signature moments only (the send button's glyph, a finished tool's ✓, a new bot ball): ζ.
    BOUNCE_DAMPING = 0.62;
    BOUNCE_OMEGA = 13.;
    BOUNCE_STIFFNESS = 958.;
    BOUNCE_RESPONSE = 0.20;
    /// The smooth curve, a quartic ease-out, as cubic-bezier(0.25, 1, 0.5, 1).
    SMOOTH_X1 = 0.25;
    SMOOTH_Y1 = 1.;
    SMOOTH_X2 = 0.5;
    SMOOTH_Y2 = 1.;
    /// The owner's message springs up from the composer from this far below…
    SEND_TRAVEL = 36.;
    /// …and this scale.
    SEND_SCALE = 0.9;
    /// An assistant block rises this far.
    RISE_TRAVEL = 10.;
    /// The owner's bubble, with its corner by the composer tighter.
    BUBBLE_RADIUS = 22.;
    BUBBLE_TAIL_RADIUS = 8.;
    /// Tool and process cards.
    TOOL_CARD_RADIUS = 15.;
    /// A selected list row.
    ROW_RADIUS = 12.;
    /// The composer's pill on desktop and Android (iOS draws it at 26 pt, spec §7.2).
    COMPOSER_RADIUS = 28.;
    /// The composer's trailing action (Send, Stop).
    COMPOSER_ACTION = 36.;
    /// The ring around Stop and around the focused composer.
    HALO_WIDTH = 4.;
    STOP_HALO_OPACITY = 0.14;
    /// The busy ring's line as a share of its size.
    RING_LINE_FRACTION = 0.175;
    /// The chat header's ring springs in from this scale as a turn starts, and out to it as the
    /// turn ends (spec §8). Between turns there is no ring.
    HEADER_RING_FROM_SCALE = 0.6;
    /// The dot leading the chat header's status line, and the soft ring around it while a turn runs.
    STATUS_DOT = 6.;
    STATUS_DOT_RING = 4.;
    STATUS_DOT_RING_OPACITY_LIGHT = 0.10;
    STATUS_DOT_RING_OPACITY_DARK = 0.14;
    /// The composer's soft shadow: `0 6 20 rgba(0,0,0,.06)` light, `0 8 24 rgba(0,0,0,.25)` dark.
    COMPOSER_SHADOW_LIGHT_OPACITY = 0.06;
    COMPOSER_SHADOW_LIGHT_BLUR = 20.;
    COMPOSER_SHADOW_LIGHT_Y = 6.;
    COMPOSER_SHADOW_DARK_OPACITY = 0.25;
    COMPOSER_SHADOW_DARK_BLUR = 24.;
    COMPOSER_SHADOW_DARK_Y = 8.;
    /// The top prompt toast: 8 below the chat column's top, up to 560 wide with 16 side margins
    /// on desktop (8 on phones), radius 20 (iOS 24), entering from 24 past the top edge.
    TOAST_TOP = 8.;
    TOAST_MAX_WIDTH = 560.;
    TOAST_SIDE_MARGIN = 16.;
    TOAST_PHONE_INSET = 8.;
    TOAST_RADIUS = 20.;
    TOAST_RADIUS_IOS = 24.;
    TOAST_ENTER_EXTRA = 24.;
    /// The toast's drop shadow: `0 16 40 rgba(0,0,0,.16)` light, `0 18 44 rgba(0,0,0,.50)` dark.
    TOAST_SHADOW_LIGHT_OPACITY = 0.16;
    TOAST_SHADOW_LIGHT_BLUR = 40.;
    TOAST_SHADOW_LIGHT_Y = 16.;
    TOAST_SHADOW_DARK_OPACITY = 0.50;
    TOAST_SHADOW_DARK_BLUR = 44.;
    TOAST_SHADOW_DARK_Y = 18.;
}

/// A soft drop shadow below a shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    /// Black at this opacity.
    pub opacity: f32,
    pub blur: f32,
    /// How far down it falls.
    pub y: f32,
}

/// The composer's shadow in this mode.
pub const fn composer_shadow(dark: bool) -> Shadow {
    if dark {
        Shadow { opacity: COMPOSER_SHADOW_DARK_OPACITY, blur: COMPOSER_SHADOW_DARK_BLUR, y: COMPOSER_SHADOW_DARK_Y }
    } else {
        Shadow { opacity: COMPOSER_SHADOW_LIGHT_OPACITY, blur: COMPOSER_SHADOW_LIGHT_BLUR, y: COMPOSER_SHADOW_LIGHT_Y }
    }
}

/// The prompt toast's shadow in this mode.
pub const fn toast_shadow(dark: bool) -> Shadow {
    if dark {
        Shadow { opacity: TOAST_SHADOW_DARK_OPACITY, blur: TOAST_SHADOW_DARK_BLUR, y: TOAST_SHADOW_DARK_Y }
    } else {
        Shadow { opacity: TOAST_SHADOW_LIGHT_OPACITY, blur: TOAST_SHADOW_LIGHT_BLUR, y: TOAST_SHADOW_LIGHT_Y }
    }
}

/// The status dot's ring opacity in this mode.
pub const fn status_dot_ring_opacity(dark: bool) -> f32 {
    if dark {
        STATUS_DOT_RING_OPACITY_DARK
    } else {
        STATUS_DOT_RING_OPACITY_LIGHT
    }
}

/// WCAG 2.x relative luminance of an sRGB `0xRRGGBB`, with the sRGB standard's linear segment up
/// to 0.04045 (WCAG 2.0 printed 0.03928; no 8-bit channel falls between the two).
pub fn relative_luminance(rgb: u32) -> f64 {
    let channel = |shift: u32| {
        let c = ((rgb >> shift) & 0xFF) as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG 2.x contrast ratio between two opaque `0xRRGGBB` colours (1…21, order-free).
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}
