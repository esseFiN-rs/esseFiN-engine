//! "DirectX or OpenGL?": what mpv really draws the video with, from `current-vo`,
//! `current-gpu-context`, the program's output, mpv's log at level `v` (graphics card, driver,
//! swapchain) and what the system says of the card; never from the option `gpu-api`.

use super::format;
use super::source::PropSource;
use super::output::{GlContextKind, GlInfo, LinuxSession, OutputMode, Program};

/// The output as the program reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputStatus {
    pub requested: OutputMode,
    pub effective: OutputMode,
    /// Why the effective mode differs from the requested one (or why native is not used).
    pub reason: Option<String>,
}

impl Default for OutputStatus {
    fn default() -> Self {
        OutputStatus { requested: OutputMode::Embedded, effective: OutputMode::Embedded, reason: None }
    }
}

/// The OpenGL context flavour of an mpv `gpu` / `gpu-next` context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlCtx {
    Wgl,
    /// WGL presented with Direct3D 9Ex (`dxinterop`).
    WglDx9,
    Egl,
    Glx,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphicsApi {
    Direct3D11,
    OpenGl { ctx: GlCtx },
    OpenGlEs { angle: bool },
    Vulkan,
    /// A VO without a GPU API (`null`, `image`, `tct`…): its name.
    Other(String),
    None,
}

/// Where the video output stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderState {
    /// No file and no video output.
    NotStarted,
    /// Loading: the real API is not known yet (`requested d3d11 (starting)`).
    Starting { requested: String },
    /// A file plays without a video output.
    AudioOnly,
    Active,
}

/// Where a value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sourced<T> {
    Log(T),
    /// From the system itself ([`Card`]).
    System(T),
}

impl<T> Sourced<T> {
    pub fn value(&self) -> &T {
        match self {
            Sourced::Log(v) | Sourced::System(v) => v,
        }
    }
    pub fn is_from_system(&self) -> bool {
        matches!(self, Sourced::System(_))
    }
}

/// A display output: name, size, bits per colour, DXGI colour space, luminance.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OutputDisplay {
    pub name: String,
    pub width: i64,
    pub height: i64,
    pub bits: i64,
    pub colorspace: String,
    pub min_luminance: Option<f64>,
    pub max_luminance: Option<f64>,
    pub max_full_frame: Option<f64>,
}

impl OutputDisplay {
    pub fn hdr_on(&self) -> bool {
        self.colorspace.contains("G2084")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RendererInfo {
    pub state: RenderState,
    pub api: GraphicsApi,
    pub requested: OutputMode,
    pub effective: OutputMode,
    pub fallback_reason: Option<String>,
    pub vo: Option<String>,
    pub gpu_context: Option<String>,
    /// "gpu-next" | "gpu" inside libmpv (embedded only, from "Using the X renderer.").
    pub renderer: Option<String>,
    pub feature_level: Option<String>,
    pub dxgi: Option<String>,
    pub present_model: Option<String>,
    pub adapter: Option<Sourced<String>>,
    pub device_id: Option<String>,
    pub luid: Option<u64>,
    pub driver: Option<Sourced<String>>,
    pub software_adapter: bool,
    pub swapchain_format: Option<String>,
    pub swapchain_colorspace: Option<String>,
    pub hdr_hint_applied: bool,
    pub output_at_start: Option<OutputDisplay>,
    pub output_now: Option<OutputDisplay>,
    pub gl: Option<GlInfo>,
    /// The window itself.
    pub ui: Program,
}

impl RendererInfo {
    pub fn is_native(&self) -> bool {
        matches!(self.vo.as_deref(), Some("gpu-next" | "gpu"))
    }
    pub fn is_libmpv(&self) -> bool {
        self.vo.as_deref() == Some("libmpv")
    }
    /// The effective output is not the requested one (native → native composition → embedded),
    /// or mpv fell back to the render API on its own.
    pub fn fell_back(&self) -> bool {
        self.requested.is_d3d11() && (self.effective != self.requested || self.is_libmpv())
    }

    /// What the fallback left behind, for "fell back from …": the native window when native
    /// composition took over (still Direct3D 11), else Direct3D 11.
    pub fn fell_back_from(&self, tr: &dyn Fn(&str) -> String) -> String {
        if self.effective == OutputMode::Composition && !self.is_libmpv() {
            tr("StatsValueNativeWindow")
        } else {
            "Direct3D 11".to_string()
        }
    }
}

/// The output mode as shown ("native", "native composition", "embedded").
pub fn mode_label(m: OutputMode, tr: &dyn Fn(&str) -> String) -> String {
    tr(match m {
        OutputMode::Native => "StatsValueNative",
        OutputMode::Composition => "StatsValueNativeComposition",
        OutputMode::Embedded => "StatsValueEmbedded",
    })
}

// ------------------------------------------------------------------------------------ Log sniffer

/// What mpv's `v`-level log said about the video output, in arrival order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SniffState {
    pub feature_level: Option<String>,
    pub dxgi: Option<String>,
    pub present_model: Option<String>,
    pub adapter: Option<String>,
    pub device_id: Option<String>,
    pub luid: Option<u64>,
    pub driver: Option<String>,
    pub software_adapter: bool,
    pub swapchain_format: Option<String>,
    pub swapchain_colorspace: Option<String>,
    pub hdr_hint_applied: bool,
    pub pending_format: Option<String>,
    pub output_at_start: Option<OutputDisplay>,
    /// `libmpv_render` GL strings (used only when `current-vo` is `libmpv`).
    pub gl_version: Option<String>,
    pub gl_vendor: Option<String>,
    pub gl_renderer: Option<String>,
    pub gl_glsl: Option<String>,
    pub gl_software: bool,
    /// The renderer libmpv created ("gpu-next" / "gpu").
    pub renderer: Option<String>,
    /// "VO: [gpu-next] 3840x2160 p010" and "Using hardware decoding (d3d11va)."
    pub vo_line: Option<String>,
    pub hwdec_line: Option<String>,
    /// Matched lines, censored (at most [`MAX_LINES`]).
    pub lines: Vec<String>,
    /// libplacebo's device block was seen (a second one means a new device).
    pub device_block: bool,
}

pub const MAX_LINES: usize = 40;

/// Whether a message prefix can carry a line the sniffer wants (checked before anything else).
fn interesting_prefix(prefix: &str) -> bool {
    prefix.starts_with("vo/") || prefix == "libmpv_render" || prefix == "cplayer" || prefix == "vd"
}

/// Take one message of mpv's log. True: something in it was of use.
pub fn sniff_into(st: &mut SniffState, prefix: &str, text: &str) -> bool {
    if !interesting_prefix(prefix) {
        return false;
    }
    let mut any = false;
    for raw in text.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if sniff_line(st, prefix, line) {
            any = true;
            if st.lines.len() < MAX_LINES {
                st.lines.push(super::redact::redact(&format!("[{prefix}] {line}")));
            }
        }
    }
    any
}

/// Cheap first check on a trimmed line: only these starts can match.
const STARTS: &[&str] = &[
    "Using ",
    "Device ",
    "LUID:",
    "Driver version:",
    "Queried output:",
    "Selected swapchain",
    "Swapchain successfully",
    "Initial swap chain",
    "New swap chain",
    "Attempting to reconfigure",
    "GL_",
    "Detected suspected",
    "VO: ",
    "Direct3D 11 device properties",
];

