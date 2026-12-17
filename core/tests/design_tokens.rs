//! The Grok Mono tokens (`core/src/design/tokens.rs`): spec §1's table exactly, the contrast and
//! layer steps it promises, and the §2 / §7 numbers. One suite for the three apps: it replaces the
//! desktop's `palette.rs` tests, Android's `MonoPaletteTest` / `MotionTest` value checks and iOS's
//! `DesignTokensTests` value checks, which each typed the table again. Each app keeps only a thin
//! test that it draws these values (desktop `palette.rs`, Android `MonoPaletteTest`, iOS
//! `DesignTokensTests`).

use hermes_core::design::tokens::{self, contrast_ratio, relative_luminance, ColorToken, Rgba, COLORS};

/// A §1 cell as the spec writes it: `#RRGGBB`, or `#RRGGBB@percent` for a translucent token.
fn cell(text: &str) -> Rgba {
    let (hex, percent) = text.trim_start_matches('#').split_once('@').unwrap_or((text.trim_start_matches('#'), "100"));
    Rgba { rgb: u32::from_str_radix(hex, 16).unwrap(), alpha_percent: percent.parse().unwrap() }
}

/// Spec §1, typed from the spec: name, light, dark.
const SPEC: [(&str, &str, &str); 20] = [
    ("WINDOW", "#FFFFFF", "#141416"),
    ("SIDEBAR", "#F4F4F5", "#1C1C1F"),
    ("SURFACE", "#F4F4F5", "#26262A"),
    ("SURFACE_ALT", "#E7E7EA", "#323237"),
    ("TEXT", "#0A0A0B", "#F4F4F5"),
    ("MUTED", "#52525B", "#A6A6AE"),
    ("FAINT", "#5F5F68", "#9C9CA5"),
    ("BORDER", "#E4E4E7", "#36363C"),
    ("ACCENT", "#0A0A0B", "#F4F4F5"),
    ("ON_ACCENT", "#FFFFFF", "#0B0B0C"),
    ("DANGER", "#B91C1C", "#F08080"),
    ("WARNING", "#92400E", "#E5B353"),
    ("SUCCESS", "#166534", "#52C597"),
    ("HOVER", "#0A0A0B@4", "#FFFFFF@5"),
    ("SELECTED", "#E4E4E7", "#2C2C31"),
    ("ACCENT_SOFT", "#0A0A0B@6", "#FFFFFF@8"),
    ("ACCENT_LINE", "#0A0A0B@18", "#FFFFFF@22"),
    ("SELECTION", "#0A0A0B@16", "#FFFFFF@22"),
    ("CODE", "#0A0A0B@6", "#FFFFFF@8"),
    ("SCRIM", "#000000@22", "#000000@43"),
];

const LAYERS: [(&str, ColorToken); 4] = [
    ("WINDOW", tokens::WINDOW),
    ("SIDEBAR", tokens::SIDEBAR),
    ("SURFACE", tokens::SURFACE),
    ("SURFACE_ALT", tokens::SURFACE_ALT),
];

fn rgb(token: ColorToken, dark: bool) -> u32 {
    let color = token.pick(dark);
    assert!(color.is_opaque(), "contrast is only defined here for opaque colours: {color:?}");
    color.rgb
}

#[test]
fn every_colour_is_the_spec_table_in_its_order() {
    let names: Vec<&str> = COLORS.iter().map(|token| token.name).collect();
    assert_eq!(names, SPEC.map(|(name, ..)| name));
    for (token, (name, light, dark)) in COLORS.iter().zip(SPEC) {
        assert_eq!(token.value.light, cell(light), "{name} light");
        assert_eq!(token.value.dark, cell(dark), "{name} dark");
    }
}

