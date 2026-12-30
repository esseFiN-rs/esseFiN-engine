//! Where the picture goes: with mpv's own output, or drawn into the program's window. The program
//! says so ([`Output`]) and tells of itself ([`Program`]) and its [`Window`]. Of the connection to
//! the display its [`Screen`] knows.
//!
//! [`Screen`]: crate::video::player::Screen

use super::renderer::Card;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OutputMode {
    /// mpv's own output (`gpu-next` with Direct3D 11) in a window behind the program's.
    Native,
    /// The same output, put together with the program's window by the system.
    Composition,
    /// mpv draws with OpenGL, and the program shows the picture.
    #[default]
    Embedded,
}

impl OutputMode {
    /// mpv shows the picture itself: hardware decoding without a copy, HDR as it is.
    pub fn is_d3d11(self) -> bool {
        self != Self::Embedded
    }
}

/// How the program shows the picture, as it changes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub requested: OutputMode,
    pub effective: OutputMode,
    /// Why it is another one than the requested, as text.
    pub reason: Option<String>,
    /// Only where the program can pass HDR on (Windows).
    pub hdr: Option<HdrState>,
    /// The program switched HDR on for this video.
    pub hdr_by_program: bool,
    /// What puts mpv's picture and the program's window together.
    pub layer: Option<String>,
    /// The graphics card and the screen, as the system names them.
    pub card: Option<Card>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HdrState {
    /// The setting "Pass HDR through to the display".
    pub passthrough: bool,
    /// The screen is in HDR mode; none: not known yet.
    pub display_hdr: Option<bool>,
}

impl Default for HdrState {
    fn default() -> Self {
        Self { passthrough: true, display_hdr: None }
    }
}

impl HdrState {
    /// HDR reaches the screen untouched.
    pub fn active(&self, mode: OutputMode) -> bool {
        self.verdict(mode) == HdrVerdict::PassedThrough
    }

