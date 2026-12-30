//! A small film that a real mpv can play: grey squares without compression or sound, over HTTP
//! with ranges, from a port of its own. It can refuse, or break off.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// How the film answers.
#[derive(Clone, Copy, PartialEq)]
pub enum How {
    Fine,
    Refused,
    /// The connection breaks after this many seconds of the film.
    Cut(usize),
}

const FPS: usize = 10;
const FRAME: usize = 6 + 32 * 32 * 3 / 2;

pub struct Film {
    pub url: String,
    how: Arc<Mutex<How>>,
}

impl Film {
    /// A film of so many seconds. It is there until the process ends.
    pub fn new(secs: usize) -> Self {
        let head = format!("YUV4MPEG2 W32 H32 F{FPS}:1 Ip A1:1 C420jpeg\n").into_bytes();
        let mut film = head.clone();
        for n in 0..secs * FPS {
            film.extend(b"FRAME\n");
            film.extend(std::iter::repeat_n((n % 200) as u8, FRAME - 6));
        }
        let (film, head) = (Arc::new(film), head.len());
        let how = Arc::new(Mutex::new(How::Fine));
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port for the film");
        let url = format!("http://{}/film.y4m", listener.local_addr().expect("its address"));
        let h = how.clone();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let (film, h) = (film.clone(), h.clone());
                std::thread::spawn(move || {
                    let _ = serve(s, &film, head, &h);
                });
            }
        });
        Self { url, how }
    }

    /// From the next request on.
    pub fn answers(&self, how: How) {
        *self.how.lock().unwrap() = how;
    }
}

fn serve(mut s: TcpStream, film: &[u8], head: usize, how: &Mutex<How>) -> std::io::Result<()> {
    let mut from = 0;
    for line in BufReader::new(s.try_clone()?).lines() {
        let line = line?.to_ascii_lowercase();
        if let Some(r) = line.strip_prefix("range: bytes=") {
            from = r.split('-').next().and_then(|n| n.parse().ok()).unwrap_or(0);
        }
        if line.is_empty() {
            break;
        }
    }
    let how = *how.lock().unwrap();
    let end = match how {
        How::Refused => return s.write_all(b"HTTP/1.1 500 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        How::Fine => film.len(),
        How::Cut(secs) => head + secs * FPS * FRAME,
    };
    if from >= end {
        return s.write_all(b"HTTP/1.1 416 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    let all = film.len();
    write!(
        s,
        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Type: video/x-raw\r\nContent-Range: bytes {from}-{}/{all}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        all - 1,
        all - from
    )?;
    s.write_all(&film[from..end])
}
