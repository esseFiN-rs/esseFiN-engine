//! Fetching pictures, against the pretend server.

use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use essefin_engine::jellyfin::connection::client_for;
use essefin_engine::jellyfin::pictures::{MemCache, Pictures, cache_key, prune};
use essefin_engine::runtime;
use fake_server::{Answer, Fake, Rule, TOKEN};
use futures_util::FutureExt as _;
use jellyfin_api::{Client, DeviceInfo};
use serde_json::json;
use tokio::sync::Semaphore;

fn run(test: impl Future<Output = ()>) {
    runtime::handle().block_on(test);
}

/// A folder of its own, gone at the end.
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("essefin-pictures-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
    fn files(&self) -> Vec<PathBuf> {
        std::fs::read_dir(&self.0).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn client(fake: &Fake) -> Client {
    let device = DeviceInfo { client: "esseFiN".into(), device: "test".into(), device_id: "t".into(), version: "0".into() };
    let c = client_for(&device, &format!("http://{}", fake.addr)).unwrap();
    c.set_token(Some(TOKEN.into()));
    c
}

/// 300 × 450.
fn poster(fake: &Fake, token: &str) -> String {
    format!("http://{}/Items/00000000000000000000000000000064/Images/Primary?tag=p1&ApiKey={token}", fake.addr)
}

fn asked(fake: &Fake) -> usize {
    fake.seen().iter().filter(|r| r.path.contains("/Images/")).count()
}

#[test]
fn the_second_load_makes_no_request() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("second"));
        let first = Pictures::new(dir.0.clone()).load(client(&fake), poster(&fake, TOKEN), 100).await.expect("a picture");
        // Nor after the program was started again, nor after signing in again.
        for token in [TOKEN, "another"] {
            let again = Pictures::new(dir.0.clone()).load(client(&fake), poster(&fake, token), 100).await.expect("the kept one");
            assert_eq!((again.width, again.height), (first.width, first.height));
        }
        assert_eq!(asked(&fake), 1);
    });
}

#[test]
fn a_picture_is_there_as_a_file_for_others() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("file"));
        let pictures = Pictures::new(dir.0.clone());
        let file = pictures.file(client(&fake), poster(&fake, TOKEN), 100).await.expect("a file");
        assert_eq!(dir.files(), std::slice::from_ref(&file));
        let shown = image::ImageReader::open(&file).unwrap().with_guessed_format().unwrap().decode().unwrap();
        assert_eq!(shown.width(), 100);
        // The same one, without asking again.
        assert_eq!(pictures.file(client(&fake), poster(&fake, TOKEN), 100).await, Some(file));
        assert_eq!(asked(&fake), 1);
        // What the server does not have is no file.
        fake.rule(Rule { path: "/Items/".into(), answer: Answer::Status(404), ..Default::default() });
        assert_eq!(pictures.file(client(&fake), poster(&fake, TOKEN), 200).await, None);
    });
}

#[test]
fn ten_loads_at_once_make_one_request() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("ten"));
        fake.rule(Rule { path: "/Items/".into(), answer: Answer::Held, ..Default::default() });
        let (pictures, begun) = (Pictures::new(dir.0.clone()), Arc::new(Semaphore::new(0)));
        let loads: Vec<_> = (0..10)
            .map(|_| {
                let (p, c, url, begun) = (pictures.clone(), client(&fake), poster(&fake, TOKEN), begun.clone());
                tokio::spawn(async move {
                    let mut load = pin!(p.load(c, url, 100));
                    assert!(load.as_mut().now_or_never().is_none(), "the server has not answered yet");
                    begun.add_permits(1);
                    load.await
                })
            })
            .collect();
        // However busy the computer is: all ten wait before there is an answer.
        let _all = tokio::time::timeout(Duration::from_secs(10), begun.acquire_many(10)).await.expect("all have begun").unwrap();
        fake.let_go();
        let mut got = Vec::new();
        for l in loads {
            got.push(l.await.unwrap().expect("a picture"));
        }
        assert!(got.iter().all(|p| Arc::ptr_eq(p, &got[0])), "all have the same one");
        assert_eq!(asked(&fake), 1);
        drop(got);
        // It is not kept in memory: the next one comes from the disk.
        assert!(pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.is_some());
        assert_eq!(asked(&fake), 1);
    });
}

