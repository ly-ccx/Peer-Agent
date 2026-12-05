mod fixture;
use async_trait::async_trait;
use peer_browser::{
    BrowserError, CancellationToken, TargetKind,
    action::{Action, ActionTarget},
    egress::{EgressGrant, OriginAdmission},
    managed::{Owner, TargetManager, Visibility},
};
use peer_protocol::browser::BrowserOriginScope;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

struct LocalPreview {
    port: u16,
    owner: Owner,
}
#[async_trait]
impl OriginAdmission for LocalPreview {
    async fn check(
        &self,
        owner: &Owner,
        scope: &BrowserOriginScope,
        method: &str,
    ) -> Result<EgressGrant, BrowserError> {
        if *owner != self.owner
            || scope.scheme != "http"
            || scope.host != "127.0.0.1"
            || scope.port != self.port
            || method != "GET"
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
            expires: Instant::now() + Duration::from_secs(10),
        })
    }
}
#[tokio::test]
async fn receipt_fixture_reads_cookie_headers_split_across_tcp_writes() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let site = fixture::Fixture::start("127.0.0.1", None).await.unwrap();
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", site.port))
        .await
        .unwrap();
    stream
        .write_all(b"GET /receipt HTTP/1.1\r\nHost: localhost\r\n")
        .await
        .unwrap();
    // The fixture may not acknowledge a partial HTTP header.
    let mut byte = [0u8; 1];
    assert!(
        tokio::time::timeout(Duration::from_millis(40), stream.read(&mut byte))
            .await
            .is_err()
    );
    stream
        .write_all(b"Cookie: fixture=split-receipt\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.ends_with("<button>Receipt split-receipt</button>"));
    site.close().await;
}

#[tokio::test]
#[ignore = "requires an installed Chromium executable"]
async fn chrome_uses_authenticated_proxy_for_preview_and_rechecks_redirect() {
    let other = fixture::Fixture::start("localhost", None).await.unwrap();
    let first = fixture::Fixture::start("127.0.0.1", Some(format!("{}/private", other.origin)))
        .await
        .unwrap();
    let manager = TargetManager::default();
    let owner = Owner {
        bot: "fixture-bot".into(),
        conversation: "preview".into(),
        target_key: "tab".into(),
    };
    let cancel = CancellationToken::new();
    let root = tempfile::tempdir().unwrap();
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
    assert_eq!(
        target.supervisor.navigate(&first.origin, &cancel).await,
        Err(BrowserError::OriginDenied)
    );
    assert!(first.paths().is_empty());
    target
        .bind_admission(
            &owner,
            Arc::new(LocalPreview {
                port: first.port,
                owner: owner.clone(),
            }),
        )
        .unwrap();
    let admitted = target.supervisor.navigate(&first.origin, &cancel).await;
    let observation = target.observe(1, None, &cancel).await.unwrap();
    assert!(observation.untrusted);
    assert!(observation.text.contains("[REDACTED_PASSWORD]"));
    assert!(!observation.text.contains("fixture-password-2435"));
    let button = observation
        .text
        .lines()
        .find(|l| l.contains("button") && l.contains("Collect receipt"))
        .and_then(|l| l.split_whitespace().last())
        .filter(|l| l.starts_with("@e"))
        .unwrap();
    let reference = || ActionTarget {
        handle: button,
        revision: observation.snapshot_rev,
        grant_generation: 1,
    };
    target
        .act(reference(), Action::Hover, false, &cancel)
        .await
        .unwrap();
    target
        .act(reference(), Action::Click, false, &cancel)
        .await
        .unwrap();
    let next = target.observe(1, None, &cancel).await.unwrap();
    assert!(next.text.contains("StaticText \"1\""));
    assert_eq!(
        target.act(reference(), Action::Click, false, &cancel).await,
        Err(BrowserError::StaleElementRef)
    );
    use peer_browser::observation::ObservationFocus;
    let focus = |selector, region, offset, limit| ObservationFocus {
        frame: Some("f0"),
        selector,
        region,
        offset,
        limit,
        ..Default::default()
    };
    let field = target
        .observe_focused(1, focus(Some("#collect"), None, 0, None), &cancel)
        .await
        .unwrap();
    assert!(field.text.contains("Collect receipt") && !field.text.contains("Notes"));
    let outside = target
        .observe_focused(
            1,
            focus(None, Some([10000., 10000., 10., 10.]), 0, None),
            &cancel,
        )
        .await
        .unwrap();
    assert!(outside.text.is_empty());
    let page = target
        .observe_focused(1, focus(None, None, 0, Some(1)), &cancel)
        .await
        .unwrap();
    assert!(page.truncated && page.next_offset == Some(1));
    assert_eq!(page.text.lines().count(), 1);
    assert!(
        page.archive
            .as_ref()
            .unwrap()
            .contains("[REDACTED_PASSWORD]")
    );
    let rest = target
        .observe_focused(1, focus(None, None, 1, None), &cancel)
        .await
        .unwrap();
    assert!(rest.next_offset.is_none() && rest.truncated);
    assert_ne!(page.text.lines().next(), rest.text.lines().next());
    let redirect = target
        .supervisor
        .navigate(&format!("{}/redirect", first.origin), &cancel)
        .await;
    manager.close(&owner).await.unwrap();
    assert_eq!(admitted, Ok(()));
    assert!(
        first.paths().contains(&"/".to_owned()) && first.paths().contains(&"/redirect".to_owned())
    );
    assert_eq!(redirect, Err(BrowserError::OriginDenied));
    assert!(other.paths().is_empty());
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
    other.close().await;
    first.close().await;
}
