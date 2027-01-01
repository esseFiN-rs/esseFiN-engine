//! What a key does. The user's own bindings of mpv come first and are answered on the interface's
//! thread (`user_mpv::forward`); here is what the player does with the others.

use std::rc::Rc;

use super::desk::Desk;
use super::frame::Target;
use super::keys::PlayerKey;
use super::snapshot::{PlayerEvent, Wants};

impl Desk {
    /// `held`: a repeat of a key that is held down. Most keys do what they do once, and all of them
    /// when the user wants no repeats.
    pub fn key(self: &Rc<Self>, key: PlayerKey, held: bool) {
        use PlayerKey as P;
        if held && !(key.repeats() && self.ctx.settings.get_bool("main", "enableInputRepeat")) {
            return;
        }
        let wants = |w: Wants| self.tell(PlayerEvent::Wants(w));
        // Those act without bringing up the controls: the sign in the middle says what happened.
        match key {
            P::PlayPause => return self.play_pause(true),
            P::LockTouch => return wants(Wants::LockTouch),
            P::MiniPlayer => return wants(Wants::MiniPlayer),
            P::FindSubtitles => return wants(Wants::FindSubtitles),
            P::SaveFrame => return self.take_frame(true, Target::File),
            P::SaveFramePlain => return self.take_frame(false, Target::File),
            P::CopyFrame => return self.take_frame(true, Target::Clipboard),
            P::Leave => return wants(Wants::Back),
            _ => {}
        }
        wants(Wants::Controls);
        match key {
            P::SeekBack => self.skip(-1),
            P::SeekForward => self.skip(1),
            P::SeekBack60 => self.seek_by(-60.0),
            P::SeekForward60 => self.seek_by(60.0),
            P::Jump(tenths) => self.seek_part(f64::from(tenths) / 10.0, true),
            P::Start => self.seek_part(0.0, true),
            P::End => self.seek_part(1.0, true),
            P::ChapterNext => self.chapter(true),
            P::ChapterPrevious => self.chapter(false),
            P::Next => self.change_track(true),
            P::Previous => self.change_track(false),
            // 100 is a stop: a held key does not go past it.
            P::VolumeUp => self.ctx.playback.volume_up(!held),
            P::VolumeDown => self.ctx.playback.volume_down(),
            P::Mute => self.ctx.playback.toggle_mute(),
            P::Fullscreen => wants(Wants::Fullscreen),
            P::Subtitles => self.cycle_subtitles(),
            P::Audio => self.cycle_audio(),
            P::SubEarlier => self.nudge_subtitles(-0.1),
            P::SubLater => self.nudge_subtitles(0.1),
            P::Slower => self.step_speed(-1),
            P::Faster => self.step_speed(1),
            P::NormalSpeed => self.set_speed(1.0),
            P::FrameBack => self.frame_step(true),
            P::FrameForward => self.frame_step(false),
            P::Reset => self.reset(),
            P::Info => wants(Wants::Statistics),
            P::InfoSize => wants(Wants::StatisticsSize),
            P::InfoPage(step) => wants(Wants::StatisticsPage(step)),
            // (The others for a Japanese track, and an English line under it, come with stage 3.)
            P::Furigana => self.next_furigana(),
            P::English | P::PauseAtEnd | P::ReplayLine | P::SubtitleList | P::SearchWindow | P::AlignPrevious | P::AlignNext | P::SaveWordOrLine => {}
            // (Done above, or nothing more than the controls.)
            P::PlayPause | P::FindSubtitles | P::LockTouch | P::MiniPlayer | P::SaveFrame | P::SaveFramePlain | P::CopyFrame | P::Leave | P::Controls | P::Taken => {}
        }
    }
}
