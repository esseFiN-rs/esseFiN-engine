//! In a process of its own: it is said once for a whole program.

use essefin_engine::program::{Folders, set_up};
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
    std::fs::remove_dir_all(&root).unwrap();
}
