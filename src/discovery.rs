//! Read-only discovery for explicit diagnostics and interactive completion.
//! Keep display paths separate from paths used to create a child process.
use crate::{path, shell};
use std::{
    fs,
    path::{Path, PathBuf},
};

// Reject shares before probing a path, then check every component, including
// intermediate junctions. Do not canonicalize through a link first.
pub(crate) fn local(path: &Path) -> Option<PathBuf> {
    probe_local(path, &mut false)
}

fn probe_local(path: &Path, missing: &mut bool) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() || path.to_str()?.starts_with("//") {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let Component::Prefix(p) = path.components().next()? else {
            return None;
        };
        let (Prefix::Disk(d) | Prefix::VerbatimDisk(d)) = p.kind() else {
            return None;
        };
        let drive = [d as u16, 58, 92, 0];
        if !matches!(
            unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) },
            2 | 3 | 6
        ) {
            return None;
        }
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(s) => {
                #[cfg(windows)]
                if s.to_str()?.contains(':') || s.to_str()?.ends_with(['.', ' ']) {
                    return None;
                }
                out.push(s);
                let m = fs::symlink_metadata(&out)
                    .map_err(|e| {
                        *missing = e.kind() == std::io::ErrorKind::NotFound;
                    })
                    .ok()?;
                if m.is_symlink() {
                    return None;
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if m.file_attributes() & 0x400 != 0 {
                        return None;
                    }
                }
            }
            _ => out.push(part),
        }
    }
    Some(out)
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

pub(crate) fn spelling(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW},
        };
        // Query one exact basename. Never enumerate its parent or expand a wildcard.
        if p.file_name()
            .is_some_and(|n| !n.to_string_lossy().contains(['*', '?']))
        {
            let mut data = WIN32_FIND_DATAW::default();
            let handle = unsafe { FindFirstFileW(wide(&p).as_ptr(), &mut data) };
            if handle != INVALID_HANDLE_VALUE {
                unsafe {
                    FindClose(handle);
                }
                if let Some(n) = data.cFileName.iter().position(|u| *u == 0) {
                    return p.with_file_name(OsString::from_wide(&data.cFileName[..n]));
                }
            }
        }
    }
    p
}

// Only a matched tool needs PE version queries. Keep version.dll off the
// script startup path and forbid resolving it beside a script or via PATH.
#[cfg(windows)]
struct VersionApi {
    size: unsafe extern "system" fn(*const u16, *mut u32) -> u32,
    read: unsafe extern "system" fn(*const u16, u32, u32, *mut std::ffi::c_void) -> i32,
    query: unsafe extern "system" fn(
        *const std::ffi::c_void,
        *const u16,
        *mut *mut std::ffi::c_void,
        *mut u32,
    ) -> i32,
}

#[cfg(windows)]
fn version_api() -> Option<&'static VersionApi> {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    static API: OnceLock<Option<VersionApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: retain the system module for the lifetime of the process.
        // Each function type matches the corresponding Win32 W export.
        unsafe {
            let module = LoadLibraryExW(
                windows_sys::core::w!("version.dll"),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            let get = |name: &std::ffi::CStr| GetProcAddress(module, name.as_ptr().cast());
            Some(VersionApi {
                size: std::mem::transmute(get(c"GetFileVersionInfoSizeW")?),
                read: std::mem::transmute(get(c"GetFileVersionInfoW")?),
                query: std::mem::transmute(get(c"VerQueryValueW")?),
            })
        }
    })
    .as_ref()
}

