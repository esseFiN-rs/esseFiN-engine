//! Safe wrapper over libmpv.
//!
//! * [`Mpv`] is a thread-safe handle (libmpv's client API is thread-safe).
//! * [`Event`] values are fully owned copies of libmpv events.
//! * [`RenderContext`] wraps the OpenGL render API; it must be used on the
//!   thread that owns the GL context.

pub mod ffi;
mod node;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::sync::Arc;

pub use node::Node;

#[derive(Debug, thiserror::Error, Clone)]
pub enum Error {
    #[error("{0}")]
    Load(String),
    #[error("mpv error {code} ({msg}) in {context}")]
    Mpv { code: i32, msg: String, context: String },
    #[error("string contains NUL byte")]
    Nul,
    #[error("unexpected property format")]
    Format,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

fn cstr(s: &str) -> Result<CString> {
    CString::new(s).map_err(|_| Error::Nul)
}

fn command_name(args: &Node) -> &str {
    args.as_array().and_then(|a| a.first()).or_else(|| args.get("name")).and_then(Node::as_str).unwrap_or_default()
}

/// `context` names what was asked for, not with what: an address or a header may have the sign-in
/// in it, and errors end in the log.
fn check(code: c_int, context: impl FnOnce() -> String) -> Result<()> {
    if code >= 0 {
        return Ok(());
    }
    let msg = ffi::api()
        .ok()
        .map(|api| unsafe { CStr::from_ptr((api.mpv_error_string)(code)) }.to_string_lossy().into_owned())
        .unwrap_or_default();
    Err(Error::Mpv { code, msg, context: context() })
}

/// Why a file stopped playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndFileReason {
    Eof,
    Stop,
    Quit,
    Error(i32),
    Redirect,
    Unknown(i32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Shutdown,
    LogMessage { prefix: String, level: String, text: String },
    GetPropertyReply { reply: u64, error: i32, name: String, value: Node },
    SetPropertyReply { reply: u64, error: i32 },
    CommandReply { reply: u64, error: i32, result: Node },
    StartFile { playlist_entry_id: i64 },
    EndFile { reason: EndFileReason, playlist_entry_id: i64 },
    FileLoaded,
    Idle,
    ClientMessage(Vec<String>),
    VideoReconfig,
    AudioReconfig,
    Seek,
    PlaybackRestart,
    PropertyChange { reply: u64, name: String, value: Node },
    QueueOverflow,
    Hook { reply: u64, name: String, id: u64 },
    Other(i32),
}

struct Inner {
    handle: *mut ffi::mpv_handle,
    api: &'static ffi::Api,
}

// libmpv's client API is fully thread-safe.
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

impl Drop for Inner {
    fn drop(&mut self) {
        unsafe { (self.api.mpv_terminate_destroy)(self.handle) }
    }
}

/// A handle to an mpv core. Cheap to clone.
#[derive(Clone)]
pub struct Mpv {
    inner: Arc<Inner>,
}

impl Mpv {
    /// Create an uninitialized mpv instance. Set options, then call [`Mpv::initialize`].
    pub fn create() -> Result<Self> {
        let api = ffi::api()?;
        let handle = unsafe { (api.mpv_create)() };
        if handle.is_null() {
            return Err(Error::Load("mpv_create returned NULL".into()));
        }
        Ok(Mpv { inner: Arc::new(Inner { handle, api }) })
    }

    pub fn client_api_version() -> Result<(u32, u32)> {
        let v = unsafe { (ffi::api()?.mpv_client_api_version)() };
        Ok(((v >> 16) as u32, (v & 0xffff) as u32))
    }

    fn h(&self) -> *mut ffi::mpv_handle {
        self.inner.handle
    }
    fn api(&self) -> &'static ffi::Api {
        self.inner.api
    }

    pub fn initialize(&self) -> Result<()> {
        check(unsafe { (self.api().mpv_initialize)(self.h()) }, || "initialize".into())
    }

