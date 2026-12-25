//! Device-local Matter artifacts under `<data_home>/project-runtime/matters/<matterId>/`.
//!
//! Returned paths are POSIX-relative. A write refuses to follow a symlink or to
//! land outside the matter directory after both the matter root and the target
//! parent have been canonicalized.

use crate::{
    atomic_publish::{PublishedFile, publish_private_file},
    memory_markdown::{credential_kind, legacy_memory_secret_reason},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const MAX_MATTER_ARTIFACT_BYTES: u64 = 256 * 1024;
/// Hard disk quota for one managed overflow report artifact (16 MiB).
pub const MAX_OVERFLOW_ARTIFACT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub enum MatterFileError {
    InvalidId,
    Escape,
    NotFound,
    TooLarge { bytes: u64, limit: u64 },
    Secret(&'static str),
    Io(io::Error),
}

impl std::fmt::Display for MatterFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidId => write!(f, "invalid matter artifact id"),
            Self::Escape => write!(f, "matter artifact path escaped its directory"),
            Self::NotFound => write!(f, "matter artifact not found"),
            Self::TooLarge { bytes, limit } => {
                write!(f, "matter artifact is {bytes} bytes; limit is {limit}")
            }
            Self::Secret(reason) => write!(f, "matter artifact rejected: {reason}"),
            Self::Io(error) => write!(f, "matter artifact io: {error}"),
        }
    }
}