fn sniff_line(st: &mut SniffState, prefix: &str, line: &str) -> bool {
    if !STARTS.iter().any(|s| line.starts_with(s)) {
        return false;
    }
    let vo = prefix.starts_with("vo/");
    let render = prefix == "libmpv_render";
    // Any prefix: the VO summary and the decoder note (info level).
    if let Some(rest) = line.strip_prefix("VO: [") {
        st.vo_line = Some(format!("VO: [{rest}"));
        return true;
    }
    if line.starts_with("Using hardware decoding (") {
        st.hwdec_line = Some(line.to_string());
        return true;
    }
    if vo {
        if line.starts_with("Direct3D 11 device properties") {
            // mpv's helper creates the device and libplacebo describes it once. A second
            // description without the helper's opening line before it is a new device: what the
            // earlier one said no longer applies.
            if st.device_block {
                new_vo(st);
            }
            st.device_block = true;
            return true;
        }
        if let Some(rest) = line.strip_prefix("Using Direct3D 11 feature level ") {
            // mpv's own d3d11 helper opens every device creation with this line, before the
            // adapter, DXGI, output and swapchain lines (libplacebo repeats it later, under its
            // own prefix, before its device block). After a complete device block it starts a
            // new VO: forget the old device (and its log lines) before taking the new values.
            if st.device_block && !prefix.ends_with("/libplacebo") {
                new_vo(st);
            }
            st.feature_level = Some(rest.trim().to_string());
            return true;
        }
        if let Some(rest) = line.strip_prefix("Device Name:") {
            st.adapter = Some(rest.trim().to_string());
            return true;
        }
        if let Some(rest) = line.strip_prefix("Device ID:") {
            st.device_id = Some(rest.trim().to_string());
            return true;
        }
        if let Some(rest) = line.strip_prefix("LUID:") {
            let luid = u64::from_str_radix(rest.trim(), 16).ok();
            // Another adapter than the one described before: a new device.
            if luid.is_some() && st.luid.is_some() && luid != st.luid {
                let keep = st.device_block;
                reset_d3d(st);
                st.device_block = keep;
            }
            st.luid = luid;
            return st.luid.is_some();
        }
        if let Some(rest) = line.strip_prefix("Driver version:") {
            st.driver = Some(rest.trim().to_string());
            return true;
        }
        if line.starts_with("Using a software adapter") {
            st.software_adapter = true;
            return true;
        }
        if let Some(rest) = line.strip_prefix("Using DXGI ") {
            st.dxgi = Some(rest.trim().to_string());
            return true;
        }
        if line.starts_with("Using flip-model presentation") {
            st.present_model = Some("flip".into());
            return true;
        }
        if line.starts_with("Using bitblt-model presentation") {
            st.present_model = Some("bitblt".into());
            return true;
        }
        if let Some(rest) = line.strip_prefix("Queried output:") {
            if let Some(o) = parse_queried_output(rest) {
                st.output_at_start = Some(o);
                return true;
            }
            return false;
        }
        if let Some(rest) = line.strip_prefix("Selected swapchain format ") {
            st.swapchain_format = Some(first_word(rest));
            return true;
        }
        if let Some(rest) = line.strip_prefix("Selected swapchain color space ") {
            st.swapchain_colorspace = Some(first_word(rest));
            return true;
        }
        if let Some(rest) = line.strip_prefix("Swapchain successfully configured to color space ") {
            st.swapchain_colorspace = Some(first_word(rest));
            return true;
        }
        if let Some(rest) = line.strip_prefix("Initial swap chain configuration:") {
            if let Some((f, c)) = parse_format_colorspace(rest) {
                st.swapchain_format = Some(f);
                st.swapchain_colorspace = Some(c);
                return true;
            }
            return false;
        }
        if let Some(rest) = line.strip_prefix("New swap chain configuration received from hint:") {
            if let Some((f, c)) = parse_format_colorspace(rest) {
                st.hdr_hint_applied = c.contains("G2084") || c.contains("G10");
                st.swapchain_format = Some(f);
                st.swapchain_colorspace = Some(c);
                return true;
            }
            return false;
        }
        if let Some(rest) = line.strip_prefix("Attempting to reconfigure swap chain format:") {
            st.pending_format = Some(rest.trim().to_string());
            return true;
        }
        return false;
    }
    if render {
        if let Some((key, value)) = parse_gl_string(line) {
            match key {
                "GL_VERSION" => {
                    if st.gl_version.is_some() {
                        // A new render context: its lines replace the old ones.
                        st.gl_vendor = None;
                        st.gl_renderer = None;
                        st.gl_glsl = None;
                        st.gl_software = false;
                        st.renderer = None;
                        st.lines.retain(|l| !l.starts_with("[libmpv_render]"));
                    }
                    st.gl_version = Some(value);
                }
                "GL_VENDOR" => st.gl_vendor = Some(value),
                "GL_RENDERER" => st.gl_renderer = Some(value),
                "GL_SHADING_LANGUAGE_VERSION" => st.gl_glsl = Some(value),
                _ => return false,
            }
            return true;
        }
        if line.starts_with("Detected suspected software renderer") {
            st.gl_software = true;
            return true;
        }
        if let Some(rest) = line.strip_prefix("Using the ")
            && let Some(name) = rest.strip_suffix(" renderer.")
        {
            st.renderer = Some(name.trim().to_string());
            return true;
        }
    }
    false
}

/// A new video output starts: the device facts and the captured log restart with it (otherwise
/// the line cap keeps the first file's lines and drops the new device's).
fn new_vo(st: &mut SniffState) {
    reset_d3d(st);
    st.lines.retain(|l| l.starts_with("[libmpv_render]"));
}

fn reset_d3d(st: &mut SniffState) {
    st.device_block = false;
    st.feature_level = None;
    st.dxgi = None;
    st.present_model = None;
    st.adapter = None;
    st.device_id = None;
    st.luid = None;
    st.driver = None;
    st.software_adapter = false;
    st.swapchain_format = None;
    st.swapchain_colorspace = None;
    st.hdr_hint_applied = false;
    st.pending_format = None;
    st.output_at_start = None;
}

fn first_word(s: &str) -> String {
    s.trim().split(|c: char| c.is_whitespace() || c == ',' || c == '!').next().unwrap_or("").trim_end_matches('.').to_string()
}

/// " format: R10G10B10A2_UNORM, color space: RGB_FULL_G2084_NONE_P2020"
fn parse_format_colorspace(s: &str) -> Option<(String, String)> {
    let f = s.split("format:").nth(1)?;
    let c = s.split("color space:").nth(1)?;
    let f = first_word(f);
    let c = first_word(c);
    (!f.is_empty() && !c.is_empty()).then_some((f, c))
}

/// " \\.\DISPLAY1, 3840x2160 @ 10 bits, colorspace: DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020"
fn parse_queried_output(s: &str) -> Option<OutputDisplay> {
    let (head, cs) = s.rsplit_once("colorspace:")?;
    let head = head.trim().trim_end_matches(',');
    let (name, rest) = head.rsplit_once(", ")?;
    let (size, bits) = rest.split_once('@')?;
    let (w, h) = size.trim().split_once('x')?;
    let bits = bits.trim().trim_end_matches("bits").trim();
    Some(OutputDisplay {
        name: name.trim().to_string(),
        width: w.trim().parse().ok()?,
        height: h.trim().parse().ok()?,
        bits: bits.parse().ok()?,
        colorspace: format::dxgi_name(&first_word(cs)).to_string(),
        ..Default::default()
    })
}

/// `GL_VERSION='4.6.0 NVIDIA 566.36'` / `GL_VERSION: 4.6.0` → ("GL_VERSION", "4.6.0 …").
fn parse_gl_string(line: &str) -> Option<(&str, String)> {
    let key_end = line.find(['=', ':'])?;
    let key = line[..key_end].trim();
    if !matches!(key, "GL_VERSION" | "GL_VENDOR" | "GL_RENDERER" | "GL_SHADING_LANGUAGE_VERSION") {
        return None;
    }
    let v = line[key_end + 1..].trim().trim_matches('\'').trim();
    (!v.is_empty()).then(|| (key, v.to_string()))
}

// ------------------------------------------------------------------------------------ The system's answer

/// The graphics card and the screen, as the system names them. (Windows; elsewhere nothing answers.)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    pub adapter: Option<String>,
    pub device_id: Option<String>,
    pub luid: Option<u64>,
    pub driver: Option<String>,
    pub software: bool,
    /// The screen the window is on.
    pub display: Option<OutputDisplay>,
}

// ------------------------------------------------------------------------------------ Detection

/// Everything detection looks at.
pub struct DetectInput<'a> {
    pub src: &'a dyn PropSource,
    pub status: OutputStatus,
    pub sniff: &'a SniffState,
    pub gl: Option<&'a GlInfo>,
    pub card: Option<&'a Card>,
    /// A file is loading or playing.
    pub has_file: bool,
    pub ui: &'a Program,
}

