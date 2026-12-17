//! Freefall Canopy design tokens, typography scale, motion springs,
//! accessibility overrides, and Companion Buddy geometry.
//!
//! 1:1 port of macOS `Theme.swift` and `OnboardingStyle.swift` (`OB`).

/// Light or Dark appearance mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

/// sRGB colour with linear alpha in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0.0,
    };
    pub const WHITE: Self = Self::hex(0xFFFFFF, 1.0);
    pub const BLACK: Self = Self::hex(0x000000, 1.0);

    pub const fn hex(rgb: u32, a: f32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xFF) as u8,
            g: ((rgb >> 8) & 0xFF) as u8,
            b: (rgb & 0xFF) as u8,
            a,
        }
    }

    pub const fn black(a: f32) -> Self {
        Self { r: 0, g: 0, b: 0, a }
    }

    pub const fn white(a: f32) -> Self {
        Self {
            r: 255,
            g: 255,
            b: 255,
            a,
        }
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self {
            a: a.clamp(0.0, 1.0),
            ..self
        }
    }

    pub fn scale_alpha(self, factor: f32) -> Self {
        Self {
            a: (self.a * factor).clamp(0.0, 1.0),
            ..self
        }
    }

    pub const fn hex_rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub fn to_u8_rgba(self) -> [u8; 4] {
        [self.r, self.g, self.b, (self.a.clamp(0.0, 1.0) * 255.0).round() as u8]
    }

    pub fn to_premul_rgba(self) -> [u8; 4] {
        let a = self.a.clamp(0.0, 1.0);
        [
            (self.r as f32 * a).round() as u8,
            (self.g as f32 * a).round() as u8,
            (self.b as f32 * a).round() as u8,
            (a * 255.0).round() as u8,
        ]
    }

    pub fn to_premul_bgra(self) -> [u8; 4] {
        let [r, g, b, a] = self.to_premul_rgba();
        [b, g, r, a]
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Self {
            r: (self.r as f32 * inv + other.r as f32 * t).round() as u8,
            g: (self.g as f32 * inv + other.g as f32 * t).round() as u8,
            b: (self.b as f32 * inv + other.b as f32 * t).round() as u8,
            a: self.a * inv + other.a * t,
        }
    }
}

/// Pair of Light and Dark colours matching `Theme.dynamic(...)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicColor {
    pub light: Rgba,
    pub dark: Rgba,
}

impl DynamicColor {
    pub const fn new(light_hex: u32, dark_hex: u32, light_alpha: f32, dark_alpha: f32) -> Self {
        Self {
            light: Rgba::hex(light_hex, light_alpha),
            dark: Rgba::hex(dark_hex, dark_alpha),
        }
    }

    pub const fn opaque(light_hex: u32, dark_hex: u32) -> Self {
        Self::new(light_hex, dark_hex, 1.0, 1.0)
    }

    pub const fn resolve(self, scheme: ColorScheme) -> Rgba {
        match scheme {
            ColorScheme::Light => self.light,
            ColorScheme::Dark => self.dark,
        }
    }
}

/// Exact Canopy Light and Dark palette (`Theme.Palette`).
pub mod palette {
    use super::{ColorScheme, DynamicColor, Rgba};

