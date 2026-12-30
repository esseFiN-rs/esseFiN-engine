//! A file about to load: it waits for a place to draw, and the screen takes the video's rate
//! (DESK-121, DESK-139…DESK-143), when the user wants that and the program can do it.

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::desk::Desk;
use super::info;
use super::tracks::frame_rate;
use crate::video::core::LoadGate;
use crate::video::manager::PlaybackEvent;

/// The screen the player is on, as the program can reach it. Called on the player's thread.
pub trait Display: Send {
    /// How many pictures a second it shows.
    fn rate(&self) -> Option<f64>;
    /// Goes to the rate that fits a video of `fps` pictures a second, if there is one.
    /// `avoid_low`: not to 25 or 30. True: it changed.
    fn switch_for(&self, fps: f64, avoid_low: bool) -> bool;
    /// Back to the rate before the first change. True: it changed.
    fn restore(&self) -> bool;
}

/// An end so soon after the place to draw went has to do with it.
const WENT: Duration = Duration::from_secs(3);

/// Whether the screen is to follow this video at all.
fn should_switch(wanted: bool, fullscreen: bool, fps: f64) -> bool {
    wanted && fullscreen && fps >= 1.0
}

impl Desk {
    /// mpv is about to open a file, and goes on when the gate opens.
    pub(super) fn before_load(&self, gate: LoadGate) {
        if let Some(settle) = self.switch_display() {
            // (The place to draw is there by then, or mpv says that it is not.)
            return gate.release_after(settle);
        }
        if self.drawn.get() || !self.now().is_none_or(|n| n.is_video()) {
            return drop(gate);
        }
        log::info!("video: the file waits for a place to draw");
        *self.gate.borrow_mut() = Some(gate);
    }

    /// There is a place to draw (true), or it went.
    pub fn place(self: &Rc<Self>, there: bool) {
        self.drawn.set(there);
        info::place_changes(self);
        if !there {
            return self.place_went.set(Some(Instant::now()));
        }
        let waited = self.gate.take().is_some_and(|g| !g.is_open());
        // mpv switches the video off when its place goes, and only a number brings it back. The next
        // file chooses for itself again. (One that is still to be opened does that now.)
        if !waited && let Some(track) = self.video_track.get().filter(|_| self.now().is_some_and(|n| n.is_video())) {
            for vid in [track.to_string().as_str(), "auto"] {
                let _ = self.ctx.core.mpv().command_async(0, &["set", "vid", vid]);
            }
        }
    }

    /// Whether a playback that just ended did so for want of a place to draw: a film without sound
    /// has nothing else to go on with.
    pub(super) fn ended_with_its_place(&self) -> bool {
        self.place_went.take().is_some_and(|at| at.elapsed() < WENT)
    }

    /// How long the screen needs to settle, when its rate changed.
    fn switch_display(&self) -> Option<Duration> {
        let s = &self.ctx.settings;
        let fps = self.now().map_or(0.0, |n| frame_rate(n.source.media_streams.as_deref().unwrap_or_default()));
        if !should_switch(s.get_bool("video", "refreshrate.auto_switch"), self.around.get().fullscreen, fps) {
            return None;
        }
        let (display, before) = (self.display.as_ref()?, self.rate_before.get());
        let before = before.or_else(|| display.rate());
        if !display.switch_for(fps, s.get_bool("video", "refreshrate.avoid_25hz_30hz")) {
            return None;
        }
        self.rate_before.set(before);
        self.read_display();
        let secs = s.get_f64("video", "refreshrate.delay").unwrap_or(3.0).max(0.0);
        Some(Duration::try_from_secs_f64(secs).unwrap_or(Duration::from_secs(3)))
    }

    pub(super) fn display_follows(&self, ev: &PlaybackEvent) {
        match ev {
            PlaybackEvent::Started => self.read_display(),
            PlaybackEvent::Stopped { next: false } | PlaybackEvent::Cancelled => self.restore_display(),
            // Nothing follows, and it was no video: no stop is told.
            PlaybackEvent::Error(_) if self.now().is_none() && !self.ctx.playback.is_starting() => self.restore_display(),
            _ => {}
        }
    }

    pub(super) fn restore_display(&self) {
        self.rate_before.set(None);
        if self.display.as_ref().is_some_and(|d| d.restore()) {
            self.read_display();
        }
    }

    fn read_display(&self) {
        if let Some(d) = &self.display {
            self.set_display_rate(d.rate());
        }
    }

    /// How many pictures a second the screen shows: for the timing, and the audio delay set for it.
    pub fn set_display_rate(&self, rate: Option<f64>) {
        self.ctx.core.set_display_rate(&self.setting(), rate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_the_screen_follows() {
        assert!(should_switch(true, true, 23.976));
        assert!(!should_switch(true, false, 23.976));
        assert!(!should_switch(false, true, 23.976));
        assert!(!should_switch(true, true, 0.5));
    }
}