impl From<io::Error> for MatterFileError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenArtifact {
    pub relative_path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenOverflowArtifact {
    pub relative_path: String,
    pub sha256: String,
    pub written_bytes: u64,
    pub total_bytes: u64,
    pub disk_truncated: bool,
}

/// Bounded streaming writer for an oversized worker delivery report preserved
/// inside the Matter's managed run directory.
pub struct OverflowArtifactWriter {
    matter_root: PathBuf,
    target_path: PathBuf,
    relative_path: String,
    temp: tempfile::NamedTempFile,
    hasher: Sha256,
    written_bytes: u64,
    total_bytes: u64,
    disk_limit: u64,
    disk_truncated: bool,
}

impl OverflowArtifactWriter {
    pub fn write_chunk(&mut self, bytes: &[u8]) -> Result<(), MatterFileError> {
        self.total_bytes = self.total_bytes.saturating_add(bytes.len() as u64);
        if self.written_bytes >= self.disk_limit {
            self.disk_truncated = true;
            return Ok(());
        }
        let remaining = (self.disk_limit - self.written_bytes) as usize;
        let to_write = if bytes.len() <= remaining {
            bytes
        } else {
            self.disk_truncated = true;
            &bytes[..remaining]
        };
        if !to_write.is_empty() {
            self.temp.as_file_mut().write_all(to_write)?;
            self.hasher.update(to_write);
            self.written_bytes = self.written_bytes.saturating_add(to_write.len() as u64);
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<WrittenOverflowArtifact, MatterFileError> {
        self.temp.as_file_mut().flush()?;
        self.temp.as_file_mut().sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(self.temp.path(), fs::Permissions::from_mode(0o600))?;
        }
        if fs::symlink_metadata(&self.target_path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(MatterFileError::Escape);
        }
        if let Some(parent) = self.target_path.parent() {
            ensure_real_child(&self.matter_root, parent)?;
        }
        self.temp
            .persist(&self.target_path)
            .map_err(|error| MatterFileError::Io(error.error))?;
        Ok(WrittenOverflowArtifact {
            relative_path: self.relative_path,
            sha256: format!("{:x}", self.hasher.finalize()),
            written_bytes: self.written_bytes,
            total_bytes: self.total_bytes,
            disk_truncated: self.disk_truncated,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactSlice {
    pub bytes: Vec<u8>,
    pub offset: u64,
    pub total_bytes: u64,
}

pub struct MatterFiles {
    home: PathBuf,
}

impl MatterFiles {
    pub fn new(data_home: impl Into<PathBuf>) -> Self {
        Self {
            home: data_home.into(),
        }
    }

    pub fn write_spec(
        &self,
        matter_id: &str,
        brief_revision: u64,
        markdown: &str,
    ) -> Result<WrittenArtifact, MatterFileError> {
        self.write_markdown(matter_id, &format!("spec/v{brief_revision}.md"), markdown)?;
        self.write_markdown(matter_id, "spec.md", markdown)
    }

    pub fn write_context_file(
        &self,
        matter_id: &str,
        attachment_id: &str,
        markdown: &str,
    ) -> Result<WrittenArtifact, MatterFileError> {
        if !valid_id(attachment_id) {
            return Err(MatterFileError::InvalidId);
        }
        self.write_markdown(matter_id, &format!("context/{attachment_id}.md"), markdown)
    }

    pub fn write_run_meta(
        &self,
        matter_id: &str,
        run_id: &str,
        json_text: &str,
    ) -> Result<WrittenArtifact, MatterFileError> {
        self.write_bytes(
            matter_id,
            &run_relative(run_id, "meta.json")?,
            json_text.as_bytes(),
            false,
        )
    }

    pub fn write_run_report(
        &self,
        matter_id: &str,
        run_id: &str,
        version: u64,
        markdown: &str,
    ) -> Result<WrittenArtifact, MatterFileError> {
        self.write_markdown(
            matter_id,
            &run_relative(run_id, &format!("report.v{version}.md"))?,
            markdown,
        )?;
        self.write_markdown(matter_id, &run_relative(run_id, "report.md")?, markdown)
    }

    pub fn write_run_diff(
        &self,
        matter_id: &str,
        run_id: &str,
        json_text: &str,
    ) -> Result<WrittenArtifact, MatterFileError> {
        self.write_bytes(
            matter_id,
            &run_relative(run_id, "diff.json")?,
            json_text.as_bytes(),
            false,
        )
    }

    pub fn write_run_brief(
        &self,
        matter_id: &str,
        run_id: &str,
        markdown: &str,
    ) -> Result<WrittenArtifact, MatterFileError> {
        self.write_markdown(matter_id, &run_relative(run_id, "run-brief.md")?, markdown)
    }

    /// Open a streaming, symlink-safe atomic writer for an oversized run output
    /// inside `<data_home>/project-runtime/matters/<matterId>/runs/<runId>/`.
    pub fn open_run_overflow_writer(
        &self,
        matter_id: &str,
        run_id: &str,
        epoch: u64,
    ) -> Result<OverflowArtifactWriter, MatterFileError> {
        let filename = if epoch == 0 {
            "report.overflow.md".to_owned()
        } else {
            format!("report.overflow.e{epoch}.md")
        };
        let relative = run_relative(run_id, &filename)?;
        let (matter_root, target_path) = self.place(matter_id, &relative, true)?;
        let parent = target_path.parent().ok_or(MatterFileError::Escape)?;
        ensure_real_child(&matter_root, parent)?;
        let temp = tempfile::NamedTempFile::new_in(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o600))?;
        }
        Ok(OverflowArtifactWriter {
            matter_root,
            target_path,
            relative_path: relative,
            temp,
            hasher: Sha256::new(),
            written_bytes: 0,
            total_bytes: 0,
            disk_limit: MAX_OVERFLOW_ARTIFACT_BYTES,
            disk_truncated: false,
        })
    }

    pub fn append_thread_mirror(&self, matter_id: &str, line: &str) -> Result<(), MatterFileError> {
        if line.contains('\n') || line.contains('\r') || line.contains('\0') {
            return Err(MatterFileError::InvalidId);
        }
        let bytes = line.len() as u64;
        if bytes > MAX_MATTER_ARTIFACT_BYTES {
            return Err(MatterFileError::TooLarge {
                bytes,
                limit: MAX_MATTER_ARTIFACT_BYTES,
            });
        }
        let (_root, path) = self.place(matter_id, "thread.jsonl", true)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        use std::io::Write;
        writeln!(file, "{line}")?;
        file.sync_all()?;
        Ok(())
    }

    pub fn read_artifact_slice(
        &self,
        matter_id: &str,
        relative: &str,
        offset: u64,
        max_bytes: u64,
    ) -> Result<ArtifactSlice, MatterFileError> {
        if max_bytes > MAX_MATTER_ARTIFACT_BYTES {
            return Err(MatterFileError::TooLarge {
                bytes: max_bytes,
                limit: MAX_MATTER_ARTIFACT_BYTES,
            });
        }
        let (_root, path) = self.place(matter_id, relative, false)?;
        if !path.is_file() {
            return Err(MatterFileError::NotFound);
        }
        let mut file = crate::platform::open_readonly_nofollow(&path)?;
        let total_bytes = file.metadata()?.len();
        let offset = offset.min(total_bytes);
        if offset == total_bytes {
            return Ok(ArtifactSlice {
                bytes: Vec::new(),
                offset,
                total_bytes,
            });
        }
        use std::io::{Read, Seek, SeekFrom};
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(max_bytes.min(total_bytes - offset))
            .read_to_end(&mut bytes)?;
        Ok(ArtifactSlice {
            bytes,
            offset,
            total_bytes,
        })
    }

    /// Canonical path of a managed artifact. The matter directory is real; the file may not exist yet.
    pub fn managed_path(
        &self,
        matter_id: &str,
        relative: &str,
    ) -> Result<PathBuf, MatterFileError> {
        if !valid_id(matter_id) || !valid_relative(relative) {
            return Err(MatterFileError::InvalidId);
        }
        let home = fs::canonicalize(&self.home)?;
        let matter = prepare_matter(&home, matter_id)?;
        let mut cursor = matter.clone();
        let parts: Vec<&str> = relative.split('/').collect();
        let (dirs, file_name) = parts.split_at(parts.len() - 1);
        for dir in dirs {
            cursor.push(dir);
            if cursor.exists() {
                ensure_real_child(&matter, &cursor)?;
            } else if fs::symlink_metadata(&cursor).is_ok_and(|meta| meta.file_type().is_symlink())
            {
                return Err(MatterFileError::Escape);
            }
        }
        cursor.push(file_name[0]);
        if fs::symlink_metadata(&cursor).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(MatterFileError::Escape);
        }
        if cursor.exists() {
            ensure_real_child(&matter, &cursor)?;
        }
        Ok(cursor)
    }

    fn write_markdown(
        &self,
        matter_id: &str,
        relative: &str,
        markdown: &str,
    ) -> Result<WrittenArtifact, MatterFileError> {
        scan_text(markdown)?;
        self.write_bytes(matter_id, relative, markdown.as_bytes(), true)
    }

    fn write_bytes(
        &self,
        matter_id: &str,
        relative: &str,
        bytes: &[u8],
        markdown: bool,
    ) -> Result<WrittenArtifact, MatterFileError> {
        if markdown
            && bytes
                .iter()
                .any(|byte| byte.is_ascii_control() && !matches!(byte, b'\t' | b'\n' | b'\r'))
        {
            return Err(MatterFileError::InvalidId);
        }
        let len = bytes.len() as u64;
        if len > MAX_MATTER_ARTIFACT_BYTES {
            return Err(MatterFileError::TooLarge {
                bytes: len,
                limit: MAX_MATTER_ARTIFACT_BYTES,
            });
        }
        let (_root, path) = self.place(matter_id, relative, true)?;
        let published: PublishedFile = publish_private_file(&path, bytes)?;
        Ok(WrittenArtifact {
            relative_path: relative.to_owned(),
            bytes: published.bytes,
            sha256: published.sha256,
        })
    }

    fn place(
        &self,
        matter_id: &str,
        relative: &str,
        create: bool,
    ) -> Result<(PathBuf, PathBuf), MatterFileError> {
        if !valid_id(matter_id) || !valid_relative(relative) {
            return Err(MatterFileError::InvalidId);
        }
        let home = fs::canonicalize(&self.home)?;
        let matter = prepare_matter(&home, matter_id)?;
        let mut cursor = matter.clone();
        let parts: Vec<&str> = relative.split('/').collect();
        let (dirs, file_name) = parts.split_at(parts.len() - 1);
        for dir in dirs {
            cursor.push(dir);
            if create {
                mkdir_private(&cursor)?;
            } else {
                match fs::symlink_metadata(&cursor) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        return Err(MatterFileError::Escape);
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        return Err(MatterFileError::NotFound);
                    }
                    Err(err) => return Err(MatterFileError::Io(err)),
                }
            }
            ensure_real_child(&matter, &cursor)?;
        }
        cursor.push(file_name[0]);
        if fs::symlink_metadata(&cursor).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(MatterFileError::Escape);
        }
        if cursor.exists() {
            ensure_real_child(&matter, &cursor)?;
        } else if !create {
            return Err(MatterFileError::NotFound);
        }
        Ok((matter, cursor))
    }
}

