//! Freefall Canopy design tokens: exact Light & Dark RGBA palettes,
//! typography scale, radii, spacing, motion springs, Buddy geometry,
//! WCAG-AA onboarding tokens, and accessibility overrides.
//!
//! Matches `app/Sources/FreefallClient/UI/Theme.swift` and
//! `app/Sources/FreefallApp/OnboardingStyle.swift` 1:1.

/// Light or Dark appearance mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

/// Straight (non-premultiplied) sRGB RGBA8 color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const WHITE: Color = Color {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };
    pub const BLACK: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
            a: 255,
        }
    }

    pub fn from_hex_alpha(hex: u32, alpha: f32) -> Self {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
            a,
        }
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        let a = ((self.a as f32 / 255.0) * alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { a, ..self }
    }

    /// Linear interpolation between two colors in sRGB space.
    pub fn lerp(self, other: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Color {
            r: (self.r as f32 * inv + other.r as f32 * t).round() as u8,
            g: (self.g as f32 * inv + other.g as f32 * t).round() as u8,
            b: (self.b as f32 * inv + other.b as f32 * t).round() as u8,
            a: (self.a as f32 * inv + other.a as f32 * t).round() as u8,
        }
    }

    /// Porter-Duff source-over composite of `self` over opaque or translucent `dst`.
    pub fn blend_over(self, dst: Color) -> Color {
        if self.a == 255 {
            return self;
        }
        if self.a == 0 {
            return dst;
        }
        let sa = self.a as f32 / 255.0;
        let da = dst.a as f32 / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 1e-6 {
            return Color::TRANSPARENT;
        }
        let blend = |sc: u8, dc: u8| -> u8 {
            let v = (sc as f32 * sa + dc as f32 * da * (1.0 - sa)) / out_a;
            v.round().clamp(0.0, 255.0) as u8
        };
        Color {
            r: blend(self.r, dst.r),
            g: blend(self.g, dst.g),
            b: blend(self.b, dst.b),
            a: (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
        }
    }

    /// RGB hex integer (`0xRRGGBB`).
    pub const fn hex_rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    /// Win32 `COLORREF` (`0x00BBGGRR`).
    pub const fn to_colorref(self) -> u32 {
        ((self.b as u32) << 16) | ((self.g as u32) << 8) | (self.r as u32)
    }
}

/// Complete Canopy palette for a single [`ThemeMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub mode: ThemeMode,
    pub canopy: Color,
    pub canopy_hi: Color,
    pub canopy_deep: Color,
    pub canopy_soft: Color,
    pub sky: Color,
    pub hold: Color,
    pub hold_deep: Color,
    pub cutaway: Color,
    pub landed: Color,
    pub ink: Color,
    pub ink2: Color,
    pub ink3: Color,
    pub hairline: Color,
    pub hairline_strong: Color,
    pub surface: Color,
    pub surface_sunken: Color,
    pub material_tint: Color,
    pub stratos: Color,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    pub fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            canopy: Color::from_hex(0xFF6233),
            canopy_hi: Color::from_hex(0xFF8F61),
            canopy_deep: Color::from_hex(0xE34A1C),
            canopy_soft: Color::from_hex_alpha(0xFF6233, 0.12),
            sky: Color::from_hex(0x5E9BFF),
            hold: Color::from_hex(0xF2A600),
            hold_deep: Color::from_hex(0xD48A00),
            cutaway: Color::from_hex(0xE3365A),
            landed: Color::from_hex(0x1FA971),
            ink: Color::from_hex(0x15171C),
            ink2: Color::from_hex(0x5A606C),
            ink3: Color::from_hex(0x8C919C),
            hairline: Color::from_hex_alpha(0x15171C, 0.10),
            hairline_strong: Color::from_hex_alpha(0x15171C, 0.16),
            surface: Color::from_hex(0xFFFFFF),
            surface_sunken: Color::from_hex(0xF2F3F5),
            material_tint: Color::from_hex_alpha(0xFFFFFF, 0.72),
            stratos: Color::from_hex(0x0E1222),
        }
    }

    pub fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            canopy: Color::from_hex(0xFF7246),
            canopy_hi: Color::from_hex(0xFF9C73),
            canopy_deep: Color::from_hex(0xF0582B),
            canopy_soft: Color::from_hex_alpha(0xFF7246, 0.16),
            sky: Color::from_hex(0x7EAFFF),
            hold: Color::from_hex(0xFFBB2E),
            hold_deep: Color::from_hex(0xE8A010),
            cutaway: Color::from_hex(0xFF5577),
            landed: Color::from_hex(0x38C98B),
            ink: Color::from_hex(0xF3F4F7),
            ink2: Color::from_hex(0xA4A9B5),
            ink3: Color::from_hex(0x6D7380),
            hairline: Color::from_hex_alpha(0xFFFFFF, 0.09),
            hairline_strong: Color::from_hex_alpha(0xFFFFFF, 0.16),
            surface: Color::from_hex(0x1D1F26),
            surface_sunken: Color::from_hex(0x15171C),
            material_tint: Color::from_hex_alpha(0x1E2028, 0.78),
            stratos: Color::from_hex(0x0E1222),
        }
    }

    /// Altitude vertical gradient stops (high cool sky to warm horizon).
    pub const ALTITUDE_STOPS: [Color; 4] = [
        Color::from_hex(0x8DB3EC),
        Color::from_hex(0xC9D3EA),
        Color::from_hex(0xF6C9A8),
        Color::from_hex(0xF4A27C),
    ];
}

