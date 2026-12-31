//! Silent background auto-updater (Chrome-style: stages the verified next version in place
//! so the next launch starts directly on the new release without interrupting singing).

#[cfg(any(all(windows, not(debug_assertions)), test))]
use serde::Deserialize;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(all(windows, not(debug_assertions)))]
use std::ffi::c_void;
#[cfg(all(windows, not(debug_assertions)))]
use std::io::Write;
#[cfg(all(windows, not(debug_assertions)))]
use std::ptr;

#[cfg(all(windows, not(debug_assertions)))]
use windows::{
    core::{w, PCWSTR},
    Win32::Networking::WinHttp::*,
};

const MANIFEST_URL: &str = "https://iqichen.github.io/Lyra/version.json";
const STARTUP_DELAY: Duration = Duration::from_secs(4);
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_EXE_BYTES: usize = 64 * 1024 * 1024;

#[cfg(any(all(windows, not(debug_assertions)), test))]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateManifest {
    version: String,
    sha256: String,
    url: String,
    #[serde(default)]
    mirror_url: Option<String>,
}

/// Spawns a low-priority background thread that cleans up leftover `.old`/`.new` files
/// and silently stages a newer verified `Lyra.exe` for the next launch.
pub fn spawn_silent_updater() {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        let _ = std::thread::Builder::new()
            .name("lyra-updater".into())
            .spawn(run_silent_update_once);
    }
}

#[cfg(all(windows, not(debug_assertions)))]
fn run_silent_update_once() {
    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    let (old_path, new_path) = sibling_stage_paths(&exe_path);
    // Clean up remnants from a previous update or interrupted download.
    let _ = fs::remove_file(&old_path);
    let _ = fs::remove_file(&new_path);

    std::thread::sleep(STARTUP_DELAY);

    let Ok(manifest_bytes) = download_https_to_vec(MANIFEST_URL, MAX_MANIFEST_BYTES, 12_000) else {
        return;
    };
    let Ok(manifest) = serde_json::from_slice::<UpdateManifest>(&manifest_bytes) else {
        return;
    };

    let current_ver = env!("CARGO_PKG_VERSION");
    if !is_newer_version(current_ver, &manifest.version) {
        return;
    }
    let expected_sha = manifest.sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&expected_sha) {
        return;
    }

    let mut candidates: Vec<&str> = Vec::with_capacity(2);
    if let Some(ref mirror) = manifest.mirror_url {
        let m = mirror.trim();
        if !m.is_empty() {
            candidates.push(m);
        }
    }
    let primary = manifest.url.trim();
    if !primary.is_empty() {
        candidates.push(primary);
    }

    for candidate in candidates {
        let _ = fs::remove_file(&new_path);
        if download_https_to_file(candidate, &new_path, MAX_EXE_BYTES, 90_000).is_err() {
            let _ = fs::remove_file(&new_path);
            continue;
        }
        if verify_staged_pe_and_sha256(&new_path, &expected_sha) {
            if swap_executable_files(&exe_path, &old_path, &new_path).is_ok() {
                return;
            }
            let _ = fs::remove_file(&new_path);
            return;
        }
        let _ = fs::remove_file(&new_path);
    }
}

fn sibling_stage_paths(exe_path: &Path) -> (PathBuf, PathBuf) {
    let mut old_os = exe_path.as_os_str().to_os_string();
    old_os.push(".old");
    let mut new_os = exe_path.as_os_str().to_os_string();
    new_os.push(".new");
    (PathBuf::from(old_os), PathBuf::from(new_os))
}

fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let trimmed = s.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_newer_version(current: &str, remote: &str) -> bool {
    match (parse_semver(current), parse_semver(remote)) {
        (Some(cur), Some(rem)) => rem > cur,
        _ => false,
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_https_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("https://")?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (authority, 443),
    };
    if host.is_empty() || host.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }
    Some((host.to_string(), port, path.to_string()))
}