fn prepare_matter(home: &Path, matter_id: &str) -> Result<PathBuf, MatterFileError> {
    let matter = home.join("project-runtime").join("matters").join(matter_id);
    if let Some(parent) = matter.parent() {
        mkdir_private(parent)?;
    }
    mkdir_private(&matter)?;
    let real = fs::canonicalize(&matter)?;
    let again = fs::canonicalize(&real)?;
    if real != again || !real.starts_with(home) {
        return Err(MatterFileError::Escape);
    }
    Ok(real)
}

fn mkdir_private(path: &Path) -> Result<(), MatterFileError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(MatterFileError::Escape);
        }
        return Ok(());
    }
    if let Some(parent) = path.parent()
        && parent != path
        && !parent.as_os_str().is_empty()
    {
        mkdir_private(parent)?;
    }
    fs::create_dir(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn ensure_real_child(root: &Path, path: &Path) -> Result<(), MatterFileError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(MatterFileError::Escape);
    }
    let real = fs::canonicalize(path)?;
    let again = fs::canonicalize(&real)?;
    if real != again || !real.starts_with(root) {
        return Err(MatterFileError::Escape);
    }
    Ok(())
}

fn scan_text(text: &str) -> Result<(), MatterFileError> {
    if let Some(kind) = credential_kind(text) {
        return Err(MatterFileError::Secret(kind.code()));
    }
    if let Some(reason) = legacy_memory_secret_reason(text) {
        return Err(MatterFileError::Secret(reason));
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && !path.contains('\0')
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.chars().any(|ch| ch.is_control())
        })
}