/// WCAG-AA (`>= 4.5:1`) onboarding tokens (`OnboardingStyle.OB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardingPalette {
    pub ink: Color,
    pub ink2: Color,
    pub surface: Color,
    pub card: Color,
    pub card_on: Color,
    pub action: Color,
    pub action_text: Color,
    pub accent_text: Color,
    pub ok: Color,
    pub line: Color,
    pub hero_ink: Color,
    pub sky_stops: [Color; 4],
}

impl OnboardingPalette {
    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    pub const fn light() -> Self {
        Self {
            ink: Color::from_hex(0x15171C),
            ink2: Color::from_hex(0x50555F),
            surface: Color::from_hex(0xFFFFFF),
            card: Color::from_hex(0xF6F7F9),
            card_on: Color::from_hex(0xFFF3EE),
            action: Color::from_hex(0xC93C12),
            action_text: Color::from_hex(0xFFFFFF),
            accent_text: Color::from_hex(0xB33A10),
            ok: Color::from_hex(0x137A50),
            line: Color::from_hex(0xD5D8DE),
            hero_ink: Color::from_hex(0x15171C),
            sky_stops: [
                Color::from_hex(0xA9C6F2),
                Color::from_hex(0xD3DCEF),
                Color::from_hex(0xF8D9C2),
                Color::from_hex(0xF6BE9E),
            ],
        }
    }

    pub const fn dark() -> Self {
        Self {
            ink: Color::from_hex(0xF3F4F7),
            ink2: Color::from_hex(0xB4B9C4),
            surface: Color::from_hex(0x17191F),
            card: Color::from_hex(0x22252D),
            card_on: Color::from_hex(0x3A2620),
            action: Color::from_hex(0xC93C12),
            action_text: Color::from_hex(0xFFFFFF),
            accent_text: Color::from_hex(0xFF9A78),
            ok: Color::from_hex(0x4FD39A),
            line: Color::from_hex(0x3A3E48),
            hero_ink: Color::from_hex(0xFFFFFF),
            sky_stops: [
                Color::from_hex(0x121A33),
                Color::from_hex(0x1E2747),
                Color::from_hex(0x3B2E4A),
                Color::from_hex(0x5A3542),
            ],
        }
    }
}