    pub fn set_option(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (cstr(name)?, cstr(value)?);
        check(unsafe { (self.api().mpv_set_option_string)(self.h(), n.as_ptr(), v.as_ptr()) }, || {
            format!("set_option {name}")
        })
    }

    pub fn load_config_file(&self, path: &str) -> Result<()> {
        let p = cstr(path)?;
        check(unsafe { (self.api().mpv_load_config_file)(self.h(), p.as_ptr()) }, || {
            format!("load_config_file {path}")
        })
    }

    /// Run a command given as a list of string arguments.
    pub fn command<S: AsRef<str>>(&self, args: &[S]) -> Result<()> {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a.as_ref())).collect::<Result<_>>()?;
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        check(unsafe { (self.api().mpv_command)(self.h(), ptrs.as_mut_ptr()) }, || {
            format!("command {}", args.first().map_or("", |a| a.as_ref()))
        })
    }

    /// Run a command asynchronously; the result arrives as [`Event::CommandReply`].
    pub fn command_async<S: AsRef<str>>(&self, reply: u64, args: &[S]) -> Result<()> {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a.as_ref())).collect::<Result<_>>()?;
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        check(unsafe { (self.api().mpv_command_async)(self.h(), reply, ptrs.as_mut_ptr()) }, || {
            "command_async".into()
        })
    }

    /// Run a command given as a node (array or map) and return its result.
    pub fn command_node(&self, args: &Node) -> Result<Node> {
        let mut holder = node::NodeHolder::new(args)?;
        let mut result = node::zeroed();
        check(
            unsafe { (self.api().mpv_command_node)(self.h(), holder.as_mut_ptr(), &mut result) },
            || format!("command_node {}", command_name(args)),
        )?;
        let out = unsafe { Node::from_raw(&result) };
        unsafe { (self.api().mpv_free_node_contents)(&mut result) };
        Ok(out)
    }

    pub fn set_property<V: Into<Node>>(&self, name: &str, value: V) -> Result<()> {
        let value = value.into();
        let n = cstr(name)?;
        let mut holder = node::NodeHolder::new(&value)?;
        check(
            unsafe {
                (self.api().mpv_set_property)(
                    self.h(),
                    n.as_ptr(),
                    ffi::MPV_FORMAT_NODE,
                    holder.as_mut_ptr() as *mut c_void,
                )
            },
            || format!("set_property {name}"),
        )
    }

    pub fn set_property_string(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (cstr(name)?, cstr(value)?);
        check(unsafe { (self.api().mpv_set_property_string)(self.h(), n.as_ptr(), v.as_ptr()) }, || {
            format!("set_property_string {name}")
        })
    }

    pub fn get_property(&self, name: &str) -> Result<Node> {
        let n = cstr(name)?;
        let mut raw = node::zeroed();
        check(
            unsafe {
                (self.api().mpv_get_property)(
                    self.h(),
                    n.as_ptr(),
                    ffi::MPV_FORMAT_NODE,
                    &mut raw as *mut _ as *mut c_void,
                )
            },
            || format!("get_property {name}"),
        )?;
        let out = unsafe { Node::from_raw(&raw) };
        unsafe { (self.api().mpv_free_node_contents)(&mut raw) };
        Ok(out)
    }

    pub fn get_string(&self, name: &str) -> Result<String> {
        let n = cstr(name)?;
        let p = unsafe { (self.api().mpv_get_property_string)(self.h(), n.as_ptr()) };
        if p.is_null() {
            return Err(Error::Mpv { code: -10, msg: "property unavailable".into(), context: name.into() });
        }
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { (self.api().mpv_free)(p as *mut c_void) };
        Ok(s)
    }

    pub fn get_f64(&self, name: &str) -> Result<f64> {
        self.get_property(name)?.as_f64().ok_or(Error::Format)
    }
    pub fn get_i64(&self, name: &str) -> Result<i64> {
        self.get_property(name)?.as_i64().ok_or(Error::Format)
    }
    pub fn get_bool(&self, name: &str) -> Result<bool> {
        self.get_property(name)?.as_bool().ok_or(Error::Format)
    }

    /// Read a property without blocking: the value (as a node) arrives later as
    /// [`Event::GetPropertyReply`] with the given `reply` id (`error` < 0 when it failed).
    pub fn get_property_async(&self, reply: u64, name: &str) -> Result<()> {
        let n = cstr(name)?;
        check(
            unsafe { (self.api().mpv_get_property_async)(self.h(), reply, n.as_ptr(), ffi::MPV_FORMAT_NODE) },
            || format!("get_property_async {name}"),
        )
    }

    /// Observe a property; changes arrive as [`Event::PropertyChange`] with the given `reply` id.
    pub fn observe_property(&self, reply: u64, name: &str) -> Result<()> {
        let n = cstr(name)?;
        check(
            unsafe { (self.api().mpv_observe_property)(self.h(), reply, n.as_ptr(), ffi::MPV_FORMAT_NODE) },
            || format!("observe_property {name}"),
        )
    }

    pub fn unobserve_property(&self, reply: u64) -> Result<()> {
        check(unsafe { (self.api().mpv_unobserve_property)(self.h(), reply) }, || "unobserve".into())
    }

    pub fn request_log_messages(&self, level: &str) -> Result<()> {
        let l = cstr(level)?;
        check(unsafe { (self.api().mpv_request_log_messages)(self.h(), l.as_ptr()) }, || {
            "request_log_messages".into()
        })
    }

    pub fn hook_add(&self, reply: u64, name: &str, priority: i32) -> Result<()> {
        let n = cstr(name)?;
        check(unsafe { (self.api().mpv_hook_add)(self.h(), reply, n.as_ptr(), priority) }, || {
            format!("hook_add {name}")
        })
    }

    pub fn hook_continue(&self, id: u64) -> Result<()> {
        check(unsafe { (self.api().mpv_hook_continue)(self.h(), id) }, || "hook_continue".into())
    }

    /// Interrupt a blocking [`Mpv::wait_event`] call.
    pub fn wakeup(&self) {
        unsafe { (self.api().mpv_wakeup)(self.h()) }
    }

    /// Wait for the next event. `timeout` in seconds; `None` when it timed out.
    ///
    /// Only one thread may call this at a time.
    pub fn wait_event(&self, timeout: f64) -> Option<Event> {
        let ev = unsafe { &*(self.api().mpv_wait_event)(self.h(), timeout) };
        unsafe { convert_event(ev) }
    }

    /// Create the OpenGL renderer. `get_proc_address` resolves GL symbols for the
    /// current context. Must be called on the GL thread with the context current.
    pub fn create_render_context<F>(&self, get_proc_address: F, renderer: Option<&str>) -> Result<RenderContext>
    where
        F: Fn(&CStr) -> *const c_void + 'static,
    {
        RenderContext::new(self.clone(), Box::new(get_proc_address), renderer, WindowSystem::Unknown)
    }

    /// The same, with the connection to the window system: hardware decoding that hands its
    /// pictures over on the graphics card (VA-API) needs it.
    ///
    /// # Safety
    /// The pointer in `system` is one of the system it names, and lives as long as the result.
    pub unsafe fn create_render_context_on<F>(&self, get_proc_address: F, system: WindowSystem) -> Result<RenderContext>
    where
        F: Fn(&CStr) -> *const c_void + 'static,
    {
        RenderContext::new(self.clone(), Box::new(get_proc_address), None, system)
    }
}

