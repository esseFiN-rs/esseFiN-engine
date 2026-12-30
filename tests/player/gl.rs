//! A real OpenGL context that has no window: Mesa's "surfaceless" one.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;

use libloading::Library;

/// An OpenGL context and a picture to draw into.
pub struct Gl {
    egl: Library,
    display: *mut c_void,
    context: *mut c_void,
    pub framebuffer: u32,
}

pub const SIZE: i32 = 64;

impl Gl {
    /// None: this computer has no such thing.
    pub fn new() -> Option<Gl> {
        // SAFETY: the calls are those of EGL 1.5 and OpenGL 3.3, with their own types; the context
        // stays on this thread.
        unsafe {
            let egl = Library::new("libEGL.so.1").ok()?;
            macro_rules! egl {
                ($name:literal, $($t:ty),* => $r:ty) => { *egl.get::<unsafe extern "C" fn($($t),*) -> $r>($name).ok()? };
            }
            const SURFACELESS: u32 = 0x31DD;
            let display = egl!(b"eglGetPlatformDisplay", u32, *mut c_void, *const isize => *mut c_void)(SURFACELESS, null_mut(), std::ptr::null());
            let (mut major, mut minor, mut config, mut count) = (0, 0, null_mut(), 0);
            if display.is_null() || egl!(b"eglInitialize", *mut c_void, *mut c_int, *mut c_int => u32)(display, &mut major, &mut minor) == 0 {
                return None;
            }
            egl!(b"eglBindAPI", u32 => u32)(0x30A2);
            // Any surface (there is none), OpenGL.
            let want = [0x3033, 0, 0x3040, 8, 0x3038];
            egl!(b"eglChooseConfig", *mut c_void, *const c_int, *mut *mut c_void, c_int, *mut c_int => u32)(display, want.as_ptr(), &mut config, 1, &mut count);
            let version = [0x3098, 3, 0x30FB, 3, 0x3038];
            let context = egl!(b"eglCreateContext", *mut c_void, *mut c_void, *mut c_void, *const c_int => *mut c_void)(display, config, null_mut(), version.as_ptr());
            if context.is_null() {
                return None;
            }
            let mut gl = Gl { egl, display, context, framebuffer: 0 };
            if !gl.current(true) {
                return None;
            }
            let mut texture = 0u32;
            gl.call::<unsafe extern "C" fn(c_int, *mut u32)>(c"glGenTextures")(1, &mut texture);
            gl.call::<unsafe extern "C" fn(u32, u32)>(c"glBindTexture")(0x0DE1, texture);
            gl.call::<unsafe extern "C" fn(u32, c_int, c_int, c_int, c_int, c_int, u32, u32, *const c_void)>(c"glTexImage2D")(
                0x0DE1, 0, 0x8058, SIZE, SIZE, 0, 0x1908, 0x1401, std::ptr::null(),
            );
            gl.call::<unsafe extern "C" fn(u32, u32, c_int)>(c"glTexParameteri")(0x0DE1, 0x2801, 0x2601);
            let mut framebuffer = 0u32;
            gl.call::<unsafe extern "C" fn(c_int, *mut u32)>(c"glGenFramebuffers")(1, &mut framebuffer);
            gl.call::<unsafe extern "C" fn(u32, u32)>(c"glBindFramebuffer")(0x8D40, framebuffer);
            gl.call::<unsafe extern "C" fn(u32, u32, u32, u32, c_int)>(c"glFramebufferTexture2D")(0x8D40, 0x8CE0, 0x0DE1, texture, 0);
            gl.framebuffer = framebuffer;
            Some(gl)
        }
    }

    pub fn address(&self) -> impl Fn(&CStr) -> *const c_void + 'static {
        // SAFETY: the library stays loaded for as long as the process (Mesa never leaves).
        let find = unsafe { *self.egl.get::<unsafe extern "C" fn(*const c_char) -> *const c_void>(b"eglGetProcAddress").unwrap() };
        move |name| unsafe { find(name.as_ptr()) }
    }

    /// `F` is the type of the OpenGL function `name`.
    unsafe fn call<F: Copy>(&self, name: &CStr) -> F {
        let at = self.address()(name);
        assert!(!at.is_null(), "{name:?}");
        unsafe { std::mem::transmute_copy(&at) }
    }

    fn current(&self, on: bool) -> bool {
        unsafe {
            let make = self.egl.get::<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32>(b"eglMakeCurrent").unwrap();
            make(self.display, null_mut(), null_mut(), if on { self.context } else { null_mut() }) != 0
        }
    }

    /// The pixel in the middle: red, green, blue.
    pub fn middle(&self) -> [u8; 3] {
        let mut p = [0u8; 4];
        unsafe {
            self.call::<unsafe extern "C" fn(u32, u32)>(c"glBindFramebuffer")(0x8D40, self.framebuffer);
            self.call::<unsafe extern "C" fn(c_int, c_int, c_int, c_int, u32, u32, *mut c_void)>(c"glReadPixels")(SIZE / 2, SIZE / 2, 1, 1, 0x1908, 0x1401, p.as_mut_ptr().cast());
        }
        [p[0], p[1], p[2]]
    }
}

impl Drop for Gl {
    fn drop(&mut self) {
        self.current(false);
        unsafe {
            let destroy = self.egl.get::<unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32>(b"eglDestroyContext").unwrap();
            destroy(self.display, self.context);
        }
    }
}