    pub fn verdict(&self, mode: OutputMode) -> HdrVerdict {
        if !mode.is_d3d11() {
            HdrVerdict::Embedded
        } else if self.display_hdr == Some(false) {
            HdrVerdict::SystemOff
        } else if !self.passthrough {
            HdrVerdict::SettingOff
        } else if self.display_hdr == Some(true) {
            HdrVerdict::PassedThrough
        } else {
            HdrVerdict::Unknown
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrVerdict {
    PassedThrough,
    /// The setting is on, the state of the screen is not known yet.
    Unknown,
    /// The system shows no HDR: mpv makes a normal picture of it.
    SystemOff,
    /// mpv fits HDR to the peak of the screen.
    SettingOff,
    /// Drawn with OpenGL: always a normal picture.
    Embedded,
}

/// Options of the user's mpv configuration that make mpv change the picture again although HDR is
/// passed through, as `name=value`; `get` reads what an option is set to.
pub fn passthrough_conflicts(get: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let set = |k: &str| get(k).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let strict = set("target-colorspace-hint-strict").filter(|v| v == "no").map(|v| ("target-colorspace-hint-strict", v));
    let fixed = ["target-peak", "target-trc", "target-prim"].into_iter().filter_map(|k| Some((k, set(k).filter(|v| v != "auto")?)));
    strict.into_iter().chain(fixed).map(|(k, v)| format!("{k}={v}")).collect()
}

/// What the program tells about itself, for the page "System" and the report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    pub build_date: String,
    /// What makes the window, with its version.
    pub toolkit: String,
    /// What the window is drawn with: "OpenGL", "Vulkan".
    pub graphics: String,
    /// The processor draws the window.
    pub software: bool,
    /// mpv draws with the same OpenGL context as the window.
    pub shares_opengl: bool,
    /// What made that context, where the program knows it. (On Wayland there is only EGL.)
    pub context: GlContextKind,
    /// Where the program writes its log, and where its settings are.
    pub log_path: String,
    pub config_path: String,
}

/// The window and the screens, as the interface sees them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Window {
    /// In pixels of the screen.
    pub size: (u32, u32),
    /// So many of them are one pixel of a plain screen.
    pub scale: f32,
    pub shape: WindowShape,
    /// The screen it is on.
    pub screen: String,
    pub screens: Vec<ScreenFacts>,
    /// Nobody sees the panel: the window is minimised, or the video plays in the small one. Nothing
    /// is read meanwhile.
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WindowShape {
    #[default]
    Normal,
    Maximised,
    Fullscreen,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenFacts {
    pub name: String,
    /// Its place and size, in pixels.
    pub at: (i32, i32),
    pub size: (u32, u32),
    pub scale: f32,
    pub primary: bool,
}

impl Window {
    /// "1280×720 · UI 1280×720 · scale 1.00 · windowed on DP-1".
    pub fn text(&self) -> Option<String> {
        let ((w, h), scale) = (self.size, if self.scale > 0.0 { self.scale } else { 1.0 });
        let shape = match self.shape {
            WindowShape::Normal => "windowed",
            WindowShape::Maximised => "maximised",
            WindowShape::Fullscreen => "fullscreen",
        };
        let on = if self.screen.is_empty() { String::new() } else { format!(" on {}", self.screen) };
        (w > 0).then(|| format!("{w}×{h} · UI {:.0}×{:.0} · scale {scale:.2} · {shape}{on}", w as f32 / scale, h as f32 / scale))
    }
}

impl ScreenFacts {
    pub fn text(&self) -> String {
        let ((w, h), (x, y)) = (self.size, self.at);
        format!("{} · {w}×{h} at {x},{y} · ×{:.2}{}", self.name, self.scale, if self.primary { " (primary)" } else { "" })
    }
}

impl Program {
    pub fn drawn_with(&self, tr: &dyn Fn(&str) -> String) -> String {
        if self.software { tr("StatsValueSoftware") } else { self.graphics.clone() }
    }
}

/// The system that made an OpenGL context. (mpv does not name it.)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GlContextKind {
    Wgl,
    Egl,
    Glx,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxSession {
    X11,
    Wayland,
    XWayland,
}

/// The OpenGL context mpv draws with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlInfo {
    pub vendor: String,
    pub renderer: String,
    pub version: String,
    pub glsl: String,
    pub context: GlContextKind,
    pub session: Option<LinuxSession>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_becomes_of_hdr() {
        use HdrVerdict as V;
        for (passthrough, display_hdr, mode, verdict) in [
            (true, Some(true), OutputMode::Native, V::PassedThrough),
            (true, Some(true), OutputMode::Composition, V::PassedThrough),
            (true, Some(true), OutputMode::Embedded, V::Embedded),
            (true, None, OutputMode::Native, V::Unknown),
            (false, None, OutputMode::Native, V::SettingOff),
            (false, Some(false), OutputMode::Native, V::SystemOff),
        ] {
            let state = HdrState { passthrough, display_hdr };
            assert_eq!(state.verdict(mode), verdict, "{state:?} {mode:?}");
            assert_eq!(state.active(mode), verdict == V::PassedThrough);
        }
    }

    #[test]
    fn the_window_in_words() {
        assert_eq!(Window::default().text(), None);
        let mut w = Window { size: (2560, 1440), scale: 2.0, screen: "DP-1".into(), ..Default::default() };
        assert_eq!(w.text().unwrap(), "2560×1440 · UI 1280×720 · scale 2.00 · windowed on DP-1");
        (w.shape, w.screen) = (WindowShape::Fullscreen, String::new());
        assert_eq!(w.text().unwrap(), "2560×1440 · UI 1280×720 · scale 2.00 · fullscreen");
        let s = ScreenFacts { name: "DP-1".into(), at: (1920, 0), size: (3840, 2160), scale: 1.5, primary: true };
        assert_eq!(s.text(), "DP-1 · 3840×2160 at 1920,0 · ×1.50 (primary)");
    }

    #[test]
    fn options_that_work_against_passing_hdr_on() {
        let set = |list: &'static [(&str, &str)]| move |k: &str| list.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        assert!(passthrough_conflicts(&set(&[("target-peak", "auto"), ("target-trc", ""), ("target-colorspace-hint-strict", "yes")])).is_empty());
        assert_eq!(
            passthrough_conflicts(&set(&[("target-peak", "203"), ("target-colorspace-hint-strict", "no"), ("target-prim", "bt.709")])),
            ["target-colorspace-hint-strict=no", "target-peak=203", "target-prim=bt.709"]
        );
    }
}