unsafe fn str_of(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

unsafe fn convert_event(ev: &ffi::mpv_event) -> Option<Event> {
    use ffi::*;
    unsafe {
        Some(match ev.event_id {
            MPV_EVENT_NONE => return None,
            MPV_EVENT_SHUTDOWN => Event::Shutdown,
            MPV_EVENT_LOG_MESSAGE => {
                let m = &*(ev.data as *const mpv_event_log_message);
                Event::LogMessage { prefix: str_of(m.prefix), level: str_of(m.level), text: str_of(m.text) }
            }
            MPV_EVENT_GET_PROPERTY_REPLY => {
                let p = &*(ev.data as *const mpv_event_property);
                Event::GetPropertyReply {
                    reply: ev.reply_userdata,
                    error: ev.error,
                    name: str_of(p.name),
                    value: Node::from_property(p.format, p.data),
                }
            }
            MPV_EVENT_SET_PROPERTY_REPLY => Event::SetPropertyReply { reply: ev.reply_userdata, error: ev.error },
            MPV_EVENT_COMMAND_REPLY => {
                let result = if ev.data.is_null() {
                    Node::None
                } else {
                    Node::from_raw(&(*(ev.data as *const mpv_event_command)).result)
                };
                Event::CommandReply { reply: ev.reply_userdata, error: ev.error, result }
            }
            MPV_EVENT_START_FILE => {
                let s = &*(ev.data as *const mpv_event_start_file);
                Event::StartFile { playlist_entry_id: s.playlist_entry_id }
            }
            MPV_EVENT_END_FILE => {
                let e = &*(ev.data as *const mpv_event_end_file);
                let reason = match e.reason {
                    0 => EndFileReason::Eof,
                    2 => EndFileReason::Stop,
                    3 => EndFileReason::Quit,
                    4 => EndFileReason::Error(e.error),
                    5 => EndFileReason::Redirect,
                    r => EndFileReason::Unknown(r),
                };
                Event::EndFile { reason, playlist_entry_id: e.playlist_entry_id }
            }
            MPV_EVENT_FILE_LOADED => Event::FileLoaded,
            MPV_EVENT_IDLE => Event::Idle,
            MPV_EVENT_CLIENT_MESSAGE => {
                let m = &*(ev.data as *const mpv_event_client_message);
                let args = (0..m.num_args.max(0) as usize).map(|i| str_of(*m.args.add(i))).collect();
                Event::ClientMessage(args)
            }
            MPV_EVENT_VIDEO_RECONFIG => Event::VideoReconfig,
            MPV_EVENT_AUDIO_RECONFIG => Event::AudioReconfig,
            MPV_EVENT_SEEK => Event::Seek,
            MPV_EVENT_PLAYBACK_RESTART => Event::PlaybackRestart,
            MPV_EVENT_PROPERTY_CHANGE => {
                let p = &*(ev.data as *const mpv_event_property);
                Event::PropertyChange {
                    reply: ev.reply_userdata,
                    name: str_of(p.name),
                    value: Node::from_property(p.format, p.data),
                }
            }
            MPV_EVENT_QUEUE_OVERFLOW => Event::QueueOverflow,
            MPV_EVENT_HOOK => {
                let h = &*(ev.data as *const mpv_event_hook);
                Event::Hook { reply: ev.reply_userdata, name: str_of(h.name), id: h.id }
            }
            other => Event::Other(other),
        })
    }
}

type ProcAddr = Box<dyn Fn(&CStr) -> *const c_void>;
type UpdateCb = Box<dyn Fn() + Send + Sync>;

/// Where the OpenGL context comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowSystem {
    #[default]
    Unknown,
    /// `wl_display*`
    Wayland(*mut c_void),
    /// `Display*` of Xlib
    X11(*mut c_void),
}

