//! From the bytes of a file or an archive to subtitles: UTF-8 text, or pictures as they are.
//!
//! Nothing is written to the disk, and no name from an archive is ever used as a path.

use std::collections::HashSet;
use std::io::{Cursor, Read};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{EUC_JP, Encoding, ISO_2022_JP, SHIFT_JIS, UTF_8, UTF_16BE, UTF_16LE};

use crate::names::{Kind, Lang, parse};
use crate::retime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    /// Without a folder. In an archive that uses a name twice: "folder - name".
    pub name: String,
    /// What the text is, whatever the name says.
    pub kind: Kind,
    /// Without a byte order mark.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opened {
    Text(TextFile),
    /// A `.sup` file: shown by the player, not read here.
    Picture { name: String, data: Vec<u8> },
    /// An archive with several, by name. `names::rank_names` finds the episode's.
    Many(Vec<TextFile>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    TooBig,
    /// A subtitle file without a single line.
    Empty,
    /// No subtitles that can be used.
    Nothing,
    /// The archive is damaged, encrypted or packed in a way that is not supported.
    Archive,
}

/// In bytes, except `entries`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// A text file, or an archive as it is.
    pub text: usize,
    pub picture: usize,
    /// All that is taken out of an archive.
    pub unpacked: usize,
    pub entries: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { text: 16 << 20, picture: 128 << 20, unpacked: 64 << 20, entries: 2_000 }
    }
}

impl Limits {
    /// How many bytes a file of this name may have.
    pub fn of(&self, name: &str) -> usize {
        if Kind::of(name) == Kind::Pgs { self.picture } else { self.text }
    }
}

/// By content first, by extension second.
pub fn open(name: &str, data: Vec<u8>, limits: &Limits) -> Result<Opened, Bad> {
    let name = bare(name);
    let picture = data.starts_with(b"PG") && data.len() > 13;
    if data.len() > if picture { limits.picture } else { limits.text } {
        return Err(Bad::TooBig);
    }
    if picture {
        return Ok(Opened::Picture { name, data });
    }
    let zip = data.starts_with(b"PK\x03\x04") || data.starts_with(b"PK\x05\x06");
    if zip || data.starts_with(b"7z\xbc\xaf\x27\x1c") {
        let files = if zip { unzip(&data, limits) } else { un7z(&data, limits) }?;
        return choose(files);
    }
    if data.starts_with(b"Rar!") || Kind::of(&name) == Kind::Archive {
        return Err(Bad::Archive);
    }
    let subtitles = Kind::of(&name).is_text();
    read(name, &data).map(Opened::Text).ok_or(if subtitles { Bad::Empty } else { Bad::Nothing })
}

/// The files of an archive that have the name of a subtitle file, with their paths.
fn choose(files: Vec<(String, Vec<u8>)>) -> Result<Opened, Bad> {
    if files.is_empty() {
        return Err(Bad::Nothing);
    }
    let names: HashSet<String> = files.iter().map(|f| bare(&f.0)).collect();
    let twice = names.len() < files.len();
    let (mut texts, mut pictures) = (Vec::new(), Vec::new());
    for (path, data) in files {
        // `S01E01/ja.srt`, `S01E02/ja.srt`: only the folder says which episode it is.
        let folder = path.rsplit(['/', '\\']).nth(1).map(bare).filter(|f| twice && !f.trim_matches('.').is_empty());
        let name = folder.map_or(bare(&path), |f| format!("{f} - {}", bare(&path)));
        if data.starts_with(b"PG") {
            pictures.push((name, data));
        } else {
            texts.extend(read(name, &data));
        }
    }
    texts.sort_by(|a, b| a.name.cmp(&b.name));
    match (texts.len(), pictures.len()) {
        (0, 0) => Err(Bad::Empty),
        (0, 1) => pictures.pop().map(|(name, data)| Opened::Picture { name, data }).ok_or(Bad::Empty),
        // Which of them is meant cannot be asked with pictures.
        (0, _) => Err(Bad::Nothing),
        (1, _) => texts.pop().map(Opened::Text).ok_or(Bad::Empty),
        _ => Ok(Opened::Many(texts)),
    }
}

