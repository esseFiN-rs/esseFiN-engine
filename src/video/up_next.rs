//! Up Next trigger and countdown (PLAY-151…PLAY-154), from `video/index.js showComingUpNextIfNeeded`
//! and `upnextdialog.js`.

/// Inputs of the trigger rule.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpNextInput {
    pub position_secs: f64,
    pub runtime_secs: f64,
    pub is_episode: bool,
    pub overlay_enabled: bool,
    pub menu_visible: bool,
    pub already_shown: bool,
    pub has_next: bool,
    /// So many seconds before the end, if somebody chose that.
    pub lead_secs: Option<f64>,
    /// Where the credits begin that bring it themselves.
    pub credits_secs: Option<f64>,
}

/// Seconds before the end at which Up Next appears (40 for ≥ 50 min, 35 for ≥ 40 min, else 30).
pub fn show_at_remaining(runtime_secs: f64) -> f64 {
    if runtime_secs >= 50.0 * 60.0 {
        40.0
    } else if runtime_secs >= 40.0 * 60.0 {
        35.0
    } else {
        30.0
    }
}

/// PLAY-151: whether to show Up Next on this time update.
pub fn should_show(i: &UpNextInput) -> bool {
    if i.already_shown || !i.has_next || i.runtime_secs <= 0.0 || i.menu_visible || !i.is_episode || !i.overlay_enabled {
        return false;
    }
    let remaining = i.runtime_secs - i.position_secs;
    if let Some(lead) = i.lead_secs {
        // (As much is left at least as of the 30 seconds otherwise.)
        let least = (lead * 2.0 / 3.0).min(20.0);
        return i.credits_secs.is_none() && i.runtime_secs >= 3.0 * lead && remaining >= least && remaining <= lead;
    }
    i.runtime_secs >= 600.0 && remaining >= 20.0 && i.position_secs >= i.runtime_secs - show_at_remaining(i.runtime_secs)
}

/// Remaining whole seconds shown in the countdown heading, rounded up like the OSD's remaining
/// time (the heading never says "23 seconds" next to "-0:22").
pub fn countdown_secs(position_secs: f64, runtime_secs: f64, rate: f64) -> i64 {
    let rate = if rate > 0.0 { rate } else { 1.0 };
    let left = ((runtime_secs - position_secs) / rate).max(0.0);
    ((left - 1e-3).ceil() as i64).max(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> UpNextInput {
        UpNextInput { runtime_secs: 45.0 * 60.0, is_episode: true, overlay_enabled: true, has_next: true, ..Default::default() }
    }

    #[test]
    fn thresholds() {
        assert_eq!(show_at_remaining(60.0 * 60.0), 40.0);
        assert_eq!(show_at_remaining(45.0 * 60.0), 35.0);
        assert_eq!(show_at_remaining(20.0 * 60.0), 30.0);
    }

    #[test]
    fn trigger_rules() {
        let mut i = base();
        i.position_secs = i.runtime_secs - 36.0;
        assert!(!should_show(&i));
        i.position_secs = i.runtime_secs - 34.0;
        assert!(should_show(&i));
        i.position_secs = i.runtime_secs - 19.0; // less than 20 s remain
        assert!(!should_show(&i));
        let mut short = base();
        short.runtime_secs = 9.0 * 60.0;
        short.position_secs = short.runtime_secs - 25.0;
        assert!(!should_show(&short));
        let mut movie = base();
        movie.is_episode = false;
        movie.position_secs = movie.runtime_secs - 30.0;
        assert!(!should_show(&movie));
        let mut shown = base();
        shown.position_secs = shown.runtime_secs - 30.0;
        shown.already_shown = true;
        assert!(!should_show(&shown));
        shown.already_shown = false;
        shown.menu_visible = true;
        assert!(!should_show(&shown));
    }

    /// Without a choice: these lengths in minutes, and when it comes.
    #[test]
    fn by_itself_it_comes_as_ever() {
        for (minutes, lead) in [(4.0, None), (9.9, None), (10.0, Some(30.0)), (39.0, Some(30.0)), (40.0, Some(35.0)), (49.0, Some(35.0)), (50.0, Some(40.0)), (180.0, Some(40.0))] {
            // (Credits in front of it change nothing here: they bring it by themselves.)
            for credits_secs in [None, Some(60.0)] {
                let shown = |left: f64| should_show(&UpNextInput { runtime_secs: minutes * 60.0, position_secs: minutes * 60.0 - left, credits_secs, ..base() });
                let first = (0..120).rev().find(|left| shown(f64::from(*left))).map(f64::from);
                assert_eq!(first, lead, "{minutes} minutes");
                assert_eq!((shown(20.0), shown(19.9)), (lead.is_some(), false));
            }
        }
    }

    #[test]
    fn it_comes_when_somebody_wants_it() {
        for (lead, least) in [(15.0, 10.0), (30.0, 20.0), (60.0, 20.0), (90.0, 20.0)] {
            let shown = |runtime_secs: f64, left: f64| should_show(&UpNextInput { runtime_secs, position_secs: runtime_secs - left, lead_secs: Some(lead), ..base() });
            assert_eq!((shown(2700.0, lead + 0.1), shown(2700.0, lead), shown(2700.0, least), shown(2700.0, least - 0.1)), (false, true, true, false), "{lead}");
            assert_eq!((shown(3.0 * lead, lead), shown(3.0 * lead - 1.0, lead)), (true, false), "{lead}");
        }
        let short = UpNextInput { runtime_secs: 240.0, position_secs: 160.0, lead_secs: Some(90.0), ..base() };
        assert!(!should_show(&short), "90 seconds are too much of 4 minutes");
        // The server knows better where the episode is over.
        let credits = UpNextInput { position_secs: 2640.0, lead_secs: Some(90.0), ..base() };
        assert!(should_show(&credits) && !should_show(&UpNextInput { credits_secs: Some(2660.0), ..credits }));
    }

    #[test]
    fn countdown() {
        assert_eq!(countdown_secs(100.0, 130.4, 1.0), 31);
        assert_eq!(countdown_secs(100.0, 130.0, 1.0), 30);
        assert_eq!(countdown_secs(107.6, 130.0, 1.0), 23);
        assert_eq!(countdown_secs(100.0, 130.0, 2.0), 15);
        assert_eq!(countdown_secs(140.0, 130.0, 1.0), 0);
    }
}
