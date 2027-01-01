//! Getting the sound back after the output was lost.
//!
//! When the sound device cannot be opened (a Bluetooth headset that is still connecting, a device
//! another program holds for a moment), mpv plays on with its silent `null` output
//! (`audio-fallback-to-null=yes`) and never tries the real one again. This module decides when
//! that happened and when to try again; [`super::Player`] carries it out.

use std::time::{Duration, Instant};

/// Waits before the 1st, 2nd, … attempt.
const BACK_OFF_MS: [u64; 5] = [500, 1000, 2000, 4000, 8000];
/// After the last attempt: how long it has to work before the user is told.
const VERDICT_MS: u64 = 2000;
/// After the last change of the device list (Windows reports several in a row).
pub const DEVICE_DEBOUNCE: Duration = Duration::from_millis(500);
/// From this attempt on the audio track is switched off and on around the reload: every failed
/// reload lets the picture run ahead a little, and starting the track again lines it up.
const RESTART_TRACK_FROM: u32 = 2;

/// What is known about the sound of the current file.
#[derive(Debug, Clone, Default)]
pub struct Facts<'a> {
    /// A file is loaded (or loading).
    pub file: bool,
    /// The file has an audio track and it is wanted (not turned off by the user).
    pub track_wanted: bool,
    /// mpv has an audio track selected now.
    pub track_on: bool,
    /// `current-ao` ("" when there is no output).
    pub output: &'a str,
    /// This file already had a real output.
    pub had_output: bool,
    /// The first frame of the file is up.
    pub started: bool,
    /// The user's own mpv options ask for the `null` output.
    pub silent_by_choice: bool,
}

impl Facts<'_> {
    /// The sound should be heard and is not.
    pub fn lost(&self) -> bool {
        if !self.file || !self.track_wanted || self.silent_by_choice {
            return false;
        }
        match self.output {
            "null" => true,
            // No output at all: normal while a file loads and for a track that cannot be decoded.
            "" => self.started && (self.had_output || !self.track_on),
            _ => false,
        }
    }
}

/// Whether a device of `names` (mpv's `audio-device-list`) can make sound.
pub fn real_device<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    names.into_iter().any(|n| {
        if cfg!(windows) { n.starts_with("wasapi/") } else { !matches!(n, "" | "auto" | "null") && !n.starts_with("null/") }
    })
}

/// Whether `audio-device` value `name` asks for silence (the `null` driver).
pub fn silent_device(name: &str) -> bool {
    name.split('/').next() == Some("null")
}

/// Whether the chosen device `name` can be opened, going by `names` (mpv's `audio-device-list`).
/// A driver without a device ("wasapi") means that driver's default device, which the list does
/// not have.
pub fn device_present<'a>(name: &str, names: impl IntoIterator<Item = &'a str>) -> bool {
    let driver_only = name.split_once('/').is_none_or(|(_, device)| device.is_empty());
    driver_only || names.into_iter().any(|n| n == name)
}

/// The devices to choose from in the settings, and their names.
pub fn device_choices(devices: &[super::AudioDevice]) -> Vec<(serde_json::Value, String)> {
    let name = |d: &super::AudioDevice| if d.description.is_empty() { d.name.clone() } else { d.description.clone() };
    devices.iter().map(|d| (d.name.as_str().into(), name(d))).collect()
}

/// The kind of a device for the log: its driver, never its name.
pub fn device_kind(name: &str) -> &str {
    name.split('/').next().filter(|k| !k.is_empty()).unwrap_or("auto")
}

/// No output at all counts as lost after this long: mpv has none for a moment when it opens
/// another one (a new sound track, another format, another device).
pub const GAP: Duration = Duration::from_millis(500);

/// What was told about the sound of the current file ([`super::PlayerEvent::SoundGone`]).
#[derive(Debug, Default)]
pub struct Gone {
    told: bool,
    gap: Option<Instant>,
}

impl Gone {
    /// The sound is `lost` or not; `silent`: mpv plays into its `null` output, which is no moment
    /// between two outputs. Returns what is new to tell, and when to look again.
    pub fn look(&mut self, lost: bool, silent: bool, now: Instant) -> (Option<bool>, Option<Duration>) {
        if !lost {
            self.gap = None;
            return (std::mem::take(&mut self.told).then_some(false), None);
        }
        if self.told {
            return (None, None);
        }
        let Some(since) = self.gap.filter(|_| !silent) else {
            if silent {
                self.told = true;
                return (Some(true), None);
            }
            self.gap = Some(now);
            return (None, Some(GAP));
        };
        self.told = now - since >= GAP;
        (self.told.then_some(true), None)
    }
}