fn read(name: String, data: &[u8]) -> Option<TextFile> {
    let langs = parse(&name).langs;
    let text = to_utf8(data, langs.is_empty() || langs.contains(&Lang::Ja));
    let kind = if text.trim_start().starts_with("WEBVTT") {
        Kind::Vtt
    } else if retime::count(Kind::Ass, &text) > 0 {
        Kind::Ass
    } else {
        Kind::Srt
    };
    (retime::count(kind, &text) > 0).then_some(TextFile { name, kind, text })
}

/// The last part of a path, for showing and guessing only.
fn bare(name: &str) -> String {
    name.rsplit(['/', '\\']).next().unwrap_or_default().chars().filter(|c| !c.is_control()).collect()
}

fn wanted(path: &str) -> bool {
    let name = bare(path);
    let kind = Kind::of(&name);
    (kind.is_text() || kind == Kind::Pgs) && !name.starts_with("._") && !path.starts_with("__MACOSX")
}

/// At most `left` bytes, whatever the archive says about the size.
fn take(from: &mut dyn Read, left: &mut usize) -> Result<Vec<u8>, Bad> {
    let mut out = Vec::new();
    from.take(*left as u64 + 1).read_to_end(&mut out).map_err(|_| Bad::Archive)?;
    *left = left.checked_sub(out.len()).ok_or(Bad::TooBig)?;
    Ok(out)
}

fn unzip(data: &[u8], limits: &Limits) -> Result<Vec<(String, Vec<u8>)>, Bad> {
    let mut archive = zip::ZipArchive::new(Cursor::new(data)).map_err(|_| Bad::Archive)?;
    if archive.len() > limits.entries {
        return Err(Bad::TooBig);
    }
    let mut found = Vec::new();
    let mut total = 0u64;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(|_| Bad::Archive)?;
        // Old Japanese archives have Shift_JIS names; a backslash may be half a letter there.
        let path = to_utf8(entry.name_raw(), true);
        if !entry.is_dir() && wanted(&path) {
            total = total.saturating_add(entry.size());
            found.push((i, path));
        }
    }
    if total > limits.unpacked as u64 {
        return Err(Bad::TooBig);
    }
    let mut left = limits.unpacked;
    found.into_iter().map(|(i, path)| Ok((path, take(&mut archive.by_index(i).map_err(|_| Bad::Archive)?, &mut left)?))).collect()
}

fn un7z(data: &[u8], limits: &Limits) -> Result<Vec<(String, Vec<u8>)>, Bad> {
    use sevenz_rust2::{Archive, BlockDecoder, Error, Password};
    // A dictionary is never larger than what it packs, unless the archive is made to hurt.
    let memory_kb = (limits.unpacked / 1024).max(1024) * 2;
    let bad = |e: Error| if matches!(e, Error::MaxMemLimited { .. }) { Bad::TooBig } else { Bad::Archive };
    let password = Password::empty();
    let mut source = Cursor::new(data);
    let archive = Archive::read_with_memory_limit(&mut source, &password, memory_kb).map_err(bad)?;
    if archive.files.len() > limits.entries {
        return Err(Bad::TooBig);
    }
    // A block is unpacked from its beginning, with everything in it.
    let mut blocks: Vec<usize> = archive.files.iter().enumerate().filter(|(_, f)| f.has_stream && !f.is_directory && wanted(&f.name)).filter_map(|(i, _)| archive.stream_map.file_block_index.get(i).copied().flatten()).collect();
    blocks.sort_unstable();
    blocks.dedup();
    let total = blocks.iter().filter_map(|b| archive.blocks.get(*b)).fold(0u64, |t, b| t.saturating_add(b.get_unpack_size()));
    if total > limits.unpacked as u64 {
        return Err(Bad::TooBig);
    }
    let (mut out, mut left, mut problem) = (Vec::new(), limits.unpacked, None);
    for block in blocks {
        let decoder = BlockDecoder::new_with_memory_limit(1, memory_kb, block, &archive, &password, &mut source);
        decoder
            .for_each_entries(&mut |entry, from| {
                let keep = wanted(&entry.name);
                match take(from, &mut left) {
                    Ok(bytes) if keep => out.push((entry.name.clone(), bytes)),
                    Ok(_) => {}
                    Err(e) => {
                        problem = Some(e);
                        return Ok(false);
                    }
                }
                Ok(true)
            })
            .map_err(bad)?;
        if let Some(e) = problem {
            return Err(e);
        }
    }
    Ok(out)
}

