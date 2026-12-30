//! Tests against the real libmpv (vendor/mpv or JELLYFIN_MPV_DIR).
use mpv::{Event, Mpv, Node};

fn setup() -> Mpv {
    if std::env::var("JELLYFIN_MPV_DIR").is_err() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/mpv");
        unsafe { std::env::set_var("JELLYFIN_MPV_DIR", dir) };
    }
    let m = Mpv::create().expect("libmpv loads");
    m.set_option("vo", "null").unwrap();
    m.set_option("ao", "null").unwrap();
    m.set_option("idle", "yes").unwrap();
    m.initialize().unwrap();
    m
}

#[test]
fn version_and_properties() {
    let m = setup();
    let (major, _minor) = Mpv::client_api_version().unwrap();
    assert_eq!(major, 2);
    m.set_property("volume", 42.0).unwrap();
    assert_eq!(m.get_f64("volume").unwrap(), 42.0);
    m.set_property("pause", true).unwrap();
    assert!(m.get_bool("pause").unwrap());
    let v = m.get_string("mpv-version").unwrap();
    assert!(v.starts_with("mpv"), "{v}");
    let r = m.command_node(&Node::Array(vec!["expand-text".into(), "${volume}".into()])).unwrap();
    assert_eq!(r.as_str(), Some("42"));
}

#[test]
fn plays_lavfi_source_and_emits_events() {
    let m = setup();
    m.observe_property(1, "duration").unwrap();
    m.command(&["loadfile", "av://lavfi:sine=frequency=440:duration=1"]).unwrap();
    let mut loaded = false;
    let mut ended = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline && !ended {
        match m.wait_event(0.5) {
            Some(Event::FileLoaded) => loaded = true,
            Some(Event::EndFile { reason, .. }) => {
                ended = true;
                assert_eq!(reason, mpv::EndFileReason::Eof);
            }
            _ => {}
        }
    }
    assert!(loaded && ended);
}

/// Addresses and headers have the sign-in in them, and errors end in the log.
#[test]
fn errors_name_what_was_asked_for_and_not_the_address() {
    let m = setup();
    let address = "http://h/x?ApiKey=tok123";
    let map = Node::Map([("name".into(), "loadfile".into()), ("url".into(), address.into()), ("flags".into(), "no such flag".into())].into());
    let list = Node::Array(vec!["loadfile".into(), address.into(), "no such flag".into()]);
    for (e, about) in [
        (m.command(&["loadfile", address, "no such flag"]).unwrap_err(), "loadfile"),
        (m.command_node(&map).unwrap_err(), "loadfile"),
        (m.command_node(&list).unwrap_err(), "loadfile"),
        (m.set_option("no-such-option", address).unwrap_err(), "no-such-option"),
        (m.set_property("no-such-property", address).unwrap_err(), "no-such-property"),
        (m.set_property_string("no-such-property", address).unwrap_err(), "no-such-property"),
    ] {
        let all = format!("{e} {e:?}");
        assert!(all.contains(about) && !all.contains("tok123"), "{all}");
    }
}
