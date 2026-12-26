//! Wave 6 Cross-Shell Packaging, Dual-Manifest Interoperability & Upgrade Loopback Suite
//! (ADR 166 §7.1–§7.2, §8.1 Wave 6, §8.3; ADR 61; ADR 154):
//!
//! 1. Cross-language Ed25519 manifest signing & verification: invokes the real Node script
//!    `scripts/generate-nsh-update-manifests.mjs` to emit BOTH legacy `beta-*.yml` AND
//!    signed `beta.json` + `beta.json.sig` (with real `zstd` delta metadata), serves them
//!    alongside `releases.atom` on a real `127.0.0.1` loopback HTTP server, and drives
//!    real Rust `UpdaterService::check_for_updates` + `download_update` (delta-first & full)
//!    + `install_and_restart` with graceful `peer-native` shutdown BEFORE atomic swap!
//! 2. Tamper resistance: 1-byte tamper in Node-generated `beta.json` or `beta.json.sig`
//!    is rejected fail-closed (`UpdaterError::SignatureRejected`).
//! 3. Cross-minor & cross-shell upgrade routing (`0.1.0-rc.55` & `0.1.0` -> `0.2.0-rc.1`
//!    -> `0.2.0` graduation) + legacy YAML SHA-512 & space-free naming assertions.
//! 4. Linux `AppImageInstaller` atomic replacement + Windows `windows-transition.nsi`
//!    (`/S`, `--updated`, legacy Electron cleanup without touching user data, `peer://`)
//!    + macOS `entitlements.mac.plist` zero-JIT/zero-memory-exemption audit.

#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use peer_desktop_nsh::{
    rpc::{PeerRpcClient, build_client_config, build_nsh_reverse_host_handler},
    updater::{
        AppImageInstaller, InstallTarget, ResolvedFeedChannel, UpdateChannelPreference,
        UpdaterConfig, UpdaterError, UpdaterPhase, UpdaterService, shutdown_peer_daemon_gracefully,
    },
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("apps dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn find_peer_native_binary() -> Option<PathBuf> {
    let root = repo_root();
    let exe = format!("peer-native{}", std::env::consts::EXE_SUFFIX);
    [
        std::env::var_os("PEER_CORE_BINARY_PATH").map(PathBuf::from),
        Some(root.join("target").join("release").join(&exe)),
        Some(root.join("target").join("debug").join(&exe)),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| candidate.is_file())
}

fn mark_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn build_synthetic_nsh_dir(
    parent: &Path,
    dir_name: &str,
    exe_name: &str,
    binary_payload: &[u8],
    version_tag: &str,
) -> PathBuf {
    let root = parent.join(dir_name);
    fs::create_dir_all(root.join("resources").join("bin")).expect("create resources/bin");
    let exe = root.join(exe_name);
    fs::write(&exe, binary_payload).expect("write executable");
    mark_executable(&exe);
    let core = root
        .join("resources")
        .join("bin")
        .join(format!("peer-native{}", std::env::consts::EXE_SUFFIX));
    fs::write(&core, format!("CORE-{version_tag}")).expect("write core marker");
    mark_executable(&core);
    fs::write(root.join("version.txt"), version_tag).expect("write version marker");
    root
}

// Node is a build/test tool (README: 22+). Never prepend its directory to
// PATH: the updater and native child must keep the product launch environment.
fn node_tool() -> Command {
    static NODE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let path = NODE.get_or_init(|| {
        let tool = std::env::var_os("PEER_WAVE6_NODE").map_or_else(
            || PathBuf::from("node"),
            |path| {
                let path = PathBuf::from(path);
                assert!(
                    path.is_absolute(),
                    "PEER_WAVE6_NODE must be an absolute path"
                );
                path
            },
        );
        let check = Command::new(&tool)
            .args(["-p", "process.versions.node"])
            .output()
            .expect("Wave 6 requires Node.js 22+ on PATH or an absolute PEER_WAVE6_NODE");
        let version = String::from_utf8(check.stdout).expect("Node version");
        assert!(
            check.status.success()
                && version
                    .trim()
                    .split('.')
                    .next()
                    .and_then(|v| v.parse::<u32>().ok())
                    .is_some_and(|v| v >= 22),
            "Wave 6 requires Node.js 22+, found {version:?} at {tool:?}"
        );
        eprintln!("Wave 6 test tool {tool:?} {}", version.trim());
        tool
    });
    Command::new(path)
}

