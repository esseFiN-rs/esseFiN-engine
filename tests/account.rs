//! What the user sets and the server keeps, against the pretend server.

mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::{fails, run, server, signed_in, soon, until};
use essefin_engine::jellyfin::account::{REST, Saving};
use essefin_engine::jellyfin::live::News;
use fake_server::{Answer, Rule, USER_ID};
use jellyfin_api::generated::api::{UpdateDisplayPreferencesParams, UpdateUserConfigurationParams};
use jellyfin_api::models::{DisplayPreferencesDto, UserConfiguration};
use serde_json::json;
use tokio::time::sleep;

/// Longer than a change waits.
const AFTER: Duration = Duration::from_millis(REST.as_millis() as u64 + 300);

#[test]
fn a_change_is_saved_over_what_the_server_has_by_then() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        // Another program sets something after this one has signed in.
        let other = UserConfiguration { audio_language_preference: Some("jpn".into()), ..Default::default() };
        s.client.update_user_configuration(&UpdateUserConfigurationParams { user_id: Some(USER_ID.into()) }, &other).await.unwrap();
        s.account.change("next", |c| c.enable_next_episode_auto_play = Some(true));
        s.account.change("next", |c| c.enable_next_episode_auto_play = Some(false));
        s.account.change("mode", |c| c.remember_audio_selections = Some(false));
        assert_eq!(s.configuration().enable_next_episode_auto_play, Some(false), "in force at once");
        fake.clear();
        soon("the change on the server", || fake.state().configuration(USER_ID)["EnableNextEpisodeAutoPlay"] == json!(false)).await;
        let kept = fake.state().configuration(USER_ID);
        assert_eq!((&kept["AudioLanguagePreference"], &kept["RememberAudioSelections"]), (&json!("jpn"), &json!(false)));
        soon("the other's change here", || s.configuration().audio_language_preference.as_deref() == Some("jpn")).await;
        let sent = fake.seen().iter().filter(|r| r.method == "POST" && r.path == "/Users/Configuration").count();
        assert_eq!(sent, 1, "changes that come together are sent together");
    });
}

#[test]
fn what_could_not_be_saved_is_told_and_kept() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let mut saving = s.account.saving();
        fake.rule(fails("/Users/Configuration", 500));
        s.account.change("next", |c| c.enable_next_episode_auto_play = Some(false));
        until(&mut saving, "the failure", |s| *s == Saving::Failed).await;
        assert_eq!(s.configuration().enable_next_episode_auto_play, Some(false), "still in force here");
        fake.clear();
        // It goes along with the next change, or by itself.
        s.account.retry();
        until(&mut saving, "the end of it", |s| *s == Saving::Done).await;
        assert_eq!(fake.state().configuration(USER_ID)["EnableNextEpisodeAutoPlay"], json!(false));

        fake.rule(fails("/DisplayPreferences/usersettings", 500));
        s.settings.set_skip_back_length(5000);
        until(&mut saving, "the failure of the preferences", |s| *s == Saving::Failed).await;
        fake.clear();
        s.account.change("mode", |c| c.remember_audio_selections = Some(false));
        until(&mut saving, "the end of it", |s| *s == Saving::Done).await;
        assert_eq!(fake.state().preferences(USER_ID)["CustomPrefs"]["skipBackLength"], json!("5000"));
        assert_eq!(fake.state().configuration(USER_ID)["RememberAudioSelections"], json!(false));
    });
}