    pub const CANOPY: DynamicColor = DynamicColor::opaque(0xFF6233, 0xFF7246);
    pub const CANOPY_HI: DynamicColor = DynamicColor::opaque(0xFF8F61, 0xFF9C73);
    pub const CANOPY_DEEP: DynamicColor = DynamicColor::opaque(0xE34A1C, 0xF0582B);
    pub const CANOPY_SOFT: DynamicColor = DynamicColor::new(0xFF6233, 0xFF7246, 0.12, 0.16);
    pub const SKY: DynamicColor = DynamicColor::opaque(0x5E9BFF, 0x7EAFFF);
    pub const HOLD: DynamicColor = DynamicColor::opaque(0xF2A600, 0xFFBB2E);
    pub const HOLD_DEEP: DynamicColor = DynamicColor::opaque(0xD48A00, 0xE8A010);
    pub const CUTAWAY: DynamicColor = DynamicColor::opaque(0xE3365A, 0xFF5577);
    pub const LANDED: DynamicColor = DynamicColor::opaque(0x1FA971, 0x38C98B);
    pub const INK: DynamicColor = DynamicColor::opaque(0x15171C, 0xF3F4F7);
    pub const INK2: DynamicColor = DynamicColor::opaque(0x5A606C, 0xA4A9B5);
    pub const INK3: DynamicColor = DynamicColor::opaque(0x8C919C, 0x6D7380);
    pub const HAIRLINE: DynamicColor = DynamicColor::new(0x15171C, 0xFFFFFF, 0.10, 0.09);
    pub const HAIRLINE_STRONG: DynamicColor = DynamicColor::new(0x15171C, 0xFFFFFF, 0.16, 0.16);
    pub const SURFACE: DynamicColor = DynamicColor::opaque(0xFFFFFF, 0x1D1F26);
    pub const SURFACE_SUNKEN: DynamicColor = DynamicColor::opaque(0xF2F3F5, 0x15171C);
    pub const MATERIAL_TINT: DynamicColor = DynamicColor::new(0xFFFFFF, 0x1E2028, 0.72, 0.78);
    pub const STRATOS: DynamicColor = DynamicColor::opaque(0x0E1222, 0x0E1222);

    /// Resolved Canopy palette for a concrete [`ColorScheme`].
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct ResolvedPalette {
        pub canopy: Rgba,
        pub canopy_hi: Rgba,
        pub canopy_deep: Rgba,
        pub canopy_soft: Rgba,
        pub sky: Rgba,
        pub hold: Rgba,
        pub hold_deep: Rgba,
        pub cutaway: Rgba,
        pub landed: Rgba,
        pub ink: Rgba,
        pub ink2: Rgba,
        pub ink3: Rgba,
        pub hairline: Rgba,
        pub hairline_strong: Rgba,
        pub surface: Rgba,
        pub surface_sunken: Rgba,
        pub material_tint: Rgba,
        pub stratos: Rgba,
    }

    pub const fn resolve(scheme: ColorScheme) -> ResolvedPalette {
        ResolvedPalette {
            canopy: CANOPY.resolve(scheme),
            canopy_hi: CANOPY_HI.resolve(scheme),
            canopy_deep: CANOPY_DEEP.resolve(scheme),
            canopy_soft: CANOPY_SOFT.resolve(scheme),
            sky: SKY.resolve(scheme),
            hold: HOLD.resolve(scheme),
            hold_deep: HOLD_DEEP.resolve(scheme),
            cutaway: CUTAWAY.resolve(scheme),
            landed: LANDED.resolve(scheme),
            ink: INK.resolve(scheme),
            ink2: INK2.resolve(scheme),
            ink3: INK3.resolve(scheme),
            hairline: HAIRLINE.resolve(scheme),
            hairline_strong: HAIRLINE_STRONG.resolve(scheme),
            surface: SURFACE.resolve(scheme),
            surface_sunken: SURFACE_SUNKEN.resolve(scheme),
            material_tint: MATERIAL_TINT.resolve(scheme),
            stratos: STRATOS.resolve(scheme),
        }
    }
}

/// All 8 companion states (7 non-waiting + `Waiting` for confirmation).
/// One mapping from protocol labels, matching `BuddyState` in `Theme.swift`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BuddyState {
    #[default]
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
    Error,
    Done,
}

impl BuddyState {
    pub const ALL: [Self; 8] = [
        Self::Idle,
        Self::Listening,
        Self::Thinking,
        Self::Working,
        Self::Waiting,
        Self::Paused,
        Self::Error,
        Self::Done,
    ];

    /// The 7 states shown on the Buddy design strip (`BuddySheetView`).
    pub const SHEET_STATES: [Self; 7] = [
        Self::Idle,
        Self::Listening,
        Self::Thinking,
        Self::Working,
        Self::Paused,
        Self::Error,
        Self::Done,
    ];