/// The forms the apps drew before the table moved here: desktop's `0xRRGGBBAA` (`palette.rs`) and
/// Android's `Color.toArgb()` (`Ink.copy(alpha = 0.04f)` …). Alpha rounds half up, as both did.
#[test]
fn translucent_tokens_keep_the_apps_8_bit_alpha() {
    let desktop = [
        (tokens::HOVER, 0x0A0A0B0A, 0xFFFFFF0D),
        (tokens::ACCENT_SOFT, 0x0A0A0B0F, 0xFFFFFF14),
        (tokens::ACCENT_LINE, 0x0A0A0B2E, 0xFFFFFF38),
        (tokens::SELECTION, 0x0A0A0B29, 0xFFFFFF38),
        (tokens::CODE, 0x0A0A0B0F, 0xFFFFFF14),
        (tokens::SCRIM, 0x00000038, 0x0000006E),
    ];
    for (token, light, dark) in desktop {
        assert_eq!((token.light.rgba(), token.dark.rgba()), (light, dark), "{token:?}");
        assert_eq!(token.light.argb(), light >> 8 | (light & 0xFF) << 24);
        assert_eq!(token.dark.argb(), dark >> 8 | (dark & 0xFF) << 24);
    }
    assert_eq!(tokens::WINDOW.dark.argb(), 0xFF141416);
    // Half up, as `(alpha * 255 + 0.5).toInt()` (Compose) and `round()` (desktop) do.
    for percent in 0..=100u8 {
        let expected = (f64::from(percent) * 255. / 100.).round() as u8;
        assert_eq!(Rgba::alpha(0, percent).alpha_byte(), expected, "{percent} %");
    }
}

#[test]
fn every_token_is_well_formed_for_the_generator() {
    let names: Vec<&str> = COLORS
        .iter()
        .map(|token| token.name)
        .chain(tokens::DURATIONS.iter().map(|token| token.name))
        .chain(tokens::NUMBERS.iter().map(|token| token.name))
        .collect();
    let mut unique = names.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), names.len(), "a token name repeats");
    for name in &names {
        assert!(
            name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                && name.starts_with(|c: char| c.is_ascii_uppercase()),
            "{name} is not UPPER_SNAKE"
        );
    }
    for token in tokens::DURATIONS {
        assert!(token.name.ends_with("_MS"), "{} is milliseconds", token.name);
    }
    for token in COLORS {
        for color in [token.value.light, token.value.dark] {
            assert!(color.rgb <= 0xFFFFFF && color.alpha_percent <= 100, "{}: {color:?}", token.name);
        }
    }
    for token in tokens::NUMBERS {
        assert!(token.value.is_finite() && token.value >= 0., "{}", token.name);
    }
}

/// TEXT, MUTED, FAINT, DANGER, WARNING and SUCCESS on every layer, both modes: WCAG AA (4.5:1).
#[test]
fn text_and_semantic_colours_meet_wcag_aa_on_every_layer_in_both_modes() {
    let foregrounds = [
        ("TEXT", tokens::TEXT),
        ("MUTED", tokens::MUTED),
        ("FAINT", tokens::FAINT),
        ("DANGER", tokens::DANGER),
        ("WARNING", tokens::WARNING),
        ("SUCCESS", tokens::SUCCESS),
    ];
    let mut lowest = f64::MAX;
    for dark in [false, true] {
        for (fg_name, fg) in foregrounds {
            for (bg_name, bg) in LAYERS {
                let ratio = contrast_ratio(rgb(fg, dark), rgb(bg, dark));
                lowest = lowest.min(ratio);
                assert!(ratio >= 4.5, "{fg_name} on {bg_name} (dark: {dark}) is {ratio:.2}:1");
            }
        }
    }
    // The spec's quoted pairs (light DANGER on SURFACE_ALT; dark FAINT on SURFACE_ALT, the floor), and
    // the lowest light pair, FAINT on SURFACE_ALT (the spec calls DANGER's the lowest; it is not).
    let ratio = |fg: ColorToken, bg: ColorToken, dark: bool| contrast_ratio(rgb(fg, dark), rgb(bg, dark));
    assert!((ratio(tokens::DANGER, tokens::SURFACE_ALT, false) - 5.24).abs() < 0.005);
    assert!((ratio(tokens::FAINT, tokens::SURFACE_ALT, true) - 4.68).abs() < 0.005);
    assert!((ratio(tokens::FAINT, tokens::SURFACE_ALT, false) - 5.12).abs() < 0.01);
    assert!((lowest - 4.68).abs() < 0.005, "the floor is dark FAINT on SURFACE_ALT: {lowest:.3}");
}

