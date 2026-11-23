//! A preamp driver package on disk: a folder of the data directory's
//! `preamp-drivers/`, its manifest, the hash of its files, and its run
//! copy.
//!
//! The hash is SHA-256 over every entry of the folder, in the order of the
//! relative paths: a regular file as its path and contents, a link as its
//! path and the path that it names. A link that leaves the folder, and an
//! entry that is neither a file, a link nor a folder, refuse the package.
//! So does a package of more than [`MAX_PACKAGE_BYTES`] or [`MAX_ENTRIES`]
//! entries.
//!
//! Every function here does disk I/O: the host calls them on a worker or a
//! start thread, never on the control thread. None opens an entry that is
//! not a regular file (a FIFO would block the open), and none follows a
//! link to read it.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use lambda_preamp_driver::{MANIFEST_FILE, Manifest, PROTOCOL, Platform};
use lambda_protocol::PackageHash;
use sha2::{Digest, Sha256};

/// The most packages that the host lists.
pub const MAX_PACKAGES: usize = 64;

/// The most entries of the packages folder that a scan looks at.
const MAX_LISTED: usize = 1024;

/// The most entries of one package that the hash takes.
pub const MAX_ENTRIES: usize = 10_000;

/// The most bytes of a manifest: 64 KiB.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// The most bytes of all files of a package together: 128 MiB. A larger
/// package does not hash, copy or start.
pub const MAX_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;

/// One folder of `preamp-drivers/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// The folder name, which is the package name.
    pub name: String,
    /// The folder.
    pub folder: PathBuf,
    /// The manifest, or why it does not read.
    pub manifest: Result<Manifest, String>,
}

impl Package {
    /// Why the package cannot run on this host, if it cannot: a manifest
    /// that does not read, another platform, or a protocol that the host
    /// does not support.
    pub fn unusable(&self) -> Option<String> {
        let manifest = match &self.manifest {
            Ok(manifest) => manifest,
            Err(why) => return Some(why.clone()),
        };
        if Platform::current() != Some(manifest.platform) {
            return Some(format!(
                "the package is for {}, and this host is {}",
                manifest.platform.as_str(),
                Platform::current().map_or("another platform", Platform::as_str)
            ));
        }
        if manifest.protocol != PROTOCOL {
            return Some(format!(
                "the driver speaks protocol {}, and this host supports {PROTOCOL}",
                manifest.protocol
            ));
        }
        None
    }
}

/// Lists the packages in `root`, by name: each folder, the first
/// [`MAX_PACKAGES`] by name of at most [`MAX_LISTED`] entries. A link in
/// `root` is no package. None if `root` does not exist.
pub fn scan(root: &Path) -> Vec<Package> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut folders: Vec<(String, PathBuf)> = entries
        .take(MAX_LISTED)
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect();
    folders.sort();
    folders.truncate(MAX_PACKAGES);
    (folders.into_iter())
        .map(|(name, folder)| read(name, folder))
        .collect()
}

/// Reads the package in `folder`, named `name`.
pub fn read(name: String, folder: PathBuf) -> Package {
    let manifest = manifest(&name, &folder);
    Package {
        name,
        folder,
        manifest,
    }
}

