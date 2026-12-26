//! Bounded bridge for synchronous host interfaces. The probe owns its
//! executor, so it cannot park a runtime worker waiting on that same driver.
//! No admission data, conversation or writer is captured by these jobs.
use crate::ProjectError;
use std::{future::Future, time::Duration};

static CAPACITY: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
const BUDGET: Duration = Duration::from_secs(30);

pub(crate) fn run<T: Send + 'static>(
    probe: impl Future<Output = T> + Send + 'static,
) -> Result<T, ProjectError> {
    let permit = CAPACITY
        .try_acquire()
        .map_err(|_| ProjectError::code("runtime_probe_busy"))?;
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("peer-capability-probe".into())
        .spawn(move || {
            let _permit = permit;
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                let result = rt.block_on(async { tokio::time::timeout(BUDGET, probe).await });
                let _ = send.send(result);
            }
        })
        .map_err(|_| ProjectError::code("runtime_probe_failed"))?;
    match recv.recv_timeout(BUDGET) {
        Ok(Ok(result)) => Ok(result),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(ProjectError::code("runtime_probe_failed"))
        }
        _ => Err(ProjectError::code("runtime_probe_timeout")),
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test(flavor = "current_thread")]
    async fn cold_probe_can_yield_inside_a_runtime_and_recover_after_panic() {
        assert_eq!(
            super::run(async {
                tokio::task::yield_now().await;
                42
            })
            .unwrap(),
            42
        );
        assert_eq!(
            super::run(async { panic!("probe fixture") })
                .unwrap_err()
                .code,
            "runtime_probe_failed"
        );
        assert_eq!(super::run(async { 7 }).unwrap(), 7);
    }
}
