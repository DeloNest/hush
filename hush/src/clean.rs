//! Frees disk space the user does not need: old temporary files, crash dumps and error
//! reports, and the Recycle Bin. Never touches game shader caches (deleting them causes
//! stutter until they are rebuilt), browser data, or anything outside these folders.
use crate::util::*;
use serde::Serialize;
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const REPARSE: u32 = 0x400;

#[derive(Serialize, Default, Clone, Copy, Debug)]
pub struct Size {
    pub files: u64,
    pub bytes: u64,
}

fn env_dir(v: &str) -> Option<PathBuf> {
    std::env::var_os(v).map(PathBuf::from)
}

/// Temporary folders: the user's, and Windows' own (only files this user may delete).
fn temp_roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = [env_dir("TEMP"), env_dir("LOCALAPPDATA").map(|p| p.join("Temp")), env_dir("SystemRoot").map(|p| p.join("Temp"))].into_iter().flatten().collect();
    v.sort_by_key(|p| dir_key(p));
    v.dedup_by_key(|p| dir_key(p));
    v.into_iter().filter(|p| p.is_dir()).collect()
}
/// Crash dumps and Windows Error Reporting files for this user.
fn crash_roots() -> Vec<PathBuf> {
    let Some(l) = env_dir("LOCALAPPDATA") else { return vec![] };
    [l.join("CrashDumps"), l.join(r"Microsoft\Windows\WER\ReportArchive"), l.join(r"Microsoft\Windows\WER\ReportQueue"), l.join(r"Microsoft\Windows\WER\Temp")].into_iter().filter(|p| p.is_dir()).collect()
}

/// Files under `root` not changed for `min_age`. Links and junctions are never followed.
fn walk(root: &Path, min_age: Duration, f: &mut dyn FnMut(&Path, u64)) {
    let now = SystemTime::now();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = fs::symlink_metadata(e.path()) else { continue };
            if m.file_attributes() & REPARSE != 0 {
                continue;
            }
            if m.is_dir() {
                stack.push(e.path());
            } else if m.modified().ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|a| a >= min_age) {
                f(&e.path(), m.len());
            }
        }
    }
}

/// Folders left empty after cleaning, deepest first; the roots themselves stay.
fn prune(root: &Path) {
    let mut dirs = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir() && m.file_attributes() & REPARSE == 0) {
                dirs.push(e.path());
                stack.push(e.path());
            }
        }
    }
    for d in dirs.into_iter().rev() {
        let _ = fs::remove_dir(d);
    }
}

fn measure(roots: &[PathBuf], min_age: Duration) -> Size {
    let mut s = Size::default();
    for r in roots {
        walk(r, min_age, &mut |_, n| {
            s.files += 1;
            s.bytes += n;
        });
    }
    s
}
fn delete(roots: &[PathBuf], min_age: Duration) -> Size {
    let mut s = Size::default();
    for r in roots {
        let rk = dir_key(r);
        walk(r, min_age, &mut |p, n| {
            // Files in use simply stay.
            if dir_key(p.parent().unwrap_or(p)).starts_with(&rk) && fs::remove_file(p).is_ok() {
                s.files += 1;
                s.bytes += n;
            }
        });
        prune(r);
    }
    s
}

/// Temporary files a day old or more: newer ones may belong to an installer still running.
const TEMP_AGE: Duration = Duration::from_secs(24 * 3600);

pub fn temp_size() -> Size {
    measure(&temp_roots(), TEMP_AGE)
}
pub fn clean_temp() -> Size {
    delete(&temp_roots(), TEMP_AGE)
}
pub fn crash_size() -> Size {
    measure(&crash_roots(), Duration::ZERO)
}
pub fn clean_crash() -> Size {
    delete(&crash_roots(), Duration::ZERO)
}

// ---------- Recycle Bin ----------
use windows_sys::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQueryRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHQUERYRBINFO};

/// Every drive's Recycle Bin together.
pub fn bin_size() -> Size {
    let mut i: SHQUERYRBINFO = unsafe { std::mem::zeroed() };
    i.cbSize = std::mem::size_of::<SHQUERYRBINFO>() as u32;
    if unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut i) } != 0 {
        return Size::default();
    }
    let (n, b) = (i.i64NumItems, i.i64Size);
    Size { files: n.max(0) as u64, bytes: b.max(0) as u64 }
}
/// Empties it for good. The page asks the user first.
pub fn empty_bin() -> Res<Size> {
    let before = bin_size();
    let r = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) };
    // S_OK, or "already empty".
    if r != 0 && before.files > 0 {
        return Err(format!("could not empty the Recycle Bin ({r:#x})"));
    }
    Ok(before)
}

/// Deletes only items that have been in the Recycle Bin for `days` or more, like Storage Sense.
/// Each deleted item has a $I file (when and from where) and a $R file or folder (the content).
pub fn clean_bin_older(days: u64) -> Size {
    let mut s = Size::default();
    let cutoff = SystemTime::now() - Duration::from_secs(days * 86400);
    for l in b'C'..=b'Z' {
        let bin = PathBuf::from(format!("{}:\\$Recycle.Bin", l as char));
        // Only the folders this user can open, which are their own.
        for user in fs::read_dir(&bin).into_iter().flatten().flatten() {
            for e in fs::read_dir(user.path()).into_iter().flatten().flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                let Some(id) = n.strip_prefix("$I") else { continue };
                let Ok(b) = fs::read(e.path()) else { continue };
                if b.len() < 24 {
                    continue;
                }
                let size = u64::from_le_bytes(b[8..16].try_into().unwrap_or_default());
                let ft = u64::from_le_bytes(b[16..24].try_into().unwrap_or_default());
                // FILETIME counts 100 ns steps since 1601.
                let Some(deleted) = SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(ft.saturating_sub(116_444_736_000_000_000).saturating_mul(100))) else { continue };
                if deleted > cutoff {
                    continue;
                }
                let r = user.path().join(format!("$R{id}"));
                let gone = match fs::symlink_metadata(&r) {
                    Ok(m) if m.is_dir() && m.file_attributes() & REPARSE == 0 => fs::remove_dir_all(&r).is_ok(),
                    Ok(_) => fs::remove_file(&r).is_ok(),
                    Err(_) => true,
                };
                if gone && fs::remove_file(e.path()).is_ok() {
                    s.files += 1;
                    s.bytes += size;
                }
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_only_old_files_inside_root() {
        let root = std::env::temp_dir().join(format!("hush-clean-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("new.txt"), b"keep").unwrap();
        fs::write(root.join("sub").join("old.txt"), b"delete me").unwrap();
        let old = fs::File::options().write(true).open(root.join("sub").join("old.txt")).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(3 * 86400)).unwrap();
        drop(old);
        let roots = vec![root.clone()];
        assert_eq!(measure(&roots, TEMP_AGE).files, 1);
        let s = delete(&roots, TEMP_AGE);
        assert_eq!((s.files, s.bytes), (1, 9));
        assert!(root.join("new.txt").exists());
        assert!(!root.join("sub").exists(), "empty folder is pruned");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn measures_without_deleting() {
        let t = temp_size();
        let c = crash_size();
        let b = bin_size();
        eprintln!("temp {t:?}\ncrash {c:?}\nbin {b:?}");
    }
}