/// A byte order mark or valid UTF-8 decides; else the encoding is guessed, `japanese` first.
pub fn to_utf8(data: &[u8], japanese: bool) -> String {
    let encoding = if let Some((e, _)) = Encoding::for_bom(data) {
        e
    } else if let Some(e) = unmarked_utf16(data) {
        e
    } else if data.windows(3).any(|w| matches!(w, b"\x1b$B" | b"\x1b$@")) && data.is_ascii() {
        ISO_2022_JP
    } else if let Ok(text) = std::str::from_utf8(data) {
        return text.to_owned();
    } else {
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
        detector.feed(data, true);
        let guess = detector.guess(japanese.then_some(b"jp"), Utf8Detection::Allow);
        damaged(data, guess, japanese).unwrap_or(guess)
    };
    // Also takes the mark away.
    encoding.decode(data).0.into_owned()
}

/// The detector drops an encoding at the first wrong byte, or when the file ends inside a letter,
/// and gives a wrong one for all of it. Text that reads well but for a few places decides here.
fn damaged(data: &[u8], guess: &'static Encoding, japanese: bool) -> Option<&'static Encoding> {
    let mostly = |e: &'static Encoding, good: fn(&char) -> bool| {
        let (text, wrong) = e.decode_without_bom_handling(data);
        let bad = text.matches('\u{fffd}').count();
        wrong && text.chars().filter(good).count() > 10 * bad
    };
    if mostly(UTF_8, |c| !c.is_ascii() && *c != '\u{fffd}') {
        return Some(UTF_8);
    }
    let hiragana = |c: &char| matches!(c, '\u{3041}'..='\u{3096}');
    let doubtful = guess.is_single_byte() || guess == SHIFT_JIS || guess == EUC_JP;
    [SHIFT_JIS, EUC_JP].into_iter().find(|e| japanese && doubtful && mostly(e, hiragana))
}

