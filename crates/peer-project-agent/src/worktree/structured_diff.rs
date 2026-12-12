//! Structured worktree diff. Git failures stay `unavailable`; they never become
//! an empty successful file list. Paths stay raw UTF-8 (`core.quotePath=false`, `-z`).

use super::git_output;
use serde::{Deserialize, Serialize};
use std::path::Path;

const DETAIL_CAP: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructuredWorktreeDiff {
    pub schema_version: u32,
    pub base_sha: String,
    pub head_sha: String,
    pub diff_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    pub files_changed: u64,
    pub insertions: u64,
    pub deletions: u64,
    pub truncated: bool,
    pub files: Vec<DiffFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFileEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insertions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    pub binary: bool,
}

impl StructuredWorktreeDiff {
    pub fn unavailable(base_sha: &str, reason: impl Into<String>) -> Self {
        Self {
            schema_version: 1,
            base_sha: base_sha.to_owned(),
            head_sha: String::new(),
            diff_status: "unavailable".into(),
            unavailable_reason: Some(reason.into()),
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            truncated: false,
            files: Vec::new(),
        }
    }
}

pub(super) fn collect(worktree: &Path, base_sha: &str) -> StructuredWorktreeDiff {
    if base_sha.is_empty() || base_sha.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return StructuredWorktreeDiff::unavailable(base_sha, "invalid_base");
    }
    let head = match git_text(worktree, &["rev-parse", "HEAD"]) {
        Ok(sha) => sha,
        Err(reason) => return StructuredWorktreeDiff::unavailable(base_sha, reason),
    };
    let range = format!("{base_sha}..HEAD");
    let numstat = match git_bytes(
        worktree,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--numstat",
            "-z",
            "-M",
            &range,
        ],
    ) {
        Ok(bytes) => bytes,
        Err(reason) => return StructuredWorktreeDiff::unavailable(base_sha, reason),
    };
    let names = match git_bytes(
        worktree,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--name-status",
            "-z",
            "-M",
            &range,
        ],
    ) {
        Ok(bytes) => bytes,
        Err(reason) => return StructuredWorktreeDiff::unavailable(base_sha, reason),
    };
    let status = match git_bytes(
        worktree,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "-uall",
        ],
    ) {
        Ok(bytes) => bytes,
        Err(reason) => return StructuredWorktreeDiff::unavailable(base_sha, reason),
    };
    let stats = parse_numstat(&numstat);
    let mut files = parse_name_status(&names);
    for entry in parse_porcelain(&status) {
        if let Some(existing) = files.iter_mut().find(|file| file.path == entry.path) {
            if entry.status == "U" {
                existing.status = "U".into();
            }
            continue;
        }
        files.push(entry);
    }
    for file in &mut files {
        if let Some(stat) = stats.iter().find(|stat| stat.path == file.path) {
            file.insertions = stat.insertions;
            file.deletions = stat.deletions;
            file.binary = stat.binary;
        }
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    let files_changed = files.len() as u64;
    let insertions = files.iter().filter_map(|file| file.insertions).sum();
    let deletions = files.iter().filter_map(|file| file.deletions).sum();
    let truncated = files.len() > DETAIL_CAP;
    if truncated {
        files.truncate(DETAIL_CAP);
    }
    StructuredWorktreeDiff {
        schema_version: 1,
        base_sha: base_sha.to_owned(),
        head_sha: head,
        diff_status: "ready".into(),
        unavailable_reason: None,
        files_changed,
        insertions,
        deletions,
        truncated,
        files,
    }
}

struct Numstat {
    path: String,
    insertions: Option<u64>,
    deletions: Option<u64>,
    binary: bool,
}