#[test]
fn a_picture_is_no_wider_than_asked_for() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("width"));
        let pictures = Pictures::new(dir.0.clone());
        for (max_w, size) in [(100, (100, 150)), (1000, (300, 450)), (0, (300, 450))] {
            let p = pictures.load(client(&fake), poster(&fake, TOKEN), max_w).await.unwrap();
            assert_eq!((p.width, p.height), size, "at most {max_w}");
            assert_eq!(p.rgba.len(), (p.width * p.height * 4) as usize);
        }
    });
}

#[test]
fn what_is_no_picture_gives_none_and_is_not_kept() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("none"));
        let pictures = Pictures::new(dir.0.clone());
        for other in [Answer::Json(json!({ "no": "picture" })), Answer::Status(404), Answer::Status(500)] {
            fake.rule(Rule { path: "/Items/".into(), answer: other.clone(), ..Default::default() });
            assert!(pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.is_none(), "{other:?}");
        }
        assert_eq!(dir.files(), Vec::<PathBuf>::new());
        // The next try is not spoiled by it.
        fake.clear();
        assert!(pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.is_some());
    });
}

#[test]
fn a_damaged_file_is_fetched_again() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("damaged"));
        let pictures = Pictures::new(dir.0.clone());
        pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.unwrap();
        std::fs::write(&dir.files()[0], b"cut sho").unwrap();
        assert!(pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.is_some());
        assert_eq!(asked(&fake), 2);
    });
}

#[test]
fn the_token_is_in_no_file() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("token"));
        Pictures::new(dir.0.clone()).load(client(&fake), poster(&fake, TOKEN), 100).await.unwrap();
        let files = dir.files();
        assert_eq!(files.len(), 1);
        assert!(!files[0].to_string_lossy().contains(TOKEN));
        assert!(!String::from_utf8_lossy(&std::fs::read(&files[0]).unwrap()).contains(TOKEN));
        assert_eq!(cache_key("http://h/Items/1/Images/Primary?tag=a&ApiKey=secret"), "http://h/Items/1/Images/Primary?tag=a");
        assert_eq!(cache_key("http://h/x?api_key=s"), "http://h/x");
        // Of a client without an address.
        assert!(!cache_key("/Items/1/Images/Primary?tag=a&ApiKey=secret").contains("secret"));
    });
}

#[test]
fn the_pictures_used_longest_ago_make_room() {
    let dir = Dir::new("room");
    std::fs::create_dir_all(&dir.0).unwrap();
    for (name, age) in [("old", 30), ("older", 60), ("new", 1)] {
        let file = std::fs::File::create(dir.0.join(name)).unwrap();
        file.set_len(400).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
    }
    prune(&dir.0, 1200);
    assert_eq!(dir.files().len(), 3, "they fit");
    prune(&dir.0, 900);
    let mut left: Vec<_> = dir.files().iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["new", "old"]);
    prune(&dir.0.join("nothing here"), 0);
}

#[test]
fn mem_cache_evicts_least_recent_by_bytes() {
    let mut c: MemCache<&str, u32> = MemCache::new(100);
    c.put("a", 1, 40);
    c.put("b", 2, 40);
    assert_eq!(c.get(&"a"), Some(1)); // a is now most recent
    c.put("c", 3, 40);
    assert_eq!((c.get(&"b"), c.get(&"a"), c.get(&"c"), c.bytes()), (None, Some(1), Some(3), 80));
    c.put("huge", 4, 101);
    assert_eq!((c.get(&"huge"), c.bytes()), (None, 80));
    // The same key again counts once.
    c.put("a", 5, 60);
    assert_eq!((c.get(&"a"), c.bytes()), (Some(5), 100));
}
