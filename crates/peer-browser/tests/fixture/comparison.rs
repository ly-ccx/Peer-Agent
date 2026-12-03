//! Measure the unmodified Classic roles collector and the new AX observation on one live page.
#[path = "mod.rs"]
mod fixture;
use crate::{
    BrowserError, CancellationToken, CdpTarget, Method, TargetKind,
    egress::{EgressGrant, OriginAdmission},
    managed::{ManagedTarget, Owner, TargetManager, Visibility},
    supervisor::command,
};
use async_trait::async_trait;
use peer_protocol::browser::BrowserOriginScope;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

struct FixtureAccess {
    owner: Owner,
    origins: [(String, u16); 2],
}

#[async_trait]
impl OriginAdmission for FixtureAccess {
    async fn check(
        &self,
        owner: &Owner,
        scope: &BrowserOriginScope,
        method: &str,
    ) -> Result<EgressGrant, BrowserError> {
        if owner != &self.owner
            || method != "GET"
            || scope.scheme != "http"
            || !self
                .origins
                .iter()
                .any(|(host, port)| *host == scope.host && *port == scope.port)
        {
            return Err(BrowserError::OriginDenied);
        }
        Ok(EgressGrant {
            scope: scope.clone(),
            preview_addresses: [
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            ]
            .into(),
            revoked: CancellationToken::new(),
            expires: Instant::now() + Duration::from_secs(30),
        })
    }
}
async fn evaluate(
    target: &ManagedTarget,
    session: &CdpTarget,
    expression: &str,
    cancel: &CancellationToken,
) -> Value {
    let r = command(
        &target.transport,
        session,
        Method::Evaluate,
        json!({"expression":expression,"returnByValue":true}),
        cancel,
    )
    .await
    .unwrap();
    assert!(
        r.get("exceptionDetails").is_none(),
        "fixture measurement failed"
    );
    r["result"]["value"].clone()
}