/// OpenGL render context. Not `Send`: keep it on the GL thread.
pub struct RenderContext {
    ctx: *mut ffi::mpv_render_context,
    _proc: Box<ProcAddr>,
    update_cb: Option<Box<UpdateCb>>,
    mpv: Mpv,
}

unsafe extern "C" fn get_proc_trampoline(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    let f = unsafe { &*(ctx as *const ProcAddr) };
    f(unsafe { CStr::from_ptr(name) }) as *mut c_void
}

unsafe extern "C" fn update_trampoline(ctx: *mut c_void) {
    let f = unsafe { &*(ctx as *const UpdateCb) };
    f()
}

impl RenderContext {
    fn new(mpv: Mpv, proc_addr: ProcAddr, renderer: Option<&str>, system: WindowSystem) -> Result<Self> {
        let api = mpv.api();
        let mut proc_box: Box<ProcAddr> = Box::new(proc_addr);
        let mut init = ffi::mpv_opengl_init_params {
            get_proc_address: Some(get_proc_trampoline),
            get_proc_address_ctx: &mut *proc_box as *mut ProcAddr as *mut c_void,
        };
        let api_type = c"opengl";
        let mut advanced: c_int = 1;
        let renderer_c = renderer.map(cstr).transpose()?;
        let mut params = vec![
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_API_TYPE, data: api_type.as_ptr() as *mut c_void },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: &mut init as *mut _ as *mut c_void,
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_ADVANCED_CONTROL,
                data: &mut advanced as *mut _ as *mut c_void,
            },
        ];
        if let Some(r) = &renderer_c {
            params.push(ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_RENDERER, data: r.as_ptr() as *mut c_void });
        }
        match system {
            WindowSystem::Wayland(data) => params.push(ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_WL_DISPLAY, data }),
            WindowSystem::X11(data) => params.push(ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_X11_DISPLAY, data }),
            WindowSystem::Unknown => {}
        }
        params.push(ffi::mpv_render_param { type_: 0, data: ptr::null_mut() });
        let mut ctx = ptr::null_mut();
        check(unsafe { (api.mpv_render_context_create)(&mut ctx, mpv.h(), params.as_mut_ptr()) }, || {
            "render_context_create".into()
        })?;
        Ok(RenderContext { ctx, _proc: proc_box, update_cb: None, mpv })
    }

    /// Set a callback invoked (from an mpv thread) whenever a new frame should be drawn.
    /// The callback must not call any mpv API; it should just schedule a redraw.
    pub fn set_update_callback<F: Fn() + Send + Sync + 'static>(&mut self, f: F) {
        let api = self.mpv.api();
        let mut b: Box<UpdateCb> = Box::new(Box::new(f));
        unsafe {
            (api.mpv_render_context_set_update_callback)(
                self.ctx,
                Some(update_trampoline),
                &mut *b as *mut UpdateCb as *mut c_void,
            )
        };
        // Replacing drops the old callback only after mpv points at the new one.
        self.update_cb = Some(b);
    }

    /// Returns true if a new video frame is ready to render.
    pub fn update(&self) -> bool {
        unsafe { (self.mpv.api().mpv_render_context_update)(self.ctx) & ffi::MPV_RENDER_UPDATE_FRAME != 0 }
    }

    /// Render the current frame into `fbo` (0 = default framebuffer) of size `w`x`h`.
    pub fn render(&self, fbo: i32, w: i32, h: i32, flip_y: bool) -> Result<()> {
        let mut target = ffi::mpv_opengl_fbo { fbo, w, h, internal_format: 0 };
        let mut flip: c_int = flip_y as c_int;
        let mut block: c_int = 0;
        let mut params = [
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_OPENGL_FBO, data: &mut target as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_FLIP_Y, data: &mut flip as *mut _ as *mut c_void },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: &mut block as *mut _ as *mut c_void,
            },
            ffi::mpv_render_param { type_: 0, data: ptr::null_mut() },
        ];
        check(unsafe { (self.mpv.api().mpv_render_context_render)(self.ctx, params.as_mut_ptr()) }, || {
            "render".into()
        })
    }

    pub fn report_swap(&self) {
        unsafe { (self.mpv.api().mpv_render_context_report_swap)(self.ctx) }
    }
}

impl Drop for RenderContext {
    fn drop(&mut self) {
        unsafe {
            (self.mpv.api().mpv_render_context_set_update_callback)(self.ctx, None, ptr::null_mut());
            (self.mpv.api().mpv_render_context_free)(self.ctx);
        }
    }
}