fn run_relative(run_id: &str, name: &str) -> Result<String, MatterFileError> {
    if !valid_id(run_id) || !valid_relative(name) {
        return Err(MatterFileError::InvalidId);
    }
    Ok(format!("runs/{run_id}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symlink_escape_secret_and_size_limits_hold() {
        let home = tempfile::tempdir().unwrap();
        let files = MatterFiles::new(home.path());
        let written = files.write_spec("matter-1", 1, "goal\n").unwrap();
        assert_eq!(written.relative_path, "spec.md");
        assert!(!written.relative_path.contains('\\'));

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let matter = home
                .path()
                .join("project-runtime")
                .join("matters")
                .join("matter-1");
            let link = matter.join("leak.md");
            std::os::unix::fs::symlink(outside.path().join("secret.txt"), &link).unwrap();
            assert!(matches!(
                files.read_artifact_slice("matter-1", "leak.md", 0, 32),
                Err(MatterFileError::Escape | MatterFileError::Io(_))
            ));
            std::fs::rename(matter.join("spec"), matter.join("spec-real")).unwrap();
            std::os::unix::fs::symlink(outside.path(), matter.join("spec")).unwrap();
            assert!(matches!(
                files.write_spec("matter-1", 2, "next\n"),
                Err(MatterFileError::Escape)
            ));
            assert!(!outside.path().join("v2.md").exists());
        }

        assert!(matches!(
            files.write_spec("matter-1", 3, "api_key=super-secret-value"),
            Err(MatterFileError::Secret(_))
        ));
        let limit = vec![b'a'; MAX_MATTER_ARTIFACT_BYTES as usize];
        let ok = files
            .write_run_report("matter-1", "run-1", 1, std::str::from_utf8(&limit).unwrap())
            .unwrap();
        let over = vec![b'b'; MAX_MATTER_ARTIFACT_BYTES as usize + 1];
        assert!(matches!(
            files.write_run_report("matter-1", "run-1", 2, std::str::from_utf8(&over).unwrap()),
            Err(MatterFileError::TooLarge { bytes, limit })
                if bytes == MAX_MATTER_ARTIFACT_BYTES + 1 && limit == MAX_MATTER_ARTIFACT_BYTES
        ));
        let kept = files
            .read_artifact_slice("matter-1", &ok.relative_path, 0, 16)
            .unwrap();
        assert_eq!(kept.bytes, b"aaaaaaaaaaaaaaaa");
        assert_eq!(kept.total_bytes, MAX_MATTER_ARTIFACT_BYTES);
        assert!(files.write_context_file("../x", "a", "nope").is_err());
        assert!(files.write_spec("bad/id", 1, "nope").is_err());
    }

    #[test]
    fn ten_thousand_chinese_characters_round_trip_and_page() {
        let home = tempfile::tempdir().unwrap();
        let files = MatterFiles::new(home.path());
        let text = "测".repeat(10_000);
        let spec = files.write_spec("m1", 4, &text).unwrap();
        let report = files.write_run_report("m1", "run", 2, &text).unwrap();
        assert_eq!(spec.relative_path, "spec.md");
        assert_eq!(report.relative_path, "runs/run/report.md");
        let spec_bytes = files
            .read_artifact_slice("m1", &spec.relative_path, 0, MAX_MATTER_ARTIFACT_BYTES)
            .unwrap();
        assert_eq!(String::from_utf8(spec_bytes.bytes).unwrap(), text);
        let mut paged = Vec::new();
        let mut offset = 0_u64;
        loop {
            let page = files
                .read_artifact_slice("m1", &report.relative_path, offset, 1024)
                .unwrap();
            if page.bytes.is_empty() {
                break;
            }
            offset += page.bytes.len() as u64;
            paged.extend(page.bytes);
        }
        assert_eq!(String::from_utf8(paged).unwrap(), text);
        let versioned = files
            .read_artifact_slice("m1", "runs/run/report.v2.md", 0, MAX_MATTER_ARTIFACT_BYTES)
            .unwrap();
        assert_eq!(versioned.total_bytes, text.len() as u64);
    }

    #[test]
    fn read_artifact_slice_returns_not_found_when_intermediate_run_dir_is_absent() {
        let home = tempfile::tempdir().unwrap();
        let files = MatterFiles::new(home.path());
        assert!(matches!(
            files.read_artifact_slice(
                "matter-missing-run",
                "runs/absent-run/report.md",
                0,
                MAX_MATTER_ARTIFACT_BYTES,
            ),
            Err(MatterFileError::NotFound)
        ));
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let runs = home
                .path()
                .join("project-runtime")
                .join("matters")
                .join("matter-missing-run")
                .join("runs");
            std::fs::create_dir_all(&runs).unwrap();
            std::os::unix::fs::symlink(outside.path(), runs.join("symlink-run")).unwrap();
            assert!(matches!(
                files.read_artifact_slice(
                    "matter-missing-run",
                    "runs/symlink-run/report.md",
                    0,
                    MAX_MATTER_ARTIFACT_BYTES,
                ),
                Err(MatterFileError::Escape)
            ));
        }
    }
}