/// The digits and line ends of subtitles have a zero byte in UTF-16, always on the same side.
fn unmarked_utf16(data: &[u8]) -> Option<&'static Encoding> {
    let head = &data[..data.len().min(4096)];
    if head.len() < 8 {
        return None;
    }
    let zeros = |side: usize| head.iter().skip(side).step_by(2).filter(|b| **b == 0).count();
    let (even, odd, enough) = (zeros(0), zeros(1), head.len() / 10);
    match (even > enough, odd > enough) {
        (true, false) => Some(UTF_16BE),
        (false, true) => Some(UTF_16LE),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    const SRT: &str = "1\r\n00:00:01,000 --> 00:00:03,000\r\nこんにちは、世界。\r\n\r\n2\r\n00:00:04,000 --> 00:00:06,000\r\n今日はいい天気ですね。散歩に行きましょう。\r\n";
    const ASS: &str = "[Script Info]\nTitle: x\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,やあ\n";

    fn text(o: Result<Opened, Bad>) -> TextFile {
        match o {
            Ok(Opened::Text(t)) => t,
            other => panic!("{other:?}"),
        }
    }

    fn open_all(name: &str, data: impl Into<Vec<u8>>) -> Result<Opened, Bad> {
        open(name, data.into(), &Limits::default())
    }

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            z.start_file(*name, SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn seven(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
        for (name, data) in files {
            z.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(*data)).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    fn utf16(text: &str, little: bool) -> Vec<u8> {
        text.encode_utf16().flat_map(|u| if little { u.to_le_bytes() } else { u.to_be_bytes() }).collect()
    }

    #[test]
    fn every_encoding_gives_the_same_text() {
        let marked = |mark: &[u8], rest: Vec<u8>| [mark, &rest].concat();
        for (what, data) in [
            ("utf-8", SRT.as_bytes().to_vec()),
            ("utf-8 with a mark", marked(b"\xef\xbb\xbf", SRT.into())),
            ("shift_jis", SHIFT_JIS.encode(SRT).0.into_owned()),
            ("euc-jp", EUC_JP.encode(SRT).0.into_owned()),
            ("iso-2022-jp", b"1\n00:00:01,000 --> 00:00:03,000\n\x1b$B$3$s\x1b(B\n".to_vec()),
            ("utf-16le with a mark", marked(b"\xff\xfe", utf16(SRT, true))),
            ("utf-16be with a mark", marked(b"\xfe\xff", utf16(SRT, false))),
            ("utf-16le", utf16(SRT, true)),
            ("utf-16be", utf16(SRT, false)),
        ] {
            let t = text(open_all("a.srt", data));
            assert_eq!(t.text, if what == "iso-2022-jp" { "1\n00:00:01,000 --> 00:00:03,000\nこん\n" } else { SRT }, "{what}");
            assert_eq!((t.kind, t.name.as_str()), (Kind::Srt, "a.srt"));
        }
        // Not everything is Japanese.
        let french = "1\n00:00:01,000 --> 00:00:03,000\nÇa va très bien, merci. Où êtes-vous allé à Noël ?\n";
        let old = encoding_rs::WINDOWS_1252.encode(french).0.into_owned();
        assert_eq!(text(open_all("a.fr.srt", old)).text, french);
    }

    /// One wrong byte, or an end in the middle of a letter, spoils that letter and not the file.
    #[test]
    fn damaged_text_stays_readable() {
        let long: String = (0..60).map(|i| format!("{i}\r\n00:00:{i:02},000 --> 00:00:{i:02},900\r\n今日はいい天気ですね。散歩に行きましょう。\r\n\r\n")).collect();
        let cut = long.trim_end();
        for (what, all, end) in [("utf-8", long.as_bytes().to_vec(), cut.as_bytes()), ("shift_jis", SHIFT_JIS.encode(&long).0.into_owned(), &SHIFT_JIS.encode(cut).0), ("euc-jp", EUC_JP.encode(&long).0.into_owned(), &EUC_JP.encode(cut).0)] {
            let mut wrong = all.clone();
            wrong[2000] = 0xff;
            for data in [wrong, end[..end.len() - 1].to_vec()] {
                let good = text(open_all("a.srt", data)).text.matches("今日はいい天気ですね").count();
                assert!(good >= 59, "{what}: {good}");
            }
        }
    }

    #[test]
    fn content_before_extension() {
        assert_eq!(text(open_all("a.srt", ASS)).kind, Kind::Ass);
        assert_eq!(text(open_all("a.ass", SRT)).kind, Kind::Srt);
        assert_eq!(text(open_all("a.txt", SRT)).kind, Kind::Srt);
        assert_eq!(text(open_all("a.srt", "WEBVTT\n\n00:01.000 --> 00:02.000\nx\n")).kind, Kind::Vtt);
        assert_eq!(text(open_all("C:\\x\\a.srt", SRT)).name, "a.srt");
        let sup = [b"PG".as_slice(), &[0; 40]].concat();
        assert_eq!(open_all("a.sup", sup.clone()), Ok(Opened::Picture { name: "a.sup".into(), data: sup.clone() }));
        assert_eq!(text(open_all("a.srt", zip(&[("b.srt", SRT.as_bytes())]))).name, "b.srt");
    }

    #[test]
    fn refused_files() {
        for (name, data, bad) in [
            ("a.srt", &b""[..], Bad::Empty),
            ("a.srt", b"hello", Bad::Empty),
            ("a.ass", b"[Script Info]\nTitle: x\n", Bad::Empty),
            ("a.idx", b"# VobSub index file, v7\n", Bad::Nothing),
            ("a.sub", b"\x00\x00\x01\xba\x44\x00\x04", Bad::Nothing),
            ("a.exe", b"MZ\x00\x01", Bad::Nothing),
            ("a.rar", b"Rar!\x1a\x07", Bad::Archive),
            ("a.zip", b"PK\x03\x04garbage", Bad::Archive),
            ("a.7z", b"7z\xbc\xaf\x27\x1cgarbage", Bad::Archive),
            ("a.zip", b"", Bad::Archive),
        ] {
            assert_eq!(open_all(name, data), Err(bad), "{name}");
        }
        let small = Limits { text: 10, ..Limits::default() };
        assert_eq!(open("a.srt", SRT.into(), &small), Err(Bad::TooBig));
        assert_eq!((small.of("a.SUP"), small.of("a.zip")), (128 << 20, 10));
    }

    #[test]
    fn archives() {
        let other = SRT.replace("世界", "皆さん");
        for pack in [zip, seven] {
            let files: &[(&str, &[u8])] = &[
                ("Show/Show - 02.srt", other.as_bytes()),
                ("Show/fonts/a.ttf", &[7; 5000]),
                ("Show - 01.srt", SRT.as_bytes()),
                ("empty.srt", b""),
                ("__MACOSX/._Show - 01.srt", b"x"),
                ("readme.txt", b"hello"),
            ];
            let Ok(Opened::Many(found)) = open_all("a.bin", pack(files)) else { panic!() };
            assert_eq!(found.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Show - 01.srt", "Show - 02.srt"]);
            assert_eq!((found[0].text.as_str(), found[1].text.as_str()), (SRT, other.as_str()));

            assert_eq!(open_all("a.bin", pack(&[("a.idx", b"x"), ("a.sub", b"x")])), Err(Bad::Nothing));
            assert_eq!(open_all("a.bin", pack(&[("a.srt", b"x")])), Err(Bad::Empty));
            let sup = [b"PG".as_slice(), &[0; 40]].concat();
            assert_eq!(open_all("a.bin", pack(&[("a.sup", &sup)])), Ok(Opened::Picture { name: "a.sup".into(), data: sup.clone() }));
            assert_eq!(open_all("a.bin", pack(&[("a.sup", &sup), ("b.sup", &sup)])), Err(Bad::Nothing));
        }
    }

    /// Every episode in a folder of its own, all with the same name.
    #[test]
    fn the_folder_tells_them_apart() {
        for pack in [zip, seven] {
            let Ok(Opened::Many(found)) = open_all("a.bin", pack(&[("Show/Show.S01E02/ja.srt", SRT.as_bytes()), ("Show/Show.S01E01/ja.srt", SRT.as_bytes())])) else { panic!() };
            let names: Vec<_> = found.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, ["Show.S01E01 - ja.srt", "Show.S01E02 - ja.srt"]);
            assert_eq!(parse(names[1]).episode(), Some(2));
        }
    }

    #[test]
    fn a_name_never_leads_out_of_the_archive() {
        for name in ["../../evil.srt", "..\\..\\evil.srt", "/etc/evil.srt", "C:\\evil.srt"] {
            assert_eq!(text(open_all("a.zip", zip(&[(name, SRT.as_bytes())]))).name, "evil.srt", "{name}");
        }
        // 表示.srt in Shift_JIS: the second byte of 表 is a backslash.
        let mut data = zip(&[("XXYY.srt", SRT.as_bytes())]);
        let places: Vec<usize> = (0..data.len() - 8).filter(|i| data[*i..].starts_with(b"XXYY.srt")).collect();
        assert_eq!(places.len(), 2);
        for i in places {
            data[i..i + 4].copy_from_slice(b"\x95\x5c\x8e\xa6");
        }
        assert_eq!(text(open_all("a.zip", data)).name, "表示.srt");
    }

    #[test]
    fn bombs() {
        let limits = Limits { unpacked: 100_000, entries: 20, ..Limits::default() };
        let many: Vec<String> = (0..30).map(|i| format!("{i}.srt")).collect();
        let many: Vec<(&str, &[u8])> = many.iter().map(|n| (n.as_str(), SRT.as_bytes())).collect();
        let large = vec![b' '; 200_000];
        for pack in [zip, seven] {
            assert_eq!(open("a", pack(&many), &limits), Err(Bad::TooBig));
            assert_eq!(open("a", pack(&[("a.srt", &large)]), &limits), Err(Bad::TooBig));
            // Two that fit alone.
            assert_eq!(open("a", pack(&[("a.srt", &large[..60_000]), ("b.srt", &large[..60_000])]), &limits), Err(Bad::TooBig));
        }
        // The list says 10 bytes, the content says otherwise.
        let mut lying = zip(&[("a.srt", &large)]);
        let size = 200_000u32.to_le_bytes();
        let places: Vec<usize> = (0..lying.len() - 4).filter(|i| lying[*i..].starts_with(&size)).collect();
        assert!(!places.is_empty());
        for i in places {
            lying[i..i + 4].copy_from_slice(&10u32.to_le_bytes());
        }
        assert!(matches!(open("a", lying, &limits), Err(Bad::TooBig | Bad::Archive)));
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// Made with 7-Zip, password "test", from a file with one line.
    #[test]
    fn archives_that_cannot_be_opened() {
        let encrypted_7z = "377abcaf271c0004a88e5cf130000000000000006200000000000000c76c65c6659ed90dbcadba3038a608d8eedf7b26d4621754784014facd4b6c58d2f6af9358a162d35541c877354f8b40bb702d3e0104060001093000070b0100022406f1070112530f37927f37a288f8e5c19196dcaded9e6f2121010001000c222200080a015282c5b000000501190100110d0061002e007300720074000000140a0100466570790495dd0115060100200000000000";
        let ppmd_7z = "377abcaf271c0004fded0ad919000000000000005200000000000000dd240fc60030d92c01e64fde0e697bb0748111a0df896c1e12fe8d36980104060001091900070b010001230304010506000001000c2200080a015282c5b0000005011906000000000000110d0061002e007300720074000000140a0100466570790495dd0115060100200000000000";
        let encrypted_zip = "504b03041400010000007c7d9a5d5282c5b02e0000002200000005000000612e737274455fe91a957bfacad515bec2fd797d734bc7e2083a7e74b601f873ca58577ebfbd581f70bc7501d22942130dbcc2504b01023f001400010000007c7d9a5d5282c5b02e00000022000000050024000000000000002000000000000000612e7372740a0020000000000001001800466570790495dd0100000000000000000000000000000000504b0506000000000100010057000000510000000000";
        for data in [encrypted_7z, ppmd_7z, encrypted_zip] {
            assert_eq!(open_all("a.7z", hex(data)), Err(Bad::Archive));
        }
        // Cut short, and with every byte changed once: an answer, no panic.
        let good = seven(&[("a.srt", SRT.as_bytes())]);
        for i in 0..good.len() {
            let _ = open_all("a.7z", &good[..i]);
            let mut broken = good.clone();
            broken[i] ^= 0xff;
            let _ = open_all("a.7z", broken);
        }
    }
}
