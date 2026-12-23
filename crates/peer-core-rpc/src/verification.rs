//! Bound concurrent signature walks even if a caller times out while a platform
//! verifier still owns a process. Its permit lives until the blocking work ends.
use std::time::Duration;
pub(crate) async fn bounded<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ()> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    tokio::time::timeout(Duration::from_secs(6), async {
        let permit = SLOTS.acquire().await.map_err(|_| ())?;
        tokio::task::spawn_blocking(move || {
            let _guard = permit;
            work()
        })
        .await
        .map_err(|_| ())
    })
    .await
    .map_err(|_| ())?
}
