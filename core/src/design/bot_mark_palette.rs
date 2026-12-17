//! Solid bot face colours. Theme tokens are resolved in the view so they follow theme changes.
use crate::bots::{BotAppearance, BOT_AVATAR_SHAPES};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub a: &'static str,
    // Preserve nearest-colour matches for legacy hex and HSL metadata.
    legacy_mid: u32,
}

#[rustfmt::skip]
pub const PRESETS: [Preset;12] = [
    Preset { id: "coral", name: "Coral", a: "#ff9a6b", legacy_mid: 0xff757b },
    Preset { id: "ember", name: "Ember", a: "#ff5f6d", legacy_mid: 0xff916f },
    Preset { id: "amber", name: "Amber", a: "#ffd052", legacy_mid: 0xffad39 },
    Preset { id: "lime", name: "Lime", a: "#c5e84a", legacy_mid: 0x6cd068 },
    Preset { id: "forest", name: "Forest", a: "#34d399", legacy_mid: 0x22a584 },
    Preset { id: "lagoon", name: "Lagoon", a: "#4de0c0", legacy_mid: 0x35b8d0 },
    Preset { id: "sky", name: "Sky", a: "#66d1ff", legacy_mid: 0x6094f7 },
    Preset { id: "ocean", name: "Ocean", a: "#3b82f6", legacy_mid: 0x2d5ec0 },
    Preset { id: "violet", name: "Violet", a: "#9b7bff", legacy_mid: 0xbe64e4 },
    Preset { id: "rose", name: "Rose", a: "#ff8fb1", legacy_mid: 0xeb618f },
    Preset { id: "graphite", name: "Graphite", a: "#8a8a94", legacy_mid: 0x5f5f67 },
    Preset { id: "sand", name: "Sand", a: "#f6f0e4", legacy_mid: 0xe6ddcb },
];

fn hex(s: &str) -> Option<u32> {
    let digits = s.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

impl Preset {
    pub fn color(self) -> u32 {
        hex(self.a).unwrap_or(0)
    }
    pub fn eye(self) -> u32 {
        let a = self.color();
        let lum = |c: u32| {
            0.2126 * f64::from(c >> 16)
                + 0.7152 * f64::from((c >> 8) & 255)
                + 0.0722 * f64::from(c & 255)
        };
        if lum(a) > 0.64 * 255.0 {
            0x141416
        } else {
            0xffffff
        }
    }
}

pub fn preset_of(value: &str) -> Option<&'static Preset> {
    let value = value.trim();
    if let Some(p) = PRESETS
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(value) || p.a.eq_ignore_ascii_case(value))
    {
        return Some(p);
    }
    let color = hex(value)?;
    PRESETS.iter().min_by_key(|p| {
        let mid = p.legacy_mid;
        [0, 8, 16]
            .iter()
            .map(|n| ((mid >> n) & 255).abs_diff((color >> n) & 255).pow(2))
            .sum::<u32>()
    })
}

/// Match JS for..of + charCodeAt(0), including for non-BMP scalars.
#[uniffi::export]
pub fn bot_auto_color(name: String) -> String {
    let hash = name
        .chars()
        .chain(":color".chars())
        .fold(2166136261u32, |h, c| {
            let unit = c.encode_utf16(&mut [0; 2])[0];
            (h ^ u32::from(unit)).wrapping_mul(16777619)
        });
    // Auto draws from the first AUTO_PRESETS swatches only (not Graphite or Sand), as it did
    // with gradients, so every Auto face keeps the colour it already had.
    PRESETS[hash as usize % AUTO_PRESETS].a.into()
}

/// How many leading [`PRESETS`] Auto may pick: all but the muted Graphite and Sand.
pub const AUTO_PRESETS: usize = 10;

/// The preset a stored `color` stands for: [`preset_of`] for ids and `#rrggbb`, and the nearest
/// preset for any other colour core can read (the official desktop's `hsl(…)`).
pub fn stored_preset(value: &str) -> Option<&'static Preset> {
    let value = value.trim();
    preset_of(value).or_else(|| {
        let crate::bots::BotRgb { r, g, b } = crate::bots::bot_parse_color(value.to_owned())?;
        preset_of(&format!("#{:06x}", rgb(r, g, b)))
    })
}

#[uniffi::export]
pub fn bot_preset_color(value: String) -> Option<String> {
    stored_preset(&value).map(|p| p.a.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct BotMarkPalette {
    pub body: u32,
    pub eye: u32,
    pub themed: bool,
    pub shape: String,
    pub seed: u32,
    pub gaze: u8,
}

#[uniffi::export]
pub fn bot_mark_palette(appearance: BotAppearance, stock_default: bool) -> BotMarkPalette {
    let BotAppearance {
        shape,
        r,
        g,
        b,
        seed,
        gaze,
        themed,
        ..
    } = appearance;
    let _ = stock_default;
    let body = rgb(r, g, b);
    let p = preset_of(&format!("#{body:06x}")).unwrap_or(&PRESETS[0]);
    BotMarkPalette {
        body,
        eye: p.eye(),
        themed,
        shape: normalized_bot_shape(shape),
        seed,
        gaze,
    }
}

#[uniffi::export]
pub fn bot_shape_pick(shape: String) -> Option<String> {
    let trimmed = shape.trim();
    match trimmed {
        "pill" => Some("capsule".into()),
        "drop" => Some("droplet".into()),
        s if BOT_AVATAR_SHAPES.contains(&s) => Some(trimmed.to_owned()),
        _ => None,
    }
}

pub fn wire_shape(shape: &str) -> Option<String> {
    bot_shape_pick(shape.into()).map(|s| match s.as_str() {
        "capsule" => "pill".into(),
        "droplet" => "drop".into(),
        _ => s,
    })
}

#[uniffi::export]
pub fn normalized_bot_shape(shape: String) -> String {
    bot_shape_pick(shape).unwrap_or_else(|| "circle".into())
}

/// Hue in degrees, `[0, 360)`, of sRGB components in `0…1`; 0 for a grey (spread under 1e-6).
pub fn rgb_to_hue(r: f64, g: f64, b: f64) -> f64 {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if delta < 1e-6 {
        return 0.0;
    }
    let mut hue = if (max - r).abs() < 1e-6 {
        ((g - b) / delta) % 6.0
    } else if (max - g).abs() < 1e-6 {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    hue *= 60.0;
    if hue < 0.0 {
        hue += 360.0;
    }
    hue
}

/// `overlay` over `base` at `alpha`, per channel, rounded half away from zero.
pub fn blend(base: u32, overlay: u32, alpha: f64) -> u32 {
    let channel = |colour: u32, shift: u32| f64::from((colour >> shift) & 0xff);
    let mix = |shift: u32| {
        (channel(base, shift) * (1.0 - alpha) + channel(overlay, shift) * alpha)
            .round()
            .clamp(0.0, 255.0) as u32
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// `0xRRGGBB` of components in `0…1` (clamped), rounded half away from zero.
pub fn rgb(r: f64, g: f64, b: f64) -> u32 {
    let channel = |v: f64| ((v.clamp(0.0, 1.0) * 255.0).round() as u32) & 0xff;
    (channel(r) << 16) | (channel(g) << 8) | channel(b)
}