// A filename alone cannot identify a CLI dialect. Require the selected hard
// link and the matching product/version. Metadata is a hint, never permission
// to launch the file. No process or user code runs during a lookup.
#[cfg(windows)]
fn compatible(image: &Path) -> bool {
    let Some(api) = version_api() else {
        return false;
    };
    let p = wide(image);
    let size = unsafe { (api.size)(p.as_ptr(), std::ptr::null_mut()) };
    if size == 0 || size > 65536 {
        return false;
    }
    let mut data = vec![0u32; (size as usize).div_ceil(4)];
    if unsafe { (api.read)(p.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return false;
    }
    let matches = |key: &str, expected: &str| {
        let sub = wide(Path::new(&format!(r"\StringFileInfo\040904B0\{key}")));
        let mut ptr = std::ptr::null_mut();
        let mut len = 0;
        if unsafe { (api.query)(data.as_ptr().cast(), sub.as_ptr(), &mut ptr, &mut len) } == 0
            || len == 0
            || ptr.is_null()
        {
            return false;
        }
        // VerQueryValueW returns a string inside the version block in UTF-16 units.
        let range = data.as_ptr_range();
        let start = ptr as usize;
        if start < range.start as usize
            || !start.is_multiple_of(2)
            || (range.end as usize).saturating_sub(start) / 2 < len as usize
        {
            return false;
        }
        let value = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize) };
        value.iter().copied().eq(expected.encode_utf16().chain([0]))
    };
    matches("ProductName", "fsh-tools") && matches("ProductVersion", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn tool(file: &Path) -> bool {
    let stem = file
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let payload = match stem.as_str() {
        "base32" | "cksum" | "sha1sum" | "sha512sum" => "fsh-checks",
        "numfmt" | "unexpand" | "csplit" => "fsh-text",
        "ps" | "df" | "free" => "fsh-system",
        "xz" | "unxz" | "xzcat" | "lzma" | "unlzma" | "lzcat" => "fsh-xz",
        "bzip2" | "bunzip2" | "bzcat" => "fsh-bz",
        "zstd" | "unzstd" | "zstdcat" => "fsh-zstd",
        "tar" | "zip" | "unzip" | "7z" => "fsh-archive",
        "rsync" | "patch" | "brotli" | "lz4" | "zcat" | "truncate" | "less" | "column" | "xxd" | "iconv" | "file" => {
            #[cfg(windows)]
            return local(file).is_some() && compatible(file);
            #[cfg(not(windows))]
            return file.parent().and_then(Path::parent).is_some_and(|d| {
                d.join("commands.txt").is_file() && d.join("fsh").is_file()
            });
        }
        _ => "fsh-tools",
    };
    let image = file
        .with_file_name(payload)
        .with_extension(std::env::consts::EXE_EXTENSION);
    if local(&image).is_none() || !crate::runtime::files::same_file_id(file, &image, false, false) {
        return false;
    }
    #[cfg(windows)]
    {
        compatible(&image)
    }
    #[cfg(not(windows))]
    {
        true
    }
}

// Never follow a PATH entry into a share or a linked directory. Do not skip
// an opaque earlier hit and then suggest flags for an unrelated later one.
pub(crate) fn path_dirs<'a>(
    cwd: &'a Path,
    value: &str,
) -> impl Iterator<Item = Option<PathBuf>> + 'a {
    checked_dirs(cwd, value).map(Result::ok)
}

// Err(true) means a component was definitely missing on a local volume.
// A link, an unreadable directory or a share may hide an earlier command.
fn checked_dirs<'a>(
    cwd: &'a Path,
    value: &str,
) -> impl Iterator<Item = Result<PathBuf, bool>> + 'a {
    shell::split_path_list(value)
        .into_iter()
        .filter(|p| !p.is_empty())
        .map(move |p| {
            if p.starts_with("//") || p.starts_with(r"\\") {
                return Err(false);
            }
            let mut missing = false;
            probe_local(&path::resolve(cwd, &p), &mut missing)
                .filter(|p| p.is_dir())
                .ok_or(missing)
        })
}

pub(crate) fn hit(dir: &Path, name: &str, exts: &str) -> Option<PathBuf> {
    #[cfg(not(windows))]
    let _ = exts;
    if name.is_empty() || name.contains(['/', '\\', ':']) {
        return None;
    }
    let base = dir.join(name);
    #[cfg(windows)]
    {
        let suffixes = shell::extension_list(exts)
            .filter(|s| s[1..].bytes().all(|c| c.is_ascii_alphanumeric()));
        if base
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                shell::native_extension(ext)
                    || shell::extension_list(exts).any(|s| s[1..].eq_ignore_ascii_case(ext))
            })
            && local(&base).is_some_and(|p| p.is_file())
        {
            return Some(base);
        }
        for ext in suffixes {
            let p = dir.join(format!("{name}{ext}"));
            if fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() || m.is_symlink()) {
                return Some(p);
            }
        }
    }
    local(&base)?;
    shell::find_exe(&base, "")
}

pub(crate) fn selected_tool(
    cwd: &Path,
    value: &str,
    exts: &str,
    name: &str,
    cached: Option<&PathBuf>,
) -> bool {
    if let Some(p) = cached {
        let p = cwd.join(p);
        return local(&p).is_some() && tool(&p);
    }
    for dir in checked_dirs(cwd, value) {
        let dir = match dir {
            Ok(dir) => dir,
            Err(true) => continue,
            Err(false) => return false,
        };
        if let Some(file) = hit(&dir, name, exts) {
            return local(&file).is_some() && tool(&file);
        }
    }
    false
}
