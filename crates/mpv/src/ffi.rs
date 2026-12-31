//! Raw libmpv C ABI (client.h / render.h / render_gl.h, client API 2.x).
//!
//! The library is loaded at runtime so the application starts (and can show a
//! helpful error) even when libmpv is missing, and so no import library is
//! needed at link time.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_double, c_int, c_void};
use std::path::PathBuf;
use std::sync::OnceLock;

use libloading::Library;

pub type mpv_handle = c_void;
pub type mpv_render_context = c_void;

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_OSD_STRING: c_int = 2;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;
pub const MPV_FORMAT_NODE: c_int = 6;
pub const MPV_FORMAT_NODE_ARRAY: c_int = 7;
pub const MPV_FORMAT_NODE_MAP: c_int = 8;
pub const MPV_FORMAT_BYTE_ARRAY: c_int = 9;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_GET_PROPERTY_REPLY: c_int = 3;
pub const MPV_EVENT_SET_PROPERTY_REPLY: c_int = 4;
pub const MPV_EVENT_COMMAND_REPLY: c_int = 5;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_IDLE: c_int = 11;
pub const MPV_EVENT_TICK: c_int = 14;
pub const MPV_EVENT_CLIENT_MESSAGE: c_int = 16;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;
pub const MPV_EVENT_QUEUE_OVERFLOW: c_int = 24;
pub const MPV_EVENT_HOOK: c_int = 25;

pub const MPV_RENDER_PARAM_INVALID: c_int = 0;
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
pub const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
pub const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
pub const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;
pub const MPV_RENDER_PARAM_DEPTH: c_int = 5;
pub const MPV_RENDER_PARAM_ICC_PROFILE: c_int = 6;
pub const MPV_RENDER_PARAM_AMBIENT_LIGHT: c_int = 7;
pub const MPV_RENDER_PARAM_X11_DISPLAY: c_int = 8;
pub const MPV_RENDER_PARAM_WL_DISPLAY: c_int = 9;
pub const MPV_RENDER_PARAM_ADVANCED_CONTROL: c_int = 10;
pub const MPV_RENDER_PARAM_NEXT_FRAME_INFO: c_int = 11;
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
pub const MPV_RENDER_PARAM_SKIP_RENDERING: c_int = 13;
pub const MPV_RENDER_PARAM_RENDERER: c_int = 23;

