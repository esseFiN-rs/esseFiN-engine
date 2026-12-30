//! Playback state machine derived from mpv properties and events (DESK-119).

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
    /// Buffering, with a percentage (0 when "waiting" without a cache estimate).
    Buffering(i32),
    Finished,
    Canceled,
    Error,
}

/// Raw inputs observed from mpv.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub pause: bool,
    pub core_idle: bool,
    pub paused_for_cache: bool,
    pub cache_buffering_state: Option<i64>,
    pub seeking: bool,
    /// A file is loaded (between FileLoaded and EndFile).
    pub loaded: bool,
    pub idle_active: bool,
}

#[derive(Debug, Default)]
pub struct StateMachine {
    pub inputs: Inputs,
    last: Option<PlaybackState>,
    /// Set by EndFile; cleared on StartFile.
    ended: Option<PlaybackState>,
    /// The player is reset: an idle mpv means "loading" until the next file is there.
    restarting: bool,
    pub error: Option<String>,
}

impl StateMachine {
    pub fn start_file(&mut self) {
        self.ended = None;
        self.error = None;
        self.inputs.loaded = false;
    }

    /// The current file is stopped only to be loaded again.
    pub fn restart(&mut self) {
        self.start_file();
        self.restarting = true;
    }

    /// The restart was given up.
    pub fn end_restart(&mut self) {
        self.restarting = false;
    }

    pub fn file_loaded(&mut self) {
        self.restarting = false;
        self.inputs.loaded = true;
    }

    pub fn end_file(&mut self, reason: &mpv::EndFileReason, error_text: Option<String>) {
        self.inputs.loaded = false;
        self.restarting = false;
        self.ended = Some(match reason {
            mpv::EndFileReason::Eof => PlaybackState::Finished,
            mpv::EndFileReason::Error(_) => {
                self.error = error_text;
                PlaybackState::Error
            }
            _ => PlaybackState::Canceled,
        });
    }

    /// Compute the current state from inputs.
    pub fn current(&self) -> PlaybackState {
        if let Some(e) = self.ended {
            return e;
        }
        let i = &self.inputs;
        if !i.loaded {
            return if i.idle_active && !self.restarting { PlaybackState::Idle } else { PlaybackState::Buffering(0) };
        }
        if i.pause && !i.paused_for_cache {
            return PlaybackState::Paused;
        }
        if i.paused_for_cache || i.seeking || (i.core_idle && !i.pause) {
            return PlaybackState::Buffering(i.cache_buffering_state.unwrap_or(0) as i32);
        }
        PlaybackState::Playing
    }

    /// Returns the new state when it changed since the last call.
    pub fn poll_change(&mut self) -> Option<PlaybackState> {
        let now = self.current();
        if self.last != Some(now) {
            self.last = Some(now);
            Some(now)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transitions() {
        let mut m = StateMachine::default();
        m.inputs.idle_active = true;
        assert_eq!(m.poll_change(), Some(PlaybackState::Idle));
        m.start_file();
        m.inputs.idle_active = false;
        assert_eq!(m.poll_change(), Some(PlaybackState::Buffering(0)));
        m.file_loaded();
        assert_eq!(m.poll_change(), Some(PlaybackState::Playing));
        assert_eq!(m.poll_change(), None);
        m.inputs.paused_for_cache = true;
        m.inputs.cache_buffering_state = Some(40);
        assert_eq!(m.poll_change(), Some(PlaybackState::Buffering(40)));
        m.inputs.paused_for_cache = false;
        m.inputs.pause = true;
        assert_eq!(m.poll_change(), Some(PlaybackState::Paused));
        m.end_file(&mpv::EndFileReason::Eof, None);
        assert_eq!(m.poll_change(), Some(PlaybackState::Finished));
        m.start_file();
        m.end_file(&mpv::EndFileReason::Error(-13), Some("loading failed".into()));
        assert_eq!(m.current(), PlaybackState::Error);
        assert_eq!(m.error.as_deref(), Some("loading failed"));
    }

    #[test]
    fn a_reset_is_loading_not_idle() {
        let mut m = StateMachine::default();
        m.file_loaded();
        m.restart();
        m.inputs.idle_active = true;
        assert_eq!(m.current(), PlaybackState::Buffering(0));
        m.start_file();
        m.inputs.idle_active = false;
        assert_eq!(m.current(), PlaybackState::Buffering(0));
        m.file_loaded();
        assert_eq!(m.current(), PlaybackState::Playing);
        // Given up: idle again.
        m.restart();
        m.inputs.idle_active = true;
        m.end_restart();
        assert_eq!(m.current(), PlaybackState::Idle);
    }
}
