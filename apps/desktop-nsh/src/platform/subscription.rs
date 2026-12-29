//! The settings host may only open a verified, still-pending sign-in page.
//! NSH's generic URL capability stays disabled, including for all canvas views.
use crate::state::subscription::VerifiedPage;

#[cfg(test)]
pub(crate) async fn open(page: VerifiedPage) -> bool {
    crate::state::subscription::fixture::handoff(page.target())
}

#[cfg(all(
    not(test),
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
pub(crate) async fn open(page: VerifiedPage) -> bool {
    use nsh_platform_macos::{
        objc2_app_kit::NSWorkspace,
        objc2_foundation::{NSString, NSURL},
    };
    let Some(url) = NSURL::URLWithString(&NSString::from_str(page.target())) else {
        return false;
    };
    NSWorkspace::sharedWorkspace().openURL(&url)
}

#[cfg(all(
    not(test),
    not(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))
))]
pub(crate) async fn open(page: VerifiedPage) -> bool {
    nsh_core::element::open_url(page.target().to_owned()).await
}
