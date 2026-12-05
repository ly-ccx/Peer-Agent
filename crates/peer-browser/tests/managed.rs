use peer_browser::{
    BrowserError, CancellationToken, TargetKind,
    managed::{Owner, TargetManager, Visibility},
};

#[tokio::test]
async fn unavailable_targets_create_no_profiles() {
    let root = tempfile::tempdir().unwrap();
    let manager = TargetManager::default();
    for kind in [TargetKind::EmbeddedWorkbench, TargetKind::ExplicitAttach] {
        let owner = Owner {
            bot: "fixture-bot".into(),
            conversation: "fixture-turn".into(),
            target_key: "page".into(),
        };
        assert!(matches!(
            manager
                .open(
                    root.path(),
                    owner,
                    kind,
                    Visibility::Headless,
                    &CancellationToken::new()
                )
                .await,
            Err(BrowserError::TargetKindUnavailable)
        ));
    }
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
}

#[cfg(unix)]
mod crash {
    use super::*;
    use std::{fs, path::Path, process::Stdio, time::Duration};
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    use tokio::process::Command;

    fn owner() -> Owner {
        Owner {
            bot: "crash-bot".into(),
            conversation: "owned-test-turn".into(),
            target_key: "page".into(),
        }
    }

    #[tokio::test]
    #[ignore = "subprocess for the isolated owner death test"]
    async fn owned_process() {
        let Some(path) = std::env::var_os("PEER_BROWSER_CRASH_FIXTURE") else {
            return;
        };
        let temp = Path::new(&path);
        let manager = TargetManager::default();
        let target = manager
            .open(
                &temp.join("leases"),
                owner(),
                TargetKind::ManagedIsolated,
                Visibility::Headless,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        fs::write(temp.join("ready"), target.profile_id()).unwrap();
        std::future::pending::<()>().await;
    }

    #[tokio::test]
    #[ignore = "requires an installed Chromium executable"]
    async fn killed_owner_leaves_no_browser_and_restart_recovers_only_its_profile() {
        let temp = tempfile::tempdir().unwrap();
        let leases = temp.path().join("leases");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash::owned_process",
                "--ignored",
                "--test-threads=1",
            ])
            .env("PEER_BROWSER_CRASH_FIXTURE", temp.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let ready = temp.path().join("ready");
        tokio::time::timeout(Duration::from_secs(15), async {
            while !ready.is_file() {
                assert!(child.try_wait().unwrap().is_none());
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let root_pid = Pid::from_u32(child.id().unwrap());
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        let mut family = vec![root_pid];
        let mut i = 0;
        while i < family.len() {
            let parent = family[i];
            family.extend(
                sys.processes()
                    .iter()
                    .filter_map(|(id, p)| (p.parent() == Some(parent)).then_some(*id)),
            );
            i += 1;
        }
        assert!(
            family.len() >= 3,
            "expected the test host, guardian and Chromium"
        );
        let owned: Vec<_> = family[1..]
            .iter()
            .map(|id| (*id, sys.process(*id).unwrap().start_time()))
            .collect();
        let sentinel = leases.join("managed-unrelated");
        fs::create_dir(&sentinel).unwrap();
        let sentinel = sentinel.join("sentinel");
        fs::write(&sentinel, b"untouched").unwrap();
        // The Child handle identifies the fixture subprocess we just started.
        child.kill().await.unwrap();
        let fresh = TargetManager::default();
        fresh
            .open(
                &leases,
                owner(),
                TargetKind::ManagedIsolated,
                Visibility::Headless,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        fresh.close(&owner()).await.unwrap();
        assert_eq!(fs::read_dir(&leases).unwrap().count(), 1);
        assert_eq!(fs::read(sentinel).unwrap(), b"untouched");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&family),
                    true,
                    ProcessRefreshKind::nothing(),
                );
                if owned
                    .iter()
                    .all(|(id, start)| sys.process(*id).is_none_or(|p| p.start_time() != *start))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("all owned descendants exited");
    }
}
