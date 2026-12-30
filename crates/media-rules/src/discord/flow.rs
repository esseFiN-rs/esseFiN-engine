//! From one moment to the next: what the player says becomes what Discord should show.

use super::activity::{Activity, Playing, Private, Silent, build, decide};
use super::address::{About, PublicAddress};
use super::facts::{Facts, Kind, Level};
use super::pace::Progress;
use super::settings::{Link, Person, Picture};
use crate::spoilers::Tr;

/// The card of an item stays this long after its end, if another one follows.
const STAYS_MS: u64 = 8000;
/// How long a new item waits for its poster.
const POSTER_MS: u64 = 3000;
/// "Try it".
pub const TRY_MS: u64 = 30_000;

/// How long until the next question when the server did not say in which library an item is.
const ASK_AGAIN_MS: [u64; 4] = [3000, 10_000, 30_000, 60_000];

/// What plays now.
#[derive(Clone, Debug)]
pub struct Seen {
    /// Which item it is; never shown. What is known belongs to it, not to the last "started": the
    /// player names the next item a while before it says that it has started.
    pub item: String,
    pub facts: Facts,
    /// The item, its series, album and artists.
    pub ids: Vec<String>,
}

/// What was asked of the server about the item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub poster: Option<PublicAddress>,
    pub page: Option<(About, PublicAddress)>,
}

/// In which of the user's libraries an item is.
#[derive(Clone, Debug, PartialEq)]
pub enum Where {
    In(Vec<String>),
    /// The server answered, and it cannot be told from that.
    Unclear,
    NoAnswer,
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Want {
    /// Leave it as it is for a moment.
    Same,
    Show(Activity),
    Nothing(Silent),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub want: Want,
    /// Look again then, even if nothing happens.
    pub again: Option<u64>,
    /// To be asked: in which libraries is it?
    pub ask_libraries: bool,
    /// To be asked: where are its poster and its page?
    pub ask_found: bool,
}

#[derive(Default)]
struct Item {
    id: String,
    started: u64,
    /// The player has said so. Until then it was only seen.
    begun: bool,
    over: bool,
    /// Chosen by the user before: never shown.
    not_ours: bool,
    paused_since: Option<u64>,
    progress: Progress,
    libraries: Option<Vec<String>>,
    /// A question is under way.
    asking: bool,
    /// How often there was no answer, and when to ask again.
    failed: usize,
    ask_at: u64,
    unclear: bool,
    found: Option<Found>,
    found_asked: bool,
}

/// All times are milliseconds since 1970.
#[derive(Default)]
pub struct Flow {
    item: Item,
    /// The last card stays until then.
    stays: Option<u64>,
    trying: Option<(u64, Kind)>,
    /// Counts the items, so that a late answer is not taken for the next one.
    count: u64,
}

impl Flow {
    fn next(&mut self, item: Item) {
        self.item = item;
        self.count += 1;
    }

    /// The player says that this item has started.
    pub fn started(&mut self, id: &str, now: u64) {
        // Seen a moment before: what was asked about it counts.
        if self.item.id == id && !self.item.begun && !self.item.over {
            self.item.begun = true;
        } else {
            self.next(Item { id: id.to_owned(), started: now, begun: true, ..Default::default() });
        }
    }

    /// The same item with another stream.
    pub fn goes_on(&mut self) {
        self.item.over = self.item.not_ours;
        self.stays = None;
    }

    /// Somebody else is next. What plays was chosen by the user before, whose choices do not count
    /// any more: it is not shown until something else starts.
    pub fn another_user(&mut self, id: &str) {
        self.next(Item { id: id.to_owned(), begun: true, over: true, not_ours: true, ..Default::default() });
        self.stays = None;
        self.trying = None;
    }

    /// The player still names it, but it is over, or it was chosen by the user before.
    pub fn is_over(&self, id: &str) -> bool {
        self.item.over && self.item.id == id
    }

    pub fn stopped(&mut self, next: bool, now: u64) {
        self.item.over = true;
        self.stays = next.then_some(now + STAYS_MS);
    }

