//! Only presentation state. Core is the sole owner of delivery and approval facts.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub message_id: String,
    pub offset_pt: f32,
    pub pinned_to_bottom: bool,
}
impl Default for Anchor {
    fn default() -> Self {
        Self {
            message_id: String::new(),
            offset_pt: 0.,
            pinned_to_bottom: true,
        }
    }
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub operation_id: String,
    #[serde(default)]
    pub decision_card: Option<String>,
    pub summary: String,
    pub conversation_id: String,
    pub attachments: Vec<String>,
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Bot {
    pub scroll_anchor: Anchor,
    pub draft_text: String,
    pub draft_attachments: Vec<String>,
    pub preferred_runtime_id: String,
    pub preferred_model_id: String,
    pub preferred_reasoning_effort: String,
    pub pending_operations: Vec<Pending>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Store {
    pub schema_version: u8,
    pub theme: String,
    pub last_active_bot_id: String,
    pub window_size: [u32; 2],
    pub bots: BTreeMap<String, Bot>,
    #[serde(default)]
    pub gate_drafts: BTreeMap<String, crate::gate::Draft>,
}
impl Default for Store {
    fn default() -> Self {
        Self {
            schema_version: 1,
            theme: "paper".into(),
            last_active_bot_id: String::new(),
            window_size: [1280, 860],
            bots: BTreeMap::new(),
            gate_drafts: BTreeMap::new(),
        }
    }
}
fn path() -> Option<PathBuf> {
    if crate::core_rpc::mock_mode() {
        return None;
    }
    // Same isolated launcher contract as the RPC transport, even before connect.
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let data = PathBuf::from(std::env::var_os("PEER_DATA_HOME")?);
    #[cfg(unix)]
    let scratch = Path::new("/tmp").to_owned();
    #[cfg(windows)]
    let scratch = std::env::temp_dir();
    (home.parent() == Some(&scratch)
        && home.file_name()?.to_str()?.starts_with("peer-nsh-")
        && data == home.join("data")
        && !home.is_symlink()
        && !data.is_symlink())
    .then(|| data.join("nsh-companion-state.v1.json"))
}
fn read(path: &Path) -> Store {
    if path.is_symlink() {
        return Store::default();
    }
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Store>(&b).ok())
        .filter(|s| {
            s.schema_version == 1
                && matches!(s.theme.as_str(), "paper" | "obsidian")
                && (960..=8192).contains(&s.window_size[0])
                && (640..=8192).contains(&s.window_size[1])
        })
        .unwrap_or_default()
}
fn write(path: &Path, state: &Store) -> io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", crate::session::id()));
    let mut opts = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.create_new(true).write(true).open(&tmp)?;
    let result = (|| {
        file.write_all(&serde_json::to_vec(state)?)?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
static STORE: LazyLock<Mutex<Store>> =
    LazyLock::new(|| Mutex::new(path().as_deref().map(read).unwrap_or_default()));
pub fn get<R>(f: impl FnOnce(&Store) -> R) -> R {
    f(&STORE.lock().unwrap())
}
pub fn update(f: impl FnOnce(&mut Store)) -> io::Result<()> {
    let mut store = STORE.lock().unwrap();
    f(&mut store);
    if crate::core_rpc::mock_mode() {
        return Ok(());
    }
    write(&path().ok_or(io::ErrorKind::PermissionDenied)?, &store)
}
#[test]
fn atomic_and_private() {
    let dir = std::env::temp_dir().join(crate::session::id());
    fs::create_dir(&dir).unwrap();
    let path = dir.join("state");
    fs::write(&path, b"{").unwrap();
    let mut state = read(&path);
    for bot in ["A", "B"] {
        state.bots.entry(bot.into()).or_default().draft_text = format!("草稿{bot}\n中文");
        write(&path, &state).unwrap();
    }
    assert_eq!(read(&path).bots["A"].draft_text, "草稿A\n中文");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    state.schema_version = 2;
    write(&path, &state).unwrap();
    assert!(read(&path).bots.is_empty());
    fs::remove_dir_all(dir).unwrap()
}