pub const MPV_RENDER_UPDATE_FRAME: u64 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub union mpv_node_u {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double_: c_double,
    pub list: *mut mpv_node_list,
    pub ba: *mut mpv_byte_array,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct mpv_node {
    pub u: mpv_node_u,
    pub format: c_int,
}

#[repr(C)]
pub struct mpv_node_list {
    pub num: c_int,
    pub values: *mut mpv_node,
    pub keys: *mut *mut c_char,
}

#[repr(C)]
pub struct mpv_byte_array {
    pub data: *mut c_void,
    pub size: usize,
}

#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_log_message {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

#[repr(C)]
pub struct mpv_event_start_file {
    pub playlist_entry_id: i64,
}

#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[repr(C)]
pub struct mpv_event_client_message {
    pub num_args: c_int,
    pub args: *mut *const c_char,
}

#[repr(C)]
pub struct mpv_event_hook {
    pub name: *const c_char,
    pub id: u64,
}

#[repr(C)]
pub struct mpv_event_command {
    pub result: mpv_node,
}

#[repr(C)]
pub struct mpv_render_param {
    pub type_: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_opengl_init_params {
    pub get_proc_address:
        Option<unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_void>,
    pub get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
pub struct mpv_opengl_fbo {
    pub fbo: c_int,
    pub w: c_int,
    pub h: c_int,
    pub internal_format: c_int,
}

macro_rules! api {
    ($( $name:ident : fn($($arg:ty),*) $(-> $ret:ty)? ;)*) => {
        /// Function table resolved from the libmpv shared library.
        pub struct Api {
            _lib: Library,
            $( pub $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?, )*
        }

        impl Api {
            unsafe fn load(lib: Library) -> Result<Self, libloading::Error> {
                unsafe {
                    $( let $name = *lib.get::<unsafe extern "C" fn($($arg),*) $(-> $ret)?>(
                        concat!(stringify!($name), "\0").as_bytes())?; )*
                    Ok(Api { _lib: lib, $( $name, )* })
                }
            }
        }
    };
}

api! {
    mpv_client_api_version: fn() -> u64;
    mpv_error_string: fn(c_int) -> *const c_char;
    mpv_free: fn(*mut c_void);
    mpv_create: fn() -> *mut mpv_handle;
    mpv_initialize: fn(*mut mpv_handle) -> c_int;
    mpv_destroy: fn(*mut mpv_handle);
    mpv_terminate_destroy: fn(*mut mpv_handle);
    mpv_load_config_file: fn(*mut mpv_handle, *const c_char) -> c_int;
    mpv_free_node_contents: fn(*mut mpv_node);
    mpv_set_option: fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int;
    mpv_set_option_string: fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
    mpv_command: fn(*mut mpv_handle, *mut *const c_char) -> c_int;
    mpv_command_node: fn(*mut mpv_handle, *mut mpv_node, *mut mpv_node) -> c_int;
    mpv_command_async: fn(*mut mpv_handle, u64, *mut *const c_char) -> c_int;
    mpv_command_node_async: fn(*mut mpv_handle, u64, *mut mpv_node) -> c_int;
    mpv_set_property: fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int;
    mpv_set_property_string: fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
    mpv_set_property_async: fn(*mut mpv_handle, u64, *const c_char, c_int, *mut c_void) -> c_int;
    mpv_get_property: fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int;
    mpv_get_property_string: fn(*mut mpv_handle, *const c_char) -> *mut c_char;
    mpv_get_property_async: fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int;
    mpv_observe_property: fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int;
    mpv_unobserve_property: fn(*mut mpv_handle, u64) -> c_int;
    mpv_request_log_messages: fn(*mut mpv_handle, *const c_char) -> c_int;
    mpv_wait_event: fn(*mut mpv_handle, c_double) -> *mut mpv_event;
    mpv_wakeup: fn(*mut mpv_handle);
    mpv_set_wakeup_callback: fn(*mut mpv_handle, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void);
    mpv_hook_add: fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int;
    mpv_hook_continue: fn(*mut mpv_handle, u64) -> c_int;
    mpv_render_context_create: fn(*mut *mut mpv_render_context, *mut mpv_handle, *mut mpv_render_param) -> c_int;
    mpv_render_context_set_update_callback: fn(*mut mpv_render_context, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void);
    mpv_render_context_update: fn(*mut mpv_render_context) -> u64;
    mpv_render_context_render: fn(*mut mpv_render_context, *mut mpv_render_param) -> c_int;
    mpv_render_context_report_swap: fn(*mut mpv_render_context);
    mpv_render_context_free: fn(*mut mpv_render_context);
}

#[cfg(windows)]
const LIB_NAMES: &[&str] = &["libmpv-2.dll", "mpv-2.dll", "mpv-1.dll"];
#[cfg(target_os = "macos")]
const LIB_NAMES: &[&str] = &["libmpv.2.dylib", "libmpv.dylib"];
#[cfg(all(unix, not(target_os = "macos")))]
const LIB_NAMES: &[&str] = &["libmpv.so.2", "libmpv.so"];

/// Where packages put it and the system does not look by itself: Homebrew's folder on Apple silicon,
/// and that of MacPorts.
#[cfg(target_os = "macos")]
const PACKAGES: &[&str] = &["/opt/homebrew/lib", "/opt/local/lib"];
#[cfg(not(target_os = "macos"))]
const PACKAGES: &[&str] = &[];

static API: OnceLock<Result<Api, String>> = OnceLock::new();
static LOADED_PATH: OnceLock<String> = OnceLock::new();

/// The path libmpv was loaded from (after the first [`api`] call that succeeded).
pub fn loaded_path() -> Option<&'static str> {
    LOADED_PATH.get().map(String::as_str)
}

type Brought = Box<dyn Fn() -> Result<PathBuf, String> + Send + Sync>;
static BROUGHT: OnceLock<Brought> = OnceLock::new();

/// Says where the library is that the program itself brings. To be called before the first
/// [`api`] call. It is asked only when there is none beside the program, which would be the
/// user's own.
pub fn bring(library: impl Fn() -> Result<PathBuf, String> + Send + Sync + 'static) {
    let _ = BROUGHT.set(Box::new(library));
}

/// Where the library may be, the best place first. Each is made only when those before it were
/// of no use.
fn candidates(named: Option<PathBuf>, beside: Option<PathBuf>, brought: Option<&Brought>) -> impl Iterator<Item = Result<PathBuf, String>> {
    // macOS app bundle: Contents/MacOS/<exe> next to Contents/Frameworks/libmpv.2.dylib.
    let bundle = beside.as_ref().filter(|_| cfg!(target_os = "macos")).map(|dir| dir.join("..").join("Frameworks"));
    let within = |dirs: Vec<PathBuf>| dirs.into_iter().flat_map(|dir| LIB_NAMES.iter().map(move |n| Ok(dir.join(n))));
    let near = within([named, beside, bundle].into_iter().flatten().collect());
    let brought = brought.into_iter().map(|library| library());
    let packages = within(PACKAGES.iter().map(PathBuf::from).collect());
    near.chain(brought).chain(LIB_NAMES.iter().map(|n| Ok(PathBuf::from(n)))).chain(packages)
}

/// Returns the loaded libmpv function table, loading the library on first use.
pub fn api() -> Result<&'static Api, crate::Error> {
    API.get_or_init(|| {
        let mut errors = Vec::new();
        let named = std::env::var_os("JELLYFIN_MPV_DIR").map(PathBuf::from);
        let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_owned()));
        for path in candidates(named, beside, BROUGHT.get()) {
            let path = match path {
                Ok(path) => path,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            match unsafe { Library::new(&path) } {
                Ok(lib) => {
                    let _ = LOADED_PATH.set(path.display().to_string());
                    return unsafe { Api::load(lib) }
                        .map_err(|e| format!("{}: missing symbol: {e}", path.display()));
                }
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        Err(format!("could not load libmpv; tried:\n  {}", errors.join("\n  ")))
    })
    .as_ref()
    .map_err(|e| crate::Error::Load(e.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_programs_own_library_comes_after_the_users_and_before_the_systems() {
        let own: Brought = Box::new(|| Ok("/own/lib".into()));
        let all: Vec<_> = candidates(Some("/named".into()), Some("/beside".into()), Some(&own)).map(Result::unwrap).collect();
        let at = |path: PathBuf| all.iter().position(|p| *p == path).unwrap_or_else(|| panic!("{} in {all:?}", path.display()));
        let name = LIB_NAMES[0];
        let order = [PathBuf::from("/named").join(name), PathBuf::from("/beside").join(name), "/own/lib".into(), name.into()].map(at);
        assert!(order.is_sorted(), "{all:?}");
        assert_eq!(all.len(), 1 + LIB_NAMES.len() * if cfg!(target_os = "macos") { 6 } else { 3 });
    }

    #[test]
    fn it_is_made_only_when_it_is_needed() {
        let own: Brought = Box::new(|| panic!("nobody needs it yet"));
        assert_eq!(candidates(None, Some("/beside".into()), Some(&own)).take(LIB_NAMES.len()).count(), LIB_NAMES.len());
    }

    #[test]
    fn one_that_cannot_be_made_is_not_the_end() {
        let own: Brought = Box::new(|| Err("the disk is full".into()));
        let all: Vec<_> = candidates(None, None, Some(&own)).collect();
        assert_eq!(all[0], Err("the disk is full".into()));
        assert_eq!(all[1], Ok(LIB_NAMES[0].into()));
    }
}