/// Apply the detection rules (first match wins; the `gpu-api` option never decides).
pub fn detect(i: &DetectInput) -> RendererInfo {
    let src = i.src;
    let vo = src.str("current-vo").map(str::to_owned);
    let ctx = src.str("current-gpu-context").map(str::to_owned);
    let configured = src.bool("vo-configured").unwrap_or(false);
    let requested_label = || {
        src.option("gpu-api")
            .filter(|v| !v.is_empty() && v != "auto")
            .unwrap_or_else(|| match i.status.effective {
                OutputMode::Native | OutputMode::Composition => "d3d11".into(),
                OutputMode::Embedded => "opengl".into(),
            })
    };
    let (state, api) = match vo.as_deref() {
        None if !configured && !i.has_file => (RenderState::NotStarted, GraphicsApi::None),
        None => {
            // Loaded with no video track selected (or audio-only media): no output.
            let has_video = src.at("current-tracks/video", "id").is_some() || src.node("video-params").is_some();
            let loaded = src.node("track-list").is_some_and(|t| t.as_array().is_some_and(|a| !a.is_empty()));
            if loaded && !has_video && src.bool("seeking") != Some(true) && src.node("time-pos").is_some() {
                (RenderState::AudioOnly, GraphicsApi::None)
            } else {
                (RenderState::Starting { requested: requested_label() }, GraphicsApi::None)
            }
        }
        Some("gpu-next" | "gpu") => match ctx.as_deref() {
            Some("d3d11") => (RenderState::Active, GraphicsApi::Direct3D11),
            Some("win") => (RenderState::Active, GraphicsApi::OpenGl { ctx: GlCtx::Wgl }),
            Some("dxinterop") => (RenderState::Active, GraphicsApi::OpenGl { ctx: GlCtx::WglDx9 }),
            Some("angle") => (RenderState::Active, GraphicsApi::OpenGlEs { angle: true }),
            Some("winvk" | "waylandvk" | "x11vk" | "displayvk" | "androidvk" | "macvk") => (RenderState::Active, GraphicsApi::Vulkan),
            Some("x11egl" | "wayland" | "drm" | "android") => (RenderState::Active, GraphicsApi::OpenGl { ctx: GlCtx::Egl }),
            Some("x11") => (RenderState::Active, GraphicsApi::OpenGl { ctx: GlCtx::Glx }),
            Some(other) => (RenderState::Active, GraphicsApi::Other(other.to_string())),
            None => (RenderState::Starting { requested: requested_label() }, GraphicsApi::None),
        },
        Some("libmpv") => {
            let version = i.gl.map(|g| g.version.clone()).or_else(|| i.sniff.gl_version.clone()).unwrap_or_default();
            let renderer = i.gl.map(|g| g.renderer.clone()).or_else(|| i.sniff.gl_renderer.clone()).unwrap_or_default();
            let api = if format::gl_is_es(&version) {
                GraphicsApi::OpenGlEs { angle: renderer.contains("ANGLE") || version.contains("ANGLE") }
            } else {
                let kind = i.gl.map(|g| g.context).unwrap_or(GlContextKind::Unknown);
                GraphicsApi::OpenGl {
                    ctx: match kind {
                        GlContextKind::Wgl => GlCtx::Wgl,
                        GlContextKind::Egl => GlCtx::Egl,
                        GlContextKind::Glx => GlCtx::Glx,
                        GlContextKind::Unknown if cfg!(windows) => GlCtx::Wgl,
                        // VA-API / DRM PRIME interops need EGL.
                        GlContextKind::Unknown if src.str("hwdec-interop").is_some_and(|h| h.contains("vaapi") || h.contains("drmprime")) => GlCtx::Egl,
                        GlContextKind::Unknown => GlCtx::Unknown,
                    },
                }
            };
            (RenderState::Active, api)
        }
        Some(other) => (RenderState::Active, GraphicsApi::Other(other.to_string())),
    };
    let native_vo = matches!(vo.as_deref(), Some("gpu-next" | "gpu"));
    let libmpv = vo.as_deref() == Some("libmpv");
    let sn = i.sniff;
    let dx = i.card;
    // D3D11 facts only for a D3D11 VO; GL strings only from the libmpv render context.
    let d3d = api == GraphicsApi::Direct3D11;
    let adapter = if d3d || native_vo {
        sn.adapter.clone().map(Sourced::Log).or_else(|| dx.and_then(|d| d.adapter.clone()).map(Sourced::System))
    } else {
        None
    };
    let driver = if d3d || native_vo {
        sn.driver.clone().map(Sourced::Log).or_else(|| dx.and_then(|d| d.driver.clone()).map(Sourced::System))
    } else {
        None
    };
    let software = if d3d || native_vo {
        sn.software_adapter || dx.is_some_and(|d| d.software) || sn.device_id.as_deref().is_some_and(|d| d.starts_with("1414:"))
    } else if libmpv {
        sn.gl_software
            || i.gl.is_some_and(|g| {
                let r = g.renderer.to_lowercase();
                r.contains("llvmpipe") || r.contains("softpipe") || r.contains("gdi generic") || r.contains("swrast")
            })
    } else {
        false
    };
    let gl = if libmpv {
        i.gl.cloned().or_else(|| {
            sn.gl_version.as_ref().map(|v| GlInfo {
                vendor: sn.gl_vendor.clone().unwrap_or_default(),
                renderer: sn.gl_renderer.clone().unwrap_or_default(),
                version: v.clone(),
                glsl: sn.gl_glsl.clone().unwrap_or_default(),
                context: GlContextKind::Unknown,
                session: None,
            })
        })
    } else {
        i.gl.cloned()
    };
    let fallback_reason = if i.status.requested.is_d3d11() && (i.status.effective != i.status.requested || libmpv) {
        Some(i.status.reason.clone().unwrap_or_default())
    } else {
        None
    };
    RendererInfo {
        state,
        api,
        requested: i.status.requested,
        effective: i.status.effective,
        fallback_reason,
        vo,
        gpu_context: ctx,
        renderer: if libmpv { sn.renderer.clone() } else { None },
        feature_level: if d3d { sn.feature_level.clone() } else { None },
        dxgi: if d3d { sn.dxgi.clone() } else { None },
        present_model: if d3d { sn.present_model.clone() } else { None },
        adapter,
        device_id: if d3d || native_vo { sn.device_id.clone().or_else(|| dx.and_then(|d| d.device_id.clone())) } else { None },
        luid: if d3d { sn.luid.or_else(|| dx.and_then(|d| d.luid)) } else { None },
        driver,
        software_adapter: software,
        swapchain_format: if d3d { sn.swapchain_format.clone() } else { None },
        swapchain_colorspace: if d3d { sn.swapchain_colorspace.clone() } else { None },
        hdr_hint_applied: d3d && sn.hdr_hint_applied,
        output_at_start: if d3d { sn.output_at_start.clone() } else { None },
        output_now: dx.and_then(|d| d.display.clone()),
        gl,
        ui: i.ui.clone(),
    }
}

/// Short API name for the compact line: "D3D11", "OpenGL 4.6", "Vulkan".
pub fn api_short(info: &RendererInfo) -> String {
    match &info.api {
        GraphicsApi::Direct3D11 => "D3D11".into(),
        GraphicsApi::OpenGl { .. } | GraphicsApi::OpenGlEs { .. } => match &info.gl {
            Some(g) if info.is_libmpv() => format::gl_version(&g.version, &g.renderer),
            _ => match info.api {
                GraphicsApi::OpenGlEs { angle: true } => "OpenGL ES (ANGLE)".into(),
                GraphicsApi::OpenGlEs { .. } => "OpenGL ES".into(),
                _ => "OpenGL".into(),
            },
        },
        GraphicsApi::Vulkan => "Vulkan".into(),
        GraphicsApi::Other(s) => s.clone(),
        GraphicsApi::None => String::new(),
    }
}