    /// Direct mapping from a protocol label string (`BuddyState(label:)`).
    pub fn from_label(label: &str) -> Self {
        match label {
            "Listening" => Self::Listening,
            "Thinking" => Self::Thinking,
            "Working" => Self::Working,
            "Paused" => Self::Paused,
            "Waiting for you" => Self::Waiting,
            _ => Self::Idle,
        }
    }

    /// Protocol resting label rule (#1242): `"Listening"` renders as `"Idle"`
    /// whenever the microphone is closed (`!microphone_capturing`).
    pub fn from_protocol_label(label: &str, microphone_capturing: bool) -> Self {
        if label == "Listening" && !microphone_capturing {
            Self::Idle
        } else {
            Self::from_label(label)
        }
    }

    pub const fn word(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Listening => "Listening",
            Self::Thinking => "Thinking",
            Self::Working => "Working",
            Self::Waiting => "Waiting for you",
            Self::Paused => "Paused",
            Self::Error => "Error",
            Self::Done => "Done",
        }
    }

    pub const fn dot(self, scheme: ColorScheme) -> Rgba {
        match self {
            Self::Waiting | Self::Paused => palette::HOLD.resolve(scheme),
            Self::Error => palette::CUTAWAY.resolve(scheme),
            Self::Done => palette::LANDED.resolve(scheme),
            _ => palette::CANOPY.resolve(scheme),
        }
    }

    pub const fn uses_canopy(self) -> bool {
        !matches!(self, Self::Waiting | Self::Paused | Self::Error)
    }

    /// Drop glow `(color, blur_radius, y_offset)` matching `BuddyView.glow`.
    pub fn glow(self, scheme: ColorScheme) -> (Rgba, f64, f64) {
        match self {
            Self::Waiting | Self::Paused => (palette::HOLD.resolve(scheme).with_alpha(0.45), 7.0, 4.0),
            Self::Error => (palette::CUTAWAY.resolve(scheme).with_alpha(0.40), 6.0, 4.0),
            Self::Working => (palette::CANOPY.resolve(scheme).with_alpha(0.55), 10.0, 6.0),
            _ => (palette::CANOPY.resolve(scheme).with_alpha(0.40), 6.0, 4.0),
        }
    }
}

/// Gradients (`Theme.Gradient`).
pub mod gradient {
    use super::{BuddyState, ColorScheme, Rgba, palette};

    /// Three-stop linear gradient (`topLeading -> bottomTrailing`) for the Drop body.
    pub fn body_colors(state: BuddyState, scheme: ColorScheme) -> [Rgba; 3] {
        let p = palette::resolve(scheme);
        match state {
            BuddyState::Waiting | BuddyState::Paused => [p.hold.with_alpha(0.85), p.hold, p.hold_deep],
            BuddyState::Error => [p.cutaway.with_alpha(0.85), p.cutaway, p.cutaway],
            _ => [p.canopy_hi, p.canopy, p.canopy_deep],
        }
    }

    /// Altitude backdrop gradient (`top -> bottom`): cool sky to warm horizon.
    pub const ALTITUDE: [Rgba; 4] = [
        Rgba::hex(0x8DB3EC, 1.0),
        Rgba::hex(0xC9D3EA, 1.0),
        Rgba::hex(0xF6C9A8, 1.0),
        Rgba::hex(0xF4A27C, 1.0),
    ];

    /// Sample a multi-stop linear gradient at `t` in `0.0..=1.0`.
    pub fn sample(stops: &[Rgba], t: f32) -> Rgba {
        if stops.is_empty() {
            return Rgba::TRANSPARENT;
        }
        if stops.len() == 1 {
            return stops[0];
        }
        let scaled = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
        let idx = (scaled.floor() as usize).min(stops.len() - 2);
        let frac = scaled - idx as f32;
        stops[idx].lerp(stops[idx + 1], frac)
    }
}