fn parse_numstat(bytes: &[u8]) -> Vec<Numstat> {
    // `--numstat -z -M` emits `added\tdeleted\tpath\0`, except a rename, which
    // emits `added\tdeleted\t\0old\0new\0`. The empty third field is not a
    // missing record; the next two NUL fields are the paths.
    let mut rest = bytes;
    let mut stats = Vec::new();
    while !rest.is_empty() {
        let Some(end) = rest.iter().position(|byte| *byte == 0) else {
            break;
        };
        let record = &rest[..end];
        rest = &rest[end + 1..];
        if record.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(record);
        let mut parts = text.split('\t');
        let insertions = parts.next().unwrap_or("").to_owned();
        let deletions = parts.next().unwrap_or("").to_owned();
        let mut path = parts.next().unwrap_or("").to_owned();
        if path.is_empty() {
            let Some(old_end) = rest.iter().position(|byte| *byte == 0) else {
                break;
            };
            rest = &rest[old_end + 1..];
            let Some(new_end) = rest.iter().position(|byte| *byte == 0) else {
                break;
            };
            path = String::from_utf8_lossy(&rest[..new_end]).into_owned();
            rest = &rest[new_end + 1..];
        }
        if path.is_empty() {
            continue;
        }
        let binary = insertions == "-" || deletions == "-";
        stats.push(Numstat {
            path,
            insertions: if binary {
                None
            } else {
                insertions.parse().ok()
            },
            deletions: if binary { None } else { deletions.parse().ok() },
            binary,
        });
    }
    stats
}

fn parse_name_status(bytes: &[u8]) -> Vec<DiffFileEntry> {
    let mut rest = bytes;
    let mut files = Vec::new();
    while !rest.is_empty() {
        let Some(status_end) = rest.iter().position(|byte| *byte == 0) else {
            break;
        };
        let status = String::from_utf8_lossy(&rest[..status_end]).into_owned();
        rest = &rest[status_end + 1..];
        let Some(path_end) = rest.iter().position(|byte| *byte == 0) else {
            break;
        };
        let mut path = String::from_utf8_lossy(&rest[..path_end]).into_owned();
        rest = &rest[path_end + 1..];
        if status.is_empty() || path.is_empty() {
            continue;
        }
        let code = status.as_bytes()[0];
        let mut previous_path = None;
        if matches!(code, b'R' | b'C') {
            let Some(new_end) = rest.iter().position(|byte| *byte == 0) else {
                break;
            };
            let new_path = String::from_utf8_lossy(&rest[..new_end]).into_owned();
            rest = &rest[new_end + 1..];
            previous_path = Some(path);
            path = new_path;
        }
        files.push(DiffFileEntry {
            path,
            previous_path,
            status: match code {
                b'A' => "A",
                b'D' => "D",
                b'R' | b'C' => "R",
                b'U' => "U",
                _ => "M",
            }
            .to_owned(),
            insertions: None,
            deletions: None,
            binary: false,
        });
    }
    files
}

fn parse_porcelain(bytes: &[u8]) -> Vec<DiffFileEntry> {
    let mut rest = bytes;
    let mut files = Vec::new();
    while !rest.is_empty() {
        let Some(end) = rest.iter().position(|byte| *byte == 0) else {
            break;
        };
        let head = &rest[..end];
        rest = &rest[end + 1..];
        if head.len() < 3 {
            continue;
        }
        let xy = [head[0], head[1]];
        let path_bytes = if head[2] == b' ' {
            &head[3..]
        } else {
            &head[2..]
        };
        let mut path = String::from_utf8_lossy(path_bytes).into_owned();
        if path.is_empty() {
            continue;
        }
        let status = porcelain_status(xy);
        let mut previous_path = None;
        if status == "R" {
            let Some(new_end) = rest.iter().position(|byte| *byte == 0) else {
                break;
            };
            let new_path = String::from_utf8_lossy(&rest[..new_end]).into_owned();
            rest = &rest[new_end + 1..];
            previous_path = Some(std::mem::take(&mut path));
            path = new_path;
        }
        files.push(DiffFileEntry {
            path,
            previous_path,
            status,
            insertions: None,
            deletions: None,
            binary: false,
        });
    }
    files
}

fn porcelain_status(xy: [u8; 2]) -> String {
    let token = [xy[0] as char, xy[1] as char];
    if token == ['?', '?'] || token.contains(&'U') {
        return "U".into();
    }
    if token.contains(&'R') || token.contains(&'C') {
        return "R".into();
    }
    if token.contains(&'A') {
        return "A".into();
    }
    if token.contains(&'D') {
        return "D".into();
    }
    "M".into()
}

