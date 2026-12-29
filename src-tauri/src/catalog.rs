//! Catalog metadata only. The running QQ Music client handles all playback and entitlements.
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::VecDeque,
    ffi::c_void,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    ptr,
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Networking::WinHttp::*,
        System::{
            Diagnostics::ToolHelp::*,
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, CREATE_NO_WINDOW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    },
};

const PAGE: usize = 15;

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    id: u32,
    title: String,
    artist: String,
    album: String,
    duration_ms: u64,
    #[serde(skip)]
    album_mid: String,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    songs: Vec<Song>,
    more: bool,
}

fn search_path(keyword: &str, page: u32) -> Result<String, String> {
    let term = keyword.trim();
    if term.is_empty()
        || term.chars().count() > 80
        || term.chars().any(char::is_control)
        || !(1..=40).contains(&page)
    {
        return Err("请检查关键词和页码，关键词最多 80 字".into());
    }
    let mut encoded = String::new();
    for byte in term.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    Ok(format!("/soso/fcgi-bin/client_search_cp?format=json&w={encoded}&p={page}&n={PAGE}&inCharset=utf-8&outCharset=utf-8"))
}

struct Http(*mut c_void);
impl Http {
    fn new(h: *mut c_void) -> windows::core::Result<Self> {
        if h.is_null() {
            Err(windows::core::Error::from_win32())
        } else {
            Ok(Self(h))
        }
    }
}
impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

const HOSTS: [PCWSTR; 2] = [w!("shc.y.qq.com"), w!("c.y.qq.com")];

fn fetch(path: &str, host: PCWSTR, cover: bool) -> windows::core::Result<(u32, Vec<u8>)> {
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    unsafe {
        let session = Http::new(WinHttpOpen(
            w!("Lyra/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        if cover {
            WinHttpSetTimeouts(session.0, 600, 750, 750, 1250)?;
        } else {
            WinHttpSetTimeouts(session.0, 3500, 4000, 4000, 7500)?;
        }
        let conn = Http::new(WinHttpConnect(session.0, host, 443, 0))?;
        let request = Http::new(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            PCWSTR(path.as_ptr()),
            None,
            w!("https://y.qq.com/"),
            ptr::null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY,
        ))?;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&(WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS).to_ne_bytes()),
        )?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, ptr::null_mut())?;
        let mut status = 0u32;
        let mut len = 4;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some(ptr::addr_of_mut!(status).cast()),
            &mut len,
            ptr::null_mut(),
        )?;
        #[cfg(test)]
        eprintln!("{} HTTP {status}", host.to_string().unwrap());
        let mut body = Vec::new();
        let mut chunk = [0u8; 8192];
        if status != 200 {
            return Ok((status, body));
        }
        loop {
            let mut n = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut n,
            )?;
            if n == 0 {
                break;
            }
            if body.len() + n as usize > 2_000_000 {
                return Ok((413, Vec::new()));
            }
            body.extend_from_slice(&chunk[..n as usize]);
        }
        Ok((status, body))
    }
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

