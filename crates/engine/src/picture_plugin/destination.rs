//! Allow only a stable local directory in the current user's home.
//! Fail closed on platforms without a volume check.
use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};
const LOCAL: &str = "Choose a new .qoi file in a private local folder under your home directory.";

pub(super) fn chosen(path: &Path) -> Result<PathBuf, String> {
    vacant(&local(path, "qoi", LOCAL)?)
}

pub(crate) fn notes(path: &Path, export: bool) -> Result<(PathBuf, (u64, u64)), String> {
    let extension = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) { "json" } else { "craftnotes" };
    let path = local(path, extension, "Choose a .craftnotes or .json file in a private local folder under your home directory.")?;
    let id = folder(&path)?;
    if export {
        vacant(&path)?;
    }
    Ok((path, id))
}

fn local(path: &Path, extension: &str, error: &str) -> Result<PathBuf, String> {
    let name = path.file_name().and_then(|s| s.to_str()).ok_or(error)?;
    if !path.is_absolute()
        || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension))
        || path.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
        || path.to_str().is_none_or(|s| s.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')))
    {
        return Err(error.into());
    }
    let home = dirs::home_dir().ok_or(error)?;
    let parent = path.parent().ok_or(error)?;
    if !trusted(&home, parent) {
        return Err(error.into());
    }
    Ok(parent.join(name))
}

fn vacant(target: &Path) -> Result<PathBuf, String> {
    match fs::symlink_metadata(target) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(target.to_owned()),
        _ => Err("Choose a new file. Existing entries cannot be replaced.".into()),
    }
}

#[cfg(unix)]
fn trusted(home: &Path, parent: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(root) = home.symlink_metadata() else {
        return false;
    };
    if !home.is_absolute() || !parent.starts_with(home) || home.parent().is_none() {
        return false;
    }
    for dir in parent.ancestors().take_while(|d| d.starts_with(home)) {
        let Ok(meta) = dir.symlink_metadata() else {
            return false;
        };
        if !meta.is_dir() || meta.uid() != root.uid() || meta.mode() & 0o022 != 0 || meta.dev() != root.dev() {
            return false;
        }
    }
    parent.canonicalize().is_ok_and(|p| p == parent) && local_volume(parent)
}
#[cfg(target_os = "macos")]
fn local_volume(parent: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/System/Volumes/Data").is_ok_and(|data| parent.metadata().is_ok_and(|p| p.dev() == data.dev()))
}
#[cfg(target_os = "linux")]
fn local_volume(parent: &Path) -> bool {
    use std::os::fd::AsRawFd;
    let Ok(dir) = fs::File::open(parent) else {
        return false;
    };
    let Ok(info) = fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd())) else {
        return false;
    };
    let Some(id) = info.lines().find_map(|l| l.strip_prefix("mnt_id:").map(str::trim)) else {
        return false;
    };
    let Ok(mounts) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    mounts.lines().any(|line| {
        line.split_whitespace().next() == Some(id)
            && line.split_once(" - ").is_some_and(|(_, fs)| matches!(fs.split_whitespace().next(), Some("ext4" | "xfs" | "btrfs" | "f2fs")))
    })
}
#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn local_volume(_: &Path) -> bool {
    false
}
#[cfg(not(unix))]
fn trusted(_: &Path, _: &Path) -> bool {
    false
}

#[cfg(unix)]
pub(super) fn folder(path: &Path) -> Result<(u64, u64), String> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path.parent().ok_or(LOCAL)?).map_err(|_| LOCAL)?;
    if !meta.is_dir() {
        return Err(LOCAL.into());
    }
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
pub(super) fn folder(_: &Path) -> Result<(u64, u64), String> {
    Err(LOCAL.into())
}
