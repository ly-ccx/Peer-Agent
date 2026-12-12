//! The only WebView factory. No host actions are exposed to page messages.
use super::*;
use nsh_core::element::web_view_html;
use serde::Deserialize;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

static LIVE: AtomicBool = AtomicBool::new(false);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    kind: Kind,
}
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Ready,
    Toggle,
    Intact,
    PopupDenied,
    DownloadDenied,
    FetchDenied,
    ImageDenied,
}

fn parse(raw: &str) -> Option<Kind> {
    if raw.len() > 128 {
        return None;
    }
    serde_json::from_str::<Message>(raw).ok().map(|m| m.kind)
}

fn html(dark: bool) -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    let nonce = format!("{:032x}", u128::from_le_bytes(bytes));
    include_str!("dashboard.html")
        .replace("THEME", if dark { "dark" } else { "light" })
        .replace("CSP_NONCE", &nonce)
}
pub(super) fn dashboard(s: Session) -> View {
    if s.review.page.get_untracked() != "web"
        || s.review.usage.get_untracked()
        || std::env::args().any(|s| s == "--no-web")
        || LIVE.swap(true, Ordering::AcqRel)
    {
        println!("{}", json!({"webError":"webview not granted"}));
        return view().child(title("网页视图不可用"));
    }
    cleanup(|| {
        LIVE.store(false, Ordering::Release);
        println!("web unmounted");
    });
    view().flex_1().p_6().child(
        web_view_html(html(s.dark.get_untracked()), None)
            .incognito(true)
            .allow_navigation(Vec::<String>::new())
            .element_ref(&s.review.web)
            .on_load(|_: &nsh_core::element::WebNavigation| println!("{{\"webLoaded\":true}}"))
            .on_message(|v: &str| match parse(v) {
                Some(kind) => println!("{}", json!({"webMessage":format!("{kind:?}")})),
                None => println!("web message rejected"),
            })
            .on_error(|e: &str| println!("{}", json!({"webError":e})))
            .flex_1(),
    )
}

pub(super) fn probe(s: Session, cmd: &str) {
    let script=match cmd {
        "external"=>"location.href='https://example.com/'".to_owned(),
        #[cfg(not(target_os="macos"))]
        "local-file"=>"/* stage0 local navigation */".into(),
        #[cfg(target_os="macos")]
        "local-file"=>format!("location.href={}", json!(std::env::var("NSH_TEST_FILE").unwrap_or_default())),
        "verify-page"=>"if(document.title==='Peer local dashboard' && document.querySelectorAll('svg rect').length===14 && document.getElementById('metric').textContent==='对话回合')window.nsh.postMessage(JSON.stringify({kind:'intact'}))".into(),
        "web-attacks"=>include_str!("attacks.js").into(),
        _=>return,
    };
    s.review.web.inject_java_script(script);
}
#[test]
fn strict_schema_and_nonce() {
    for raw in [
        r#"{"kind":"ready","payload":"x"}"#,
        r#"{"kind":"eval"}"#,
        r#"{"kind":"ready","kind":"toggle"}"#,
        &"a".repeat(129),
    ] {
        assert!(parse(raw).is_none());
    }
    assert!(matches!(parse(r#"{"kind":"ready"}"#), Some(Kind::Ready)));
    let first = html(false);
    assert_ne!(first, html(false));
    let nonce = first
        .split("nonce-")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap();
    assert_eq!(nonce.len(), 32);
    assert_eq!(first.matches(nonce).count(), 4);
}