/// The accent is the ink; Send's glyph reads on it, and a selected row's words read on it.
#[test]
fn accent_is_the_ink_and_what_sits_on_it_reads() {
    assert_eq!(tokens::ACCENT, tokens::TEXT);
    for dark in [false, true] {
        let on = |fg: ColorToken, bg: ColorToken| contrast_ratio(rgb(fg, dark), rgb(bg, dark));
        assert!(on(tokens::ON_ACCENT, tokens::ACCENT) >= 4.5, "on-accent (dark: {dark})");
        assert!(on(tokens::TEXT, tokens::SELECTED) >= 4.5, "text on a selected row (dark: {dark})");
        assert!(on(tokens::MUTED, tokens::SELECTED) >= 4.5, "muted on a selected row (dark: {dark})");
    }
}

/// Graphite layers rise in dark mode (1.08 / 1.22 / 1.44 : 1 against WINDOW), never flattened, and
/// step down in light mode. Light SIDEBAR and SURFACE are both `#F4F4F5` in the spec, so that one
/// step is only "not lighter".
#[test]
fn layers_step_window_sidebar_surface_surface_alt() {
    let dark = LAYERS.map(|(_, token)| relative_luminance(rgb(token, true)));
    for step in dark.windows(2) {
        assert!(step[0] < step[1], "dark layers must rise: {dark:?}");
    }
    for ((name, token), expected) in LAYERS[1..].iter().zip([1.08, 1.22, 1.44]) {
        let step = contrast_ratio(rgb(*token, true), rgb(tokens::WINDOW, true));
        assert!((step - expected).abs() < 0.005, "dark {name} steps {step:.3}, not {expected}");
    }
    let light = LAYERS.map(|(_, token)| relative_luminance(rgb(token, false)));
    assert!(light[0] > light[1], "light sidebar sits under the window: {light:?}");
    assert!(light[1] >= light[2], "light surface is not lighter than the sidebar: {light:?}");
    assert!(light[2] > light[3], "light surface_alt sits under the surface: {light:?}");
}

#[test]
fn relative_luminance_and_contrast_follow_wcag() {
    assert!((relative_luminance(0xFFFFFF) - 1.).abs() < 1e-12);
    assert_eq!(relative_luminance(0x000000), 0.);
    assert!((contrast_ratio(0x000000, 0xFFFFFF) - 21.).abs() < 1e-9);
    assert_eq!(contrast_ratio(0xFFFFFF, 0x000000), contrast_ratio(0x000000, 0xFFFFFF), "order-free");
    assert!((contrast_ratio(0x777777, 0x777777) - 1.).abs() < 1e-12);
    // The linear segment and the power segment.
    assert!((relative_luminance(0x0A0A0A) - (10. / 255.) / 12.92).abs() < 1e-12);
    assert!((relative_luminance(0x808080) - ((128. / 255. + 0.055) / 1.055_f64).powf(2.4)).abs() < 1e-12);
}