/// Reads and checks `driver.json` in `folder` for package `name`.
pub(super) fn manifest(name: &str, folder: &Path) -> Result<Manifest, String> {
    let path = folder.join(MANIFEST_FILE);
    let (file, len) = open_regular(&path, MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
    let _ = len;
    let mut text = String::new();
    file.take(MAX_MANIFEST_BYTES)
        .read_to_string(&mut text)
        .map_err(|error| format!("{MANIFEST_FILE} does not read: {error}"))?;
    let manifest = Manifest::parse(&text).map_err(|error| error.to_string())?;
    if manifest.name != name {
        return Err(format!(
            "the manifest names the package {:?}, and its folder is {name:?}",
            manifest.name
        ));
    }
    Ok(manifest)
}

/// The program of a package: `run` in `folder`, if it is a file inside the
/// folder.
///
/// # Errors
///
/// The program is missing, or a link takes it out of the folder.
pub fn program(folder: &Path, run: &str) -> Result<PathBuf, String> {
    let root = fs::canonicalize(folder).map_err(|error| error.to_string())?;
    let program = fs::canonicalize(folder.join(run))
        .map_err(|error| format!("the program {run} does not exist: {error}"))?;
    if !program.starts_with(&root) || !program.is_file() {
        return Err(format!("the program {run} is not a file of the package"));
    }
    Ok(program)
}

/// The hash of every entry of the package in `folder`.
///
/// # Errors
///
/// A link that leaves the folder, an entry that is not a file, a link or
/// a folder, more than [`MAX_ENTRIES`] entries, or a read that fails.
pub fn hash(folder: &Path) -> Result<PackageHash, String> {
    let root = fs::canonicalize(folder).map_err(|error| error.to_string())?;
    let entries = entries(&root)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut left = MAX_PACKAGE_BYTES;
    for (relative, path, link) in entries {
        hasher.update(if link { b"L" } else { b"F" });
        hasher.update(relative.as_bytes());
        hasher.update([0]);
        if link {
            let target = fs::read_link(&path).map_err(|error| error.to_string())?;
            hasher.update(target.as_os_str().as_encoded_bytes());
            hasher.update([0]);
            continue;
        }
        let (file, len) = open_file(&path, &relative, left)?;
        left -= len;
        hasher.update(len.to_be_bytes());
        let mut file = file.take(len);
        let mut read_len = 0;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| format!("{relative}: {error}"))?;
            if read == 0 {
                break;
            }
            read_len += read as u64;
            hasher.update(&buffer[..read]);
        }
        if read_len != len {
            return Err(format!("{relative} changed while it was read"));
        }
    }
    Ok(PackageHash(hasher.finalize().into()))
}

/// Every entry of the package in `root` (canonical), sorted by relative
/// path, after the limits: [`MAX_ENTRIES`] and [`MAX_PACKAGE_BYTES`] by
/// the entries' metadata.
fn entries(root: &Path) -> Result<Vec<(String, PathBuf, bool)>, String> {
    let mut entries = Vec::new();
    collect(root, root, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut total = 0_u64;
    for (_, path, link) in &entries {
        if !link {
            total += fs::symlink_metadata(path).map_or(0, |meta| meta.len());
        }
    }
    if total > MAX_PACKAGE_BYTES {
        return Err(too_large());
    }
    Ok(entries)
}

fn too_large() -> String {
    format!(
        "the package is larger than {} MiB",
        MAX_PACKAGE_BYTES / 1024 / 1024
    )
}

/// Opens `path` without blocking on a FIFO or following a symlink, and
/// checks on the open descriptor that it is a regular file of at most
/// `limit` bytes.
fn open_regular(path: &Path, label: &str, limit: u64) -> Result<(File, u64), String> {
    let file = open_nonblocking_nofollow(path).map_err(|error| {
        if label == MANIFEST_FILE {
            format!("{MANIFEST_FILE} does not read: {error}")
        } else {
            format!("{label}: {error}")
        }
    })?;
    let meta = file
        .metadata()
        .map_err(|error| format!("{label}: {error}"))?;
    if !meta.is_file() {
        return Err(if label == MANIFEST_FILE {
            format!("{MANIFEST_FILE} is not a regular file")
        } else {
            format!("{label} is not a file")
        });
    }
    if meta.len() > limit {
        return Err(if label == MANIFEST_FILE {
            format!(
                "{MANIFEST_FILE} is longer than {} KiB",
                MAX_MANIFEST_BYTES / 1024
            )
        } else {
            too_large()
        });
    }
    Ok((file, meta.len()))
}

#[cfg(unix)]
fn open_nonblocking_nofollow(path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(std::io::Error::from)?;
    Ok(File::from(fd))
}

#[cfg(not(unix))]
fn open_nonblocking_nofollow(path: &Path) -> std::io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    File::open(path)
}

/// Opens the regular file `path` and gives its length, if it is at most
/// `left` bytes. A FIFO never blocks and a symlink is never followed.
fn open_file(path: &Path, relative: &str, left: u64) -> Result<(File, u64), String> {
    open_regular(path, relative, left)
}

/// Makes a fresh run copy of the package in `folder` under `run_dir`,
/// then removes older sibling copies there, and returns the copy's folder.
/// Files keep their permissions; a link is copied as a link with the same
/// target (the hash of a faithful copy is the package's hash).
///
/// # Errors
///
/// The package breaks a limit or an entry rule of [`hash`], or a copy
/// fails. A failed copy is removed.
pub fn copy_for_run(folder: &Path, run_dir: &Path) -> Result<PathBuf, String> {
    let root = fs::canonicalize(folder).map_err(|error| error.to_string())?;
    let entries = entries(&root)?;
    let name = uuid::Uuid::now_v7().to_string();
    let copy = run_dir.join(&name);
    let made = copy_entries(&root, &copy, &entries);
    if let Err(why) = made {
        let _ = fs::remove_dir_all(&copy);
        return Err(format!("the run copy failed: {why}"));
    }
    if let Ok(siblings) = fs::read_dir(run_dir) {
        for entry in siblings.flatten() {
            if entry.file_name().to_str() != Some(name.as_str()) {
                let path = entry.path();
                let _ = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    fs::remove_dir_all(path)
                } else {
                    fs::remove_file(path)
                };
            }
        }
    }
    Ok(copy)
}