/// Typography scale (`Theme.Typography`) and Windows font families.
pub mod typography {
    pub const UI_FONT: &str = "Segoe UI Variable";
    pub const UI_FONT_FALLBACK: &str = "Segoe UI";
    pub const MONO_FONT: &str = "Cascadia Mono";
    pub const MONO_FONT_FALLBACK: &str = "Consolas";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FontWeight {
        Regular,
        Medium,
        Semibold,
        Heavy,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct TypeStyle {
        pub size: f64,
        pub weight: FontWeight,
        pub monospace: bool,
    }

    pub const DISPLAY: TypeStyle = TypeStyle {
        size: 26.0,
        weight: FontWeight::Semibold,
        monospace: false,
    };
    pub const TITLE: TypeStyle = TypeStyle {
        size: 15.0,
        weight: FontWeight::Semibold,
        monospace: false,
    };
    pub const HEADLINE: TypeStyle = TypeStyle {
        size: 13.0,
        weight: FontWeight::Semibold,
        monospace: false,
    };
    pub const BODY: TypeStyle = TypeStyle {
        size: 13.0,
        weight: FontWeight::Regular,
        monospace: false,
    };
    pub const BUBBLE: TypeStyle = TypeStyle {
        size: 13.5,
        weight: FontWeight::Medium,
        monospace: false,
    };
    pub const LABEL: TypeStyle = TypeStyle {
        size: 12.0,
        weight: FontWeight::Semibold,
        monospace: false,
    };
    pub const CALLOUT: TypeStyle = TypeStyle {
        size: 12.0,
        weight: FontWeight::Regular,
        monospace: false,
    };
    pub const CAPTION: TypeStyle = TypeStyle {
        size: 11.0,
        weight: FontWeight::Medium,
        monospace: false,
    };
    pub const MONO: TypeStyle = TypeStyle {
        size: 11.0,
        weight: FontWeight::Regular,
        monospace: true,
    };
    pub const MONO_STRONG: TypeStyle = TypeStyle {
        size: 11.0,
        weight: FontWeight::Semibold,
        monospace: true,
    };
}

/// Corner radii in DIPs (`Theme.Radius`).
pub mod radius {
    pub const BUBBLE: f64 = 14.0;
    pub const POPOVER: f64 = 14.0;
    pub const WINDOW: f64 = 12.0;
    pub const CARD: f64 = 10.0;
    pub const FIELD: f64 = 8.0;
    pub const BUTTON: f64 = 7.0;
    pub const SEGMENT: f64 = 7.0;
    pub const KEYCAP: f64 = 8.0;
}

/// Spacing tokens in DIPs (`Theme.Space`).
pub mod space {
    pub const S4: f64 = 4.0;
    pub const S6: f64 = 6.0;
    pub const S8: f64 = 8.0;
    pub const S12: f64 = 12.0;
    pub const S16: f64 = 16.0;
    pub const S20: f64 = 20.0;
    pub const S24: f64 = 24.0;
    pub const S32: f64 = 32.0;
    pub const POPOVER_PADDING: f64 = 14.0;
}

/// Animation durations in seconds (`Theme.Duration`).
pub mod duration {
    pub const MICRO: f64 = 0.12;
    pub const FAST: f64 = 0.18;
    pub const BASE: f64 = 0.24;
    pub const SLOW: f64 = 0.40;
}

/// Motion springs (`Theme.Motion`).
pub mod motion {
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct SpringSpec {
        pub response: f64,
        pub damping_fraction: f64,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub enum AnimationSpec {
        Spring(SpringSpec),
        EaseOut { duration: f64 },
    }

    pub const REDUCE_EASE_OUT_DURATION: f64 = 0.20;

    pub const SNAPPY: SpringSpec = SpringSpec {
        response: 0.28,
        damping_fraction: 0.82,
    };
    pub const BUDDY: SpringSpec = SpringSpec {
        response: 0.42,
        damping_fraction: 0.72,
    };
    pub const SOFT: SpringSpec = SpringSpec {
        response: 0.55,
        damping_fraction: 0.90,
    };
    pub const POP: SpringSpec = SpringSpec {
        response: 0.32,
        damping_fraction: 0.60,
    };

    /// Resolve a spring under the Reduce Motion preference.
    pub const fn resolve(spring: SpringSpec, reduce_motion: bool) -> AnimationSpec {
        if reduce_motion {
            AnimationSpec::EaseOut {
                duration: REDUCE_EASE_OUT_DURATION,
            }
        } else {
            AnimationSpec::Spring(spring)
        }
    }
}

/// Accessibility overrides (`Theme.Accessibility` + `FloatingSurface`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AccessibilitySettings {
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    /// `FREEFALL_SOLID=1` override.
    pub force_solid: bool,
}

impl AccessibilitySettings {
    /// Read environment overrides (`FREEFALL_REDUCE_MOTION=1`, `FREEFALL_SOLID=1`).
    pub fn from_env() -> Self {
        Self {
            reduce_motion: std::env::var("FREEFALL_REDUCE_MOTION").ok().as_deref() == Some("1"),
            reduce_transparency: false,
            increase_contrast: false,
            force_solid: std::env::var("FREEFALL_SOLID").ok().as_deref() == Some("1"),
        }
    }