/// Full API name for the Graphics page: "Direct3D 11", "OpenGL (WGL)", "OpenGL ES via ANGLE".
pub fn api_long(info: &RendererInfo) -> String {
    match &info.api {
        GraphicsApi::Direct3D11 => "Direct3D 11".into(),
        GraphicsApi::OpenGl { ctx } => {
            let base = if info.is_libmpv() { api_short(info) } else { "OpenGL".into() };
            match ctx_label(*ctx, info) {
                Some(c) => format!("{base} ({c})"),
                None => base,
            }
        }
        GraphicsApi::OpenGlEs { angle: true } => format!("{} via ANGLE", api_short(info).replace(" (ANGLE)", "")),
        GraphicsApi::OpenGlEs { angle: false } => api_short(info),
        GraphicsApi::Vulkan => "Vulkan".into(),
        GraphicsApi::Other(s) => s.clone(),
        GraphicsApi::None => String::new(),
    }
}

/// "WGL", "WGL, presented with Direct3D 9Ex", "EGL, Wayland".
pub fn ctx_label(ctx: GlCtx, info: &RendererInfo) -> Option<String> {
    let base = match ctx {
        GlCtx::Wgl => "WGL",
        GlCtx::WglDx9 => "WGL, presented with Direct3D 9Ex",
        GlCtx::Egl => "EGL",
        GlCtx::Glx => "GLX",
        GlCtx::Unknown => return None,
    };
    let session = info.gl.as_ref().and_then(|g| g.session).map(|s| match s {
        LinuxSession::X11 => "X11",
        LinuxSession::Wayland => "Wayland",
        LinuxSession::XWayland => "XWayland",
    });
    Some(match session {
        Some(s) if info.is_libmpv() => format!("{base}, {s}"),
        _ => base.to_string(),
    })
}

/// How a value stands: as usual, not worth much attention, a warning, bad, good.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Normal,
    Dim,
    Warn,
    Bad,
    Good,
}

type Tr<'a> = &'a dyn Fn(&str) -> String;

fn tr_args(tr: Tr, key: &str, args: &[&str]) -> String {
    crate::text::format_positional(&tr(key), args)
}

/// The compact `Graphics` row: "Video D3D11 (gpu-next, native) · UI OpenGL".
pub fn compact_line(info: &RendererInfo, tr: Tr) -> (String, Tone) {
    let (text, mut tone) = match &info.state {
        RenderState::NotStarted => (tr("StatsValueNotStarted"), Tone::Dim),
        RenderState::Starting { requested } => (tr_args(tr, "StatsValueStarting", &[requested]), Tone::Dim),
        RenderState::AudioOnly => (tr("StatsValueAudioOnly"), Tone::Dim),
        RenderState::Active if info.is_libmpv() => {
            let mut parts = Vec::new();
            let mut api = api_short(info);
            if let GraphicsApi::OpenGl { ctx } = &info.api
                && let Some(c) = ctx_label(*ctx, info)
            {
                api = format!("{api} ({c})");
            }
            parts.push(api);
            parts.push(match &info.renderer {
                Some(r) => format!("libmpv ({r})"),
                None => "libmpv".into(),
            });
            parts.push(tr("StatsValueEmbedded"));
            if info.ui.shares_opengl && !info.ui.software {
                parts.push(tr("StatsValueSameContext"));
            }
            (parts.join(" · "), Tone::Normal)
        }
        RenderState::Active => {
            let vo = info.vo.clone().unwrap_or_default();
            let mode = if info.effective == OutputMode::Composition { OutputMode::Composition } else { OutputMode::Native };
            let video = format!("{} ({vo}, {})", api_short(info), mode_label(mode, tr));
            let ui = info.ui.drawn_with(tr);
            (if ui.is_empty() { video } else { tr_args(tr, "StatsValueVideoUi", &[&video, &ui]) }, Tone::Normal)
        }
    };
    let mut text = text;
    if info.fell_back() && matches!(info.state, RenderState::Active) {
        // The reason is on the Graphics page; the compact line stays one line.
        text = tr_args(tr, "StatsValueFellBackLine", &[&text, &info.fell_back_from(tr)]);
        tone = Tone::Warn;
    }
    if info.software_adapter {
        tone = Tone::Bad;
    }
    (text, tone)
}

// ------------------------------------------------------------------------------------ HDR verdict

/// What reaches the display.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub text: String,
    pub tone: Tone,
    /// Pipeline chip text: "HDR10", "SDR", "scRGB", "HLG".
    pub chip: &'static str,
}

/// HDR kind of the source (`video-params`).
pub fn source_hdr(src: &dyn PropSource) -> Option<&'static str> {
    if src.at_str("video-params", "colormatrix") == Some("dolbyvision") {
        return Some("Dolby Vision");
    }
    match src.at_str("video-params", "gamma") {
        Some("pq") => Some("HDR10"),
        Some("hlg") => Some("HLG"),
        _ => None,
    }
}