    /// Which item it is, for the answers.
    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn libraries(&mut self, count: u64, answer: Where, now: u64) {
        if count != self.count {
            return;
        }
        let item = &mut self.item;
        item.asking = false;
        match answer {
            Where::In(l) if !l.is_empty() => item.libraries = Some(l),
            Where::In(_) | Where::Unclear => item.unclear = true,
            Where::NoAnswer => {
                item.ask_at = now + ASK_AGAIN_MS[item.failed.min(ASK_AGAIN_MS.len() - 1)];
                item.failed += 1;
            }
        }
    }

    pub fn found(&mut self, count: u64, found: Found) {
        if count == self.count {
            self.item.found = Some(found);
        }
    }

    /// Shows an example for a while.
    pub fn try_it(&mut self, kind: Kind, now: u64) {
        self.trying = Some((now, kind));
    }

    /// Which example is tried now.
    pub fn tried_kind(&self, now: u64) -> Option<Kind> {
        self.trying.filter(|_| self.is_trying(now)).map(|(_, k)| k)
    }

    pub fn is_trying(&self, now: u64) -> bool {
        self.trying.is_some_and(|(from, _)| (from..from + TRY_MS).contains(&now))
    }

    pub fn stop_trying(&mut self) {
        self.trying = None;
    }

    /// Another item than before: nothing is known about it yet.
    fn see(&mut self, id: &str, now: u64) {
        if self.item.id != id {
            self.next(Item { id: id.to_owned(), started: now, ..Default::default() });
        }
    }

    /// The example, while it is tried.
    fn tried(&self, person: &Person, private: &Private, tr: Tr, now: u64) -> Option<(Want, u64)> {
        let (from, kind) = self.trying.filter(|_| self.is_trying(now))?;
        let mut facts = Facts::example(kind);
        facts.position += (now - from) as f64 / 1000.0;
        let a = build(&facts, &person.look, &private.hosts, tr, now);
        Some((if a.has(private) { Want::Nothing(Silent::Private) } else { Want::Show(a) }, from + TRY_MS))
    }

    /// What plays, as far as it is known, for the preview too.
    pub fn playing(&mut self, seen: Seen, now: u64) -> Playing {
        self.see(&seen.item, now);
        let mut facts = seen.facts;
        let item = &mut self.item;
        item.paused_since = facts.paused.then(|| item.paused_since.unwrap_or(now));
        facts.progress = item.progress.at(now, facts.position, facts.length);
        if let Some(f) = &item.found {
            (facts.poster, facts.page) = (f.poster.clone(), f.page.clone());
        }
        let paused_secs = item.paused_since.map_or(0, |s| now.saturating_sub(s) / 1000);
        Playing { facts, ids: seen.ids, libraries: item.libraries.clone(), paused_secs }
    }