fn label(v: &Value) -> String {
    v.as_str()
        .unwrap_or_default()
        .trim()
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

static ALBUMS: Mutex<VecDeque<Song>> = Mutex::new(VecDeque::new());

fn valid_mid(mid: &str) -> bool {
    !mid.is_empty() && mid.len() <= 64 && mid.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn parse_rows<'a>(rows: impl Iterator<Item = &'a Value>, limit: usize) -> Vec<Song> {
    let mut songs = Vec::<Song>::new();
    for row in rows {
        let Some(id) = number(&row["songid"]).and_then(|v| u32::try_from(v).ok()) else {
            continue;
        };
        let title = label(&row["songname"]);
        if id == 0
            || title.is_empty()
            || (!row["type"].is_null() && number(&row["type"]) != Some(0))
            || songs.iter().any(|s| s.id == id)
        {
            continue;
        }
        let artist = row["singer"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| label(&a["name"]))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        songs.push(Song {
            id,
            album_mid: label(&row["albummid"]),
            title,
            artist,
            album: label(&row["albumname"]),
            duration_ms: number(&row["interval"]).unwrap_or(0).saturating_mul(1000),
        });
        if songs.len() == limit {
            break;
        }
    }
    if let Ok(mut cache) = ALBUMS.lock() {
        for song in songs.iter().filter(|s| valid_mid(&s.album_mid)) {
            cache.retain(|old| old.id != song.id);
            cache.push_front(song.clone());
        }
        cache.truncate(256);
    }
    songs
}

fn parse(body: &[u8], page: u32) -> Result<Page, String> {
    let root: Value =
        serde_json::from_slice(body).map_err(|_| "QQ 音乐返回格式异常，请稍后重试")?;
    if number(&root["code"]) != Some(0) {
        return Err("QQ 音乐暂时无法搜索，请稍后重试".into());
    }
    let result = &root["data"]["song"];
    let rows = result["list"].as_array().ok_or("QQ 音乐未返回歌曲列表")?;
    let songs = parse_rows(rows.iter().take(PAGE), PAGE);
    let more = page < 40
        && !rows.is_empty()
        && number(&result["totalnum"]).map_or(rows.len() >= PAGE, |total| {
            total > page as u64 * PAGE as u64
        });
    Ok(Page { songs, more })
}

fn search(keyword: &str, page: u32) -> Result<Page, String> {
    let path = search_path(keyword, page)?;
    let (status, body) = match fetch(&path, HOSTS[0], false) {
        Ok(response @ (200, _)) => Ok(response),
        _ => fetch(&path, HOSTS[1], false),
    }
    .map_err(|_| "无法连接 QQ 音乐，请检查网络后重试")?;
    if status != 200 {
        return Err(format!("QQ 音乐搜索暂不可用（HTTP {status}）"));
    }
    parse(&body, page)
}

fn parse_top_songs(body: &[u8]) -> Result<Vec<Song>, String> {
    let root: Value = serde_json::from_slice(body).map_err(|_| "热歌榜格式异常")?;
    if number(&root["code"]) != Some(0) {
        return Err("热歌榜暂不可用".into());
    }
    let rows = root["songlist"].as_array().ok_or("缺少热歌榜列表")?;
    let songs = parse_rows(rows.iter().map(|row| &row["data"]), 5);
    if songs.is_empty() {
        return Err("热歌榜没有有效歌曲".into());
    }
    Ok(songs)
}

fn top_songs() -> Result<Vec<Song>, String> {
    const PATH: &str =
        "/v8/fcg-bin/fcg_v8_toplist_cp.fcg?format=json&topid=26&num=5&song_begin=0&song_num=5";
    // Serialize refreshes on the blocking pool so concurrent opens share one request.
    static CACHE: Mutex<Option<(Instant, Vec<Song>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().map_err(|_| "热歌榜缓存不可用")?;
    if let Some((at, songs)) = cache.as_ref() {
        if at.elapsed() < Duration::from_secs(900) {
            return Ok(songs.clone());
        }
    }
    for host in HOSTS {
        if let Ok((200, body)) = fetch(PATH, host, false) {
            if let Ok(songs) = parse_top_songs(&body) {
                *cache = Some((Instant::now(), songs.clone()));
                return Ok(songs);
            }
        }
    }
    cache
        .as_ref()
        .map(|(_, songs)| songs.clone())
        .ok_or_else(|| "无法获取 QQ 音乐热歌榜".into())
}

#[tauri::command]
pub async fn get_top_songs() -> Result<Vec<Song>, String> {
    tauri::async_runtime::spawn_blocking(top_songs)
        .await
        .map_err(|e| e.to_string())?
}

fn normalized(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn artists(value: &str) -> Vec<String> {
    let mut names: Vec<_> = value
        .split(['/', '、', ';', '；', '&', '，', ','])
        .map(normalized)
        .filter(|n| !n.is_empty())
        .collect();
    names.sort();
    names
}

fn matching_mid<'a>(
    songs: impl Iterator<Item = &'a Song>,
    title: &str,
    artist: &str,
    album: &str,
) -> Option<String> {
    let title = normalized(title);
    let artist = artists(artist);
    let album = normalized(album);
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    let mut matches = songs.filter(|song| {
        valid_mid(&song.album_mid)
            && normalized(&song.title) == title
            && artists(&song.artist) == artist
            && (album.is_empty() || normalized(&song.album) == album)
    });
    let first = matches.next()?;
    // Without album metadata, avoid guessing between different releases.
    matches
        .all(|s| s.album_mid == first.album_mid)
        .then(|| first.album_mid.clone())
}

pub(crate) fn hd_cover(title: &str, artist: &str, album: &str) -> Option<(Vec<u8>, String)> {
    if title.trim().is_empty() || artist.trim().is_empty() {
        return None;
    }
    let cached = ALBUMS
        .lock()
        .ok()
        .and_then(|songs| matching_mid(songs.iter(), title, artist, album));
    let mid = cached.or_else(|| {
        let keyword: String = format!("{title} {artist}").chars().take(80).collect();
        let path = search_path(&keyword, 1).ok()?;
        HOSTS.into_iter().find_map(|host| {
            let (200, body) = fetch(&path, host, true).ok()? else {
                return None;
            };
            let page = parse(&body, 1).ok()?;
            matching_mid(page.songs.iter(), title, artist, album)
        })
    })?;
    let path = format!("/music/photo_new/T002R800x800M000{mid}.jpg");
    let (200, bytes) = fetch(&path, w!("y.qq.com"), true).ok()? else {
        return None;
    };
    let mime = crate::smtc::detect_image_mime(&bytes, "")?;
    let (w, h) = crate::smtc::image_dimensions(&bytes)?;
    (w >= 500 && h >= 500).then_some((bytes, mime))
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// Never take an executable path, URL, or command line from the webview or search response.
fn client_path() -> Result<PathBuf, String> {
    let mut paths = std::collections::BTreeSet::new();
    unsafe {
        let snapshot = Handle(
            CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(|_| "无法定位 QQ 音乐")?,
        );
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snapshot.0, &mut entry);
        while ok.is_ok() {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case("QQMusic.exe")
            {
                if let Ok(h) = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    entry.th32ProcessID,
                ) {
                    let handle = Handle(h);
                    let mut buf = vec![0u16; 32768];
                    let mut n = buf.len() as u32;
                    if QueryFullProcessImageNameW(
                        handle.0,
                        PROCESS_NAME_WIN32,
                        PWSTR(buf.as_mut_ptr()),
                        &mut n,
                    )
                    .is_ok()
                    {
                        let path = PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
                        if path.is_absolute()
                            && path
                                .file_name()
                                .is_some_and(|name| name.eq_ignore_ascii_case("QQMusic.exe"))
                            && path.with_file_name("QQMusic.dll").is_file()
                        {
                            paths.insert(path);
                        }
                    }
                }
            }
            ok = Process32NextW(snapshot.0, &mut entry);
        }
    }
    match paths.len() {
        1 => Ok(paths.pop_first().unwrap()),
        0 => Err("请先打开 QQ 音乐电脑版，再点播".into()),
        _ => Err("检测到多个 QQ 音乐安装版本，请只保留一个运行".into()),
    }
}

pub(crate) fn seek_client(seconds: u32) -> Result<(), String> {
    Command::new(client_path()?)
        .arg("/seekto")
        .arg(seconds.to_string())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map(|_| ())
        .map_err(|_| "无法发送 QQ 音乐跳转请求".into())
}

fn dispatch(id: u32) -> Result<(), String> {
    if id == 0 {
        return Err("歌曲编号无效".into());
    }
    let path = client_path()?;
    let mut child = Command::new(&path)
        .current_dir(path.parent().unwrap())
        .arg("/playbysongid")
        .arg(format!("cmd_count==1&&id_0=={id}&&songtype_0==0"))
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .map_err(|_| "无法发送点播请求，请检查 QQ 音乐")?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1800) {
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => {
                return Err("QQ 音乐未接受点播，请检查客户端".into())
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            _ => break,
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn search_songs(keyword: String, page: u32) -> Result<Page, String> {
    tauri::async_runtime::spawn_blocking(move || search(&keyword, page))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn request_song(id: u32) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || dispatch(id))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn top_songs_filter_before_limiting_and_hide_mid() {
        let body = br#"{"code":0,"songlist":[
            {"data":{"songid":0,"songname":"zero"}},
            {"data":{"songid":4294967296,"songname":"overflow"}},
            {"data":{"songid":9,"songname":" "}},
            {"data":{"songid":8,"songname":"video","type":"1"}},
            {"data":{"songid":"1","songname":"A &amp; B","type":0,"interval":"42",
                "singer":[{"name":"A"},{"name":"B"}],"albumname":"Studio","albummid":"ABC123"}},
            {"data":{"songid":1,"songname":"duplicate"}},
            {"data":{"songid":2,"songname":"two"}},
            {"data":{"songid":3,"songname":"three"}},
            {"data":{"songid":4,"songname":"four"}},
            {"data":{"songid":5,"songname":"five"}},
            {"data":{"songid":6,"songname":"six"}}]}"#;
        let songs = parse_top_songs(body).unwrap();
        assert_eq!(
            songs.iter().map(|s| s.id).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
        assert_eq!(songs[0].album_mid, "ABC123");
        assert_eq!(
            serde_json::to_value(&songs[0]).unwrap(),
            serde_json::json!({
                "id":1,"title":"A & B","artist":"A / B","album":"Studio","durationMs":42000
            })
        );
        assert!(parse_top_songs(br#"{"code":0,"songlist":[]}"#).is_err());
        assert!(parse_top_songs(br#"{"code":1}"#).is_err());
    }

    #[test]
    fn cover_requires_matching_title_artist_and_release() {
        let mut songs = parse_top_songs(
            br#"{"code":0,"songlist":[
            {"data":{"songid":101,"songname":"Song","singer":[{"name":"Alice"},{"name":"Bob"}],
                     "albumname":"Studio","albummid":"M123"}}]}"#,
        )
        .unwrap();
        let find = |title, artist, album| matching_mid(songs.iter(), title, artist, album);
        assert_eq!(
            find(" song ", "Bob、ALICE", "studio").as_deref(),
            Some("M123")
        );
        assert!(find("Song (Live)", "Alice/Bob", "Studio").is_none());
        assert!(find("Song", "Alice/Bobby", "Studio").is_none());
        assert!(find("Song", "", "Studio").is_none());
        assert!(find("Song", "Alice/Bob", "Live").is_none());
        let mut other = songs[0].clone();
        other.album_mid = "M456".into();
        other.album = "Compilation".into();
        songs.push(other);
        assert!(matching_mid(songs.iter(), "Song", "Alice/Bob", "").is_none());
        assert!(!valid_mid("../x"));
    }

    #[test]
    fn only_encoded_terms_on_a_fixed_host() {
        assert!(search_path("  ", 1).is_err());
        assert!(search_path("abc", 0).is_err());
        assert!(search_path("abc", 41).is_err());
        assert!(search_path("鱼 &?#", 1)
            .unwrap()
            .contains("w=%E9%B1%BC%20%26%3F%23&p=1"));
    }
    #[test]
    fn filter_invalid_and_duplicate_entries() {
        let bytes = br#"{"code":0,"data":{"song":{"totalnum":21,"list":[
            {"songid":"35","songname":"A &amp; B","interval":180,"singer":[{"name":"A"},{"name":"B"}]},
            {"songid":35,"songname":"duplicate"},{"songid":1,"type":9,"songname":"video"},
            {"songid":0,"songname":"invalid"},{"songid":"1&x","songname":"invalid"}]}}}"#;
        let page = parse(bytes, 1).unwrap();
        assert!(page.more);
        assert_eq!(page.songs.len(), 1);
        assert_eq!(page.songs[0].title, "A & B");
        assert_eq!(page.songs[0].artist, "A / B");
        assert_eq!(page.songs[0].duration_ms, 180000);
        assert!(parse(b"{}", 1).is_err());
    }

    #[test]
    #[ignore = "requires QQ Music catalog and cover servers"]
    fn live_top_and_cover() {
        let songs = top_songs().unwrap();
        assert_eq!(songs.len(), 5);
        let first = &songs[0];
        let (bytes, _) = hd_cover(&first.title, &first.artist, &first.album).unwrap();
        assert_eq!(crate::smtc::image_dimensions(&bytes), Some((800, 800)));
    }

    #[test]
    #[ignore = "requires a network connection and a running QQ Music client, does not play audio"]
    fn live_search() {
        let page = search("为你写诗 吴克群", 1).unwrap();
        assert!(page
            .songs
            .iter()
            .any(|s| s.id == 875235 && s.title == "为你写诗" && s.artist.contains("吴克群")));
        println!(
            "{} matches, client {:?}",
            page.songs.len(),
            client_path().unwrap()
        );
    }
}
