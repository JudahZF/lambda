//! A preamp driver package on disk: a folder of the data directory's
//! `preamp-drivers/`, its manifest, and the hash of its files.
//!
//! The hash is SHA-256 over every entry of the folder, in the order of the
//! relative paths: a regular file as its path and contents, a link as its
//! path and the path that it names. A link that leaves the folder, and an
//! entry that is neither a file, a link nor a folder, refuse the package.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use lambda_preamp_driver::{MANIFEST_FILE, Manifest, PROTOCOL, Platform};
use lambda_protocol::PackageHash;
use sha2::{Digest, Sha256};

/// The most packages that the host lists.
pub const MAX_PACKAGES: usize = 64;

/// The most entries of one package that the hash takes.
const MAX_ENTRIES: usize = 10_000;

/// The most bytes of a manifest.
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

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

/// Lists the packages in `root`, by name: each folder, at most
/// [`MAX_PACKAGES`]. A link in `root` is no package. None if `root` does
/// not exist.
pub fn scan(root: &Path) -> Vec<Package> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut packages: Vec<Package> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some(read(name, entry.path()))
        })
        .collect();
    packages.sort_by(|a, b| a.name.cmp(&b.name));
    packages.truncate(MAX_PACKAGES);
    packages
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

fn manifest(name: &str, folder: &Path) -> Result<Manifest, String> {
    let path = folder.join(MANIFEST_FILE);
    let mut text = String::new();
    File::open(&path)
        .and_then(|file| file.take(MAX_MANIFEST_BYTES).read_to_string(&mut text))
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
    let mut entries = Vec::new();
    collect(&root, &root, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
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
        let mut file = File::open(&path).map_err(|error| format!("{relative}: {error}"))?;
        let len = file.metadata().map_err(|error| error.to_string())?.len();
        hasher.update(len.to_be_bytes());
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| format!("{relative}: {error}"))?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    Ok(PackageHash(hasher.finalize().into()))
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
