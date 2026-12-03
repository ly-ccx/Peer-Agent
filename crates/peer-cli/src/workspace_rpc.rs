//! Shared authenticated transport and argument handling for Native workspace actions.
use peer_core_rpc::DaemonClient;
use peer_project_agent::ProjectRegistry;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::Path,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) type Reply<T> = Result<T, Value>;

pub(crate) fn failure(code: &str, message: &str) -> Value {
    json!({"ok":false,"code":code,"message":message})
}

pub(crate) async fn connect(home: &Path) -> Reply<DaemonClient> {
    match tokio::time::timeout(
        TIMEOUT,
        DaemonClient::connect_data_home(home, "peer-cli", crate::VERSION.trim(), vec![]),
    )
    .await
    {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(_)) => Err(failure(
            "DAEMON_UNAVAILABLE",
            "Start the local device daemon with peer core --daemon.",
        )),
        Err(_) => Err(failure("RPC_TIMEOUT", "Daemon connection timed out.")),
    }
}

pub(crate) async fn request(
    client: &mut DaemonClient,
    method: &str,
    params: Value,
) -> Reply<Value> {
    let timeout = if method == "browser.control" && params["action"] == "discover" {
        Duration::from_secs(70)
    } else {
        TIMEOUT
    };
    match client.request_with_timeout(method, params, timeout).await {
        Ok(Ok(value)) if value["ok"] == false => Err(value),
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            let mut result = error
                .data
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            result["ok"] = false.into();
            if result["code"].is_null() {
                result["code"] = if error.code == -32602 {
                    "INVALID_INPUT"
                } else {
                    "RPC_ERROR"
                }
                .into();
            }
            result["rpcCode"] = error.code.into();
            Err(result)
        }
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            Err(failure("RPC_TIMEOUT", "Daemon request timed out."))
        }
        Err(_) => Err(failure(
            "RPC_DISCONNECTED",
            "Connection lost before receipt.",
        )),
    }
}

pub(crate) fn workspace(home: &Path, explicit: Option<&str>) -> Reply<String> {
    let registry = ProjectRegistry::new(home);
    if let Some(id) = explicit
        && peer_project_agent::is_valid_workspace_id(id)
        && registry.get(id).ok().flatten().is_some()
    {
        return Ok(id.to_owned());
    }
    let path = match explicit {
        Some(path) => std::path::PathBuf::from(path),
        None => std::env::current_dir()
            .map_err(|_| failure("WORKSPACE_REQUIRED", "Pass --workspace <id|path>."))?,
    };
    let canonical = path.canonicalize().map_err(|_| {
        failure(
            "WORKSPACE_REQUIRED",
            "Pass a registered --workspace <id|path>.",
        )
    })?;
    let entries = registry
        .list()
        .map_err(|_| failure("REGISTRY_UNAVAILABLE", "Cannot read the project registry."))?;
    let mut matches = entries
        .iter()
        .filter(|entry| canonical.starts_with(&entry.real_path));
    let entry = matches.next().ok_or_else(|| {
        failure(
            "WORKSPACE_REQUIRED",
            "Pass a registered --workspace <id|path>.",
        )
    })?;
    if matches.next().is_some() {
        return Err(failure(
            "WORKSPACE_AMBIGUOUS",
            "Pass --workspace with the exact workspace ID.",
        ));
    }
    Ok(entry.workspace_id.clone())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Flags(BTreeMap<String, Vec<String>>);

impl Flags {
    pub(crate) fn parse(
        args: &[String],
        allowed: &str,
        switches: &str,
        repeated: &str,
    ) -> Option<Self> {
        let mut flags = Self::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let name = arg.strip_prefix("--")?;
            let value = if switches.split_whitespace().any(|s| s == name) {
                "true".to_owned()
            } else if allowed.split_whitespace().any(|s| s == name) {
                iter.next()?.clone()
            } else {
                return None;
            };
            let values = flags.0.entry(name.to_owned()).or_default();
            if !values.is_empty() && !repeated.split_whitespace().any(|s| s == name) {
                return None;
            }
            values.push(value);
        }
        Some(flags)
    }

    pub(crate) fn values(&self, key: &str) -> impl Iterator<Item = &str> {
        self.0.get(key).into_iter().flatten().map(String::as_str)
    }
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.first().map(String::as_str)
    }

    pub(crate) fn body(&self, key: &str) -> Reply<String> {
        let source = self.get(&format!("{key}-file"));
        let value = self.get(key);
        let error = || failure("INVALID_INPUT", "Supply exactly one inline body or file.");
        let mut reader: Box<dyn Read> = match (value, source) {
            (Some("-"), None) | (None, Some("-")) => Box::new(io::stdin()),
            (Some(value), None) => return Ok(value.to_owned()),
            (None, Some(path)) => Box::new(
                std::fs::File::open(path)
                    .map_err(|_| failure("FILE_UNREADABLE", "Cannot open body file."))?,
            ),
            _ => return Err(error()),
        };
        let mut body = String::new();
        reader
            .by_ref()
            .take(524289)
            .read_to_string(&mut body)
            .map_err(|_| failure("FILE_UNREADABLE", "Expected UTF-8 text."))?;
        if body.len() > 524288 {
            return Err(failure("BODY_TOO_LARGE", "Body exceeds 512 KiB."));
        }
        Ok(body)
    }
}