/// From this attempt on an output that could not be taken for this program alone is opened as one of
/// many. (Elsewhere another program often lets go of it in time, and the sound that is passed
/// through needs it.)
pub const SHARED_FROM: u32 = if cfg!(target_os = "linux") { 2 } else { BACK_OFF_MS.len() as u32 };

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// The sound is there: nothing more to do.
    Done,
    /// Nothing to open: wait for a change of the device list.
    Wait,
    /// Open the output again; look again after `next`.
    Try { number: u32, restart_track: bool, next: Duration },
    /// Every attempt failed: tell the user, then wait for a change of the device list.
    GiveUp,
}

/// The attempts of one loss.
#[derive(Debug, Default)]
pub struct Recovery {
    tries: u32,
    /// The timer runs.
    pub waiting: bool,
    /// Every attempt failed; only a new file or another device starts over.
    given_up: bool,
}

impl Recovery {
    /// Something about the sound changed. Returns the time until the first attempt when this is
    /// the start of a loss.
    pub fn changed(&mut self, lost: bool) -> Option<Duration> {
        if !lost {
            // The timer still runs out and finds `Done`, or the output stays open until then.
            if !self.waiting {
                *self = Self::default();
            }
            return None;
        }
        if self.waiting || self.given_up {
            return None;
        }
        self.waiting = true;
        Some(Duration::from_millis(BACK_OFF_MS[0]))
    }

    /// The timer ran out.
    pub fn due(&mut self, lost: bool, real_device: bool) -> Step {
        self.waiting = false;
        if !lost {
            *self = Self::default();
            return Step::Done;
        }
        if !real_device {
            // (Not asked again on every event: the device list says when there is one.)
            self.tries = 0;
            self.given_up = true;
            return Step::Wait;
        }
        let n = self.tries as usize;
        if n >= BACK_OFF_MS.len() {
            self.given_up = true;
            return Step::GiveUp;
        }
        self.tries += 1;
        self.waiting = true;
        let next = BACK_OFF_MS.get(n + 1).copied().unwrap_or(VERDICT_MS);
        Step::Try { number: self.tries, restart_track: self.tries > RESTART_TRACK_FROM, next: Duration::from_millis(next) }
    }

    /// The attempts start over.
    pub fn restart(&mut self) {
        *self = Self::default();
    }

    /// A new file starts. `device_changed`: the chosen device came or went and the output was not
    /// opened on it yet. Returns the time until that is due.
    pub fn new_file(&mut self, device_changed: bool) -> Option<Duration> {
        self.restart();
        if !device_changed {
            return None;
        }
        self.wait_for_devices();
        Some(DEVICE_DEBOUNCE)
    }

    /// The timer was started for a device change.
    pub fn wait_for_devices(&mut self) {
        *self = Self { waiting: true, ..Default::default() };
    }
}

/// Finds an output that stopped taking sound without an error: the audio position stands still
/// while the picture moves on. Only written to the log.
#[derive(Debug, Default)]
pub struct StallWatch {
    /// Audio position and picture position when the audio position last moved.
    still: Option<(f64, f64)>,
    told: bool,
}

impl StallWatch {
    /// True once per file, when the audio stood still for 3 s of picture.
    pub fn stalled(&mut self, audio: f64, picture: f64) -> bool {
        match self.still {
            Some((a, p)) if (a - audio).abs() < 0.001 && picture >= p => {
                if !self.told && picture - p >= 3.0 {
                    self.told = true;
                    return true;
                }
            }
            _ => self.still = Some((audio, picture)),
        }
        false
    }

    /// A seek, a pause or another output: measure anew.
    pub fn pause(&mut self) {
        self.still = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(output: &str) -> Facts<'_> {
        Facts { file: true, track_wanted: true, track_on: true, output, had_output: true, started: true, silent_by_choice: false }
    }

    #[test]
    fn lost_only_while_sound_is_expected() {
        assert!(playing("null").lost());
        assert!(!playing("wasapi").lost());
        // Turned off by the user, or a file without sound.
        assert!(!Facts { track_wanted: false, ..playing("null") }.lost());
        assert!(!Facts { track_wanted: false, track_on: false, ..playing("") }.lost());
        assert!(!Facts { file: false, ..playing("null") }.lost());
        assert!(!Facts { silent_by_choice: true, ..playing("null") }.lost());
        // From the start of the file on.
        assert!(Facts { had_output: false, started: false, ..playing("null") }.lost());
    }

    #[test]
    fn no_output_counts_once_there_was_one() {
        assert!(playing("").lost());
        assert!(!Facts { started: false, ..playing("") }.lost());
        assert!(!Facts { had_output: false, ..playing("") }.lost(), "a track that cannot be decoded");
        assert!(Facts { had_output: false, track_on: false, ..playing("") }.lost(), "mpv dropped the wanted track");
    }