/// All 8 companion Drop states (1:1 with `BuddyState` in `Theme.swift`).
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
    pub const ALL: [BuddyState; 8] = [
        BuddyState::Idle,
        BuddyState::Listening,
        BuddyState::Thinking,
        BuddyState::Working,
        BuddyState::Waiting,
        BuddyState::Paused,
        BuddyState::Error,
        BuddyState::Done,
    ];

    pub fn from_label(label: &str) -> Self {
        match label {
            "Listening" => Self::Listening,
            "Thinking" => Self::Thinking,
            "Working" => Self::Working,
            "Paused" => Self::Paused,
            "Waiting for you" => Self::Waiting,
            "Error" => Self::Error,
            "Done" => Self::Done,
            _ => Self::Idle,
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

    pub const fn dot(self, p: &Palette) -> Color {
        match self {
            Self::Waiting | Self::Paused => p.hold,
            Self::Error => p.cutaway,
            Self::Done => p.landed,
            _ => p.canopy,
        }
    }

    pub fn body_gradient(self, p: &Palette) -> [Color; 3] {
        match self {
            Self::Waiting | Self::Paused => [p.hold.with_alpha(0.85), p.hold, p.hold_deep],
            Self::Error => [p.cutaway.with_alpha(0.85), p.cutaway, p.cutaway],
            _ => [p.canopy_hi, p.canopy, p.canopy_deep],
        }
    }
}

/// Font family classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFamily {
    Sans,
    Mono,
}

/// Font weight classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontWeight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// Typography descriptor (`Theme.Typography`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeStyle {
    pub size: f32,
    pub weight: FontWeight,
    pub family: FontFamily,
}

impl TypeStyle {
    pub const fn sans(size: f32, weight: FontWeight) -> Self {
        Self {
            size,
            weight,
            family: FontFamily::Sans,
        }
    }

    pub const fn mono(size: f32, weight: FontWeight) -> Self {
        Self {
            size,
            weight,
            family: FontFamily::Mono,
        }
    }

    pub const fn line_height(self) -> f32 {
        self.size * 1.38
    }
}

/// Exact `Theme.TypeScale` constants in DIPs.
pub struct TypeScale;

impl TypeScale {
    pub const WINDOWS_SANS_FAMILY: &'static str = "Segoe UI Variable";
    pub const WINDOWS_SANS_FALLBACK: &'static str = "Segoe UI";
    pub const WINDOWS_MONO_FAMILY: &'static str = "Cascadia Mono";
    pub const WINDOWS_MONO_FALLBACK: &'static str = "Consolas";

    pub const DISPLAY: TypeStyle = TypeStyle::sans(26.0, FontWeight::Semibold);
    pub const TITLE: TypeStyle = TypeStyle::sans(15.0, FontWeight::Semibold);
    pub const HEADLINE: TypeStyle = TypeStyle::sans(13.0, FontWeight::Semibold);
    pub const BODY: TypeStyle = TypeStyle::sans(13.0, FontWeight::Regular);
    pub const BUBBLE: TypeStyle = TypeStyle::sans(13.5, FontWeight::Medium);
    pub const BUTTON: TypeStyle = TypeStyle::sans(12.5, FontWeight::Semibold);
    pub const BUTTON_SECONDARY: TypeStyle = TypeStyle::sans(12.5, FontWeight::Medium);
    pub const LABEL: TypeStyle = TypeStyle::sans(12.0, FontWeight::Semibold);
    pub const CALLOUT: TypeStyle = TypeStyle::sans(12.0, FontWeight::Regular);
    pub const CAPTION: TypeStyle = TypeStyle::sans(11.0, FontWeight::Medium);
    pub const MONO: TypeStyle = TypeStyle::mono(11.0, FontWeight::Regular);
    pub const MONO_STRONG: TypeStyle = TypeStyle::mono(11.0, FontWeight::Semibold);
}

/// Exact `Theme.Radius` constants in DIPs.
pub struct Radius;

impl Radius {
    pub const BUBBLE: f32 = 14.0;
    pub const POPOVER: f32 = 14.0;
    pub const WINDOW: f32 = 12.0;
    pub const CARD: f32 = 10.0;
    pub const FIELD: f32 = 8.0;
    pub const BUTTON: f32 = 7.0;
    pub const SEGMENT: f32 = 7.0;
    pub const KEYCAP: f32 = 8.0;
    pub const KEYCAP_INLINE: f32 = 5.0;
    pub const SEGMENT_TRACK: f32 = 9.0;
}

/// Exact `Theme.Space` constants in DIPs.
pub struct Space;