fn verify_staged_pe_and_sha256(path: &Path, expected_hex: &str) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    let mut total = 0usize;
    let mut magic = [0u8; 2];
    let mut magic_len = 0usize;

    loop {
        let Ok(n) = file.read(&mut buf) else {
            return false;
        };
        if n == 0 {
            break;
        }
        if magic_len < 2 {
            let take = (2 - magic_len).min(n);
            magic[magic_len..magic_len + take].copy_from_slice(&buf[..take]);
            magic_len += take;
        }
        total += n;
        if total > MAX_EXE_BYTES {
            return false;
        }
        hasher.update(&buf[..n]);
    }

    if total < 64 || magic != *b"MZ" {
        return false;
    }
    hasher.finalize_hex().eq_ignore_ascii_case(expected_hex)
}

/// Replaces `exe_path` with `new_path` by renaming the running binary to `old_path` first.
/// Rolls back cleanly if the second rename fails.
fn swap_executable_files(exe_path: &Path, old_path: &Path, new_path: &Path) -> io::Result<()> {
    let _ = fs::remove_file(old_path);
    fs::rename(exe_path, old_path)?;
    if let Err(err) = fs::rename(new_path, exe_path) {
        let _ = fs::rename(old_path, exe_path);
        return Err(err);
    }
    Ok(())
}

#[cfg(all(windows, not(debug_assertions)))]
struct WinHttpHandle(*mut c_void);

#[cfg(all(windows, not(debug_assertions)))]
impl WinHttpHandle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(raw))
        }
    }
}

#[cfg(all(windows, not(debug_assertions)))]
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

#[cfg(all(windows, not(debug_assertions)))]
fn winhttp_stream_get<F>(url: &str, max_bytes: usize, recv_timeout_ms: i32, mut on_chunk: F) -> io::Result<()>
where
    F: FnMut(&[u8]) -> io::Result<()>,
{
    let (host, port, path) =
        parse_https_url(url).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid https url"))?;
    let host_w: Vec<u16> = host.encode_utf16().chain([0]).collect();
    let path_w: Vec<u16> = path.encode_utf16().chain([0]).collect();

    unsafe {
        let session = WinHttpHandle::new(WinHttpOpen(
            w!("Lyra-Updater/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        let _ = WinHttpSetTimeouts(session.0, 4000, 5000, 5000, recv_timeout_ms);
        let conn = WinHttpHandle::new(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0))?;
        let req = WinHttpHandle::new(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            None,
            None,
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;

        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy),
        );
        let disable = WINHTTP_DISABLE_COOKIES.to_ne_bytes();
        let _ = WinHttpSetOption(Some(req.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&disable));

        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|e| io::Error::other(e.to_string()))?;
        WinHttpReceiveResponse(req.0, ptr::null_mut()).map_err(|e| io::Error::other(e.to_string()))?;

        let mut status = 0u32;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some(ptr::addr_of_mut!(status).cast()),
            &mut status_len,
            ptr::null_mut(),
        )
        .map_err(|e| io::Error::other(e.to_string()))?;

        if status != 200 {
            return Err(io::Error::other(format!("HTTP {status}")));
        }

        let mut total = 0usize;
        let mut buf = [0u8; 32 * 1024];
        loop {
            let mut read = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read)
                .map_err(|e| io::Error::other(e.to_string()))?;
            if read == 0 {
                break;
            }
            total += read as usize;
            if total > max_bytes {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "response too large"));
            }
            on_chunk(&buf[..read as usize])?;
        }
        Ok(())
    }
}

#[cfg(all(windows, not(debug_assertions)))]
fn download_https_to_vec(url: &str, max_bytes: usize, recv_timeout_ms: i32) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    winhttp_stream_get(url, max_bytes, recv_timeout_ms, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

#[cfg(all(windows, not(debug_assertions)))]
fn download_https_to_file(url: &str, dest: &Path, max_bytes: usize, recv_timeout_ms: i32) -> io::Result<()> {
    let mut file = fs::File::create(dest)?;
    winhttp_stream_get(url, max_bytes, recv_timeout_ms, |chunk| file.write_all(chunk))?;
    file.sync_all()
}

// Minimal self-contained FIPS 180-4 SHA-256 implementation (zero external crates).
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (slot, chunk) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (k, word) in Self::K.into_iter().zip(w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(k).wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for word in self.state {
            let _ = write!(hex, "{word:08x}");
        }
        hex
    }
}

