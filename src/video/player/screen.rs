//! Where mpv draws: an OpenGL context of the program, on the thread that draws.
//!
//! A [`Screen`] can go and another one come while a video plays: the sound goes on, and the picture
//! comes back with the new one.

use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mpv::{Mpv, RenderContext, WindowSystem};

use super::info::LinuxSession;
use crate::settings::Shared;

/// How long a new screen waits for mpv, which starts on the player's thread.
const LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenError {
    /// There is no mpv, and why.
    Missing(String),
    /// There is another screen; it has to go first.
    Taken,
    /// mpv did not come in time.
    Late,
    /// mpv cannot draw with this context.
    OpenGl(String),
}

impl std::fmt::Display for ScreenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(why) => write!(f, "there is no mpv: {why}"),
            Self::Taken => f.write_str("the video is drawn on another screen"),
            Self::Late => f.write_str("mpv did not start in time"),
            Self::OpenGl(why) => write!(f, "mpv cannot draw with this OpenGL context: {why}"),
        }
    }
}

impl std::error::Error for ScreenError {}

/// How the drawing goes, for a page of statistics.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawing {
    /// There is a screen.
    pub on: bool,
    /// The size it was drawn at last, in pixels.
    pub size: (i32, i32),
    /// Pictures drawn, and pictures shown, since there is a screen.
    pub drawn: u64,
    pub shown: u64,
    /// How long mpv took to hand a picture to OpenGL: the last one, and the longest of the last
    /// hundred. (The graphics card's own times are mpv's `vo-passes`.)
    pub last: Duration,
    pub longest: Duration,
    /// Between the last two pictures shown.
    pub gap: Duration,
    /// Pictures shown a second, over the last hundred.
    pub rate: f64,
}

#[derive(Default)]
struct Times {
    now: Drawing,
    took: Vec<Duration>,
    shows: Vec<Instant>,
}

/// So many pictures make the longest time and the rate.
const LAST: usize = 100;

fn keep<T>(list: &mut Vec<T>, new: T) {
    if list.len() == LAST {
        list.remove(0);
    }
    list.push(new);
}

impl Times {
    fn drawn(&mut self, size: (i32, i32), took: Duration) {
        keep(&mut self.took, took);
        let longest = self.took.iter().max().copied().unwrap_or_default();
        self.now = Drawing { size, drawn: self.now.drawn + 1, last: took, longest, ..self.now.clone() };
    }

    fn shown(&mut self, at: Instant) {
        let gap = self.shows.last().map(|t| at.saturating_duration_since(*t)).unwrap_or_default();
        keep(&mut self.shows, at);
        let over = at.saturating_duration_since(self.shows[0]).as_secs_f64();
        let rate = if over > 0.0 { (self.shows.len() - 1) as f64 / over } else { 0.0 };
        self.now = Drawing { shown: self.now.shown + 1, gap, rate, ..self.now.clone() };
    }
}

#[derive(Default)]
enum Machine {
    #[default]
    Coming,
    There(Mpv),
    Missing(String),
}

/// What the drawing thread and the player's thread share.
#[derive(Default)]
pub struct Place {
    machine: Mutex<Machine>,
    came: Condvar,
    taken: AtomicBool,
    times: Shared<Times>,
    session: Shared<Option<LinuxSession>>,
}

impl Place {
    fn machine(&self) -> MutexGuard<'_, Machine> {
        self.machine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// mpv is there, or will not come.
    pub fn set(&self, mpv: Result<Mpv, String>) {
        *self.machine() = match mpv {
            Ok(mpv) => Machine::There(mpv),
            Err(why) => Machine::Missing(why),
        };
        self.came.notify_all();
    }

    /// The player ends: mpv is not held here any longer.
    pub fn close(&self) {
        *self.machine() = Machine::Missing("the player ended".into());
        self.came.notify_all();
    }

    pub(super) fn wait(&self) -> Result<Mpv, ScreenError> {
        let coming = |m: &mut Machine| matches!(m, Machine::Coming);
        let (m, _) = self.came.wait_timeout_while(self.machine(), LIMIT, coming).unwrap_or_else(PoisonError::into_inner);
        match &*m {
            Machine::There(mpv) => Ok(mpv.clone()),
            Machine::Missing(why) => Err(ScreenError::Missing(why.clone())),
            Machine::Coming => Err(ScreenError::Late),
        }
    }

    /// What the last screen was made with.
    pub fn session(&self) -> Option<LinuxSession> {
        *self.session.lock()
    }

    pub fn drawing(&self) -> Drawing {
        self.times.lock().now.clone()
    }
}