    /// True when floating surfaces must render solid (`Theme.Palette.surface`)
    /// rather than frosted material (`Theme.Palette.materialTint`).
    pub const fn use_solid_surface(self) -> bool {
        self.reduce_transparency || self.increase_contrast || self.force_solid
    }
}

/// Resolved visual tokens for a `FloatingSurface`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatingSurfaceStyle {
    pub solid: bool,
    pub fill: Rgba,
    pub border_color: Rgba,
    pub border_width: f64,
    /// Two stacked drop shadows: `(color, radius, y_offset)`.
    pub shadows: [(Rgba, f64, f64); 2],
}

impl FloatingSurfaceStyle {
    pub fn resolve(scheme: ColorScheme, a11y: AccessibilitySettings) -> Self {
        let p = palette::resolve(scheme);
        let solid = a11y.use_solid_surface();
        Self {
            solid,
            fill: if solid { p.surface } else { p.material_tint },
            border_color: if a11y.increase_contrast {
                p.ink.with_alpha(0.35)
            } else {
                p.hairline
            },
            border_width: if a11y.increase_contrast { 1.0 } else { 0.5 },
            shadows: [(Rgba::black(0.16), 9.0, 6.0), (Rgba::black(0.10), 1.0, 1.0)],
        }
    }
}

/// Companion Buddy geometry and flight speeds (`Theme.Buddy`).
pub mod buddy {
    pub const SIZE: f64 = 28.0;
    pub const TIP: (f64, f64) = (3.0, 3.0);
    pub const TIP_TO_CENTER: (f64, f64) = (13.0, 13.0);
    pub const BODY_CENTER: (f64, f64) = (TIP.0 + TIP_TO_CENTER.0, TIP.1 + TIP_TO_CENTER.1);
    pub const BODY_RADIUS: f64 = 9.0;
    /// Tangent points where the teardrop lines from `(3, 3)` meet the circle `(16, 16, r=9)`.
    pub const TANGENT_UPPER: (f64, f64) = (18.43, 7.34);
    pub const TANGENT_LOWER: (f64, f64) = (7.34, 18.43);

    pub const REST_OFFSET: (f64, f64) = (24.0, 20.0);
    pub const BREATH_PERIOD: f64 = 3.6;
    pub const TRAIL_SAMPLES: usize = 12;
    pub const TRAIL_STEP: f64 = 0.022;
    pub const MAX_TILT: f64 = 40.0;
    pub const PILL_GAP: f64 = 22.0;

    pub const BORDER_STROKE_WIDTH: f64 = 1.6;
    pub const BORDER_STROKE_ALPHA: f32 = 0.95;
    pub const HIGH_CONTRAST_STROKE_WIDTH: f64 = 2.6;
    pub const HIGH_CONTRAST_STROKE_ALPHA: f32 = 0.60;