#[tokio::test]
#[ignore = "same-build comparison requires Chromium"]
async fn classic_and_ax_same_document() {
    let collector = include_str!("classic-roles.js");
    let second = fixture::Fixture::start("localhost", None).await.unwrap();
    let first = fixture::Fixture::start("127.0.0.1", Some(second.origin.clone()))
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let manager = TargetManager::default();
    let owner = Owner {
        bot: "d8-test".into(),
        conversation: "comparison".into(),
        target_key: "main".into(),
    };
    let cancel = CancellationToken::new();
    let target = manager
        .open(
            root.path(),
            owner.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &cancel,
        )
        .await
        .unwrap();
    target
        .bind_admission(
            &owner,
            Arc::new(FixtureAccess {
                owner: owner.clone(),
                origins: [
                    ("127.0.0.1".into(), first.port),
                    ("localhost".into(), second.port),
                ],
            }),
        )
        .unwrap();
    target
        .supervisor
        .navigate(&format!("{}/comparison", first.origin), &cancel)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let frames = loop {
        let frames = target.frames(&cancel).await.unwrap();
        if frames.len() == 2 {
            break frames;
        }
        assert!(
            Instant::now() < deadline,
            "registered {}, requested child {}, attached {}, committed {}",
            frames.len(),
            second.paths().contains(&"/child".into()),
            target.supervisor.documents().unwrap().len(),
            target
                .supervisor
                .documents()
                .unwrap()
                .iter()
                .filter(|d| !d.url.is_empty())
                .count()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let main = &frames
        .iter()
        .find(|f| f.url.ends_with("/comparison"))
        .unwrap()
        .target;
    let child = &frames
        .iter()
        .find(|f| f.url.ends_with("/child"))
        .unwrap()
        .target;
    assert_ne!(
        main, child,
        "cross-site comparison requires independent OOPIF"
    );
    let inventory = evaluate(&target,main,"({width:innerWidth,height:innerHeight,dpr:devicePixelRatio,zoom:visualViewport.scale,rows:document.querySelectorAll('tr').length,elements:document.querySelectorAll('*').length})",&cancel).await;
    assert_eq!(inventory["rows"], 105);
    let password = evaluate(
        &target,
        main,
        "document.querySelector('input[type=password]').getBoundingClientRect().toJSON()",
        &cancel,
    )
    .await;
    let capture = target.screenshot(&cancel).await.unwrap();
    let masked = image::load_from_memory(&capture.model).unwrap().to_rgba8();
    let interior = |coordinate: &str, axis: usize| {
        (password[coordinate].as_f64().unwrap() * capture.output_scale[axis]).round() as u32
    };
    let (left, right, top, bottom) = (
        interior("left", 0) + 1,
        interior("right", 0) - 1,
        interior("top", 1) + 1,
        interior("bottom", 1) - 1,
    );
    assert!(
        capture.sensitive_surface
            && right > left
            && bottom > top
            && right <= masked.width()
            && bottom <= masked.height()
    );
    for y in top..bottom {
        for x in left..right {
            assert_eq!(masked.get_pixel(x, y).0, [0, 0, 0, 255]);
        }
    }
    let product = command(
        &target.transport,
        &CdpTarget::Browser,
        Method::Version,
        json!({}),
        &cancel,
    )
    .await
    .unwrap()["product"]
        .clone();
    let mut samples = Vec::new();
    for i in 0..30 {
        let mut bytes = 0;
        for frame in [main, child] {
            bytes += evaluate(
                &target,
                frame,
                "new TextEncoder().encode(document.documentElement.outerHTML).byteLength",
                &cancel,
            )
            .await
            .as_u64()
            .unwrap();
        }
        let classic = async {
            let start = Instant::now();
            let result = evaluate(&target, main, collector, &cancel).await;
            let elapsed = start.elapsed().as_micros();
            assert!(result["count"].as_u64().unwrap() > 0);
            (elapsed, serde_json::to_vec_pretty(&result).unwrap().len())
        };
        let observed = async {
            let start = Instant::now();
            let observation = target.observe(1, None, &cancel).await.unwrap();
            let elapsed = start.elapsed().as_micros();
            for marker in [
                "closed shadow receipt",
                "Child receipt",
                "[REDACTED_PASSWORD]",
            ] {
                assert!(observation.text.contains(marker), "missing {marker}");
            }
            (elapsed, serde_json::to_vec(&observation).unwrap().len())
        };
        let (old, new) = if i % 2 == 0 {
            (classic.await, observed.await)
        } else {
            let next = observed.await;
            (classic.await, next)
        };
        samples.push(json!({"outerHtmlBytes":bytes,"classicMicros":old.0,"classicArtifactBytes":old.1,"rustMicros":new.0,"rustEnvelopeBytes":new.1}));
    }
    assert!(second.paths().contains(&"/child".into()));
    manager.close(&owner).await.unwrap();
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
    first.close().await;
    second.close().await;
    if let Some(file) = std::env::var_os("PEER_BROWSER_D8_SAMPLES") {
        let report = json!({"browser":product,"viewportAndPage":inventory,"samples":samples,"tokenEstimate":"ceil(bytes/4)","legacy":"Classic main-frame buildRolesSnapshotJs","candidate":"Rust engine, main + cross-site child"});
        std::fs::write(file, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
}

#[path = "actions.rs"]
mod actions;

#[tokio::test]
#[ignore = "real Chromium with a user-owned persistent profile"]
async fn named_profile_reopens_actual_origin_storage_only_for_its_creator() {
    use crate::named_profile::ProfileCatalog;
    let home = tempfile::tempdir().unwrap();
    let catalog = ProfileCatalog::new(home.path());
    let id = catalog
        .create("ws", "owner", "Research")
        .unwrap()
        .profile_id;
    let origin = fixture::Fixture::start("127.0.0.1", None).await.unwrap();
    let temp = home.path().join("project-runtime/browser-profiles");
    let manager = TargetManager::default();
    let cancel = CancellationToken::new();
    for conversation in ["first", "reopened"] {
        let owner = Owner {
            bot: "owner".into(),
            conversation: conversation.into(),
            target_key: "page".into(),
        };
        let target = manager
            .open_selected(
                &temp,
                owner.clone(),
                TargetKind::ManagedIsolated,
                Visibility::Headless,
                Some((&catalog, "ws", &id)),
                &cancel,
            )
            .await
            .unwrap();
        target
            .bind_admission(
                &owner,
                Arc::new(FixtureAccess {
                    owner: owner.clone(),
                    origins: [
                        ("127.0.0.1".into(), origin.port),
                        ("localhost".into(), origin.port),
                    ],
                }),
            )
            .unwrap();
        target
            .supervisor
            .navigate(&format!("{}/receipt", origin.origin), &cancel)
            .await
            .unwrap();
        let page = target
            .supervisor
            .documents()
            .unwrap()
            .into_iter()
            .find(|d| d.main)
            .unwrap()
            .target;
        if conversation == "first" {
            assert_eq!(
                evaluate(
                    &target,
                    &page,
                    "localStorage.setItem('fixture','owner-a'); localStorage.getItem('fixture')",
                    &cancel
                )
                .await,
                "owner-a"
            );
            let competing = Owner {
                conversation: "competing".into(),
                ..owner.clone()
            };
            assert!(matches!(
                manager
                    .open_selected(
                        &temp,
                        competing,
                        TargetKind::ManagedIsolated,
                        Visibility::Headless,
                        Some((&catalog, "ws", &id)),
                        &cancel
                    )
                    .await,
                Err(BrowserError::Busy)
            ));
        } else {
            assert_eq!(
                evaluate(&target, &page, "localStorage.getItem('fixture')", &cancel).await,
                "owner-a"
            );
        }
        manager.close(&owner).await.unwrap();
        let foreign = Owner {
            bot: "other".into(),
            conversation: "other-turn".into(),
            target_key: "page".into(),
        };
        assert!(matches!(
            manager
                .open_selected(
                    &temp,
                    foreign,
                    TargetKind::ManagedIsolated,
                    Visibility::Headless,
                    Some((&catalog, "ws", &id)),
                    &cancel
                )
                .await,
            Err(BrowserError::ProfileUnavailable)
        ));
    }
    catalog.delete("ws", "owner", &id, || Ok(())).unwrap();
    assert!(catalog.list("ws", "owner").unwrap().is_empty());
    assert_eq!(std::fs::read_dir(temp).unwrap().count(), 0);
    origin.close().await;
}
