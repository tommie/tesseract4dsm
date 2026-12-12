//! File operations that are safe in folders other users can write to.
//!
//! Input, output and backup folders are shared folders, so anyone with write
//! access can plant symlinks (via SSH, NFS, rsync; SMB depending on settings)
//! or FIFOs there. Following them would let a user make the package read
//! files they can't, or overwrite files the package can write. So we never
//! follow symlinks for files, refuse folders that resolve through symlinks,
//! and create files exclusively.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

/// Largest input file we read, to bound memory use on a small NAS.
pub const MAX_INPUT: u64 = 512 * 1024 * 1024;

/// Reads a regular file without following symlinks. FIFOs and devices are
/// refused (opened non-blocking, so a FIFO can't hang the daemon).
pub fn read_regular(path: &Path, max: u64) -> Result<(Vec<u8>, Metadata)> {
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {} (symbolic links are not followed)", path.display()))?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        bail!("{} is not a regular file", path.display());
    }
    if meta.len() > max {
        bail!("{} is larger than {} MB", path.display(), max / 1024 / 1024);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    Read::by_ref(&mut f).take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        bail!("{} grew beyond {} MB while reading", path.display(), max / 1024 / 1024);
    }
    Ok((bytes, meta))
}

/// Creates a new file, failing if anything (including a symlink) exists.
pub fn create_new_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))
}

/// A hidden, unpredictable temporary name in `dir` for `name`, so another
/// user can't pre-create it.
pub fn temp_name(dir: &Path, name: &OsStr) -> PathBuf {
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().subsec_nanos();
    dir.join(format!(".{}.t4d-{}-{nanos:09}.tmp", name.to_string_lossy(), std::process::id()))
}

/// `path` without "." components and trailing slashes; ".." is refused.
fn normalize(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => bail!("{} must not contain \"..\"", path.display()),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Creates `dir` if needed and checks that it doesn't resolve through a
/// symbolic link, which another user could plant to redirect our files.
pub fn ensure_dir(dir: &Path) -> Result<()> {
    let want = normalize(dir)?;
    fs::create_dir_all(&want).with_context(|| format!("creating {}", want.display()))?;
    let real = fs::canonicalize(&want).with_context(|| format!("resolving {}", want.display()))?;
    if real != want {
        bail!("{} resolves to {} through a symbolic link; refusing to use it", want.display(), real.display());
    }
    Ok(())
}

/// Candidate names "x.pdf", "x (1).pdf", "x (2).pdf", ...
fn unique_names(name: &OsStr) -> impl Iterator<Item = String> {
    let name = name.to_string_lossy().into_owned();
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_owned(), name[i..].to_owned()),
        _ => (name.clone(), String::new()),
    };
    std::iter::once(name).chain((1..1000).map(move |i| format!("{stem} ({i}){ext}")))
}

/// Hard-links `file` into `dir` under the first free variant of `name`.
/// Linking fails if the target exists, so nothing is ever overwritten.
pub fn link_unique(file: &Path, dir: &Path, name: &OsStr) -> Result<PathBuf> {
    for n in unique_names(name) {
        let target = dir.join(n);
        match fs::hard_link(file, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", target.display())),
        }
    }
    bail!("no free file name for {} in {}", name.to_string_lossy(), dir.display())
}

/// Moves `path` into `dir` (created if needed) without overwriting.
///
/// Link + unlink is a no-clobber rename. Across shares (different
/// subvolumes) or on filesystems without hard links, the file is copied to a
/// temporary name, synced, given the original's mtime and then linked into
/// place, so a crash never leaves a partial file under the final name.
pub fn move_unique(path: &Path, dir: &Path) -> Result<PathBuf> {
    ensure_dir(dir)?;
    let name = path.file_name().context("no file name")?;
    match link_unique(path, dir, name) {
        Ok(target) => {
            fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
            return Ok(target);
        }
        Err(e) => {
            let io = e.downcast_ref::<std::io::Error>().and_then(|e| e.raw_os_error());
            if !matches!(io, Some(libc::EXDEV | libc::EPERM | libc::EOPNOTSUPP)) {
                return Err(e);
            }
        }
    }
    let (bytes, meta) = read_regular(path, u64::MAX)?;
    let tmp = temp_name(dir, name);
    let written = (|| {
        let mut f = create_new_file(&tmp)?;
        f.write_all(&bytes)?;
        f.set_modified(meta.modified()?)?;
        f.sync_all()?;
        link_unique(&tmp, dir, name)
    })();
    let _ = fs::remove_file(&tmp);
    let target = written.with_context(|| format!("copying {} to {}", path.display(), dir.display()))?;
    fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("t4d-fsutil-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unique() {
        let names: Vec<_> = unique_names(OsStr::new("a.pdf")).take(3).collect();
        assert_eq!(names, ["a.pdf", "a (1).pdf", "a (2).pdf"]);
        let dir = scratch("unique");
        let src = dir.join("src");
        fs::write(&src, b"x").unwrap();
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("a.pdf"), b"old").unwrap();
        assert_eq!(link_unique(&src, &out, OsStr::new("a.pdf")).unwrap(), out.join("a (1).pdf"));
        assert_eq!(fs::read(out.join("a.pdf")).unwrap(), b"old");
        let moved = move_unique(&src, &dir.join("bak")).unwrap();
        assert!(!src.exists() && moved.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_symlinks_and_fifos() {
        let dir = scratch("links");
        let secret = dir.join("secret");
        fs::write(&secret, b"secret").unwrap();
        let link = dir.join("x.pdf");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert!(read_regular(&link, MAX_INPUT).is_err(), "symlink followed");
        assert!(create_new_file(&link).is_err(), "created through a symlink");
        assert_eq!(fs::read(&secret).unwrap(), b"secret");

        let fifo = dir.join("fifo.pdf");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(read_regular(&fifo, MAX_INPUT).is_err(), "FIFO read");

        fs::create_dir_all(dir.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("failed")).unwrap();
        assert!(ensure_dir(&dir.join("failed")).is_err(), "symlinked folder used");
        assert!(ensure_dir(&dir.join("new/sub")).is_ok());
        assert!(ensure_dir(&dir.join("new/../x")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn size_cap() {
        let dir = scratch("cap");
        fs::write(dir.join("big"), vec![0u8; 100]).unwrap();
        assert!(read_regular(&dir.join("big"), 99).is_err());
        assert_eq!(read_regular(&dir.join("big"), 100).unwrap().0.len(), 100);
        let _ = fs::remove_dir_all(&dir);
    }
}