// Keep helpers used in release builds referenced cleanly in debug builds as well.
#[cfg(any(debug_assertions, not(windows)))]
const _: () = {
    let _ = (
        MANIFEST_URL,
        STARTUP_DELAY,
        MAX_MANIFEST_BYTES,
        sibling_stage_paths as fn(&Path) -> (PathBuf, PathBuf),
        is_newer_version as fn(&str, &str) -> bool,
        is_valid_sha256_hex as fn(&str) -> bool,
        parse_https_url as fn(&str) -> Option<(String, u16, String)>,
        verify_staged_pe_and_sha256 as fn(&Path, &str) -> bool,
        swap_executable_files as fn(&Path, &Path, &Path) -> io::Result<()>,
    );
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_deserializes_camel_case_fields() {
        let raw = r#"{"version":"1.3.4","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","url":"https://github.com/iqichen/Lyra/releases/download/v1.3.4/Lyra.exe","mirrorUrl":"https://gh-proxy.com/https://github.com/iqichen/Lyra/releases/download/v1.3.4/Lyra.exe"}"#;
        let m: UpdateManifest = serde_json::from_str(raw).unwrap();
        assert_eq!(m.version, "1.3.4");
        assert!(is_valid_sha256_hex(&m.sha256));
        assert!(m.url.starts_with("https://"));
        assert!(m.mirror_url.unwrap().starts_with("https://"));
    }

    #[test]
    fn semver_comparison_handles_multi_digit_and_prefix() {
        assert!(is_newer_version("1.3.3", "1.3.4"));
        assert!(is_newer_version("1.3.3", "v1.4.0"));
        assert!(is_newer_version("1.9.9", "1.10.0"));
        assert!(!is_newer_version("1.3.3", "1.3.3"));
        assert!(!is_newer_version("1.3.3", "1.3.2"));
        assert!(!is_newer_version("1.3.3", "invalid"));
    }

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        let empty = Sha256::new().finalize_hex();
        assert_eq!(empty, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");

        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(abc.finalize_hex(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

        let mut multi = Sha256::new();
        multi.update(b"abcdbcdecdefdefgefghfghighijhijk");
        multi.update(b"ijkljklmklmnlmnomnopnopq");
        assert_eq!(multi.finalize_hex(), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }

    #[test]
    fn https_url_parser_rejects_plaintext_and_extracts_parts() {
        assert_eq!(
            parse_https_url("https://iqichen.github.io/Lyra/version.json"),
            Some(("iqichen.github.io".into(), 443, "/Lyra/version.json".into()))
        );
        assert!(parse_https_url("http://iqichen.github.io/Lyra/version.json").is_none());
        assert!(parse_https_url("https://user@example.com/a").is_none());
    }

    #[test]
    fn verify_and_swap_stages_valid_pe_and_rolls_back_on_missing_new() {
        let tmp = std::env::temp_dir().join(format!("lyra_updater_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let exe = tmp.join("Lyra.exe");
        let (old, new) = sibling_stage_paths(&exe);
        fs::write(&exe, b"MZold-binary-payload-padding-0000000000000000000000000000000000000").unwrap();

        let payload = b"MZnew-binary-payload-padding-1111111111111111111111111111111111111";
        fs::write(&new, payload).unwrap();
        let mut h = Sha256::new();
        h.update(payload);
        let expected = h.finalize_hex();

        assert!(is_valid_sha256_hex(&expected));
        assert!(verify_staged_pe_and_sha256(&new, &expected));
        assert!(!verify_staged_pe_and_sha256(&new, &"0".repeat(64)));

        swap_executable_files(&exe, &old, &new).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), payload);
        assert!(old.exists());
        assert!(!new.exists());

        // Missing `new` must roll back `old` back to `exe`.
        assert!(swap_executable_files(&exe, &old, &new).is_err());
        assert_eq!(fs::read(&exe).unwrap(), payload);

        let _ = fs::remove_dir_all(&tmp);
    }
}