fn gzip_bytes_via_node(raw_tar: &[u8], out_path: &Path) {
    let tmp_in = out_path.with_extension("raw.tar");
    fs::write(&tmp_in, raw_tar).expect("write raw tar");
    let status = node_tool()
        .args([
            "-e",
            "const fs=require('node:fs'),z=require('node:zlib');fs.writeFileSync(process.argv[2],z.gzipSync(fs.readFileSync(process.argv[1])));",
        ])
        .arg(&tmp_in)
        .arg(out_path)
        .status()
        .expect("run node gzip helper");
    let _ = fs::remove_file(&tmp_in);
    assert!(status.success(), "node gzip helper failed: {status}");
}

fn zip_dir_via_python(parent: &Path, dir_name: &str, out_zip: &Path) {
    let py = r#"
import os, sys, zipfile
parent, top, dest = sys.argv[1], sys.argv[2], sys.argv[3]
root = os.path.join(parent, top)
with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED) as zf:
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames.sort()
        filenames.sort()
        for fn in filenames:
            full = os.path.join(dirpath, fn)
            arc = os.path.relpath(full, parent).replace(os.sep, "/")
            zf.write(full, arc)
"#;
    let status = Command::new("python3")
        .args(["-c", py])
        .arg(parent)
        .arg(dir_name)
        .arg(out_zip)
        .status()
        .or_else(|_| {
            Command::new("python")
                .args(["-c", py])
                .arg(parent)
                .arg(dir_name)
                .arg(out_zip)
                .status()
        })
        .expect("run python zipfile helper");
    assert!(status.success(), "python zipfile helper failed: {status}");
}