/// The server replaces all of them with what it is sent.
#[test]
fn a_preference_is_saved_over_what_the_server_has_by_then() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        s.settings.set_skip_back_length(20_000);
        soon("the first change", || fake.state().preferences(USER_ID)["CustomPrefs"]["skipBackLength"] == json!("20000")).await;
        // Another program sets something after this one has signed in, and takes something away.
        let params = UpdateDisplayPreferencesParams { user_id: Some(USER_ID.into()) };
        let theirs = HashMap::from([("homesection0".to_owned(), "nextup".to_owned())]);
        let theirs = DisplayPreferencesDto { custom_prefs: Some(theirs), sort_by: Some("Theirs".into()), ..Default::default() };
        s.client.update_display_preferences("usersettings", "emby", &params, &theirs).await.unwrap();
        let news = std::cell::RefCell::new(s.live.listen());
        s.settings.set_skip_forward_length(5000);
        soon("the change on the server", || fake.state().preferences(USER_ID)["CustomPrefs"]["skipForwardLength"] == json!("5000")).await;
        let kept = fake.state().preferences(USER_ID);
        assert_eq!((&kept["CustomPrefs"], &kept["SortBy"]), (&json!({ "homesection0": "nextup", "skipForwardLength": "5000" }), &json!("Theirs")));
        soon("the other's change here", || s.settings.get("homesection0", true).as_deref() == Some("nextup")).await;
        // The home page follows.
        soon("the pages to be told", || std::iter::from_fn(|| news.borrow_mut().try_recv().ok()).any(|n| matches!(n, News::Arranged))).await;
    });
}

/// What is set while a save is on its way, or was not taken, stays and is sent.
#[test]
fn a_preference_that_was_not_saved_goes_along_with_the_next() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        let mut saving = s.account.saving();
        fake.rule(Rule { method: "GET", path: "/DisplayPreferences/".into(), answer: Answer::Status(500), ..Default::default() });
        s.settings.set_skip_back_length(5000);
        until(&mut saving, "the failure", |s| *s == Saving::Failed).await;
        assert_eq!(s.settings.skip_back_length(), 5000, "still in force here");
        fake.clear();
        s.settings.set_skip_forward_length(7000);
        soon("both", || fake.state().preferences(USER_ID)["CustomPrefs"] == json!({ "skipBackLength": "5000", "skipForwardLength": "7000" })).await;
    });
}

/// Else one change here would throw away everything that was ever set in other programs.
#[test]
fn preferences_the_server_did_not_give_are_not_replaced() {
    run(async {
        let fake = server().await;
        let first = signed_in(&fake).await;
        first.settings.set("homesection0", Some("nextup"), true);
        soon("something to lose", || fake.state().preferences(USER_ID)["CustomPrefs"]["homesection0"] == json!("nextup")).await;
        drop(first);
        fake.rule(Rule { method: "GET", path: "/DisplayPreferences/".into(), answer: Answer::Status(500), ..Default::default() });
        let s = signed_in(&fake).await;
        s.settings.set_skip_back_length(5000);
        assert_eq!(s.settings.skip_back_length(), 5000, "in force at once");
        sleep(AFTER).await;
        assert_eq!(fake.state().preferences(USER_ID)["CustomPrefs"], json!({ "homesection0": "nextup" }), "nothing is sent over what is not known");
        fake.clear();
        s.account.retry();
        soon("both", || fake.state().preferences(USER_ID)["CustomPrefs"] == json!({ "homesection0": "nextup", "skipBackLength": "5000" })).await;
        assert_eq!(s.settings.get("homesection0", true).as_deref(), Some("nextup"));
    });
}

#[test]
fn news_of_the_user_is_heard() {
    run(async {
        let fake = server().await;
        let s = signed_in(&fake).await;
        soon("the socket", || fake.sockets() > 0).await;
        assert!(s.is_admin());
        let mut news = s.account.watch();
        s.account.change("next", |c| c.enable_next_episode_auto_play = Some(false));
        let user = |id: &str| json!({ "MessageType": "UserUpdated", "Data": { "Id": id, "Name": "demo", "Policy": { "IsAdministrator": false },
            "Configuration": { "SubtitleLanguagePreference": "ger", "EnableNextEpisodeAutoPlay": true } } });
        fake.push(user("somebody else"));
        fake.push(user(USER_ID));
        until(&mut news, "the news", |u| u.configuration.as_ref().is_some_and(|c| c.subtitle_language_preference.as_deref() == Some("ger"))).await;
        assert!(!s.is_admin());
        assert_eq!(s.configuration().enable_next_episode_auto_play, Some(false), "what is not saved yet stays");
    });
}