/// The HDR output verdict ("HDR output verdict" in the spec). `None` before a video output.
pub fn hdr_verdict(src: &dyn PropSource, info: &RendererInfo, tr: Tr) -> Option<Verdict> {
    if !matches!(info.state, RenderState::Active) || src.node("video-params").is_none() {
        return None;
    }
    let source = source_hdr(src);
    let tonemap = src.option("tone-mapping").filter(|t| !t.is_empty()).unwrap_or_else(|| "auto".into());
    let from = |kind: &str| tr_args(tr, "StatsValueToneMappedFrom", &[kind, &tonemap]);
    if info.is_libmpv() {
        let gamma = src.at_str("video-target-params", "gamma").map(str::to_owned).or_else(|| src.option("target-trc"));
        let prim = src.at_str("video-target-params", "primaries").map(str::to_owned).or_else(|| src.option("target-prim"));
        if let Some(g @ ("pq" | "hlg")) = gamma.as_deref() {
            let key = if g == "pq" { "StatsValuePqWashedOut" } else { "StatsValueHlgWashedOut" };
            return Some(Verdict { text: tr(key), tone: Tone::Bad, chip: "SDR" });
        }
        let mut text = match source {
            Some(kind) => tr_args(tr, "StatsValueSdr8BitFrom", &[&from(kind)]),
            None => tr("StatsValueSdr8Bit"),
        };
        let mut tone = Tone::Normal;
        if matches!(prim.as_deref(), Some("bt.2020" | "dci-p3" | "display-p3" | "v-gamut" | "s-gamut" | "aces-ap0" | "aces-ap1")) {
            text = tr_args(tr, "StatsValueWithWarning", &[&text, &tr("StatsValueWideGamutSrgb")]);
            tone = Tone::Warn;
        }
        return Some(Verdict { text, tone, chip: "SDR" });
    }
    let target_gamma = src.at_str("video-target-params", "gamma");
    let target_prim = src.at_str("video-target-params", "primaries");
    let d3d = info.api == GraphicsApi::Direct3D11;
    let mut v = match target_gamma {
        Some("pq") => {
            let hint_mode = src.option("target-colorspace-hint-mode").unwrap_or_else(|| "target".into());
            let target_peak = src.at_f64("video-target-params", "max-luma");
            let source_peak = src.at_f64("video-params", "max-luma").or_else(|| src.at_f64("video-params", "max-cll"));
            let text = match source {
                Some("HLG") => tr("StatsValueHdr10FromHlg"),
                None => tr("StatsValueHdr10FromSdr"),
                _ if matches!(hint_mode.as_str(), "source" | "source-dynamic")
                    || matches!((target_peak, source_peak), (Some(t), Some(s)) if t >= s) =>
                {
                    tr("StatsValueHdr10Passthrough")
                }
                _ => match target_peak {
                    Some(p) => tr_args(tr, "StatsValueToneMappedToPeak", &[&format!("{}", p.round() as i64)]),
                    None => tr("StatsValueHdr10Output"),
                },
            };
            Verdict { text, tone: Tone::Normal, chip: "HDR10" }
        }
        Some("scrgb") => Verdict { text: tr("StatsValueScrgbOutput"), tone: Tone::Normal, chip: "scRGB" },
        Some("hlg") if !d3d => Verdict { text: tr("StatsValueHlgOutput"), tone: Tone::Normal, chip: "HLG" },
        Some("gamma2.2") if target_prim == Some("bt.2020") => {
            Verdict { text: tr("StatsValueWideGamutSdr"), tone: Tone::Normal, chip: "SDR" }
        }
        _ => {
            let text = match source {
                Some(kind) => tr_args(tr, "StatsValueSdrOutputFrom", &[&from(kind)]),
                None => tr("StatsValueSdrOutput"),
            };
            Verdict { text, tone: Tone::Normal, chip: "SDR" }
        }
    };
    // Cross-check with the swapchain (Direct3D 11 only).
    if d3d
        && let Some(cs) = info.swapchain_colorspace.as_deref()
    {
        let pq_target = target_gamma == Some("pq");
        if pq_target != cs.contains("G2084") {
            if src.option("target-colorspace-hint-strict").as_deref() == Some("no") {
                v.text = tr_args(tr, "StatsValueWithNote", &[&v.text, &tr("StatsValueHintNotStrict")]);
            } else {
                v.text = tr_args(tr, "StatsValueWithWarning", &[&v.text, &tr("StatsValueSwapchainNotSwitched")]);
                v.tone = Tone::Warn;
            }
        }
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::player::info::source::MapSource;
    use serde_json::json;

    fn en(key: &str) -> String {
        crate::text::english(key)
    }

    /// A window that OpenGL draws, with the context mpv has too.
    fn program() -> Program {
        Program { graphics: "OpenGL".into(), shares_opengl: true, ..Default::default() }
    }

    fn native() -> OutputStatus {
        OutputStatus { requested: OutputMode::Native, effective: OutputMode::Native, reason: None }
    }

    fn run(src: &MapSource, status: OutputStatus, sn: &SniffState, gl: Option<&GlInfo>) -> RendererInfo {
        detect(&DetectInput { src, status, sniff: sn, gl, card: None, has_file: true, ui: &program() })
    }

    fn d3d11_src() -> MapSource {
        MapSource::default()
            .with("current-vo", "gpu-next")
            .with("current-gpu-context", "d3d11")
            .with("vo-configured", mpv::Node::Flag(true))
            .with("options/gpu-api", "d3d11")
    }

    fn nvidia_gl() -> GlInfo {
        GlInfo {
            vendor: "NVIDIA Corporation".into(),
            renderer: "NVIDIA GeForce RTX 4080/PCIe/SSE2".into(),
            version: "4.6.0 NVIDIA 566.36".into(),
            glsl: "4.60 NVIDIA".into(),
            context: GlContextKind::Wgl,
            session: None,
        }
    }

    fn feed(st: &mut SniffState, lines: &[(&str, &str)]) {
        for (p, t) in lines {
            sniff_into(st, p, t);
        }
    }

    fn native_log() -> SniffState {
        let mut st = SniffState::default();
        feed(
            &mut st,
            &[
                ("vo/gpu-next/d3d11", "Using Direct3D 11 feature level 11_1"),
                ("vo/gpu-next/d3d11", "Using DXGI 1.2+"),
                ("vo/gpu-next/d3d11", "Using flip-model presentation"),
                (
                    "vo/gpu-next/d3d11",
                    "Queried output: \\\\.\\DISPLAY1, 3840x2160 @ 10 bits, colorspace: DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020",
                ),
                ("vo/gpu-next/d3d11", "Selected swapchain format DXGI_FORMAT_R10G10B10A2_UNORM (24)"),
                ("vo/gpu-next/d3d11", "Selected swapchain color space DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 (0)"),
                (
                    "vo/gpu-next/libplacebo",
                    "Direct3D 11 device properties:\n    Device Name: NVIDIA GeForce RTX 4080\n    Device ID: 10de:2704 (rev a1)\n    LUID: 0000000000012345\n    Driver version: 32.0.15.6094",
                ),
                ("vo/gpu-next/libplacebo", "Initial swap chain configuration: format: R10G10B10A2_UNORM, color space: RGB_FULL_G22_NONE_P709"),
            ],
        );
        st
    }

    #[test]
    fn sniffer_reads_every_pattern() {
        let mut st = native_log();
        assert_eq!(st.feature_level.as_deref(), Some("11_1"));
        assert_eq!(st.dxgi.as_deref(), Some("1.2+"));
        assert_eq!(st.present_model.as_deref(), Some("flip"));
        assert_eq!(st.adapter.as_deref(), Some("NVIDIA GeForce RTX 4080"));
        assert_eq!(st.device_id.as_deref(), Some("10de:2704 (rev a1)"));
        assert_eq!(st.luid, Some(0x12345));
        assert_eq!(st.driver.as_deref(), Some("32.0.15.6094"));
        let out = st.output_at_start.clone().unwrap();
        assert_eq!((out.name.as_str(), out.width, out.height, out.bits), ("\\\\.\\DISPLAY1", 3840, 2160, 10));
        assert!(out.hdr_on());
        assert_eq!(st.swapchain_format.as_deref(), Some("R10G10B10A2_UNORM"));
        assert_eq!(st.swapchain_colorspace.as_deref(), Some("RGB_FULL_G22_NONE_P709"));
        // Later states win: libplacebo's hint after mpv's own creation lines.
        feed(&mut st, &[("vo/gpu-next/libplacebo", "New swap chain configuration received from hint: format: R10G10B10A2_UNORM, color space: RGB_FULL_G2084_NONE_P2020")]);
        assert_eq!(st.swapchain_colorspace.as_deref(), Some("RGB_FULL_G2084_NONE_P2020"));
        assert!(st.hdr_hint_applied);
        feed(&mut st, &[("vo/gpu-next/libplacebo", "Attempting to reconfigure swap chain format: R8G8B8A8_UNORM -> R10G10B10A2_UNORM")]);
        assert_eq!(st.pending_format.as_deref(), Some("R8G8B8A8_UNORM -> R10G10B10A2_UNORM"));
        assert!(st.lines.iter().any(|l| l.contains("Device Name")));
    }

    #[test]
    fn real_capture_order_keeps_the_helper_lines() {
        let mut st = SniffState::default();
        feed(
            &mut st,
            &[
                ("vo/gpu-next/d3d11", "Using Direct3D 11 feature level 12_1"),
                ("vo/gpu-next/d3d11", "Device Name: NVIDIA GeForce RTX 5060 Laptop GPU"),
                ("vo/gpu-next/d3d11", "LUID: 000000000001b124"),
                ("vo/gpu-next/d3d11", "Queried output: \\\\.\\DISPLAY6, 1920x1080 @ 8 bits, colorspace: RGB_FULL_G22_NONE_P709 (0)"),
                ("vo/gpu-next/d3d11", "Selected swapchain format R8G8B8A8_UNORM (28), attempting to utilize it."),
                ("vo/gpu-next/libplacebo", "Using Direct3D 11 feature level 12_1"),
                ("vo/gpu-next/libplacebo", "Direct3D 11 device properties:"),
                ("vo/gpu-next/libplacebo", "    Device Name: NVIDIA GeForce RTX 5060 Laptop GPU"),
                ("vo/gpu-next/libplacebo", "    LUID: 000000000001b124"),
                ("vo/gpu-next/libplacebo", "    Driver version: 32.0.15.9595"),
                ("vo/gpu-next/libplacebo", "Initial swap chain configuration: format: R10G10B10A2_UNORM, color space: RGB_FULL_G22_NONE_P709."),
            ],
        );
        let out = st.output_at_start.clone().unwrap();
        assert_eq!(out.colorspace, "RGB_FULL_G22_NONE_P709");
        assert_eq!(out.bits, 8);
        assert_eq!(st.feature_level.as_deref(), Some("12_1"));
        assert_eq!(st.driver.as_deref(), Some("32.0.15.9595"));
        assert_eq!(st.swapchain_colorspace.as_deref(), Some("RGB_FULL_G22_NONE_P709"));
        assert_eq!(format::dxgi_colorspace_friendly(st.swapchain_colorspace.as_deref().unwrap()), Some("sRGB (SDR)"));
    }

    /// mpv's helper lines then libplacebo's block, as a real capture logs one VO initialisation.
    fn vo_init(st: &mut SniffState, display: &str, driver: &str) {
        feed(
            st,
            &[
                ("vo/gpu-next/d3d11", "Using Direct3D 11 feature level 12_1"),
                ("vo/gpu-next/d3d11", "Using DXGI 1.2+"),
                ("vo/gpu-next/d3d11", "Using flip-model presentation"),
                ("vo/gpu-next/d3d11", &format!("Queried output: {display}, 1920x1080 @ 8 bits, colorspace: RGB_FULL_G22_NONE_P709 (0)")),
                ("vo/gpu-next/d3d11", "Selected swapchain format R8G8B8A8_UNORM (28), attempting to utilize it."),
                ("vo/gpu-next/libplacebo", "Using Direct3D 11 feature level 12_1"),
                ("vo/gpu-next/libplacebo", "Direct3D 11 device properties:"),
                ("vo/gpu-next/libplacebo", "    Device Name: NVIDIA GeForce RTX 5060 Laptop GPU"),
                ("vo/gpu-next/libplacebo", "    Device ID: 10de:2d59 (rev a1)"),
                ("vo/gpu-next/libplacebo", "    LUID: 000000000001b124"),
                ("vo/gpu-next/libplacebo", &format!("    Driver version: {driver}")),
                ("vo/gpu-next/libplacebo", "Initial swap chain configuration: format: R10G10B10A2_UNORM, color space: RGB_FULL_G22_NONE_P709."),
                ("cplayer", "VO: [gpu-next] 1920x1080 yuv420p"),
            ],
        );
    }

    #[test]
    fn a_second_vo_init_keeps_the_new_helper_lines() {
        let mut st = SniffState::default();
        vo_init(&mut st, "\\\\.\\DISPLAY6", "32.0.15.9595");
        let first_lines = st.lines.len();
        // Filler from the first file (hint lines repeat) up to the cap.
        for _ in 0..60 {
            feed(&mut st, &[("vo/gpu-next/libplacebo", "New swap chain configuration received from hint: format: R10G10B10A2_UNORM, color space: RGB_FULL_G22_NONE_P709")]);
        }
        assert_eq!(st.lines.len(), MAX_LINES);
        // The second file of the session: a new VO, its helper lines come before libplacebo's block.
        vo_init(&mut st, "\\\\.\\DISPLAY2", "32.0.15.9600");
        assert_eq!(st.feature_level.as_deref(), Some("12_1"));
        assert_eq!(st.dxgi.as_deref(), Some("1.2+"));
        assert_eq!(st.present_model.as_deref(), Some("flip"));
        assert_eq!(st.driver.as_deref(), Some("32.0.15.9600"));
        let out = st.output_at_start.clone().expect("output at video start survives the device block");
        assert!(out.name.ends_with("DISPLAY2"), "{}", out.name);
        assert_eq!(st.swapchain_format.as_deref(), Some("R10G10B10A2_UNORM"));
        // The log restarted with the new VO: its lines, all of them, and none of the old ones.
        assert_eq!(st.lines.len(), first_lines);
        assert!(st.lines.iter().any(|l| l.contains("DISPLAY2")));
        assert!(!st.lines.iter().any(|l| l.contains("DISPLAY6")));
        assert!(st.lines.iter().any(|l| l.contains("Initial swap chain configuration")));
        let info = run(&d3d11_src(), native(), &st, None);
        assert_eq!(info.feature_level.as_deref(), Some("12_1"));
        assert!(info.output_at_start.is_some());
    }

    #[test]
    fn sdr_hint_does_not_count_as_hdr() {
        let mut st = SniffState::default();
        feed(&mut st, &[("vo/gpu-next/libplacebo", "New swap chain configuration received from hint: format: R8G8B8A8_UNORM, color space: RGB_FULL_G22_NONE_P709")]);
        assert!(!st.hdr_hint_applied);
    }

    #[test]
    fn decoder_device_lines_are_ignored() {
        let mut st = SniffState::default();
        feed(&mut st, &[("vd", "Using Direct3D 11 feature level 11_0"), ("ffmpeg/video", "Device Name: Some decoder device")]);
        assert_eq!(st.feature_level, None);
        assert_eq!(st.adapter, None);
    }

    #[test]
    fn gl_lines_only_from_the_render_context() {
        let mut st = SniffState::default();
        feed(
            &mut st,
            &[
                ("vo/gpu-next/opengl", "GL_VERSION='4.6.0 wrong'"),
                ("libmpv_render", "GL_VERSION='4.6.0 NVIDIA 566.36'"),
                ("libmpv_render", "GL_VENDOR='NVIDIA Corporation'"),
                ("libmpv_render", "GL_RENDERER='NVIDIA GeForce RTX 4080/PCIe/SSE2'"),
                ("libmpv_render", "GL_SHADING_LANGUAGE_VERSION='4.60 NVIDIA'"),
                ("libmpv_render", "Using the gpu-next renderer."),
            ],
        );
        assert_eq!(st.gl_version.as_deref(), Some("4.6.0 NVIDIA 566.36"));
        assert_eq!(st.gl_vendor.as_deref(), Some("NVIDIA Corporation"));
        assert_eq!(st.renderer.as_deref(), Some("gpu-next"));
        // The fallback context's renderer is not used while gpu-next runs natively.
        let info = run(&d3d11_src(), native(), &st, None);
        assert_eq!(info.renderer, None);
    }

    #[test]
    fn other_lines_are_not_kept() {
        let mut st = SniffState::default();
        feed(&mut st, &[("cplayer", "Starting playback..."), ("demux", "Opening x"), ("vo/gpu-next", "Shader compiled")]);
        assert!(st.lines.is_empty());
    }

    #[test]
    fn a_new_device_block_resets_and_lines_are_capped() {
        let mut st = native_log();
        feed(&mut st, &[("vo/gpu-next/libplacebo", "Direct3D 11 device properties:\n    Device Name: Microsoft Basic Render Driver\n    Device ID: 1414:008c (rev 00)")]);
        assert_eq!(st.adapter.as_deref(), Some("Microsoft Basic Render Driver"));
        assert_eq!(st.feature_level, None);
        assert_eq!(st.driver, None);
        for _ in 0..100 {
            feed(&mut st, &[("vo/gpu-next/d3d11", "Using DXGI 1.2+")]);
        }
        assert_eq!(st.lines.len(), MAX_LINES);
    }

    #[test]
    fn native_d3d11_compact_line() {
        let st = native_log();
        let info = run(&d3d11_src(), native(), &st, Some(&nvidia_gl()));
        assert_eq!(info.api, GraphicsApi::Direct3D11);
        assert_eq!(info.adapter, Some(Sourced::Log("NVIDIA GeForce RTX 4080".into())));
        assert_eq!(compact_line(&info, &en), ("Video D3D11 (gpu-next, native) · UI OpenGL".to_string(), Tone::Normal));
        assert_eq!(api_long(&info), "Direct3D 11");
    }

    #[test]
    fn embedded_gl_and_fallback() {
        let src = MapSource::default().with("current-vo", "libmpv").with("vo-configured", mpv::Node::Flag(true)).with("options/gpu-api", "d3d11");
        let mut st = SniffState::default();
        feed(&mut st, &[("libmpv_render", "Using the gpu-next renderer.")]);
        let embedded = OutputStatus { requested: OutputMode::Embedded, effective: OutputMode::Embedded, reason: None };
        let info = run(&src, embedded, &st, Some(&nvidia_gl()));
        assert_eq!(info.api, GraphicsApi::OpenGl { ctx: GlCtx::Wgl });
        assert_eq!(compact_line(&info, &en).0, "OpenGL 4.6 (WGL) · libmpv (gpu-next) · embedded · same context as UI");
        assert_eq!(api_long(&info), "OpenGL 4.6 (WGL)");
        // Native requested, mpv fell back to the render API: the option still says d3d11.
        let fell = OutputStatus { requested: OutputMode::Native, effective: OutputMode::Embedded, reason: Some("no alpha".into()) };
        let info = run(&src, fell, &st, Some(&nvidia_gl()));
        assert_eq!(info.api, GraphicsApi::OpenGl { ctx: GlCtx::Wgl });
        let (line, tone) = compact_line(&info, &en);
        assert!(line.starts_with("OpenGL 4.6 (WGL) · libmpv"), "{line}");
        assert!(line.ends_with("— fell back from Direct3D 11"), "{line}");
        assert_eq!(tone, Tone::Warn);
        // Before the effective mode changes, current-vo = libmpv alone shows the fallback.
        let info = run(&src, native(), &st, Some(&nvidia_gl()));
        assert!(info.fell_back());
        assert!(!format!("{:?}", info.api).contains("Direct3D"));
    }

    #[test]
    fn the_gpu_api_option_never_decides() {
        // Context not read yet: "requested d3d11 (starting)", never a bare API name.
        let src = MapSource::default().with("current-vo", "gpu-next").with("options/gpu-api", "d3d11");
        let info = run(&src, native(), &SniffState::default(), None);
        assert_eq!(info.api, GraphicsApi::None);
        assert_eq!(compact_line(&info, &en).0, "requested d3d11 (starting)");
        // Loading with nothing yet.
        let src = MapSource::default().with("options/gpu-api", "d3d11");
        let info = run(&src, native(), &SniffState::default(), None);
        assert_eq!(compact_line(&info, &en).0, "requested d3d11 (starting)");
        // Not started.
        let info = detect(&DetectInput {
            src: &MapSource::default(),
            status: native(),
            sniff: &SniffState::default(),
            gl: None,
            card: None,
            has_file: false,
            ui: &program(),
        });
        assert_eq!(info.state, RenderState::NotStarted);
    }

    #[test]
    fn audio_only() {
        let src = MapSource::default()
            .node("track-list", json!([{"id": 1, "type": "audio", "selected": true}]))
            .with("time-pos", 3.0);
        let info = run(&src, native(), &SniffState::default(), None);
        assert_eq!(info.state, RenderState::AudioOnly);
        assert_eq!(compact_line(&info, &en).0, "No video output (audio only)");
    }

    #[test]
    fn angle_vulkan_and_linux_contexts() {
        let gles = GlInfo { version: "OpenGL ES 3.0.0 (ANGLE 2.1.0)".into(), renderer: "ANGLE (NVIDIA, Direct3D11)".into(), ..nvidia_gl() };
        let src = MapSource::default().with("current-vo", "libmpv");
        let info = run(&src, OutputStatus::default(), &SniffState::default(), Some(&gles));
        assert_eq!(info.api, GraphicsApi::OpenGlEs { angle: true });
        assert_eq!(api_long(&info), "OpenGL ES 3.0 via ANGLE");
        let vk = MapSource::default().with("current-vo", "gpu-next").with("current-gpu-context", "winvk");
        let info = run(&vk, native(), &SniffState::default(), None);
        assert_eq!(info.api, GraphicsApi::Vulkan);
        assert!(compact_line(&info, &en).0.starts_with("Video Vulkan (gpu-next, native)"));
        let egl = GlInfo { context: GlContextKind::Egl, session: Some(LinuxSession::Wayland), version: "OpenGL ES 3.2 Mesa 24.0".into(), ..nvidia_gl() };
        let info = run(&src, OutputStatus::default(), &SniffState::default(), Some(&egl));
        assert_eq!(info.api, GraphicsApi::OpenGlEs { angle: false });
        let glx = GlInfo { context: GlContextKind::Glx, session: Some(LinuxSession::XWayland), version: "4.6 (Core Profile) Mesa 24.2".into(), ..nvidia_gl() };
        let info = run(&src, OutputStatus::default(), &SniffState::default(), Some(&glx));
        assert_eq!(api_long(&info), "OpenGL 4.6 (GLX, XWayland)");
        // Context kind unknown (Linux): a VA-API or DRM PRIME interop implies EGL.
        if !cfg!(windows) {
            let unknown = GlInfo { context: GlContextKind::Unknown, session: None, version: "4.6 (Core Profile) Mesa 24.2".into(), ..nvidia_gl() };
            let vaapi = MapSource::default().with("current-vo", "libmpv").with("hwdec-interop", "vaapi");
            assert_eq!(run(&vaapi, OutputStatus::default(), &SniffState::default(), Some(&unknown)).api, GraphicsApi::OpenGl { ctx: GlCtx::Egl });
            assert_eq!(run(&src, OutputStatus::default(), &SniffState::default(), Some(&unknown)).api, GraphicsApi::OpenGl { ctx: GlCtx::Unknown });
        }
        for (ctx, want) in [("x11egl", GlCtx::Egl), ("x11", GlCtx::Glx), ("win", GlCtx::Wgl), ("dxinterop", GlCtx::WglDx9)] {
            let s = MapSource::default().with("current-vo", "gpu").with("current-gpu-context", ctx);
            assert_eq!(run(&s, native(), &SniffState::default(), None).api, GraphicsApi::OpenGl { ctx: want });
        }
    }

    #[test]
    fn warp_is_a_software_adapter() {
        let mut st = SniffState::default();
        feed(&mut st, &[("vo/gpu-next/libplacebo", "Direct3D 11 device properties:\n    Device Name: Microsoft Basic Render Driver\n    Device ID: 1414:008c (rev 00)")]);
        let info = run(&d3d11_src(), native(), &st, None);
        assert!(info.software_adapter);
        assert_eq!(compact_line(&info, &en).1, Tone::Bad);
    }

    #[test]
    fn missing_device_block_uses_dxgi() {
        let dx = Card { adapter: Some("AMD Radeon".into()), driver: Some("31.0.1".into()), ..Default::default() };
        let info = detect(&DetectInput {
            src: &d3d11_src(),
            status: native(),
            sniff: &SniffState::default(),
            gl: None,
            card: Some(&dx),
            has_file: true,
            ui: &program(),
        });
        assert_eq!(info.adapter, Some(Sourced::System("AMD Radeon".into())));
        assert!(info.adapter.as_ref().unwrap().is_from_system());
    }

    fn hdr_src() -> MapSource {
        d3d11_src()
            .node("video-params", json!({"gamma": "pq", "primaries": "bt.2020", "max-luma": 1000.0, "max-cll": 1000.0}))
            .node("video-target-params", json!({"gamma": "pq", "primaries": "bt.2020", "max-luma": 800.0}))
            .with("options/tone-mapping", "bt.2446a")
    }

    fn verdict(src: &MapSource, st: &SniffState) -> Verdict {
        let info = run(src, native(), st, None);
        hdr_verdict(src, &info, &en).unwrap()
    }

    fn hdr_swapchain() -> SniffState {
        let mut st = SniffState::default();
        feed(&mut st, &[("vo/gpu-next/libplacebo", "New swap chain configuration received from hint: format: R10G10B10A2_UNORM, color space: RGB_FULL_G2084_NONE_P2020")]);
        st
    }

    #[test]
    fn hdr_verdicts_native() {
        let st = hdr_swapchain();
        let v = verdict(&hdr_src(), &st);
        assert_eq!(v.text, "HDR10, tone-mapped to 800 cd/m² (display peak)");
        assert_eq!(v.chip, "HDR10");
        let v = verdict(&hdr_src().with("options/target-colorspace-hint-mode", "source"), &st);
        assert_eq!(v.text, "HDR10 passthrough");
        let v = verdict(&hdr_src().node("video-target-params", json!({"gamma": "pq", "max-luma": 1000.0})), &st);
        assert_eq!(v.text, "HDR10 passthrough");
        let hlg = hdr_src().node("video-params", json!({"gamma": "hlg", "primaries": "bt.2020"}));
        assert_eq!(verdict(&hlg, &st).text, "HDR10 output (from HLG)");
        let wide = d3d11_src()
            .node("video-params", json!({"gamma": "bt.1886", "primaries": "bt.2020"}))
            .node("video-target-params", json!({"gamma": "gamma2.2", "primaries": "bt.2020"}));
        assert_eq!(verdict(&wide, &SniffState::default()).text, "Wide-gamut SDR (BT.2020, gamma 2.2)");
        let scrgb = d3d11_src()
            .node("video-params", json!({"gamma": "pq"}))
            .node("video-target-params", json!({"gamma": "scrgb", "primaries": "bt.709"}));
        assert_eq!(verdict(&scrgb, &SniffState::default()).chip, "scRGB");
        let sdr = d3d11_src()
            .node("video-params", json!({"gamma": "pq"}))
            .node("video-target-params", json!({"gamma": "srgb", "primaries": "bt.709"}))
            .with("options/tone-mapping", "bt.2446a");
        assert_eq!(verdict(&sdr, &SniffState::default()).text, "SDR output (tone-mapped from HDR10 with bt.2446a)");
    }

    #[test]
    fn verdict_swapchain_mismatch() {
        let mut sdr_chain = SniffState::default();
        feed(&mut sdr_chain, &[("vo/gpu-next/d3d11", "Selected swapchain color space DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 (0)")]);
        let v = verdict(&hdr_src(), &sdr_chain);
        assert_eq!(v.tone, Tone::Warn);
        assert!(v.text.ends_with("swapchain not switched"), "{}", v.text);
        let v = verdict(&hdr_src().with("options/target-colorspace-hint-strict", Node::Flag(false)), &sdr_chain);
        assert_eq!(v.tone, Tone::Normal);
        assert!(v.text.ends_with("(hint not strict)"), "{}", v.text);
    }

    use mpv::Node;

    #[test]
    fn embedded_verdicts() {
        let base = MapSource::default().with("current-vo", "libmpv").node("video-params", json!({"gamma": "pq"}));
        let embedded = OutputStatus::default();
        let info = run(&base, embedded.clone(), &SniffState::default(), Some(&nvidia_gl()));
        let v = hdr_verdict(&base, &info, &en).unwrap();
        assert!(v.text.starts_with("SDR output 8-bit (tone-mapped from HDR10"), "{}", v.text);
        let pq = base.clone().with("options/target-trc", "pq");
        let v = hdr_verdict(&pq, &info, &en).unwrap();
        assert_eq!(v.tone, Tone::Bad);
        assert_eq!(v.text, "PQ signal in an SDR 8-bit framebuffer (washed out)");
        let wide = base.with("options/target-prim", "bt.2020");
        assert_eq!(hdr_verdict(&wide, &info, &en).unwrap().tone, Tone::Warn);
    }

    /// Feed a fixture log (`crates/app/tests/fixtures/mpv-logs`): one message per "[prefix] text"
    /// line; indented lines continue the message above; `#` lines are comments.
    fn feed_log(st: &mut SniffState, log: &str) {
        let mut msg: Option<(String, String)> = None;
        let flush = |st: &mut SniffState, m: Option<(String, String)>| {
            if let Some((p, t)) = m {
                sniff_into(st, &p, &t);
            }
        };
        for line in log.lines() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            if line.starts_with(' ') {
                if let Some((_, t)) = msg.as_mut() {
                    t.push('\n');
                    t.push_str(line);
                }
                continue;
            }
            flush(st, msg.take());
            let (prefix, text) = line.strip_prefix('[').and_then(|l| l.split_once("] ")).expect("[prefix] text");
            msg = Some((prefix.to_string(), text.to_string()));
        }
        flush(st, msg.take());
    }

    fn fixture(name: &str) -> SniffState {
        let text = match name {
            "native-d3d11-sdr" => include_str!("logs/native-d3d11-sdr.txt"),
            "native-d3d11-second-file" => include_str!("logs/native-d3d11-second-file.txt"),
            "native-d3d11-hdr10-hint" => include_str!("logs/native-d3d11-hdr10-hint.txt"),
            "embedded-gl-nvidia" => include_str!("logs/embedded-gl-nvidia.txt"),
            "decoder-d3d11va-copy" => include_str!("logs/decoder-d3d11va-copy.txt"),
            "warp-software" => include_str!("logs/warp-software.txt"),
            _ => panic!("no fixture {name}"),
        };
        let mut st = SniffState::default();
        feed_log(&mut st, text);
        st
    }

    #[test]
    fn fixture_native_sdr() {
        let st = fixture("native-d3d11-sdr");
        let info = run(&d3d11_src(), native(), &st, None);
        assert_eq!(info.api, GraphicsApi::Direct3D11);
        assert_eq!(info.feature_level.as_deref(), Some("12_1"));
        assert_eq!(info.dxgi.as_deref(), Some("1.2+"));
        assert_eq!(info.present_model.as_deref(), Some("flip"));
        assert_eq!(info.adapter, Some(Sourced::Log("NVIDIA GeForce RTX 5060 Laptop GPU".into())));
        assert_eq!(info.driver, Some(Sourced::Log("32.0.15.9595".into())));
        assert_eq!(info.swapchain_format.as_deref(), Some("R10G10B10A2_UNORM"));
        assert!(!info.output_at_start.as_ref().unwrap().hdr_on());
        assert!(!info.hdr_hint_applied);
        assert_eq!(st.vo_line.as_deref(), Some("VO: [gpu-next] 1280x720 d3d11[nv12]"));
        assert_eq!(st.hwdec_line.as_deref(), Some("Using hardware decoding (d3d11va)."));
        assert_eq!(compact_line(&info, &en).0, "Video D3D11 (gpu-next, native) · UI OpenGL");
        // "Starting playback..." is not a renderer line.
        assert!(st.lines.iter().all(|l| !l.contains("Starting playback")));
    }

    #[test]
    fn fixture_second_file_describes_the_new_device() {
        let one = fixture("native-d3d11-sdr");
        let st = fixture("native-d3d11-second-file");
        assert_eq!(st.feature_level.as_deref(), Some("12_1"));
        assert_eq!(st.dxgi.as_deref(), Some("1.2+"));
        assert_eq!(st.driver.as_deref(), Some("32.0.15.9600"));
        let out = st.output_at_start.clone().unwrap();
        assert!(out.name.ends_with("DISPLAY2"));
        assert_eq!((out.width, out.height, out.bits), (3840, 2160, 10));
        // Only the second VO's lines, all of them (as many as for one VO).
        assert_eq!(st.lines.len(), one.lines.len(), "{:#?}", st.lines);
        assert!(st.lines.iter().any(|l| l.contains("Initial swap chain configuration")));
        assert!(!st.lines.iter().any(|l| l.contains("DISPLAY6")));
    }

    #[test]
    fn fixture_hdr10_hint_switches_the_swapchain() {
        let st = fixture("native-d3d11-hdr10-hint");
        assert!(st.hdr_hint_applied);
        assert_eq!(st.swapchain_colorspace.as_deref(), Some("RGB_FULL_G2084_NONE_P2020"));
        assert!(st.output_at_start.as_ref().unwrap().hdr_on());
        let v = verdict(&hdr_src(), &st);
        assert_eq!(v.text, "HDR10, tone-mapped to 800 cd/m² (display peak)");
        assert_eq!(v.tone, Tone::Normal);
    }

    #[test]
    fn fixture_embedded_and_decoder_and_warp() {
        let st = fixture("embedded-gl-nvidia");
        assert_eq!(st.renderer.as_deref(), Some("gpu-next"));
        let src = MapSource::default().with("current-vo", "libmpv").with("vo-configured", mpv::Node::Flag(true));
        let embedded = OutputStatus::default();
        let info = run(&src, embedded, &st, None);
        // (Nobody said what made the context.)
        assert_eq!(info.api, GraphicsApi::OpenGl { ctx: if cfg!(windows) { GlCtx::Wgl } else { GlCtx::Unknown } });
        assert_eq!(info.gl.as_ref().map(|g| g.vendor.as_str()), Some("NVIDIA Corporation"));
        assert!(api_long(&info).starts_with("OpenGL 4.6"));
        let st = fixture("decoder-d3d11va-copy");
        assert_eq!(st.feature_level, None);
        assert_eq!(st.adapter, None);
        assert_eq!(st.hwdec_line.as_deref(), Some("Using hardware decoding (d3d11va-copy)."));
        let st = fixture("warp-software");
        let info = run(&d3d11_src(), native(), &st, None);
        assert!(info.software_adapter);
        assert_eq!(compact_line(&info, &en).1, Tone::Bad);
        // No device block and no DXGI answer: the headline says so instead of guessing.
        let info = run(&d3d11_src(), native(), &SniffState::default(), None);
        assert_eq!(info.adapter, None);
    }
}
