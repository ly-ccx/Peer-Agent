//! Replace a private file without truncating the destination in place.
//!
//! Unix publishes with mode `0o600` inside a `0o700` parent, fsyncs the file,
//! renames over the destination, then fsyncs the parent directory. Windows
//! retries sharing violations and, when a plain rename refuses to replace an
//! existing file, finishes with `MoveFileEx(REPLACE_EXISTING)`.

use sha2::{Digest, Sha256};
use std::{fs, io, path::Path, thread, time::Duration};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedFile {
    pub bytes: u64,
    pub sha256: String,
}

pub fn publish_private_file(path: &Path, bytes: &[u8]) -> io::Result<PublishedFile> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "private file has no parent"))?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix(".matter-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o600));
    }
    let mut temp = builder.tempfile_in(parent)?;
    io::Write::write_all(&mut temp, bytes)?;
    temp.as_file().sync_all()?;
    replace_with_retry(temp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    crate::platform::sync_dir(parent)?;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    Ok(PublishedFile {
        bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        sha256: hex(&hasher.finalize()),
    })
}

fn replace_with_retry(mut temp: NamedTempFile, path: &Path) -> io::Result<()> {
    let mut retries = 0u32;
    loop {
        match temp.persist(path) {
            Ok(file) => {
                let _ = file.sync_all();
                return Ok(());
            }
            Err(error) if crate::lock::windows_lock_conflict(&error.error) && retries < 20 => {
                temp = error.file;
                retries += 1;
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                return replace_existing(error.file, path);
            }
            Err(error) => return Err(error.error),
        }
    }
}

fn replace_existing(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    let (file, temp_path) = temp
        .keep()
        .map_err(|_| io::Error::other("private file rename lost the temporary path"))?;
    drop(file);
    #[cfg(windows)]
    {
        use winsafe::{MoveFileEx, co::MOVEFILE};
        let (Some(from), Some(to)) = (temp_path.to_str(), path.to_str()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "private file path is not Unicode",
            ));
        };
        MoveFileEx(from, Some(to), MOVEFILE::REPLACE_EXISTING)
            .map_err(|error| io::Error::from_raw_os_error(error.raw() as i32))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(temp_path, path)
    }
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overwrite_replaces_bytes_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spec.md");
        let first = publish_private_file(&path, b"one").unwrap();
        assert_eq!(first.bytes, 3);
        assert_eq!(fs::read(&path).unwrap(), b"one");
        let second = publish_private_file(&path, b"two-two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two-two");
        assert_eq!(second.bytes, 7);
        assert_ne!(first.sha256, second.sha256);
        assert_eq!(second.sha256.len(), 64);
        for _ in 0..8 {
            publish_private_file(&path, b"stable").unwrap();
        }
        assert_eq!(fs::read(&path).unwrap(), b"stable");
    }
}