    /// `idle`: somebody could be looking for something to watch (the window is there).
    pub fn plan(&mut self, person: &Person, seen: Option<Seen>, idle: bool, private: &Private, tr: Tr, now: u64) -> Plan {
        let quiet = |want| Plan { want, again: None, ask_libraries: false, ask_found: false };
        if !person.is_set_up() || person.hidden {
            self.trying = None;
            return quiet(Want::Nothing(match (person.on, person.id.is_empty()) {
                (false, _) => Silent::Off,
                (_, true) => Silent::NoId,
                _ => Silent::Hidden,
            }));
        }
        if let Some(s) = &seen {
            self.see(&s.item, now);
        }
        let seen = seen.filter(|_| !self.item.over);
        let tried = self.tried(person, private, tr, now);
        if tried.is_none() {
            self.trying = None;
        }
        let Some(seen) = seen else {
            if let Some((want, until)) = tried {
                return Plan { again: Some(until), ..quiet(want) };
            }
            if let Some(until) = self.stays.filter(|t| *t > now) {
                return Plan { again: Some(until), ..quiet(Want::Same) };
            }
            self.stays = None;
            let browsing = Playing { facts: Facts::new(Kind::Browsing), ids: Vec::new(), libraries: None, paused_secs: 0 };
            let shown = person.look.shows(Kind::Browsing).then_some(browsing);
            let want = match decide(person, shown.as_ref().filter(|_| idle), private, tr, now) {
                Ok(a) => Want::Show(a),
                Err(s) => Want::Nothing(s),
            };
            // (Nobody tells when the window goes to the tray.)
            return Plan { again: shown.is_some().then_some(now + 15_000), ..quiet(want) };
        };
        let kind = seen.facts.kind;
        let playing = self.playing(seen, now);
        let said = decide(person, Some(&playing), private, tr, now);
        let item = &mut self.item;
        let mut plan = quiet(Want::Same);
        if said == Err(Silent::UnknownLibrary) && !item.asking && !item.unclear {
            if now >= item.ask_at {
                (item.asking, plan.ask_libraries) = (true, true);
            } else {
                plan.again = Some(item.ask_at);
            }
        }
        let look = &person.look;
        let has_page = matches!(kind, Kind::Film | Kind::Episode | Kind::Music) && look.level == Level::Everything;
        let waits = has_page && item.found.is_none() && (look.picture == Picture::Poster || look.link != Link::Off);
        match said {
            Ok(a) => {
                self.trying = None;
                plan.ask_found = waits && !std::mem::replace(&mut item.found_asked, true);
                let until = item.started + POSTER_MS;
                if waits && now < until {
                    plan.again = Some(until);
                } else {
                    plan.want = Want::Show(a);
                    if let (Some(since), Some(limit)) = (item.paused_since, look.paused.limit()) {
                        plan.again = Some(since + limit * 1000);
                    }
                }
            }
            Err(s) => match tried {
                // (Nothing of what plays is shown, so there is room for the example.)
                Some((want, until)) => (plan.want, plan.again) = (want, Some(plan.again.map_or(until, |t| t.min(until)))),
                None => plan.want = Want::Nothing(s),
            },
        }
        if plan.want != Want::Same {
            self.stays = None;
        }
        plan
    }
}

#[cfg(test)]
mod tests {
    use super::super::settings::Paused;
    use super::*;

    const T0: u64 = 1_800_000_000_000;

    fn tr(k: &str, _: &[&str]) -> String {
        k.to_owned()
    }

    fn person() -> Person {
        Person { on: true, id: "1200000000000000000".into(), ..Default::default() }
    }

    fn film(title: &str) -> Option<Seen> {
        let facts = Facts { title: title.into(), length: Some(6000.0), ..Facts::new(Kind::Film) };
        Some(Seen { item: "a1".into(), facts, ids: vec!["a1".into()] })
    }

    fn paused(title: &str) -> Option<Seen> {
        film(title).map(|s| Seen { facts: Facts { paused: true, ..s.facts }, ..s })
    }

    fn plan(f: &mut Flow, p: &Person, seen: Option<Seen>, at: u64) -> Plan {
        f.plan(p, seen, true, &Private::default(), &tr, T0 + at)
    }

    fn title(p: &Plan) -> &str {
        match &p.want {
            Want::Show(a) => &a.first,
            Want::Same => "(same)",
            Want::Nothing(_) => "(nothing)",
        }
    }

