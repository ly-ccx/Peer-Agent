//! Handle-relative Markdown I/O and checked Windows directory traversal.
use peer_protocol::memory::MemoryErrorCode as Code;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

type Result<T> = std::result::Result<T, Code>;

pub(crate) struct MemoryDirectory {
    path: PathBuf,
    #[cfg(unix)]
    file: File,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(windows)]
    identity: same_file::Handle,
    // Windows denies directory deletion while this chain is held. Unix uses
    // descriptor-relative operations and rechecks the name before publication.
    parent: Option<Arc<MemoryDirectory>>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct MemoryFileKey {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    handle: same_file::Handle,
}

impl MemoryFileKey {
    fn from_file(file: &File) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let (dev, ino) = super::metadata_dev_ino(&file.metadata()?);
            Ok(Self { dev, ino })
        }
        #[cfg(windows)]
        {
            Self::from_open_file(file.try_clone()?)
        }
    }

    fn from_open_file(file: File) -> io::Result<Self> {
        #[cfg(unix)]
        {
            Self::from_file(&file)
        }
        #[cfg(windows)]
        {
            Ok(Self {
                handle: same_file::Handle::from_file(file)?,
            })
        }
    }

    pub(crate) fn persistent_exchange_key(&self) -> Option<String> {
        #[cfg(unix)]
        {
            Some(format!("{}:{}", self.dev, self.ino))
        }
        #[cfg(windows)]
        {
            None
        }
    }
}

pub(crate) struct MemoryFile {
    #[cfg(unix)]
    _file: File,
    pub(crate) key: MemoryFileKey,
    pub(crate) bytes: Vec<u8>,
    pub(crate) modified: Option<std::time::SystemTime>,
}

impl MemoryDirectory {
    pub(crate) fn root(path: &Path) -> Result<Arc<Self>> {
        if !path.is_absolute() || !plain_dir(&fs::symlink_metadata(path).map_err(safe_io)?) {
            return Err(Code::PathEscape);
        }
        let path = fs::canonicalize(path).map_err(safe_io)?;
        let file = open_directory(&path).map_err(safe_io)?;
        let result = Arc::new(Self {
            path,
            #[cfg(unix)]
            identity: super::metadata_dev_ino(&file.metadata().map_err(safe_io)?),
            #[cfg(unix)]
            file,
            #[cfg(windows)]
            identity: same_file::Handle::from_file(file).map_err(safe_io)?,
            parent: None,
        });
        result.check_current()?;
        Ok(result)
    }

