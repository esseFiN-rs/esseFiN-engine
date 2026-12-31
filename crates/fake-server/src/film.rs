//! A small film that a real mpv can play: grey squares without compression, with silence for sound
//! or none, over HTTP with ranges, from a port of its own. It can refuse, or break off.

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
const PICTURE: usize = 32 * 32 * 3 / 2;
/// A picture of the film without sound, with its "FRAME".
const FRAME: usize = 6 + PICTURE;
const SAMPLES: usize = 8000;

pub struct Film {
    pub url: String,
    how: Arc<Mutex<How>>,
}

impl Film {
    /// A film of so many seconds, without sound. It is there until the process ends.
    pub fn new(secs: usize) -> Self {
        let mut film = format!("YUV4MPEG2 W32 H32 F{FPS}:1 Ip A1:1 C420jpeg\n").into_bytes();
        let head = film.len();
        for n in 0..secs * FPS {
            film.extend(b"FRAME\n");
            film.extend(picture(n));
        }
        Self::serve(film, head)
    }

    /// The same with two sound tracks (an AVI file).
    pub fn with_sound(secs: usize) -> Self {
        let (film, head) = avi(secs * FPS, None);
        Self::serve(film, head)
    }

    /// With sound, and like most films: a player can only begin at every so many seconds.
    pub fn with_key_pictures(secs: usize, every: usize) -> Self {
        let (film, head) = avi(secs * FPS, Some(every * FPS));
        Self::serve(film, head)
    }

    /// `head`: what comes before the first picture.
    fn serve(film: Vec<u8>, head: usize) -> Self {
        let film = Arc::new(film);
        let how = Arc::new(Mutex::new(How::Fine));
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port for the film");
        let url = format!("http://{}/film", listener.local_addr().expect("its address"));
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

/// The colours are in the middle: grey. It gets brighter for 20 seconds, and starts again.
fn picture(n: usize) -> impl Iterator<Item = u8> {
    std::iter::repeat_n((n % 200) as u8 + 16, 32 * 32).chain(std::iter::repeat_n(128, PICTURE - 32 * 32))
}

/// The same grey as [`picture`], as so many equal points in each row (Microsoft RLE).
fn packed(n: usize) -> Vec<u8> {
    let row = [32, (n % 200) as u8 + 16, 0, 0];
    [row.repeat(32), vec![0, 1]].concat()
}

/// So many pictures with two tracks of silence, and how long the part before them is. `key`: a
/// player can only begin at every so many of them. (Without compression it always can.)
fn avi(pictures: usize, key: Option<usize>) -> (Vec<u8>, usize) {
    fn chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [name.as_slice(), &(data.len() as u32).to_le_bytes(), data].concat()
    }
    fn list(name: &[u8; 4], kind: &[u8; 4], parts: &[Vec<u8>]) -> Vec<u8> {
        chunk(name, &[kind.as_slice(), &parts.concat()].concat())
    }
    let words = |all: &[u32]| all.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
    // A picture, and the sound of both tracks for as long.
    let (count, sound) = (pictures as u32, SAMPLES * 2 / FPS);
    // (Kind, format, flags, priority, first, scale, rate, start, length, size, quality, sample.)
    let of = |kind: &[u8; 4], format: &[u8; 4], rest: [u32; 11]| chunk(b"strh", &[kind.as_slice(), format, &words(&rest)].concat());
    let (kind, bits, colours) = match key {
        None => (b"I420", 12, Vec::new()),
        Some(_) => (&[1, 0, 0, 0], 8, (0..256u32).map(|n| n * 0x01_01_01).collect()),
    };
    let video = [
        of(b"vids", kind, [0, 0, 0, 1, FPS as u32, 0, count, PICTURE as u32, 0, 0, 0]),
        chunk(b"strf", &[words(&[40, 32, 32, 1 | bits << 16]), kind.to_vec(), words(&[PICTURE as u32, 0, 0, 0, 0]), words(&colours)].concat()),
    ];
    let audio = [
        of(b"auds", &[0; 4], [0, 0, 0, 2, SAMPLES as u32 * 2, 0, count * (sound / 2) as u32, sound as u32, 0, 2, 0]),
        chunk(b"strf", &words(&[1 | 1 << 16, SAMPLES as u32, SAMPLES as u32 * 2, 2 | 16 << 16])),
    ];
    let main = words(&[1_000_000 / FPS as u32, 0, 0, 0x10, count, 0, 3, PICTURE as u32, 32, 32, 0, 0, 0, 0]);
    let head = list(b"LIST", b"hdrl", &[chunk(b"avih", &main), list(b"LIST", b"strl", &video), list(b"LIST", b"strl", &audio), list(b"LIST", b"strl", &audio)]);
    let (mut film, mut index) = (b"movi".to_vec(), Vec::new());
    let silence = vec![0; sound];
    for n in 0..pictures {
        let picture: Vec<u8> = if key.is_some() { packed(n) } else { picture(n).collect() };
        for (name, data) in [(b"00dc", &picture), (b"01wb", &silence), (b"02wb", &silence)] {
            let flags = if name == b"00dc" && key.is_some_and(|k| n % k != 0) { 0 } else { 0x10 };
            index.extend([name.as_slice(), &words(&[flags, film.len() as u32, data.len() as u32])].concat());
            film.extend(chunk(name, data));
        }
    }
    let before = 12 + head.len() + 12;
    (chunk(b"RIFF", &[b"AVI ".as_slice(), &head, &chunk(b"LIST", &film), &chunk(b"idx1", &index)].concat()), before)
}