    /// Idle spring follow stiffness `k = 120` and damping `2 * sqrt(120) * 0.72`.
    pub const SPRING_K: f64 = 120.0;
    pub const SPRING_ZETA: f64 = 0.72;

    pub fn spring_damping() -> f64 {
        2.0 * SPRING_K.sqrt() * SPRING_ZETA
    }

    /// How fast the companion glides to a target (`Settings > Drawings`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub enum Speed {
        Slow,
        #[default]
        Normal,
        Fast,
    }

    impl Speed {
        pub const fn factor(self) -> f64 {
            match self {
                Self::Slow => 0.65,
                Self::Normal => 1.0,
                Self::Fast => 1.6,
            }
        }

        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Slow => "slow",
                Self::Normal => "normal",
                Self::Fast => "fast",
            }
        }
    }

    /// `clamp(distance / 900.0, 0.55, 1.2) / speed.factor()`.
    pub fn flight_duration(distance: f64, speed: Speed) -> f64 {
        (distance / 900.0).clamp(0.55, 1.2) / speed.factor()
    }

    /// `min(distance * 0.22, 110.0)`.
    pub fn arc_lift(distance: f64) -> f64 {
        (distance * 0.22).min(110.0)
    }
}

/// WCAG AA (>= 4.5:1) onboarding tokens (`OnboardingStyle.OB`).
pub mod ob {
    use super::{ColorScheme, DynamicColor, Rgba};

    pub const INK: DynamicColor = DynamicColor::opaque(0x15171C, 0xF3F4F7);
    pub const INK2: DynamicColor = DynamicColor::opaque(0x50555F, 0xB4B9C4);
    pub const SURFACE: DynamicColor = DynamicColor::opaque(0xFFFFFF, 0x17191F);
    pub const CARD: DynamicColor = DynamicColor::opaque(0xF6F7F9, 0x22252D);
    pub const CARD_ON: DynamicColor = DynamicColor::opaque(0xFFF3EE, 0x3A2620);
    pub const ACTION: DynamicColor = DynamicColor::opaque(0xC93C12, 0xC93C12);
    pub const ACTION_TEXT: DynamicColor = DynamicColor::opaque(0xFFFFFF, 0xFFFFFF);
    pub const ACCENT_TEXT: DynamicColor = DynamicColor::opaque(0xB33A10, 0xFF9A78);
    pub const OK: DynamicColor = DynamicColor::opaque(0x137A50, 0x4FD39A);
    pub const LINE: DynamicColor = DynamicColor::opaque(0xD5D8DE, 0x3A3E48);
    pub const HERO_INK: DynamicColor = DynamicColor::opaque(0x15171C, 0xFFFFFF);

    pub const SKY_LIGHT: [Rgba; 4] = [
        Rgba::hex(0xA9C6F2, 1.0),
        Rgba::hex(0xD3DCEF, 1.0),
        Rgba::hex(0xF8D9C2, 1.0),
        Rgba::hex(0xF6BE9E, 1.0),
    ];
    pub const SKY_DARK: [Rgba; 4] = [
        Rgba::hex(0x121A33, 1.0),
        Rgba::hex(0x1E2747, 1.0),
        Rgba::hex(0x3B2E4A, 1.0),
        Rgba::hex(0x5A3542, 1.0),
    ];

    pub const fn sky(scheme: ColorScheme) -> [Rgba; 4] {
        match scheme {
            ColorScheme::Light => SKY_LIGHT,
            ColorScheme::Dark => SKY_DARK,
        }
    }

    /// Relative luminance per WCAG 2.1.
    pub fn luminance(hex: u32) -> f64 {
        fn ch(v: u32) -> f64 {
            let c = v as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * ch((hex >> 16) & 0xFF) + 0.7152 * ch((hex >> 8) & 0xFF) + 0.0722 * ch(hex & 0xFF)
    }

    /// WCAG contrast ratio between two opaque sRGB hex colours.
    pub fn contrast(a: u32, b: u32) -> f64 {
        let la = luminance(a);
        let lb = luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }
}