fn copy_entries(
    root: &Path,
    copy: &Path,
    entries: &[(String, PathBuf, bool)],
) -> Result<(), String> {
    fs::create_dir_all(copy).map_err(|error| error.to_string())?;
    let mut left = MAX_PACKAGE_BYTES;
    for (relative, path, link) in entries {
        let inside = path.strip_prefix(root).map_err(|error| error.to_string())?;
        let to = copy.join(inside);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        if *link {
            let target = fs::read_link(path).map_err(|error| error.to_string())?;
            symlink(&target, &to)?;
            continue;
        }
        let (file, len) = open_file(path, relative, left)?;
        left -= len;
        let permissions = file
            .metadata()
            .map_err(|error| error.to_string())?
            .permissions();
        let mut out = File::create(&to).map_err(|error| format!("{relative}: {error}"))?;
        let copied = std::io::copy(&mut file.take(len), &mut out)
            .map_err(|error| format!("{relative}: {error}"))?;
        if copied != len {
            return Err(format!("{relative} changed while it was copied"));
        }
        fs::set_permissions(&to, permissions).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(target: &Path, at: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, at).map_err(|error| error.to_string())
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _at: &Path) -> Result<(), String> {
    Err("a package with links runs on Unix only".into())
}

/// Adds the entries under `dir` to `entries`: the relative path with `/`
/// separators, the path, and true for a link.
fn collect(
    root: &Path,
    dir: &Path,
    entries: &mut Vec<(String, PathBuf, bool)>,
) -> Result<(), String> {
    let list = fs::read_dir(dir).map_err(|error| error.to_string())?;
    for entry in list {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|error| error.to_string())?
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_dir() {
            collect(root, &path, entries)?;
            continue;
        }
        if kind.is_symlink() {
            let inside = fs::canonicalize(&path).is_ok_and(|target| target.starts_with(root));
            if !inside {
                return Err(format!("the link {relative} leaves the package"));
            }
        } else if !kind.is_file() {
            return Err(format!("{relative} is not a file"));
        }
        if entries.len() >= MAX_ENTRIES {
            return Err(format!("the package has more than {MAX_ENTRIES} files"));
        }
        entries.push((relative, path, kind.is_symlink()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lambda-package-{}-{test}", uuid::Uuid::now_v7()));
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(dir.join("bin/program"), b"one").unwrap();
        fs::write(dir.join("driver.json"), b"{}").unwrap();
        dir
    }

    /// The hash takes every file at every level: a change of content, a
    /// new file or a renamed file gives another hash. A link that stays in
    /// the package counts; one that leaves it refuses the package.
    #[test]
    fn the_hash_covers_every_file_and_refuses_a_link_that_leaves() {
        let dir = folder("hash");
        let first = hash(&dir).unwrap();
        assert_eq!(hash(&dir).unwrap(), first, "the same files, the same hash");
        fs::write(dir.join("bin/program"), b"two").unwrap();
        let changed = hash(&dir).unwrap();
        assert_ne!(changed, first);
        fs::create_dir_all(dir.join("lib/deep")).unwrap();
        fs::write(dir.join("lib/deep/data"), b"").unwrap();
        let added = hash(&dir).unwrap();
        assert_ne!(added, changed, "an empty file deep down counts");
        fs::rename(dir.join("lib/deep/data"), dir.join("lib/deep/other")).unwrap();
        assert_ne!(hash(&dir).unwrap(), added, "the path counts");

        std::os::unix::fs::symlink("program", dir.join("bin/alias")).unwrap();
        assert!(hash(&dir).is_ok(), "a link inside the package");
        std::os::unix::fs::symlink("/etc/hostname", dir.join("bin/out")).unwrap();
        assert!(hash(&dir).unwrap_err().contains("leaves the package"));
        assert!(program(&dir, "bin/out").is_err());
        assert!(program(&dir, "bin/alias").is_ok());
        fs::remove_dir_all(dir).unwrap();
    }
}