impl Space {
    pub const S4: f32 = 4.0;
    pub const S6: f32 = 6.0;
    pub const S8: f32 = 8.0;
    pub const S12: f32 = 12.0;
    pub const S16: f32 = 16.0;
    pub const S20: f32 = 20.0;
    pub const S24: f32 = 24.0;
    pub const S32: f32 = 32.0;
    pub const POPOVER_PADDING: f32 = 14.0;
}

/// Exact `Theme.Duration` constants in seconds.
pub struct DurationTokens;

impl DurationTokens {
    pub const MICRO: f64 = 0.12;
    pub const FAST: f64 = 0.18;
    pub const BASE: f64 = 0.24;
    pub const SLOW: f64 = 0.40;
    pub const REDUCE_MOTION_FALLBACK: f64 = 0.20;
}

/// Spring parameters (`response`, `damping_fraction`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub response: f64,
    pub damping_fraction: f64,
}

pub struct Motion;

impl Motion {
    pub const SNAPPY: Spring = Spring {
        response: 0.28,
        damping_fraction: 0.82,
    };
    pub const BUDDY: Spring = Spring {
        response: 0.42,
        damping_fraction: 0.72,
    };
    pub const SOFT: Spring = Spring {
        response: 0.55,
        damping_fraction: 0.90,
    };
    pub const POP: Spring = Spring {
        response: 0.32,
        damping_fraction: 0.60,
    };
}

/// Companion glide speed (`Theme.Buddy.Speed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BuddySpeed {
    Slow,
    #[default]
    Normal,
    Fast,
}

impl BuddySpeed {
    pub const fn factor(self) -> f64 {
        match self {
            Self::Slow => 0.65,
            Self::Normal => 1.0,
            Self::Fast => 1.6,
        }
    }
}

/// Exact `Theme.Buddy` geometry and physics constants.
pub struct BuddyGeometry;

impl BuddyGeometry {
    pub const SIZE: f32 = 28.0;
    pub const TIP: (f32, f32) = (3.0, 3.0);
    pub const TIP_TO_CENTER: (f32, f32) = (13.0, 13.0);
    pub const CENTER: (f32, f32) = (16.0, 16.0);
    pub const BODY_RADIUS: f32 = 9.0;
    pub const TANGENT_UPPER: (f32, f32) = (18.43, 7.34);
    pub const TANGENT_LOWER: (f32, f32) = (7.34, 18.43);
    pub const REST_OFFSET: (f32, f32) = (24.0, 20.0);
    pub const BREATH_PERIOD: f64 = 3.6;
    pub const TRAIL_SAMPLES: usize = 12;
    pub const TRAIL_STEP: f64 = 0.022;
    pub const MAX_TILT_DEG: f64 = 40.0;
    pub const PILL_GAP: f32 = 22.0;

    pub fn flight_duration(distance: f64, speed: BuddySpeed) -> f64 {
        (distance / 900.0).clamp(0.55, 1.2) / speed.factor()
    }

    pub fn arc_lift(distance: f32) -> f32 {
        (distance * 0.22).min(110.0)
    }
}

/// Accessibility preferences affecting surfaces and motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Accessibility {
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub solid_override: bool,
}

impl Accessibility {
    pub fn from_env() -> Self {
        Self {
            reduce_motion: std::env::var("FREEFALL_REDUCE_MOTION").ok().as_deref() == Some("1"),
            reduce_transparency: false,
            increase_contrast: false,
            solid_override: std::env::var("FREEFALL_SOLID").ok().as_deref() == Some("1"),
        }
    }

    pub const fn use_solid_surface(self) -> bool {
        self.reduce_transparency || self.increase_contrast || self.solid_override
    }

    pub fn floating_surface_fill(self, p: &Palette) -> Color {
        if self.use_solid_surface() {
            p.surface
        } else {
            p.material_tint
        }
    }

    pub fn floating_surface_border(self, p: &Palette) -> (Color, f32) {
        if self.increase_contrast {
            (p.ink.with_alpha(0.35), 1.0)
        } else {
            (p.hairline, 0.5)
        }
    }
}