/// Draws the video. It stays on the thread that made it, with its OpenGL context current for every
/// call and when it is dropped.
///
/// ```ignore
/// let screen = player.screen(WindowSystem::Unknown, |name| gl.get_proc_address(name), move || wake.notify())?;
/// loop {
///     wake.wait();
///     if screen.frame_waits() || resized {
///         screen.render(0, width, height)?;
///         surface.swap_buffers();
///         screen.swapped();
///     }
/// }
/// ```
pub struct Screen {
    gl: Option<RenderContext>,
    place: Arc<Place>,
    /// Tells the player's thread that it is there, or gone.
    tell: Box<dyn Fn(bool)>,
    size: Cell<(i32, i32)>,
}

impl Screen {
    pub(super) fn new(
        place: Arc<Place>,
        system: WindowSystem,
        get_proc_address: impl Fn(&CStr) -> *const c_void + 'static,
        frame_due: impl Fn() + Send + Sync + 'static,
        tell: impl Fn(bool) + 'static,
    ) -> Result<Self, ScreenError> {
        let mpv = place.wait()?;
        if place.taken.swap(true, Ordering::AcqRel) {
            return Err(ScreenError::Taken);
        }
        let session = match system {
            WindowSystem::Wayland(_) => Some(LinuxSession::Wayland),
            WindowSystem::X11(_) if std::env::var_os("WAYLAND_DISPLAY").is_some() => Some(LinuxSession::XWayland),
            WindowSystem::X11(_) => Some(LinuxSession::X11),
            WindowSystem::Unknown => None,
        };
        // SAFETY: `Player::screen` asks the same of its caller.
        let made = unsafe { mpv.create_render_context_on(get_proc_address, system) };
        let mut gl = made.map_err(|e| {
            place.taken.store(false, Ordering::Release);
            ScreenError::OpenGl(e.to_string())
        })?;
        gl.set_update_callback(frame_due);
        *place.session.lock() = session;
        *place.times.lock() = Times { now: Drawing { on: true, ..Default::default() }, ..Default::default() };
        tell(true);
        Ok(Self { gl: Some(gl), place, tell: Box::new(tell), size: Cell::default() })
    }

    fn gl(&self) -> &RenderContext {
        self.gl.as_ref().expect("it goes only when the screen is dropped")
    }

    /// A new picture is there. To be asked after every wake-up, also when nothing is drawn then:
    /// mpv works in here too.
    pub fn frame_waits(&self) -> bool {
        self.gl().update()
    }

    /// Draws the picture that is due (or the last one again) into a framebuffer; 0 is the window's.
    pub fn render(&self, framebuffer: i32, width: i32, height: i32) -> Result<(), ScreenError> {
        let began = Instant::now();
        self.gl().render(framebuffer, width, height, framebuffer == 0).map_err(|e| ScreenError::OpenGl(e.to_string()))?;
        self.size.set((width, height));
        self.place.times.lock().drawn((width, height), began.elapsed());
        Ok(())
    }

    /// The picture is on the screen now: mpv times the next ones by that.
    pub fn swapped(&self) {
        self.gl().report_swap();
        self.place.times.lock().shown(Instant::now());
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // (First: a film without sound ends when mpv loses the place to draw, and the player has to
        // know why.)
        (self.tell)(false);
        // (mpv gives the context back before anybody can make the next one.)
        self.gl = None;
        self.place.times.lock().now.on = false;
        self.place.taken.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_the_drawing() {
        let mut t = Times::default();
        let began = Instant::now();
        for i in 0..150u32 {
            t.drawn((1920, 1080), Duration::from_millis(if i == 20 || i == 140 { 9 } else { 2 }));
            t.shown(began + Duration::from_millis(40) * i);
        }
        let d = &t.now;
        assert_eq!((d.size, d.drawn, d.shown), ((1920, 1080), 150, 150));
        assert_eq!((d.last, d.longest, d.gap), (Duration::from_millis(2), Duration::from_millis(9), Duration::from_millis(40)));
        assert!((d.rate - 25.0).abs() < 0.01, "{}", d.rate);
        // What was long ago does not count any more.
        (0..LAST).for_each(|_| t.drawn((1920, 1080), Duration::from_millis(3)));
        assert_eq!(t.now.longest, Duration::from_millis(3));
    }

    #[test]
    fn a_screen_without_mpv_says_so() {
        let place = Arc::new(Place::default());
        place.set(Err("libmpv.so.2 is not there".into()));
        let screen = Screen::new(place, WindowSystem::Unknown, |_| std::ptr::null(), || {}, |_| {});
        assert_eq!(screen.err(), Some(ScreenError::Missing("libmpv.so.2 is not there".into())));
    }
}
