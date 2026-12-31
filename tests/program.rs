//! In a process of its own: it is said once for a whole program.

use essefin_engine::program::{Folders, reach_servers, set_up};
use essefin_engine::settings::desktop::{DesktopSettings, detect_cert_bundle_path};
use serde_json::Value;
use symphh_engine::{config, program};

/// Without this sympHH's folders are used, and its `secrets.json` where there is no keychain.
#[test]
fn nothing_goes_into_symphhs_folders() {
    let root = std::env::temp_dir().join(format!("essefin-program-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    set_up("esseFiN", "1.2.3", Folders { config: root.join("a"), data: root.join("b"), cache: root.join("c") });
    let found = [config::config_dir().unwrap(), config::data_dir().unwrap(), config::cache_dir().unwrap()];
    assert_eq!(found, [root.join("a"), root.join("b"), root.join("c")]);
    assert_eq!(program::user_agent(), "esseFiN/1.2.3");
    // Servers and mpv hear one name.
    let agent = jellyfin_api::user_agent().unwrap();
    assert!(agent.starts_with("esseFiN/1.2.3 (") && agent.ends_with(".0.0.0"), "{agent}");

    // What the settings say of certificates counts for the servers too, not for mpv alone.
    let settings = DesktopSettings::in_memory();
    reach_servers(&settings);
    assert!(!jellyfin_api::accept_invalid_certs());
    assert_eq!(jellyfin_api::ca_bundle(), detect_cert_bundle_path());
    settings.set("main", "autodetectCertBundle", Value::Bool(false));
    reach_servers(&settings);
    assert_eq!(jellyfin_api::ca_bundle(), None);
    settings.set("main", "autodetectCertBundle", Value::Bool(true));
    settings.set("main", "ignoreSSLErrors", Value::Bool(true));
    reach_servers(&settings);
    assert!(jellyfin_api::accept_invalid_certs());
    assert_eq!(jellyfin_api::ca_bundle(), None);
    std::fs::remove_dir_all(&root).unwrap();
}
