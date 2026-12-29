//! Catalog metadata only. The running QQ Music client handles all playback and entitlements.
use serde::Serialize;
use serde_json::Value;
use std::{
    ffi::c_void,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    ptr,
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

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    id: u32,
    title: String,
    artist: String,
    album: String,
    duration_ms: u64,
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

fn fetch(path: &str, fallback: bool) -> windows::core::Result<(u32, Vec<u8>)> {
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    unsafe {
        let session = Http::new(WinHttpOpen(
            w!("Lyra/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 3500, 4000, 4000, 7500)?;
        let host = if fallback {
            w!("c.y.qq.com")
        } else {
            w!("shc.y.qq.com")
        };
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

fn parse(body: &[u8], page: u32) -> Result<Page, String> {
    let root: Value =
        serde_json::from_slice(body).map_err(|_| "QQ 音乐返回格式异常，请稍后重试")?;
    if number(&root["code"]) != Some(0) {
        return Err("QQ 音乐暂时无法搜索，请稍后重试".into());
    }
    let result = &root["data"]["song"];
    let rows = result["list"].as_array().ok_or("QQ 音乐未返回歌曲列表")?;
    let mut songs = Vec::<Song>::new();
    for row in rows.iter().take(PAGE) {
        let Some(id) = number(&row["songid"]).and_then(|v| u32::try_from(v).ok()) else {
            continue;
        };
        let title = label(&row["songname"]);
        if id == 0
            || title.is_empty()
            || number(&row["type"]).unwrap_or(0) != 0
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
            title,
            artist,
            album: label(&row["albumname"]),
            duration_ms: number(&row["interval"]).unwrap_or(0).saturating_mul(1000),
        });
    }
    let more = page < 40
        && !rows.is_empty()
        && number(&result["totalnum"]).map_or(rows.len() >= PAGE, |total| {
            total > page as u64 * PAGE as u64
        });
    Ok(Page { songs, more })
}

fn search(keyword: &str, page: u32) -> Result<Page, String> {
    let path = search_path(keyword, page)?;
    let (status, body) = match fetch(&path, false) {
        Ok(response @ (200, _)) => Ok(response),
        _ => fetch(&path, true),
    }
    .map_err(|_| "无法连接 QQ 音乐，请检查网络后重试")?;
    if status != 200 {
        return Err(format!("QQ 音乐搜索暂不可用（HTTP {status}）"));
    }
    parse(&body, page)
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