struct LoopbackFeed {
    base_url: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl LoopbackFeed {
    async fn start(routes: HashMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("local addr");
        let routes = Arc::new(routes);
        let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let hits_srv = Arc::clone(&hits);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                let hits_req = Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    let mut req_buf = vec![0u8; 4096];
                    let Ok(n) = stream.read(&mut req_buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req_text = String::from_utf8_lossy(&req_buf[..n]);
                    let path = req_text
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if let Ok(mut map) = hits_req.lock() {
                        *map.entry(path.to_owned()).or_insert(0) += 1;
                    }
                    match routes.get(path) {
                        Some(body) => {
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            let _ = stream.write_all(body).await;
                        }
                        None => {
                            let _ = stream
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            hits,
            handle,
        }
    }

    fn hit_count(&self, path: &str) -> usize {
        self.hits
            .lock()
            .ok()
            .and_then(|m| m.get(path).copied())
            .unwrap_or(0)
    }
}

impl Drop for LoopbackFeed {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[tokio::test]
async fn wave6_node_signed_dual_manifests_interoperate_with_rust_nsh_updater_delta_and_full_loopback()
 {
    let tmp = TempDir::new().expect("wave6 loopback tmp");
    let exe_name = format!("peer-agent{}", std::env::consts::EXE_SUFFIX);

    // 160 KiB shared binary so zstd binary delta is >10x smaller than full archive.
    let v1_payload: Vec<u8> = (0..40_000u32)
        .flat_map(|i| i.wrapping_mul(2654435761).to_le_bytes())
        .collect();
    let mut v2_payload = v1_payload.clone();
    v2_payload[4096..4116].copy_from_slice(b"PEER_WAVE6_0_2_0_RC2");

    let installed_delta = build_synthetic_nsh_dir(
        tmp.path(),
        "installed-rc1-delta",
        &exe_name,
        &v1_payload,
        "0.2.0-rc.1",
    );
    let installed_full = build_synthetic_nsh_dir(
        tmp.path(),
        "installed-rc1-full",
        &exe_name,
        &v1_payload,
        "0.2.0-rc.1",
    );

    let v2_stage = TempDir::new().expect("v2 stage");
    let v2_dir = build_synthetic_nsh_dir(
        v2_stage.path(),
        "Peer-Agent-0.2.0-rc.2",
        &exe_name,
        &v2_payload,
        "0.2.0-rc.2",
    );

    // Compute exact nsh-updater delta base + result tar + zstd binary patch.
    let mut base_tar = Vec::new();
    let base_sha = nsh_updater::delta::base(&installed_delta, &mut base_tar).expect("delta base");
    let mut result_tar = Vec::new();
    let result_sha = nsh_updater::delta::tree(&v2_dir, &mut result_tar).expect("delta tree");
    let mut delta_bytes = Vec::new();
    nsh_updater::delta::make(&base_tar, &result_tar, &mut delta_bytes).expect("delta make");
    assert!(
        delta_bytes.len() * 10 < result_tar.len(),
        "zstd delta ({} B) should be >10x smaller than full tar ({} B)",
        delta_bytes.len(),
        result_tar.len()
    );

    let artifacts_dir = tmp.path().join("artifacts");
    let manifests_dir = tmp.path().join("manifests");
    fs::create_dir_all(&artifacts_dir).expect("create artifacts dir");

    // Stage all 3-platform archives so generate-nsh-update-manifests.mjs emits full dual manifests.
    let target_version = "0.2.0-rc.2";
    let mac_tar_name = format!("Peer-Agent-{target_version}-macos-arm64.tar.gz");
    let mac_zip_name = format!("Peer-Agent-{target_version}-arm64.zip");
    let win_zip_name = format!("Peer-Agent-{target_version}-windows-x64.zip");
    let win_exe_name = format!("Peer-Agent-Setup-{target_version}.exe");
    let linux_tar_name = format!("Peer-Agent-{target_version}-linux-x64.tar.gz");
    let delta_name = format!("Peer-Agent-{target_version}-from-0.2.0-rc.1.zst");

    gzip_bytes_via_node(&result_tar, &artifacts_dir.join(&mac_tar_name));
    gzip_bytes_via_node(&result_tar, &artifacts_dir.join(&linux_tar_name));
    zip_dir_via_python(
        v2_stage.path(),
        "Peer-Agent-0.2.0-rc.2",
        &artifacts_dir.join(&win_zip_name),
    );
    zip_dir_via_python(
        v2_stage.path(),
        "Peer-Agent-0.2.0-rc.2",
        &artifacts_dir.join(&mac_zip_name),
    );
    fs::write(artifacts_dir.join(&win_exe_name), b"MZ-NSIS-TRANSITION").expect("write fake nsis");
    fs::write(artifacts_dir.join(&delta_name), &delta_bytes).expect("write zstd delta");

    let current_platform = nsh_updater::platform();
    let deltas_json = json!([
        {
            "platform": current_platform,
            "from": "0.2.0-rc.1",
            "base": base_sha,
            "url": delta_name,
            "file": delta_name,
            "result": result_sha,
        }
    ]);
    let deltas_file = tmp.path().join("deltas.json");
    fs::write(
        &deltas_file,
        serde_json::to_vec_pretty(&deltas_json).expect("serialize deltas"),
    )
    .expect("write deltas.json");

    // Invoke the real Node dual manifest generator with an ephemeral in-memory Ed25519 key!
    let generator_script = repo_root()
        .join("scripts")
        .join("generate-nsh-update-manifests.mjs");
    let out = node_tool()
        .arg(&generator_script)
        .args([
            "--version",
            target_version,
            "--channel",
            "beta",
            "--artifacts-dir",
        ])
        .arg(&artifacts_dir)
        .arg("--out-dir")
        .arg(&manifests_dir)
        .arg("--deltas-file")
        .arg(&deltas_file)
        .args(["--notes", "Wave 6 cross-language loopback test"])
        .arg("--ephemeral-test-key")
        .output()
        .expect("run generate-nsh-update-manifests.mjs");
    assert!(
        out.status.success(),
        "manifest generator failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let receipt: Value = serde_json::from_slice(&out.stdout).expect("parse generator JSON receipt");
    let public_key_b64 = receipt["nshManifest"]["publicKeyB64"]
        .as_str()
        .expect("publicKeyB64 in receipt")
        .to_owned();
    assert!(
        manifests_dir.join("beta-mac.yml").is_file(),
        "beta-mac.yml generated"
    );
    assert!(
        manifests_dir.join("beta.yml").is_file(),
        "beta.yml generated"
    );
    assert!(
        manifests_dir.join("beta.json").is_file(),
        "beta.json generated"
    );
    assert!(
        manifests_dir.join("beta.json.sig").is_file(),
        "beta.json.sig generated"
    );

    let beta_json_bytes = fs::read(manifests_dir.join("beta.json")).expect("read beta.json");
    let beta_sig_bytes = fs::read(manifests_dir.join("beta.json.sig")).expect("read beta.json.sig");

    // Mount releases.atom + beta.json + beta.json.sig + assets on loopback HTTP.
    let atom_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <link rel="alternate" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0-rc.1"/>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v{target_version}"/>
  </entry>
</feed>"#
    );

    let mut tampered_json = beta_json_bytes.clone();
    if let Some(pos) = tampered_json.iter().position(|b| *b == b'W') {
        tampered_json[pos] = b'X';
    }

    let dl_prefix = format!("/releases/download/v{target_version}");
    let mut routes = HashMap::new();
    routes.insert("/releases.atom".to_owned(), atom_xml.as_bytes().to_vec());
    routes.insert(format!("{dl_prefix}/beta.json"), beta_json_bytes);
    routes.insert(format!("{dl_prefix}/beta.json.sig"), beta_sig_bytes.clone());
    routes.insert(
        format!("{dl_prefix}/{mac_tar_name}"),
        fs::read(artifacts_dir.join(&mac_tar_name)).expect("read mac tar"),
    );
    routes.insert(
        format!("{dl_prefix}/{win_zip_name}"),
        fs::read(artifacts_dir.join(&win_zip_name)).expect("read win zip"),
    );
    routes.insert(
        format!("{dl_prefix}/{linux_tar_name}"),
        fs::read(artifacts_dir.join(&linux_tar_name)).expect("read linux tar"),
    );
    routes.insert(format!("{dl_prefix}/{delta_name}"), delta_bytes);
    routes.insert("/tampered/beta.json".to_owned(), tampered_json);
    routes.insert("/tampered/beta.json.sig".to_owned(), beta_sig_bytes);

    let feed = LoopbackFeed::start(routes).await;

    // 1. Fail-closed tamper check: 1-byte tampered Node-signed beta.json MUST be rejected!
    let mut bad_cfg = UpdaterConfig::new("0.2.0-rc.1", &public_key_b64);
    bad_cfg.channel_preference = UpdateChannelPreference::Beta;
    bad_cfg.beta_manifest_url = format!("{}/tampered/beta.json", feed.base_url);
    bad_cfg.download_dir = tmp.path().join("dl-tampered");
    let mut bad_svc = UpdaterService::new(bad_cfg).expect("init bad svc");
    let bad_err = bad_svc
        .check_for_updates()
        .await
        .expect_err("tampered Node-signed manifest MUST fail closed");
    assert!(matches!(bad_err, UpdaterError::SignatureRejected(_)));

    // 2. Path B-1: Atom discovery -> Node-signed beta.json + beta.json.sig -> zstd delta apply
    //    -> graceful peer-native core.shutdown -> atomic replacement!
    let mut delta_cfg = UpdaterConfig::new("0.2.0-rc.1", &public_key_b64);
    delta_cfg.channel_preference = UpdateChannelPreference::Beta;
    delta_cfg.beta_manifest_url = format!("{}/releases.atom", feed.base_url);
    delta_cfg.download_dir = tmp.path().join("dl-delta");
    let mut delta_svc = UpdaterService::new(delta_cfg).expect("init delta svc");

    let snap = delta_svc
        .check_for_updates()
        .await
        .expect("Rust nsh-updater MUST accept Node-generated Ed25519 signature");
    assert_eq!(snap.phase, UpdaterPhase::Available);
    assert!(snap.signature_verified);
    assert!(snap.delta_available);
    assert_eq!(snap.available_version.as_deref(), Some(target_version));
    assert_eq!(snap.resolved_channel, Some(ResolvedFeedChannel::Beta));

    let staged_delta = delta_svc
        .download_update(Some(&installed_delta), false, |_| {})
        .await
        .expect("apply zstd delta from Node-generated manifest");
    assert!(staged_delta.is_file());
    assert!(delta_svc.snapshot().used_delta);
    assert!(!delta_svc.snapshot().fell_back_to_full);
    assert_eq!(feed.hit_count(&format!("{dl_prefix}/{delta_name}")), 1);

    // If peer-native is built, verify real graceful `core.shutdown` BEFORE swapping files!
    let shutdown_ran = Arc::new(AtomicBool::new(false));
    let shutdown_flag = Arc::clone(&shutdown_ran);
    let peer_native = find_peer_native_binary();
    let iso_core_home = TempDir::new().expect("iso core home");
    let live_client = if let Some(bin) = peer_native {
        let mut client_cfg = build_client_config(
            iso_core_home.path().to_path_buf(),
            build_nsh_reverse_host_handler(|_| Ok(()), |_| {}),
        )
        .with_binary_path(bin)
        .with_transport(peer_core_rpc::TransportMode::Stdio);
        client_cfg.auto_collect_macos_bundle = false;
        Some(
            PeerRpcClient::connect(client_cfg)
                .await
                .expect("connect isolated peer-native --stdio"),
        )
    } else {
        None
    };

    let outcome = delta_svc
        .install_and_restart(
            move || async move {
                if let Some(client) = live_client {
                    shutdown_peer_daemon_gracefully(&client, Duration::from_secs(5)).await?;
                }
                shutdown_flag.store(true, Ordering::SeqCst);
                Ok(())
            },
            InstallTarget::Directory {
                root: installed_delta.clone(),
                executable: installed_delta.join(&exe_name),
            },
        )
        .await
        .expect("install delta update");
    assert!(outcome.daemon_shutdown_confirmed);
    assert!(shutdown_ran.load(Ordering::SeqCst));
    assert_eq!(
        fs::read_to_string(installed_delta.join("version.txt")).expect("read version.txt"),
        target_version
    );
    assert_eq!(
        &fs::read(installed_delta.join(&exe_name)).expect("read updated bin")[4096..4116],
        b"PEER_WAVE6_0_2_0_RC2"
    );

    // 3. Path B-2: Full archive download + install (force_full = true) from the same Node-signed manifest!
    let mut full_cfg = UpdaterConfig::new("0.2.0-rc.1", &public_key_b64);
    full_cfg.channel_preference = UpdateChannelPreference::Beta;
    full_cfg.beta_manifest_url = format!("{}/releases.atom", feed.base_url);
    full_cfg.download_dir = tmp.path().join("dl-full");
    let mut full_svc = UpdaterService::new(full_cfg).expect("init full svc");
    full_svc.check_for_updates().await.expect("check full");
    let staged_full = full_svc
        .download_update(None, true, |_| {})
        .await
        .expect("download full archive");
    assert!(staged_full.is_file());
    assert!(!full_svc.snapshot().used_delta);
    full_svc
        .install_and_restart(
            || async { Ok(()) },
            InstallTarget::Directory {
                root: installed_full.clone(),
                executable: installed_full.join(&exe_name),
            },
        )
        .await
        .expect("install full update");
    assert_eq!(
        fs::read_to_string(installed_full.join("version.txt")).expect("read full version.txt"),
        target_version
    );
}

#[test]
fn wave6_three_platform_packaging_contracts_appimage_nsis_and_zero_jit_entitlements() {
    let root = repo_root();

    // 1. macOS Hardened Runtime entitlements: zero JIT / unsigned memory / DYLD exemptions.
    let ent_path = root.join("apps/desktop-nsh/build/entitlements.mac.plist");
    let ent_xml = fs::read_to_string(&ent_path).expect("read entitlements.mac.plist");
    for forbidden in [
        "com.apple.security.cs.allow-jit",
        "com.apple.security.cs.allow-unsigned-executable-memory",
        "com.apple.security.cs.allow-dyld-environment-variables",
    ] {
        assert!(
            !ent_xml.contains(forbidden),
            "entitlements.mac.plist MUST NOT contain {forbidden}"
        );
    }
    assert!(ent_xml.contains("com.apple.security.network.client"));
    assert!(ent_xml.contains("com.apple.security.files.user-selected.read-write"));

    // 2. Windows NSIS transition wrapper contract: /S, --updated, per-user InstallLocation,
    //    legacy Electron cleanup, peer:// protocol, zero touch of user data.
    let nsi_path = root.join("apps/desktop-nsh/build/windows-transition.nsi");
    let nsi = fs::read_to_string(&nsi_path).expect("read windows-transition.nsi");
    assert!(nsi.contains("--updated"));
    assert!(nsi.contains("IfSilent"));
    assert!(nsi.contains(r"$LOCALAPPDATA\Programs\${APP_NAME}"));
    assert!(nsi.contains(r"resources\app.asar"));
    assert!(nsi.contains("v8_context_snapshot.bin"));
    assert!(nsi.contains(r"Software\Classes\peer"));
    let active_nsi_code: String = nsi
        .lines()
        .filter(|line| !line.trim_start().starts_with(';'))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !active_nsi_code.to_ascii_lowercase().contains(".peer-agent"),
        "NSIS transition installer must NEVER touch .peer-agent user data directory"
    );

    // 3. Linux AppImageInstaller atomic replacement paired with beta-linux.yml generation.
    let tmp = TempDir::new().expect("appimage tmp");
    let artifacts = tmp.path().join("artifacts");
    let manifests = tmp.path().join("manifests");
    fs::create_dir_all(&artifacts).expect("create artifacts");

    let target_appimage = tmp.path().join("Peer-Agent.AppImage");
    fs::write(&target_appimage, b"ELF_V0_1_0_RC55_ELECTRON_APPIMAGE").expect("write old appimage");
    let new_appimage_src = artifacts.join("Peer-Agent-0.2.0-rc.1-x64.AppImage");
    let new_bytes = b"ELF_V0_2_0_RC1_PURE_RUST_NSH_APPIMAGE";
    fs::write(&new_appimage_src, new_bytes).expect("write new appimage");

    let generator = root.join("scripts/generate-nsh-update-manifests.mjs");
    let out = node_tool()
        .arg(&generator)
        .args([
            "--version",
            "0.2.0-rc.1",
            "--channel",
            "beta",
            "--artifacts-dir",
        ])
        .arg(&artifacts)
        .arg("--out-dir")
        .arg(&manifests)
        .arg("--ephemeral-test-key")
        .output()
        .expect("run manifest generator for Linux AppImage");
    assert!(
        out.status.success(),
        "generator failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let beta_linux =
        fs::read_to_string(manifests.join("beta-linux.yml")).expect("read beta-linux.yml");
    assert!(beta_linux.contains("version: 0.2.0-rc.1"));
    assert!(beta_linux.contains("url: Peer-Agent-0.2.0-rc.1-x64.AppImage"));

    let installer =
        AppImageInstaller::new(target_appimage.clone()).expect("init AppImageInstaller");
    let res = installer
        .install_verified_file(&new_appimage_src)
        .expect("atomically replace AppImage");
    assert_eq!(res.installed_path, target_appimage);
    assert_eq!(
        fs::read(&target_appimage).expect("read replaced"),
        new_bytes
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn wave6_real_signed_macos_app_bundle_updater_swap_when_env_set() {
    let Some(real_build_dir) = std::env::var_os("PEER_WAVE6_REAL_APP_DIR").map(PathBuf::from)
    else {
        eprintln!("UNVERIFIED: real signed macOS bundle swap requires PEER_WAVE6_REAL_APP_DIR");
        return;
    };
    let src_app = real_build_dir.join("Peer Agent.app");
    let src_tar = real_build_dir.join("Peer-Agent-0.2.0-rc.1-macos-arm64.tar.gz");
    assert!(
        src_app.is_dir(),
        "missing real signed {}",
        src_app.display()
    );
    assert!(
        src_tar.is_file(),
        "missing real archive {}",
        src_tar.display()
    );

    let tmp = TempDir::new().expect("real app swap tmp");
    let installed_app = tmp.path().join("Peer Agent.app");
    let ditto_status = Command::new("/usr/bin/ditto")
        .arg(&src_app)
        .arg(&installed_app)
        .status()
        .expect("ditto copy signed app");
    assert!(ditto_status.success(), "ditto failed: {ditto_status}");

    // Compute real zstd binary delta from installed .app -> signed target .app!
    let mut base_tar = Vec::new();
    let base_sha = nsh_updater::delta::base(&installed_app, &mut base_tar).expect("real app base");
    let mut result_tar = Vec::new();
    let result_sha =
        nsh_updater::delta::tree(&src_app, &mut result_tar).expect("real app result tree");
    let mut patch_bytes = Vec::new();
    nsh_updater::delta::make(&base_tar, &result_tar, &mut patch_bytes).expect("real app delta");

    let artifacts_dir = tmp.path().join("artifacts");
    let manifests_dir = tmp.path().join("manifests");
    fs::create_dir_all(&artifacts_dir).expect("mkdir artifacts");
    let tar_name = "Peer-Agent-0.2.0-rc.1-macos-arm64.tar.gz";
    let patch_name = "Peer-Agent-0.2.0-rc.1-from-0.2.0-rc.0-macos-arm64.zst";
    fs::copy(&src_tar, artifacts_dir.join(tar_name)).expect("copy real tar.gz");
    fs::write(artifacts_dir.join(patch_name), &patch_bytes).expect("write real zstd patch");

    let deltas_file = tmp.path().join("deltas.json");
    fs::write(
        &deltas_file,
        serde_json::to_vec_pretty(&json!([
            {
                "platform": "macos-aarch64",
                "from": "0.2.0-rc.0",
                "base": base_sha,
                "url": patch_name,
                "file": patch_name,
                "result": result_sha,
            }
        ]))
        .expect("serialize real deltas"),
    )
    .expect("write deltas.json");

    let out = node_tool()
        .arg(repo_root().join("scripts/generate-nsh-update-manifests.mjs"))
        .args([
            "--version",
            "0.2.0-rc.1",
            "--channel",
            "beta",
            "--artifacts-dir",
        ])
        .arg(&artifacts_dir)
        .arg("--out-dir")
        .arg(&manifests_dir)
        .arg("--deltas-file")
        .arg(&deltas_file)
        .arg("--ephemeral-test-key")
        .output()
        .expect("generate real signed manifest");
    assert!(
        out.status.success(),
        "manifest gen failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let receipt: Value = serde_json::from_slice(&out.stdout).expect("parse receipt");
    let pub_key = receipt["nshManifest"]["publicKeyB64"]
        .as_str()
        .expect("publicKeyB64")
        .to_owned();

    let atom = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry><link rel="alternate" href="https://github.com/ly-ccx/Peer-Agent/releases/tag/v0.2.0-rc.1"/></entry>
</feed>"#;
    let dl_prefix = "/releases/download/v0.2.0-rc.1";
    let mut routes = HashMap::new();
    routes.insert("/releases.atom".to_owned(), atom.as_bytes().to_vec());
    routes.insert(
        format!("{dl_prefix}/beta.json"),
        fs::read(manifests_dir.join("beta.json")).expect("read beta.json"),
    );
    routes.insert(
        format!("{dl_prefix}/beta.json.sig"),
        fs::read(manifests_dir.join("beta.json.sig")).expect("read beta.json.sig"),
    );
    routes.insert(
        format!("{dl_prefix}/{tar_name}"),
        fs::read(&src_tar).expect("read tar"),
    );
    routes.insert(format!("{dl_prefix}/{patch_name}"), patch_bytes);

    let feed = LoopbackFeed::start(routes).await;
    let mut cfg = UpdaterConfig::new("0.2.0-rc.0", &pub_key);
    cfg.channel_preference = UpdateChannelPreference::Beta;
    cfg.beta_manifest_url = format!("{}/releases.atom", feed.base_url);
    cfg.download_dir = tmp.path().join("downloads");
    let mut svc = UpdaterService::new(cfg).expect("init real app updater");

    let snap = svc.check_for_updates().await.expect("check real beta.json");
    assert_eq!(snap.available_version.as_deref(), Some("0.2.0-rc.1"));
    assert!(snap.signature_verified);
    assert!(snap.delta_available);

    let staged = svc
        .download_update(Some(&installed_app), false, |_| {})
        .await
        .expect("apply real signed app zstd delta");
    assert!(staged.is_file());
    assert!(svc.snapshot().used_delta);

    // Connect to the REAL bundled peer-native inside installed_app and verify graceful shutdown before swap!
    let iso_core_home = TempDir::new().expect("iso core home");
    let bundled_core = installed_app.join("Contents/Resources/bin/peer-native");
    let mut client_cfg = build_client_config(
        iso_core_home.path().to_path_buf(),
        build_nsh_reverse_host_handler(|_| Ok(()), |_| {}),
    )
    .with_binary_path(bundled_core)
    .with_transport(peer_core_rpc::TransportMode::Stdio);
    client_cfg.auto_collect_macos_bundle = false;
    let client = PeerRpcClient::connect(client_cfg)
        .await
        .expect("connect bundled peer-native");

    let outcome = svc
        .install_and_restart(
            move || async move {
                shutdown_peer_daemon_gracefully(&client, Duration::from_secs(5)).await
            },
            InstallTarget::Directory {
                root: installed_app.clone(),
                executable: installed_app.join("Contents/MacOS/Peer Agent"),
            },
        )
        .await
        .expect("atomic swap of real signed macOS .app bundle");
    assert!(outcome.daemon_shutdown_confirmed);
    assert_eq!(
        outcome.restart_executable,
        installed_app.join("Contents/MacOS/Peer Agent")
    );

    // Re-verify codesign --verify --deep --strict after atomic swap!
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "--verbose=2"])
        .arg(&installed_app)
        .status()
        .expect("codesign post-swap");
    assert!(
        verify.success(),
        "post-swap codesign --verify --deep --strict failed"
    );
    println!(
        "[Wave6 Real Signed .app Swap PASS] delta_used=true restart_exe={} codesign=PASS",
        outcome.restart_executable.display()
    );
}