    #[test]
    fn a_moment_between_two_outputs_is_no_loss() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut g = Gone::default();
        assert_eq!(g.look(false, false, at(0)), (None, None));
        // Another sound track: no output for 200 ms.
        assert_eq!(g.look(true, false, at(10)), (None, Some(GAP)));
        assert_eq!(g.look(true, false, at(150)), (None, None), "one look later is enough");
        assert_eq!(g.look(false, false, at(210)), (None, None));
        // The look for that gap comes in the middle of the next one.
        assert_eq!(g.look(true, false, at(400)), (None, Some(GAP)));
        assert_eq!(g.look(true, false, at(510)), (None, None));
        // It stays away.
        assert_eq!(g.look(true, false, at(900)), (Some(true), None));
        assert_eq!(g.look(true, false, at(950)), (None, None));
        assert_eq!(g.look(true, true, at(960)), (None, None));
        assert_eq!(g.look(false, false, at(1200)), (Some(false), None));
        // The silent output is told at once, also in the middle of a gap.
        assert_eq!(g.look(true, true, at(2000)), (Some(true), None));
        g = Gone::default();
        g.look(true, false, at(3000));
        assert_eq!(g.look(true, true, at(3100)), (Some(true), None));
    }

    #[test]
    fn attempts_back_off_and_end() {
        let mut r = Recovery::default();
        assert_eq!(r.changed(true), Some(Duration::from_millis(500)));
        assert_eq!(r.changed(true), None, "one timer at a time");
        let mut waits = vec![];
        for n in 1..=5 {
            let Step::Try { number, restart_track, next } = r.due(true, true) else { panic!("attempt {n}") };
            assert_eq!(number, n);
            assert_eq!(restart_track, n >= 3);
            waits.push(next.as_millis() as u64);
        }
        assert_eq!(waits, [1000, 2000, 4000, 8000, VERDICT_MS]);
        assert_eq!(r.due(true, true), Step::GiveUp);
        assert_eq!(r.changed(true), None, "no attempts after the last");
        // Another device: from the start.
        r.wait_for_devices();
        assert!(matches!(r.due(true, true), Step::Try { number: 1, .. }));
    }

    #[test]
    fn success_starts_over() {
        let mut r = Recovery::default();
        r.changed(true);
        assert!(matches!(r.due(true, true), Step::Try { number: 1, .. }));
        // The output is back: the running timer finds nothing to do.
        assert_eq!(r.changed(false), None);
        assert_eq!(r.due(false, true), Step::Done);
        assert_eq!(r.changed(true), Some(Duration::from_millis(500)));
        assert!(matches!(r.due(true, true), Step::Try { number: 1, .. }));
    }

    #[test]
    fn without_a_device_it_waits_for_one() {
        let mut r = Recovery::default();
        r.changed(true);
        assert_eq!(r.due(true, false), Step::Wait);
        assert_eq!(r.changed(true), None, "only another device starts it");
        r.wait_for_devices();
        assert!(matches!(r.due(true, true), Step::Try { number: 1, .. }));
    }

    #[test]
    fn devices() {
        assert!(!real_device(["auto"]));
        assert!(!real_device([]));
        if cfg!(windows) {
            assert!(real_device(["auto", "wasapi/{0}"]));
            assert!(!real_device(["auto", "openal"]));
        } else {
            assert!(real_device(["auto", "pipewire/alsa_output"]));
        }
        assert_eq!(device_kind("wasapi/{0.0.0}"), "wasapi");
        assert_eq!(device_kind("auto"), "auto");
        assert_eq!(device_kind(""), "auto");
    }

    #[test]
    fn a_device_that_comes_back_right_before_a_new_file_is_used() {
        let mut r = Recovery::default();
        r.wait_for_devices();
        assert_eq!(r.new_file(true), Some(DEVICE_DEBOUNCE));
        assert_eq!(r.changed(true), None, "the timer for the device runs");
        assert_eq!(r.due(false, true), Step::Done);
        assert_eq!(r.new_file(false), None);
        assert_eq!(r.changed(true), Some(Duration::from_millis(500)));
    }

    #[test]
    fn a_device_from_the_users_own_options_stays() {
        let list = ["auto", "wasapi/{a}"];
        // Silence by choice, with or without a device part.
        assert!(silent_device("null") && silent_device("null/") && !silent_device("wasapi/{a}") && !silent_device(""));
        // Only a driver: never replaced by "auto".
        for name in ["null", "wasapi", "wasapi/", "auto", ""] {
            assert!(device_present(name, list), "{name}");
        }
        assert!(device_present("wasapi/{a}", list));
        assert!(!device_present("wasapi/{b}", list));
    }

    #[test]
    fn a_standing_audio_position_is_told_once() {
        let mut w = StallWatch::default();
        assert!(!w.stalled(10.0, 10.0));
        assert!(!w.stalled(11.0, 11.0));
        assert!(!w.stalled(11.0, 13.0));
        assert!(w.stalled(11.0, 14.1));
        assert!(!w.stalled(11.0, 20.0));
        let mut w = StallWatch::default();
        w.stalled(5.0, 5.0);
        w.pause();
        assert!(!w.stalled(5.0, 9.0), "measured from the pause on");
    }
}