fn git_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = git_output(cwd, args).map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(lossy_reason(&output.stderr))
    }
}

fn git_text(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let bytes = git_bytes(cwd, args)?;
    String::from_utf8(bytes)
        .map(|text| text.trim().to_owned())
        .map_err(|_| "git output was not utf-8".to_owned())
}

fn lossy_reason(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("git failed");
    line.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Peer Test")
            .env("GIT_AUTHOR_EMAIL", "peer@example.com")
            .env("GIT_COMMITTER_NAME", "Peer Test")
            .env("GIT_COMMITTER_EMAIL", "peer@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn numstat_rename_keeps_insertions_on_the_new_path() {
        let raw = b"3\t1\tplain.txt\x001\t2\t\x00old name.txt\x00new name.txt\x00";
        let stats = parse_numstat(raw);
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].path, "plain.txt");
        assert_eq!(stats[0].insertions, Some(3));
        assert_eq!(stats[0].deletions, Some(1));
        assert_eq!(stats[1].path, "new name.txt");
        assert_eq!(stats[1].insertions, Some(1));
        assert_eq!(stats[1].deletions, Some(2));
        assert!(!stats[1].binary);
    }

    #[test]
    fn structured_diff_keeps_unicode_space_rename_untracked_and_binary_paths() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-b", "main"]);
        git(repo.path(), &["config", "core.autocrlf", "false"]);
        std::fs::write(
            repo.path().join("a.txt"),
            "hello world\nline two\nline three\n",
        )
        .unwrap();
        git(repo.path(), &["add", "a.txt"]);
        git(repo.path(), &["commit", "-m", "base"]);
        let base = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(repo.path())
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        let base = base.trim();
        std::fs::write(repo.path().join("说明 文档.md"), "内容\n第二行\n").unwrap();
        std::fs::write(repo.path().join("my file.txt"), "spaced\n").unwrap();
        std::fs::write(repo.path().join("data.bin"), [0_u8, 1, 2, 255]).unwrap();
        git(repo.path(), &["mv", "a.txt", "b.txt"]);
        std::fs::write(
            repo.path().join("b.txt"),
            "hello world\nline two\nline three\nchanged\n",
        )
        .unwrap();
        git(repo.path(), &["add", "-A"]);
        git(repo.path(), &["commit", "-m", "changes"]);
        std::fs::write(repo.path().join("新文件.txt"), "untracked\n").unwrap();

        let diff = collect(repo.path(), base);
        assert_eq!(diff.diff_status, "ready", "{:?}", diff.unavailable_reason);
        assert!(diff.files_changed >= 5, "{diff:?}");
        assert!(!diff.truncated);
        let chinese = diff
            .files
            .iter()
            .find(|file| file.path == "说明 文档.md")
            .unwrap();
        assert_eq!(chinese.status, "A");
        assert!(chinese.insertions.unwrap_or(0) >= 1);
        assert!(diff.files.iter().any(|file| file.path == "my file.txt"));
        let renamed = diff.files.iter().find(|file| file.path == "b.txt").unwrap();
        assert_eq!(renamed.status, "R");
        assert_eq!(renamed.previous_path.as_deref(), Some("a.txt"));
        assert_eq!(renamed.insertions, Some(1));
        assert_eq!(renamed.deletions, Some(0));
        let binary = diff
            .files
            .iter()
            .find(|file| file.path == "data.bin")
            .unwrap();
        assert!(binary.binary);
        assert!(binary.insertions.is_none());
        let untracked = diff
            .files
            .iter()
            .find(|file| file.path == "新文件.txt")
            .unwrap();
        assert_eq!(untracked.status, "U");
        assert!(diff.files.iter().all(|file| !file.path.contains('\\')));

        let missing = collect(repo.path(), "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(missing.diff_status, "unavailable");
        assert!(missing.unavailable_reason.is_some());
        assert!(missing.files.is_empty());
    }
}
