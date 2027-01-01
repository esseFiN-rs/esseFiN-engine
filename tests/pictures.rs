//! Fetching pictures, against the pretend server.

use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use essefin_engine::jellyfin::connection::client_for;
use essefin_engine::jellyfin::pictures::{MemCache, Pictures, Stored, cache_key, prune};
use essefin_engine::preferences::{Kind, pictures as rows};
use essefin_engine::runtime;
use essefin_engine::settings::app::AppSettings;
use essefin_engine::text::Texts;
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
    let (old, older, new) = (kept(&dir, 1, 400, 30), kept(&dir, 2, 400, 60), kept(&dir, 3, 400, 1));
    assert_eq!(prune(&dir.0, 1200), 0);
    assert_eq!(dir.files().len(), 3, "they fit");
    assert_eq!(prune(&dir.0, 900), 400);
    assert!(new.exists() && old.exists() && !older.exists());
    // A tenth stays free, so that not every new one needs room.
    assert_eq!((prune(&dir.0, 799), old.exists(), new.exists()), (400, false, true));
    assert_eq!(prune(&dir.0.join("nothing here"), 0), 0);
}

/// A kept picture as the store names it, of so many bytes, used so many seconds ago.
fn kept(dir: &Dir, n: u32, bytes: u64, age: u64) -> PathBuf {
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join(format!("{n:064x}_400"));
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(bytes).unwrap();
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
    path
}

async fn until(what: &str, is_so: impl Fn() -> bool) {
    for _ in 0..1000 {
        if is_so() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("waited for {what}");
}

const MB: u64 = 1024 * 1024;

/// Nothing else that somebody put into the folder is touched, whatever it is.
#[test]
fn only_pictures_of_the_store_go() {
    run(async {
        let (dir, outside) = (Dir::new("foreign"), Dir::new("outside"));
        let (picture, far) = (kept(&dir, 1, 10, 9), kept(&outside, 2, 10, 9));
        let foreign = [dir.0.join("holiday.jpg"), dir.0.join(format!("{}_400", "x".repeat(64))), dir.0.join(format!("{:064x}_400.bak", 3))];
        for file in &foreign {
            std::fs::write(file, b"mine").unwrap();
        }
        let below = dir.0.join(format!("{:064x}_500", 4));
        std::fs::create_dir(&below).unwrap();
        std::fs::write(below.join("more.txt"), b"mine").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&far, dir.0.join(format!("{:064x}_600", 5))).unwrap();
        // One that is being written, and one that a killed program left.
        let (fresh, left) = (dir.0.join(format!("{:064x}_400.tmp12-0", 6)), dir.0.join(format!("{:064x}_400.tmp12-1", 7)));
        std::fs::write(&fresh, b"half").unwrap();
        let file = std::fs::File::create(&left).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(7200)).unwrap();

        let pictures = Pictures::new(dir.0.clone());
        let stored = pictures.stored();
        assert_eq!(*stored.borrow(), Stored::default(), "nobody asked yet");
        pictures.count();
        until("the count", || stored.borrow().used == Some(10)).await;
        pictures.clear();
        until("the end of it", || *stored.borrow() == Stored { used: Some(0), freed: Some(10) }).await;
        assert!(!picture.exists() && !left.exists() && fresh.exists() && far.exists() && below.join("more.txt").exists());
        assert!(foreign.iter().all(|f| f.exists()));
        #[cfg(unix)]
        assert!(dir.0.join(format!("{:064x}_600", 5)).is_symlink());
        // Counted again, nothing was freed.
        pictures.count();
        until("the other count", || *stored.borrow() == Stored { used: Some(0), freed: None }).await;
    });
}