    #[test]
    fn a_new_item_waits_for_its_poster_but_not_for_long() {
        let (mut f, p) = (Flow::default(), person());
        f.started("a1", T0);
        let a = plan(&mut f, &p, film("Heat"), 0);
        assert_eq!((title(&a), a.again, a.ask_found, a.ask_libraries), ("(same)", Some(T0 + 3000), true, false));
        // Asked once.
        assert!(!plan(&mut f, &p, film("Heat"), 1000).ask_found);
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 3000)), "Heat");
        // It comes later: the card gets it.
        let poster = PublicAddress::poster("https://image.tmdb.org/t/p/original/a.jpg");
        f.found(f.count(), Found { poster: poster.clone(), page: None });
        let Want::Show(a) = plan(&mut f, &p, film("Heat"), 5000).want else { panic!() };
        assert_eq!(a.picture.as_deref(), poster.as_ref().map(|p| p.as_str()));
    }

    #[test]
    fn a_late_answer_is_not_for_the_next_item() {
        let (mut f, p) = (Flow::default(), person());
        f.started("a1", T0);
        let old = f.count();
        f.started("a1", T0 + 100);
        f.found(old, Found { poster: PublicAddress::poster("https://image.tmdb.org/t/p/original/a.jpg"), page: None });
        f.libraries(old, Where::In(vec!["l1".into()]), T0 + 150);
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 200)), "(same)");
        assert_eq!(f.item.libraries, None);
    }

    #[test]
    fn who_wants_neither_poster_nor_link_asks_for_neither() {
        let mut p = person();
        (p.look.picture, p.look.link) = (Picture::Icon, Link::Off);
        let mut f = Flow::default();
        f.started("a1", T0);
        let a = plan(&mut f, &p, film("Heat"), 0);
        assert_eq!((title(&a), a.ask_found), ("Heat", false));
        let mut p = person();
        p.look.level = Level::TitleOnly;
        assert!(!plan(&mut f, &p, film("Heat"), 0).ask_found);
    }

    #[test]
    fn between_two_items_the_card_stays_for_a_while() {
        let (mut f, p) = (Flow::default(), person());
        f.started("a1", T0);
        f.found(f.count(), Found::default());
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 0)), "Heat");
        f.stopped(true, T0 + 1000);
        let a = plan(&mut f, &p, None, 1000);
        assert_eq!((title(&a), a.again), ("(same)", Some(T0 + 9000)));
        assert_eq!(plan(&mut f, &p, None, 9000).want, Want::Nothing(Silent::Nothing));
        // The end of the last one: at once, even if the player still names it.
        f.started("a1", T0 + 10_000);
        f.found(f.count(), Found::default());
        f.stopped(false, T0 + 11_000);
        assert_eq!(plan(&mut f, &p, film("Heat"), 11_000).want, Want::Nothing(Silent::Nothing));
        f.goes_on();
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 12_000)), "Heat");
    }

    #[test]
    fn a_left_out_item_takes_the_card_of_the_one_before_away_at_once() {
        let (mut f, mut p) = (Flow::default(), person());
        p.left_out.items.insert("a1".into(), "Heat".into());
        f.stopped(true, T0);
        assert_eq!(title(&plan(&mut f, &p, None, 100)), "(same)");
        f.started("a1", T0 + 200);
        assert_eq!(plan(&mut f, &p, film("Heat"), 200).want, Want::Nothing(Silent::LeftOut));
    }

    #[test]
    fn a_library_that_is_not_known_shows_nothing_until_it_is() {
        let (mut f, mut p) = (Flow::default(), person());
        p.left_out.libraries.insert("l1".into(), "Home videos".into());
        f.started("a1", T0);
        f.found(f.count(), Found::default());
        let a = plan(&mut f, &p, film("Heat"), 0);
        assert_eq!((a.want, a.ask_libraries, a.ask_found), (Want::Nothing(Silent::UnknownLibrary), true, false));
        assert!(!plan(&mut f, &p, film("Heat"), 1).ask_libraries);
        // No answer: nothing is shown, and it is asked again by itself, less and less often.
        let mut at = 10;
        for wait in [3000, 10_000, 30_000, 60_000, 60_000] {
            f.libraries(f.count(), Where::NoAnswer, T0 + at);
            let a = plan(&mut f, &p, film("Heat"), at + 1);
            assert_eq!((a.want, a.ask_libraries, a.again), (Want::Nothing(Silent::UnknownLibrary), false, Some(T0 + at + wait)));
            at += wait;
            assert!(plan(&mut f, &p, film("Heat"), at).ask_libraries);
        }
        f.libraries(f.count(), Where::In(vec!["L-1".into()]), T0 + at);
        assert_eq!(plan(&mut f, &p, film("Heat"), at).want, Want::Nothing(Silent::LeftOut));
        f.libraries(f.count(), Where::In(vec!["l2".into()]), T0 + at);
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), at)), "Heat");
        // An answer that does not tell will be the same the next time.
        f.started("a1", T0 + at);
        assert!(plan(&mut f, &p, film("Heat"), at).ask_libraries);
        f.libraries(f.count(), Where::Unclear, T0 + at);
        let a = plan(&mut f, &p, film("Heat"), at + 99_000);
        assert_eq!((a.want, a.ask_libraries, a.again), (Want::Nothing(Silent::UnknownLibrary), false, None));
    }

    #[test]
    fn a_long_pause_takes_it_away_and_playing_brings_it_back() {
        let (mut f, mut p) = (Flow::default(), person());
        f.started("a1", T0);
        f.found(f.count(), Found::default());
        let a = plan(&mut f, &p, paused("Heat"), 1000);
        assert_eq!((title(&a), a.again), ("Heat", Some(T0 + 601_000)));
        assert_eq!(title(&plan(&mut f, &p, paused("Heat"), 600_000)), "Heat");
        assert_eq!(plan(&mut f, &p, paused("Heat"), 601_000).want, Want::Nothing(Silent::Paused));
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 700_000)), "Heat");
        // A new pause counts from its own beginning.
        assert_eq!(title(&plan(&mut f, &p, paused("Heat"), 700_100)), "Heat");
        p.look.paused = Paused::AtOnce;
        assert_eq!(plan(&mut f, &p, paused("Heat"), 700_200).want, Want::Nothing(Silent::Paused));
        p.look.paused = Paused::Keep;
        let a = plan(&mut f, &p, paused("Heat"), 99_000_000);
        assert_eq!((title(&a), a.again), ("Heat", None));
    }

    #[test]
    fn off_hidden_and_without_an_id_nothing_is_asked_and_nothing_shown() {
        let mut f = Flow::default();
        f.started("a1", T0);
        for (p, why) in [
            (Person { on: false, ..person() }, Silent::Off),
            (Person { id: String::new(), ..person() }, Silent::NoId),
            (Person { hidden: true, ..person() }, Silent::Hidden),
        ] {
            f.try_it(Kind::Film, T0);
            let a = plan(&mut f, &p, film("Heat"), 0);
            assert_eq!(a, Plan { want: Want::Nothing(why), again: None, ask_libraries: false, ask_found: false });
            assert!(!f.is_trying(T0));
        }
    }

    #[test]
    fn trying_shows_an_example_for_half_a_minute() {
        let (mut f, p) = (Flow::default(), person());
        f.try_it(Kind::Episode, T0);
        let a = plan(&mut f, &p, None, 0);
        assert_eq!((title(&a), a.again), ("Severance", Some(T0 + 30_000)));
        // The bar runs on: the same beginning.
        let Want::Show(b) = plan(&mut f, &p, None, 20_000).want else { panic!() };
        assert!(matches!(a.want, Want::Show(a) if a.same(&b)));
        assert_eq!(plan(&mut f, &p, None, 30_000).want, Want::Nothing(Silent::Nothing));
        // What really plays comes first.
        f.try_it(Kind::Episode, T0 + 40_000);
        f.started("a1", T0 + 41_000);
        f.found(f.count(), Found::default());
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 41_000)), "Heat");
        assert!(!f.is_trying(T0 + 41_000));
    }

    #[test]
    fn browsing_only_when_wanted_and_with_a_window() {
        let (mut f, mut p) = (Flow::default(), person());
        assert_eq!(plan(&mut f, &p, None, 0).want, Want::Nothing(Silent::Nothing));
        p.look.kinds.insert(Kind::Browsing, true);
        let a = plan(&mut f, &p, None, 0);
        assert_eq!((title(&a), a.again), ("DiscordOnBrowsing", Some(T0 + 15_000)));
        let a = f.plan(&p, None, false, &Private::default(), &tr, T0);
        assert_eq!(a.want, Want::Nothing(Silent::Nothing));
    }

    fn song(id: &str) -> Option<Seen> {
        Some(Seen { item: id.into(), facts: Facts { title: id.into(), length: Some(300.0), ..Facts::new(Kind::Music) }, ids: vec![id.into()] })
    }

    /// The player names the next song seconds before it says that it has started.
    #[test]
    fn an_item_is_judged_by_its_own_library_before_it_has_started() {
        let (mut f, mut p) = (Flow::default(), person());
        p.left_out.libraries.insert("l1".into(), "Private".into());
        f.started("open", T0);
        assert!(plan(&mut f, &p, song("open"), 0).ask_libraries);
        f.libraries(f.count(), Where::In(vec!["l2".into()]), T0);
        f.found(f.count(), Found::default());
        assert_eq!(title(&plan(&mut f, &p, song("open"), 10)), "open");
        let a = plan(&mut f, &p, song("secret"), 20_000);
        assert_eq!((a.want, a.ask_libraries), (Want::Nothing(Silent::UnknownLibrary), true));
        // Its start is not a third item: what was asked counts, and is not asked again.
        let count = f.count();
        f.started("secret", T0 + 28_000);
        assert_eq!((f.count(), plan(&mut f, &p, song("secret"), 28_000).ask_libraries), (count, false));
        f.libraries(count, Where::In(vec!["l1".into()]), T0 + 28_100);
        assert_eq!(plan(&mut f, &p, song("secret"), 28_100).want, Want::Nothing(Silent::LeftOut));
        // The same song once more is a new one.
        f.started("secret", T0 + 60_000);
        assert_ne!(f.count(), count);
        // The preview asks in the same way.
        assert_eq!(f.playing(song("open").unwrap(), T0 + 61_000).libraries, None);
    }

    #[test]
    fn what_the_user_before_chose_is_not_shown() {
        let (mut f, p) = (Flow::default(), person());
        f.started("a1", T0);
        let old = f.count();
        f.another_user("a1");
        f.found(old, Found { poster: PublicAddress::poster("https://image.tmdb.org/t/p/original/a.jpg"), page: None });
        assert_eq!(f.item.found, None, "a late answer is not for the next one");
        assert_eq!(plan(&mut f, &p, film("Heat"), 5000).want, Want::Nothing(Silent::Nothing));
        assert!(f.is_over("a1") && !f.is_over("a2"));
        // Another quality or track does not make it theirs.
        f.goes_on();
        assert_eq!(plan(&mut f, &p, film("Heat"), 9000).want, Want::Nothing(Silent::Nothing));
        f.started("a1", T0 + 10_000);
        f.found(f.count(), Found::default());
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 10_000)), "Heat");
    }

    #[test]
    fn questions_under_way_are_not_asked_again() {
        let (mut f, mut p) = (Flow::default(), person());
        f.started("a1", T0);
        assert!(plan(&mut f, &p, film("Heat"), 0).ask_found);
        for i in 1..12 {
            p.look.set_text(Kind::Film, super::super::settings::Line::Second, &"x".repeat(i as usize));
            assert!(!plan(&mut f, &p, film("Heat"), i * 100).ask_found);
        }
        p.left_out.libraries.insert("l1".into(), "Private".into());
        assert!(plan(&mut f, &p, film("Heat"), 2000).ask_libraries);
        assert!(!plan(&mut f, &p, film("Heat"), 90_000).ask_libraries);
    }

    #[test]
    fn trying_works_while_what_plays_is_not_shown() {
        let (mut f, mut p) = (Flow::default(), person());
        p.look.paused = Paused::AtOnce;
        f.started("a1", T0);
        f.found(f.count(), Found::default());
        assert_eq!(plan(&mut f, &p, paused("Heat"), 0).want, Want::Nothing(Silent::Paused));
        f.try_it(Kind::Episode, T0 + 1000);
        let a = plan(&mut f, &p, paused("Heat"), 1000);
        assert_eq!((title(&a), a.again), ("Severance", Some(T0 + 31_000)));
        assert_eq!((f.tried_kind(T0 + 1000), f.tried_kind(T0 + 31_000)), (Some(Kind::Episode), None));
        // Playing goes on: that comes first, and the example does not come back.
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 5000)), "Heat");
        assert_eq!(plan(&mut f, &p, paused("Heat"), 6000).want, Want::Nothing(Silent::Paused));
        p.look.kinds.insert(Kind::Film, false);
        f.try_it(Kind::Film, T0 + 7000);
        assert_eq!(title(&plan(&mut f, &p, film("Heat"), 7000)), "Dune: Part Two");
        assert_eq!(plan(&mut f, &p, film("Heat"), 37_000).want, Want::Nothing(Silent::KindOff));
    }
}
