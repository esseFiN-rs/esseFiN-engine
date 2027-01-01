//! How much later the sound comes than the picture: set by hand for what plays, and kept for its
//! show. It goes on top of the delays in the settings.

use super::show_memory;
use super::world::World;

/// What the menu offers, in ms.
pub const OFFERED: [i32; 9] = [-300, -200, -100, -50, 0, 50, 100, 200, 300];
/// A little earlier or later, in ms.
pub const STEP: i32 = 10;
/// Farther apart nobody has sound and picture.
const MOST: i32 = 5000;

type Tr<'a> = &'a dyn Fn(&str, &[&str]) -> String;

/// "100 ms later", "50 ms earlier", "None"
pub fn text(ms: i32, tr: Tr) -> String {
    match ms {
        0 => tr("None", &[]),
        1.. => tr("StatsSoundLater", &[&ms.to_string()]),
        _ => tr("StatsSoundEarlier", &[&ms.unsigned_abs().to_string()]),
    }
}

/// "Audio delay: 100 ms later"
pub fn told(ms: i32, tr: Tr) -> String {
    tr("ShowAudioDelay", &[&text(ms, tr)])
}

/// Of what plays, without those of the settings.
pub fn now(ctx: &World) -> i32 {
    ctx.core.user_audio_delay_ms().round() as i32
}

/// An item started, not the same one with another stream: it has the delay of its show, or none.
pub fn started(ctx: &World) {
    let ms = show_memory::playing(ctx).and_then(|s| s.audio_delay).unwrap_or(0).clamp(-MOST, MOST);
    ctx.core.set_audio_delay_ms(ms.into());
    if ms != 0 {
        ctx.say(told(ms, &|key, args| ctx.texts.tr_args(key, args)));
    }
}

/// By hand. What was set.
pub fn set(ctx: &World, ms: i32) -> i32 {
    let ms = ms.clamp(-MOST, MOST);
    ctx.core.set_audio_delay_ms(ms.into());
    show_memory::audio_delay_chosen(ctx, ms);
    ms
}