#[test]
fn a_lower_limit_holds_at_once_and_none_keeps_nothing() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("limit"));
        let (old, new) = (kept(&dir, 1, 200 * MB, 60), kept(&dir, 2, 200 * MB, 30));
        let pictures = Pictures::new(dir.0.clone());
        pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.unwrap();
        pictures.set_limit(512);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(old.exists() && new.exists(), "they fit");
        pictures.set_limit(256);
        until("room", || !old.exists()).await;
        assert!(new.exists() && dir.files().len() == 2);
        pictures.set_limit(0);
        until("nothing", || dir.files().is_empty()).await;
        // Pictures come as before, each time from the server.
        for asked_before in [1, 2] {
            assert_eq!(asked(&fake), asked_before);
            assert!(pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.is_some());
            assert_eq!(dir.files(), Vec::<PathBuf>::new());
        }
        assert_eq!(pictures.file(client(&fake), poster(&fake, TOKEN), 100).await, None);
    });
}

/// The folder is not only looked at when the program starts.
#[test]
fn what_is_written_makes_room_for_itself() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("written"));
        let pictures = Pictures::new(dir.0.clone());
        pictures.set_limit(256);
        pictures.load(client(&fake), poster(&fake, TOKEN), 100).await.unwrap();
        let old = kept(&dir, 1, 260 * MB, 60);
        // (A picture of 26 MB: nothing behind its end is read.)
        let bytes = {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(4, 4).write_to(&mut png, image::ImageFormat::Png).unwrap();
            let mut png = png.into_inner();
            png.resize(26 * MB as usize, 0);
            png
        };
        fake.rule(Rule { path: "/Items/".into(), answer: Answer::Bytes(bytes), ..Default::default() });
        pictures.load(client(&fake), poster(&fake, TOKEN), 101).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(old.exists(), "26 MB are not much");
        pictures.load(client(&fake), poster(&fake, TOKEN), 102).await.unwrap();
        until("room", || !old.exists()).await;
        assert_eq!(dir.files().len(), 3);
    });
}

#[test]
fn clearing_while_pictures_come_breaks_none() {
    run(async {
        let (fake, dir) = (fake_server::start(0).await, Dir::new("clearing"));
        let pictures = Pictures::new(dir.0.clone());
        for _ in 0..5 {
            let loads: Vec<_> = (20..60).map(|w| tokio::spawn({
                let (p, c, url) = (pictures.clone(), client(&fake), poster(&fake, TOKEN));
                async move { p.load(c, url, w).await }
            })).collect();
            pictures.clear();
            for load in loads {
                assert!(load.await.unwrap().is_some());
                pictures.clear();
            }
        }
        // What is left is whole.
        tokio::time::sleep(Duration::from_millis(200)).await;
        for file in dir.files() {
            assert!(image::ImageReader::open(&file).unwrap().with_guessed_format().unwrap().decode().is_ok(), "{}", file.display());
        }
        pictures.clear();
        until("none", || dir.files().is_empty()).await;
    });
}

#[test]
fn the_store_has_a_card_in_the_settings() {
    run(async {
        let (dir, app, texts) = (Dir::new("card"), AppSettings::default(), Texts::with_os_locale(Some("en-us"), Some("en-US")));
        let pictures = Pictures::new(dir.0.clone());
        let card = || rows::card(&app, &pictures, &texts);
        let said = || match &card().rows[1].kind {
            Kind::Actions { now, .. } => now.clone(),
            other => panic!("{other:?}"),
        };
        let file = kept(&dir, 1, 300 * MB, 1);
        let Kind::Choice { options, now } = &card().rows[0].kind else { panic!() };
        assert_eq!(options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["256 MB", "512 MB", "1 GB", "2 GB", "4 GB", "Keep none"]);
        assert_eq!((now, said()), (&Some(2), String::new()));
        pictures.count();
        until("the count", || said() == "300 MB in use").await;
        assert!(!rows::set(&app, &pictures, &texts, rows::LIMIT, &json!("7")));
        assert!(rows::set(&app, &pictures, &texts, rows::LIMIT, &json!("2048")));
        assert_eq!(app.picture_store_mb(), 2048);
        assert!(rows::set(&app, &pictures, &texts, rows::KEPT, &json!(rows::CLEAR)));
        until("the room", || said() == "300 MB freed").await;
        assert!(!file.exists());
    });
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