/// The desktop used WCAG 2.0's printed 0.03928 for the linear segment, the phones sRGB's 0.04045.
/// No 8-bit channel lies between them, so every colour has the same luminance either way.
#[test]
fn the_srgb_threshold_makes_no_difference_to_8_bit_colours() {
    let channel = |value: u32, threshold: f64| {
        let c = f64::from(value) / 255.;
        if c <= threshold {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    for value in 0..=255 {
        assert_eq!(channel(value, 0.03928), channel(value, 0.04045), "channel {value}");
    }
}

/// Spec §2: durations, the springs (desktop's ζ and ω, normalised over MOVE; Compose's stiffness
/// `(ω / 0.42)²`; SwiftUI's response `2π / (ω / 0.42)`, each as the spec rounds it), and the smooth
/// curve.
#[test]
fn motion_is_the_spec() {
    use tokens::*;
    assert_eq!(
        [MICRO_MS, QUICK_MS, MOVE_MS, HERO_MS, WORD_MS, BUSY_TURN_MS, SHIMMER_MS, PULSE_MS, STAGGER_MS],
        [120, 220, 420, 700, 280, 1100, 1700, 1600, 60]
    );
    assert!(REDUCED_MS <= 150, "Reduce motion fades in at most 150 ms");
    assert_eq!((SPRING_DAMPING, SPRING_OMEGA, SPRING_STIFFNESS, SPRING_RESPONSE), (0.88, 11.5, 750., 0.23));
    assert_eq!((BOUNCE_DAMPING, BOUNCE_OMEGA, BOUNCE_STIFFNESS, BOUNCE_RESPONSE), (0.62, 13., 958., 0.20));
    let over_move = |omega: f32| f64::from(omega) / (MOVE_MS as f64 / 1000.);
    for (omega, stiffness, response) in
        [(SPRING_OMEGA, SPRING_STIFFNESS, SPRING_RESPONSE), (BOUNCE_OMEGA, BOUNCE_STIFFNESS, BOUNCE_RESPONSE)]
    {
        let w = over_move(omega);
        assert!((w * w - f64::from(stiffness)).abs() < 1., "stiffness {stiffness} for ω {omega}");
        assert!((std::f64::consts::TAU / w - f64::from(response)).abs() < 0.005, "response {response} for ω {omega}");
    }
    assert_eq!([SMOOTH_X1, SMOOTH_Y1, SMOOTH_X2, SMOOTH_Y2], [0.25, 1., 0.5, 1.]);
    // §7.9: the owner's message springs up 36 from 90 %; a reply rises 10.
    assert_eq!((SEND_TRAVEL, SEND_SCALE, RISE_TRAVEL), (36., 0.9, 10.));
}

/// Spec §7 and the mockups: corner radii, the composer's shadow, rings and the status dot.
#[test]
fn shapes_are_the_spec() {
    use tokens::*;
    assert_eq!(COMPOSER_RADIUS, 28., "desktop and Android (iOS: 26)");
    assert!((36. ..=42.).contains(&COMPOSER_ACTION));
    assert_eq!((BUBBLE_RADIUS, BUBBLE_TAIL_RADIUS, TOOL_CARD_RADIUS, ROW_RADIUS), (22., 8., 15., 12.));
    assert_eq!(composer_shadow(true), Shadow { opacity: 0.25, blur: 24., y: 8. });
    assert_eq!(composer_shadow(false), Shadow { opacity: 0.06, blur: 20., y: 6. });
    assert_eq!(
        (TOAST_TOP, TOAST_MAX_WIDTH, TOAST_SIDE_MARGIN, TOAST_PHONE_INSET, TOAST_RADIUS, TOAST_RADIUS_IOS, TOAST_ENTER_EXTRA),
        (8., 560., 16., 8., 20., 24., 24.)
    );
    assert_eq!(toast_shadow(true), Shadow { opacity: 0.50, blur: 44., y: 18. });
    assert_eq!(toast_shadow(false), Shadow { opacity: 0.16, blur: 40., y: 16. });
    assert_eq!((HALO_WIDTH, STOP_HALO_OPACITY), (4., 0.14));
    assert_eq!((RING_LINE_FRACTION, HEADER_RING_FROM_SCALE), (0.175, 0.6));
    assert_eq!((STATUS_DOT, STATUS_DOT_RING), (6., 4.));
    assert_eq!((status_dot_ring_opacity(false), status_dot_ring_opacity(true)), (0.10, 0.14));
}
