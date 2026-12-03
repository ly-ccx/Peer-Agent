//! Read only a registered Matter artifact beneath its managed directory.
use std::{
    fs,
    io::Read,
    path::{Component, Path},
};

pub struct MatterArtifact {
    pub bytes: Vec<u8>,
    pub identity: String,
}

pub fn matter_directory_identity(path: &Path) -> Option<String> {
    let (volume, file) = crate::platform::directory_path_identity(path).ok()?;
    Some(format!("{volume:x}-{file:x}"))
}

pub fn read_matter_artifact(home: &Path, relative: &Path, budget: u64) -> Option<MatterArtifact> {
    let root = home.canonicalize().ok()?;
    let mut path = root.clone();
    let mut parents = Vec::new();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            return None;
        };
        path.push(component);
        let metadata = fs::symlink_metadata(&path).ok()?;
        if metadata.file_type().is_symlink() {
            return None;
        }
        if metadata.is_dir() {
            parents.push((
                path.clone(),
                crate::platform::directory_path_identity(&path).ok()?,
            ));
        }
    }
    if path.canonicalize().ok()? != path || !path.starts_with(root) {
        return None;
    }
    let same = same_file::Handle::from_path(&path).ok()?;
    let file = crate::platform::open_readonly_nofollow(&path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || !crate::platform::metadata_nlink_is_one(&meta)
        || meta.len() > budget
        || same_file::Handle::from_file(file.try_clone().ok()?).ok()? != same
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(budget + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len()
        || same_file::Handle::from_path(&path).ok()? != same
        || parents.iter().any(|(path, identity)| {
            crate::platform::directory_path_identity(path).ok() != Some(*identity)
        })
    {
        return None;
    }
    #[cfg(windows)]
    let (volume, file) = crate::platform::physical_file_key(&path).ok()?;
    #[cfg(not(windows))]
    let (volume, file) = crate::platform::metadata_dev_ino(&meta);
    Some(MatterArtifact {
        bytes,
        identity: format!("{volume:x}-{file:x}"),
    })
}