    pub(crate) fn child(self: &Arc<Self>, name: &str, create: bool) -> Result<Arc<Self>> {
        self.check_current()?;
        let path = self.path.join(name);
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, mkdirat, openat};
            if create {
                match mkdirat(&self.file, name, Mode::from_bits_truncate(0o700)) {
                    Ok(()) => self.sync().map_err(safe_io)?,
                    Err(rustix::io::Errno::EXIST) => (),
                    Err(error) => return Err(safe_io(error.into())),
                }
            }
            openat(
                &self.file,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(|error| safe_io(error.into()))?
        };
        #[cfg(windows)]
        let file = {
            match open_directory(&path) {
                Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                    match fs::create_dir(&path) {
                        Ok(()) => (),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                        Err(error) => return Err(safe_io(error)),
                    }
                    open_directory(&path).map_err(safe_io)?
                }
                opened => opened.map_err(safe_io)?,
            }
        };
        let metadata = file.metadata().map_err(safe_io)?;
        if !plain_dir(&metadata) {
            return Err(Code::PathEscape);
        }
        let result = Arc::new(Self {
            path,
            #[cfg(unix)]
            identity: super::metadata_dev_ino(&metadata),
            #[cfg(unix)]
            file,
            #[cfg(windows)]
            identity: same_file::Handle::from_file(file).map_err(safe_io)?,
            parent: Some(self.clone()),
        });
        result.check_current()?;
        // Reject a differently spelled path resolving to the same entry on
        // case-insensitive filesystems, including the workspace scope component.
        let mut exact = false;
        for entry in fs::read_dir(&self.path).map_err(safe_io)? {
            if entry.map_err(safe_io)?.file_name() == name {
                exact = true;
                break;
            }
        }
        self.check_current()?;
        if !exact {
            return Err(Code::PathEscape);
        }
        Ok(result)
    }

    pub(crate) fn create_exclusive_child(self: &Arc<Self>, name: &str) -> Result<Arc<Self>> {
        if !matches!(
            Path::new(name).components().collect::<Vec<_>>().as_slice(),
            [std::path::Component::Normal(_)]
        ) || Path::new(name).file_name() != Some(name.as_ref())
        {
            return Err(Code::PathEscape);
        }
        self.check_current()?;
        #[cfg(unix)]
        rustix::fs::mkdirat(&self.file, name, rustix::fs::Mode::from_raw_mode(0o700))
            .map_err(|error| safe_io(error.into()))?;
        #[cfg(windows)]
        fs::create_dir(self.path.join(name)).map_err(safe_io)?;
        let child = self.child(name, false)?;
        self.check_current()?;
        self.sync().map_err(safe_io)?;
        Ok(child)
    }

    pub(crate) fn publish_child_directory(
        self: &Arc<Self>,
        staged: &str,
        destination: &str,
    ) -> Result<()> {
        fn single_component(name: &str) -> bool {
            Path::new(name).file_name() == Some(name.as_ref())
                && matches!(
                    Path::new(name).components().next(),
                    Some(std::path::Component::Normal(_))
                )
        }
        if !single_component(staged) || !single_component(destination) {
            return Err(Code::PathEscape);
        }
        self.check_current()?;
        #[cfg(unix)]
        {
            use rustix::fs::{RenameFlags, renameat_with};
            renameat_with(
                &self.file,
                staged,
                &self.file,
                destination,
                RenameFlags::NOREPLACE,
            )
            .map_err(|error| safe_io(error.into()))?;
        }
        #[cfg(windows)]
        super::move_lock_noreplace(&self.path.join(staged), &self.path.join(destination))
            .map_err(safe_io)?;
        self.check_current()?;
        self.sync().map_err(safe_io)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn bound_parent(&self, requested: &Path) -> Result<Arc<Self>> {
        let parent = self.parent.as_ref().ok_or(Code::InvalidScope)?;
        let canonical = fs::canonicalize(requested).map_err(|_| Code::InvalidScope)?;
        if canonical != parent.path {
            return Err(Code::InvalidScope);
        }
        if !requested.is_absolute()
            || !plain_dir(&fs::symlink_metadata(requested).map_err(safe_io)?)
        {
            return Err(Code::PathEscape);
        }
        Ok(Arc::clone(parent))
    }

    pub(crate) fn check_current(&self) -> Result<()> {
        let current = open_directory(&self.path).map_err(|_| Code::PathEscape)?;
        let metadata = current.metadata().map_err(safe_io)?;
        if !plain_dir(&metadata) {
            return Err(Code::PathEscape);
        }
        // The retained handle pins its identity. Read the newly opened
        // directory's type and identity from the same metadata snapshot.
        #[cfg(unix)]
        let same = self.identity == super::metadata_dev_ino(&metadata);
        // Reuse the identity of our retained handle without querying or
        // duplicating it on every Windows path check.
        #[cfg(windows)]
        let same = self.identity == same_file::Handle::from_file(current).map_err(safe_io)?;
        if !same {
            return Err(Code::PathEscape);
        }
        Ok(())
    }

    pub(crate) fn names(&self) -> Result<Vec<String>> {
        self.check_current()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path).map_err(safe_io)? {
            if let Ok(name) = entry.map_err(safe_io)?.file_name().into_string() {
                names.push(name);
            }
        }
        self.check_current()?;
        names.sort_unstable();
        Ok(names)
    }

    pub(crate) fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        self.file.sync_all()?;
        Ok(())
    }

    fn open_file(&self, name: &str) -> Result<Option<File>> {
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, openat};
            openat(
                &self.file,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(io::Error::from)
        };
        #[cfg(windows)]
        let file = super::open_readonly_nofollow(&self.path.join(name));
        match file {
            Ok(file) if plain_file(&file.metadata().map_err(safe_io)?) => Ok(Some(file)),
            Ok(_) => Err(Code::PathEscape),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(safe_io(error)),
        }
    }

    pub(crate) fn file_key(&self, name: &str) -> Result<Option<MemoryFileKey>> {
        self.open_file(name)?
            .map(|file| MemoryFileKey::from_open_file(file).map_err(safe_io))
            .transpose()
    }

    #[cfg(windows)]
    pub(crate) fn pin_file_key(&self, name: &str) -> Result<MemoryFileKey> {
        use std::os::windows::fs::OpenOptionsExt;

        self.check_current()?;
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .custom_flags(super::FILE_FLAG_OPEN_REPARSE_POINT | super::FILE_FLAG_BACKUP_SEMANTICS)
            .open(self.path.join(name))
            .map_err(safe_io)?;
        if !plain_file(&file.metadata().map_err(safe_io)?) {
            return Err(Code::PathEscape);
        }
        MemoryFileKey::from_open_file(file).map_err(safe_io)
    }

    pub(crate) fn modification_time(&self, name: &str) -> Result<Option<std::time::SystemTime>> {
        self.check_current()?;
        let Some(file) = self.open_file(name)? else {
            return Ok(None);
        };
        let key = MemoryFileKey::from_file(&file).map_err(safe_io)?;
        let modified = file.metadata().map_err(safe_io)?.modified().ok();
        if self.file_key(name)?.as_ref() != Some(&key) {
            return Err(Code::RevisionConflict);
        }
        self.check_current()?;
        Ok(modified)
    }

    /// Read a bounded snapshot while enumerating a held directory. The caller
    /// compares complete manifests and reopens every admitted hit by identity.
    pub(crate) fn scan_bytes(
        &self,
        name: &str,
        max: usize,
    ) -> Result<Option<(Vec<u8>, crate::files::FileIdentity)>> {
        #[cfg(unix)]
        let entry = self.open_file(name)?;
        #[cfg(windows)]
        let entry = {
            use std::os::windows::fs::OpenOptionsExt;
            // The directory chain is held without share-delete. Validate the
            // entry on the opened no-follow handle, avoiding a separate path stat.
            match fs::OpenOptions::new()
                .read(true)
                .custom_flags(
                    super::FILE_FLAG_OPEN_REPARSE_POINT | super::FILE_FLAG_BACKUP_SEMANTICS,
                )
                .open(self.path.join(name))
            {
                Ok(file) => Some(file),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(safe_io(error)),
            }
        };
        let Some(file) = entry else {
            return Ok(None);
        };
        let metadata = file.metadata().map_err(safe_io)?;
        if !plain_file(&metadata) {
            return Err(Code::PathEscape);
        }
        let stamp = crate::files::from_metadata(&metadata);
        if stamp.size > max as u64 {
            return Err(Code::ParseWarning);
        }
        let mut bytes = Vec::with_capacity(stamp.size as usize + 1);
        file.take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(safe_io)?;
        if bytes.len() > max {
            return Err(Code::ParseWarning);
        }
        Ok(Some((bytes, stamp)))
    }

    pub(crate) fn read(&self, name: &str, max: usize) -> Result<Option<MemoryFile>> {
        self.check_current()?;
        let Some(mut file) = self.open_file(name)? else {
            return Ok(None);
        };
        let before = file.metadata().map_err(safe_io)?;
        if before.len() > max as u64 {
            return Err(Code::ParseWarning);
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(safe_io)?;
        let after = file.metadata().map_err(safe_io)?;
        #[cfg(unix)]
        let key = MemoryFileKey::from_file(&file).map_err(safe_io)?;
        // The Windows key retains this same read handle through admission.
        #[cfg(windows)]
        let key = MemoryFileKey::from_open_file(file).map_err(safe_io)?;
        self.check_current()?;
        if bytes.len() as u64 != before.len()
            || bytes.len() > max
            || super::metadata_times_ns(&before) != super::metadata_times_ns(&after)
            || self.file_key(name)?.as_ref() != Some(&key)
        {
            return Err(Code::RevisionConflict);
        }
        Ok(Some(MemoryFile {
            #[cfg(unix)]
            _file: file,
            key,
            bytes,
            modified: before.modified().ok(),
        }))
    }

    pub(crate) fn create_empty_if_absent(&self, name: &str) -> Result<bool> {
        match self.create_new(name) {
            Ok(file) => {
                file.sync_all().map_err(safe_io)?;
                self.sync().map_err(safe_io)?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(safe_io(error)),
        }
    }

    pub(crate) fn stage(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut file = self.create_new(name).map_err(safe_io)?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(safe_io)?;
        self.sync().map_err(safe_io)
    }

    fn create_new(&self, name: &str) -> io::Result<File> {
        self.check_current().map_err(io::Error::other)?;
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            Ok(File::from(openat(
                &self.file,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o600),
            )?))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(super::FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))
        }
    }

    pub(crate) fn publish_absent(&self, stage: &str, target: &str) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{RenameFlags, renameat_with};
            Ok(renameat_with(
                &self.file,
                stage,
                &self.file,
                target,
                RenameFlags::NOREPLACE,
            )?)
        }
        #[cfg(windows)]
        {
            // CreateHardLinkW fails if the destination exists. The source stays
            // in the same NTFS directory until publication has been verified.
            fs::hard_link(self.path.join(stage), self.path.join(target))
        }
    }

    pub(crate) fn replace(&self, stage: &str, target: &str) -> Result<()> {
        self.check_current()?;
        #[cfg(unix)]
        rustix::fs::renameat(&self.file, stage, &self.file, target)
            .map_err(|error| safe_io(error.into()))?;
        #[cfg(windows)]
        fs::rename(self.path.join(stage), self.path.join(target)).map_err(safe_io)?;
        self.check_current()?;
        self.sync().map_err(safe_io)
    }

    /// An exchange preserves the actual target inode, including any writes to
    /// already open handles. The caller must validate the displaced entry.
    #[cfg(unix)]
    pub(crate) fn exchange(&self, stage: &str, target: &str) -> io::Result<()> {
        use rustix::fs::{RenameFlags, renameat_with};
        Ok(renameat_with(
            &self.file,
            stage,
            &self.file,
            target,
            RenameFlags::EXCHANGE,
        )?)
    }

    #[cfg(windows)]
    pub(crate) fn lock_update(
        &self,
        name: &str,
        expected: &MemoryFileKey,
    ) -> Result<WindowsMemoryUpdate> {
        use std::os::windows::fs::OpenOptionsExt;
        self.check_current()?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0x1) // FILE_SHARE_READ only. Prevent competing writes and replacement.
            .custom_flags(super::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))
            .map_err(safe_io)?;
        if !plain_file(&file.metadata().map_err(safe_io)?) {
            return Err(Code::PathEscape);
        }
        if &MemoryFileKey::from_file(&file).map_err(safe_io)? != expected {
            return Err(Code::RevisionConflict);
        }
        Ok(WindowsMemoryUpdate(file))
    }

    pub(crate) fn unlink_stage(&self, stage: &str, expected: &MemoryFileKey) -> Result<()> {
        self.check_current()?;
        if self.file_key(stage)?.as_ref() != Some(expected) {
            return Err(Code::RevisionConflict);
        }
        #[cfg(unix)]
        rustix::fs::unlinkat(&self.file, stage, rustix::fs::AtFlags::empty())
            .map_err(|error| safe_io(error.into()))?;
        #[cfg(windows)]
        fs::remove_file(self.path.join(stage)).map_err(safe_io)?;
        self.sync().map_err(safe_io)
    }

    pub(crate) fn check_anchors(self: &Arc<Self>, anchors: &[String]) -> Result<()> {
        for anchor in anchors {
            let mut directory = self.clone();
            let mut components = anchor.split('/').peekable();
            while let Some(component) = components.next() {
                if components.peek().is_none() {
                    directory.check_current()?;
                    match fs::symlink_metadata(directory.path.join(component)) {
                        Ok(meta) if !plain_file(&meta) && !plain_dir(&meta) => {
                            return Err(Code::PathEscape);
                        }
                        Ok(_) => (),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                        Err(error) => return Err(safe_io(error)),
                    }
                    directory.check_current()?;
                } else {
                    match directory.child(component, false) {
                        Ok(child) => directory = child,
                        Err(Code::NotFound) => break,
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        Ok(())
    }
}

/// A Windows update keeps this exact handle until the durable receipt.
#[cfg(windows)]
pub(crate) struct WindowsMemoryUpdate(File);

#[cfg(windows)]
impl WindowsMemoryUpdate {
    pub(crate) fn read(&mut self, max: usize) -> Result<Vec<u8>> {
        use std::io::{Seek, SeekFrom};
        let size = self.0.metadata().map_err(safe_io)?.len();
        if size > max as u64 {
            return Err(Code::RevisionConflict);
        }
        self.0.seek(SeekFrom::Start(0)).map_err(safe_io)?;
        let mut bytes = Vec::new();
        (&mut self.0)
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(safe_io)?;
        if bytes.len() as u64 != size {
            return Err(Code::RevisionConflict);
        }
        Ok(bytes)
    }

    pub(crate) fn rewrite(
        &mut self,
        bytes: &[u8],
        truncated: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        use std::io::{Seek, SeekFrom};
        self.0.set_len(0).map_err(safe_io)?;
        truncated()?;
        self.0.seek(SeekFrom::Start(0)).map_err(safe_io)?;
        self.0.write_all(bytes).map_err(safe_io)?;
        self.sync()
    }

    pub(crate) fn sync(&self) -> Result<()> {
        self.0.sync_all().map_err(safe_io)
    }
}

fn plain_dir(meta: &Metadata) -> bool {
    #[cfg(windows)]
    if super::is_reparse_point(meta) {
        return false;
    }
    meta.is_dir()
}

fn plain_file(meta: &Metadata) -> bool {
    #[cfg(windows)]
    if super::is_reparse_point(meta) {
        return false;
    }
    meta.is_file()
}

fn open_directory(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        Ok(File::from(open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Keep FILE_SHARE_DELETE clear, so an ancestor cannot be replaced by
        // a junction while a checked descendant is in use.
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .custom_flags(super::FILE_FLAG_BACKUP_SEMANTICS | super::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }
}

fn safe_io(error: io::Error) -> Code {
    if error.kind() == io::ErrorKind::NotFound {
        return Code::NotFound;
    }
    #[cfg(unix)]
    if matches!(error.raw_os_error(), Some(code) if code == rustix::io::Errno::LOOP.raw_os_error() || code == rustix::io::Errno::NOTDIR.raw_os_error())
    {
        return Code::PathEscape;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(32 | 33)) {
        return Code::RevisionConflict;
    }
    if error.kind() == io::ErrorKind::Other && error.raw_os_error().is_none() {
        return Code::PathEscape;
    }
    Code::StorageUnavailable
}
