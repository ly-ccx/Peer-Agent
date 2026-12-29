//! A separate, signed macOS build. Keep the same executable and PID across
//! exec so P01 checks the actual host. No launch arguments or account settings
//! are inherited by the app. The daemon, not the launcher, creates /h.
use std::{
    env, fs, io,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::Path,
    process::Command,
};

const POLICY: &str = r#"(version 1)
(allow default)
(deny network*)
(allow network-bind network-inbound (local unix-socket (literal (param "SOCK"))))
(allow network-outbound (remote unix-socket (literal (param "SOCK"))))
(deny file-write*)
(deny file-read* (subpath "/Users") (subpath "/Volumes") (subpath "/private/tmp")
    (subpath "/private/var/folders") (subpath "/private/var/root") (subpath "/Library/Keychains"))
(allow file-read-metadata (literal "/private/tmp") (literal "/Users")
 (literal (param "SAMPLES")) (literal (param "DIR_A")) (literal (param "DIR_B")))
(allow file-read* (subpath (param "APP")) (literal (param "A")) (literal (param "B")))
(allow file-read* file-write* (subpath (param "CASE")))
(allow file-write* (literal "/dev/null") (subpath "/dev/fd"))
(deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.securityd.xpc")
 (global-name "com.apple.security.agent") (global-name "com.apple.appleeventsd")
 (global-name "com.apple.tccd") (global-name "com.apple.tccd.system")
 (global-name "com.apple.usernotifications.usernotificationservice"))
(deny process-exec)
(allow process-exec (literal (param "HOST")) (literal (param "CORE"))
 (literal "/usr/sbin/sysctl") (literal "/usr/bin/codesign") (literal "/usr/bin/lipo") (literal "/usr/bin/xcrun")
 (literal "/Library/Developer/CommandLineTools/usr/bin/lipo")
 (literal "/usr/sbin/lsof") (literal "/bin/ps") (literal "/usr/libexec/PlistBuddy"))
"#;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "R46 isolated self-test required",
    )
}

fn inside() -> io::Result<()> {
    let case = env::current_dir()?;
    let data = case.join("h");
    if case.parent() != Some(Path::new("/private/tmp"))
        || !case
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"r46-ui-"))
        || fs::symlink_metadata(&case)?.permissions().mode() & 0o077 != 0
        || env::var_os("HOME").as_deref() != Some(case.join("home").as_os_str())
        || env::var_os("PEER_AGENT_HOME").as_deref() != Some(data.as_os_str())
        || env::var_os("PEER_DATA_HOME").as_deref() != Some(data.as_os_str())
        || !matches!(fs::read_dir("/Users"), Err(e) if e.kind()==io::ErrorKind::PermissionDenied)
        || !matches!(std::net::TcpListener::bind(("127.0.0.1",0)), Err(e) if e.kind()==io::ErrorKind::PermissionDenied)
    {
        return Err(denied());
    }
    Ok(())
}

pub(super) fn prepare() -> io::Result<()> {
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--r46-isolated")) {
        return inside();
    }
    let host = env::current_exe()?.canonicalize()?;
    let app = host.ancestors().nth(3).ok_or_else(denied)?;
    if !host.ends_with("Contents/MacOS/Peer Agent") || app.extension().is_none_or(|s| s != "app") {
        return Err(denied());
    }
    let material = app.parent().ok_or_else(denied)?.join("自测素材");
    let core = app.join("Contents/Resources/bin/peer-native");
    let work = tempfile::Builder::new()
        .prefix("r46-ui-")
        .tempdir_in("/private/tmp")?;
    let case = work.path().canonicalize()?;
    fs::set_permissions(&case, fs::Permissions::from_mode(0o700))?;
    let home = case.join("home");
    let data = case.join("h");
    fs::create_dir(&home)?;
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.env_clear()
        .current_dir(&case)
        .env("HOME", &home)
        .env("CFFIXED_USER_HOME", &home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("TMPDIR", &case)
        .env("LANG", "zh_CN.UTF-8")
        .env("PEER_HOME", &data)
        .env("PEER_AGENT_HOME", &data)
        .env("PEER_DATA_HOME", &data)
        .env("xcrun_db", case.join("xcrun_db"));
    let mut param = |key: &str, p: &Path| {
        let mut value = std::ffi::OsString::from(key);
        value.push("=");
        value.push(p);
        cmd.arg("-D").arg(value);
    };
    param("APP", app);
    param("HOST", &host);
    param("CORE", &core);
    param("CASE", &case);
    param("SOCK", &data.join("run/core.sock"));
    // realpath checks the ancestors of each sample. Directory contents
    // and all sibling files remain inaccessible.
    param("SAMPLES", &material);
    param("DIR_A", &material.join("A"));
    param("DIR_B", &material.join("B"));
    param("A", &material.join("A/same.png"));
    param("B", &material.join("B/same.png"));
    let mut policy = POLICY.to_owned();
    for (n, p) in app
        .ancestors()
        .skip(1)
        .take_while(|p| p.parent().is_some())
        .enumerate()
    {
        param(&format!("P{n}"), p);
        policy.push_str(&format!(
            "(allow file-read-metadata (literal (param \"P{n}\")))\n"
        ));
    }
    cmd.arg("-p").arg(policy).arg(&host).arg("--r46-isolated");
    Err(cmd.exec())
}
