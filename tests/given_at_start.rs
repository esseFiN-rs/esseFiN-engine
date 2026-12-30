//! What a program says at its start holds on every thread. This is a test of
//! the library as programs get it: inside the engine's own tests a setting is
//! seen by the test that gave it alone.

use symphh_engine::{config, program};

/// One test only, as the settings are the whole process's.
#[test]
fn every_thread_sees_what_was_given_at_the_start() {
    let root = std::env::temp_dir().join(format!("symphh-given-at-start-{}", std::process::id()));
    let given = config::Dirs { config: root.join("config"), data: root.join("data"), cache: root.join("cache") };
    config::set_dirs(given.clone());
    symphh_engine::sources::set_device("Phone");
    program::set_client("symphh-test", "9.9.9");

    let seen = std::thread::spawn(|| {
        let dirs = [config::config_dir(), config::data_dir(), config::cache_dir()].map(|dir| dir.unwrap());
        let made = dirs.iter().all(|dir| dir.is_dir());
        (dirs, made, program::device(), program::client())
    });
    let (dirs, made, device, client) = seen.join().unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(dirs, [given.config, given.data, given.cache]);
    assert!(made, "a folder that was given was not made");
    assert_eq!(device, "Phone");
    assert_eq!((client.name.as_str(), client.version.as_str()), ("symphh-test", "9.9.9"));
}
