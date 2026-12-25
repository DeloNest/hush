//! Automatic HD game cover art fetcher + local offline disk cache.
//!
//! - Uses Steam Store public search + Steam CDN (`capsule_616x353.jpg`, `header.jpg`, `library_600x900.jpg`).
//! - Zero API key required, zero external HTTP crate dependencies (native Windows WinHTTP).
//! - Caches validated JPEG/PNG covers locally in `%LOCALAPPDATA%\Hush\art_cache\` so each game is
//!   fetched only once and loads instantaneously offline afterwards.
//! - Supports user-chosen custom cover images stored in the same cache folder.

use crate::util::*;
use std::{
    fs,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{Duration, SystemTime},
};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MIN_IMAGE_BYTES: usize = 1024;
const MISS_TTL_SECS: u64 = 7 * 24 * 3600;

fn cache_dir() -> Res<PathBuf> {
    let d = state()?.join("art_cache");
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    Ok(d)
}

/// Deterministic FNV-1a 64-bit hex key for safe, path-traversal-free cache filenames.
pub fn cache_key(id_or_name: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in id_or_name.trim().to_lowercase().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Returns MIME type if bytes look like a valid JPEG, PNG, or WebP image within size limits.
pub fn detect_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < MIN_IMAGE_BYTES || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Saves a user-chosen custom cover image for `game_id`.
pub fn save_custom_cover(game_id: &str, src_path: &Path) -> Res<()> {
    let bytes = fs::read(src_path).map_err(|e| format!("تعذّر قراءة الصورة: {e}"))?;
    if detect_mime(&bytes).is_none() {
        return Err("اختر صورة صالحة بصيغة JPG أو PNG أو WebP (أقل من 4 MB).".into());
    }
    let dir = cache_dir()?;
    let dst = dir.join(format!("custom_{}.img", cache_key(game_id)));
    fs::write(dst, bytes).map_err(|e| format!("تعذّر حفظ الغلاف: {e}"))
}

/// Loads a user-chosen custom cover if present.
pub fn load_custom_cover(game_id: &str) -> Option<(Vec<u8>, &'static str)> {
    let dir = cache_dir().ok()?;
    let p = dir.join(format!("custom_{}.img", cache_key(game_id)));
    let bytes = fs::read(p).ok()?;
    let mime = detect_mime(&bytes)?;
    Some((bytes, mime))
}

/// Returns a cached or freshly downloaded HD cover from Steam Store CDN for `game_name`.
pub fn fetch_or_cached_cover(game_name: &str) -> Option<(Vec<u8>, &'static str)> {
    let clean = game_name.trim();
    if clean.len() < 2 {
        return None;
    }
    let dir = cache_dir().ok()?;
    let key = cache_key(clean);
    let img_path = dir.join(format!("auto_{key}.img"));
    if let Ok(bytes) = fs::read(&img_path) {
        if let Some(mime) = detect_mime(&bytes) {
            return Some((bytes, mime));
        }
    }
    let miss_path = dir.join(format!("auto_{key}.miss"));
    if let Ok(md) = fs::metadata(&miss_path) {
        if let Ok(modified) = md.modified() {
            if SystemTime::now()
                .duration_since(modified)
                .unwrap_or(Duration::MAX)
                .as_secs()
                < MISS_TTL_SECS
            {
                return None;
            }
        }
    }

    // Try searching Steam Store with full name, then simplified title without edition suffixes.
    let mut queries = vec![clean.to_string()];
    let simplified = simplify_game_title(clean);
    if !simplified.is_empty() && !simplified.eq_ignore_ascii_case(clean) {
        queries.push(simplified);
    }

    let mut appid: Option<u64> = None;
    for q in &queries {
        if let Some(id) = search_steam_appid(q) {
            appid = Some(id);
            break;
        }
    }

    let Some(id) = appid else {
        let _ = fs::write(&miss_path, b"0");
        return None;
    };

    // Try crisp 16:9 HD capsule first, then official header, then vertical library cover.
    let paths = [
        format!("/store_item_assets/steam/apps/{id}/capsule_616x353.jpg"),
        format!("/store_item_assets/steam/apps/{id}/header.jpg"),
        format!("/store_item_assets/steam/apps/{id}/library_600x900.jpg"),
    ];
    for p in &paths {
        if let Some(bytes) = https_get("shared.fastly.steamstatic.com", p, MAX_IMAGE_BYTES) {
            if let Some(mime) = detect_mime(&bytes) {
                let _ = fs::write(&img_path, &bytes);
                let _ = fs::remove_file(&miss_path);
                return Some((bytes, mime));
            }
        }
    }
    let _ = fs::write(&miss_path, b"0");
    None
}

/// Strips noisy edition/cut suffixes so folder names like "Ghost of Tsushima DIRECTORS CUT" match reliably.
pub fn simplify_game_title(name: &str) -> String {
    let mut s = name.replace(['_', '.', '™', '®', ':'], " ");
    let lower = s.to_lowercase();
    for suffix in [
        "directors cut",
        "director's cut",
        "definitive edition",
        "complete edition",
        "goty edition",
        "game of the year",
        "enhanced edition",
        "deluxe edition",
        "ultimate edition",
        "remastered",
        "repack",
        "build",
    ] {
        if let Some(idx) = lower.find(suffix) {
            s = s[..idx].to_string();
            break;
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn norm_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn search_steam_appid(query: &str) -> Option<u64> {
    let path = format!(
        "/api/storesearch/?term={}&l=english&cc=US",
        url_encode(query)
    );
    let body = https_get("store.steampowered.com", &path, 256 * 1024)?;
    let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
    let items = v.get("items")?.as_array()?;
    if items.is_empty() {
        return None;
    }
    let target = norm_alnum(query);
    // Score candidates: exact match > prefix/contains match > first result, penalizing soundtracks/demos.
    let mut best: Option<(i32, u64)> = None;
    for (idx, it) in items.iter().enumerate() {
        let Some(id) = it.get("id").and_then(|x| x.as_u64()) else { continue };
        let name = it.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let n = norm_alnum(name);
        let lname = name.to_lowercase();
        let mut score = 50 - (idx as i32 * 5);
        if n == target {
            score += 100;
        } else if !target.is_empty() && (n.starts_with(&target) || target.starts_with(&n)) {
            score += 60;
        } else if !target.is_empty() && n.contains(&target) {
            score += 35;
        }
        if lname.contains("soundtrack") || lname.contains("demo") || lname.contains("ost") {
            score -= 80;
        }
        if best.is_none_or(|(bs, _)| score > bs) {
            best = Some((score, id));
        }
    }
    best.map(|(_, id)| id)
}

/// Minimal, safe HTTPS GET via built-in Windows WinHTTP (TLS 1.2/1.3, 4s connect / 5s read timeout).
fn https_get(host: &str, path: &str, max_bytes: usize) -> Option<Vec<u8>> {
    struct H(*mut std::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }
    unsafe {
        let sess = H(WinHttpOpen(
            wide("Hush/0.7").as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ));
        if sess.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(sess.0, 3500, 4000, 4000, 5000);
        let conn = H(WinHttpConnect(sess.0, wide(host).as_ptr(), 443, 0));
        if conn.0.is_null() {
            return None;
        }
        let req = H(WinHttpOpenRequest(
            conn.0,
            wide("GET").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            null_mut(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return None;
        }
        if WinHttpSendRequest(req.0, null(), 0, null_mut(), 0, 0, 0) == 0 {
            return None;
        }
        if WinHttpReceiveResponse(req.0, null_mut()) == 0 {
            return None;
        }
        let mut status: u32 = 0;
        let mut slen = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as _,
            &mut slen,
            null_mut(),
        ) == 0
            || status != 200
        {
            return None;
        }
        let mut out = Vec::new();
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(req.0, &mut avail) == 0 || avail == 0 {
                break;
            }
            let chunk = (avail as usize).min(64 * 1024);
            if out.len() + chunk > max_bytes {
                return None;
            }
            let start = out.len();
            out.resize(start + chunk, 0);
            let mut read = 0u32;
            if WinHttpReadData(req.0, out[start..].as_mut_ptr() as _, chunk as u32, &mut read) == 0 {
                return None;
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplifies_edition_titles_for_accurate_search() {
        assert_eq!(simplify_game_title("Ghost of Tsushima DIRECTORS CUT"), "Ghost of Tsushima");
        assert_eq!(simplify_game_title("Cyberpunk_2077_Ultimate_Edition"), "Cyberpunk 2077");
        assert_eq!(simplify_game_title("007 First Light"), "007 First Light");
    }

    #[test]
    fn detects_valid_image_magic_and_rejects_junk() {
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpg.resize(2048, 0);
        assert_eq!(detect_mime(&jpg), Some("image/jpeg"));

        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.resize(2048, 0);
        assert_eq!(detect_mime(&png), Some("image/png"));

        assert_eq!(detect_mime(b"<html>not an image</html>"), None);
    }
}
