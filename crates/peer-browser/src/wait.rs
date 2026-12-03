//! Bounded waits observe the admitted document without dispatching input.
use crate::{
    BrowserError, CancellationToken, managed::ManagedTarget, observation::world,
    supervisor::command, transport::Method,
};
use serde_json::json;
use std::time::Duration;
use tokio::time::Instant;
type Result<T> = std::result::Result<T, BrowserError>;

pub enum Condition<'a> {
    Text { value: &'a str, visible: bool },
    Selector { value: &'a str, visible: bool },
    NetworkIdle,
    NavigationComplete,
}
impl<'a> Condition<'a> {
    pub fn parse(mode: &str, text: Option<&'a str>, selector: Option<&'a str>) -> Result<Self> {
        let term = |s: Option<&'a str>| {
            s.filter(|v| !v.is_empty() && v.len() <= 512)
                .ok_or(BrowserError::Protocol)
        };
        match mode {
            "text_visible" | "text_absent" if selector.is_none() => Ok(Self::Text {
                value: term(text)?,
                visible: mode == "text_visible",
            }),
            "element_visible" | "element_hidden" if text.is_none() => Ok(Self::Selector {
                value: term(selector)?,
                visible: mode == "element_visible",
            }),
            "network_idle" if text.is_none() && selector.is_none() => Ok(Self::NetworkIdle),
            "navigation_complete" if text.is_none() && selector.is_none() => {
                Ok(Self::NavigationComplete)
            }
            _ => Err(BrowserError::Protocol),
        }
    }
}
impl ManagedTarget {
    pub async fn wait_for(
        &self,
        condition: Condition<'_>,
        frame: Option<&str>,
        generation: u64,
        limit: Duration,
        c: &CancellationToken,
    ) -> Result<()> {
        let start = Instant::now();
        let run = async {
            loop {
                let frames = self.frames(c).await?;
                let root = frames.first().ok_or(BrowserError::Disconnected)?;
                self.proxy.check_request(&root.url, "GET").await?;
                let matched = match condition {
                    Condition::NetworkIdle => self
                        .supervisor
                        .network_idle(start, Duration::from_millis(250))?,
                    Condition::NavigationComplete => self.supervisor.navigation_complete()?,
                    Condition::Text { value, visible } => {
                        let obs = self.observe(generation, frame, c).await?;
                        obs.archive.as_deref().unwrap_or(&obs.text).contains(value) == visible
                    }
                    Condition::Selector { value, visible } => {
                        let tag = frame
                            .unwrap_or("f0")
                            .strip_prefix('f')
                            .and_then(|s| s.parse::<usize>().ok())
                            .ok_or(BrowserError::Protocol)?;
                        let target = frames.get(tag).ok_or(BrowserError::StaleElementRef)?;
                        self.proxy.check_request(&target.url, "GET").await?;
                        let ctx = world(self, &target.target, &target.id, c).await?;
                        let expr = format!(
                            "(s=>{{const a=document.querySelectorAll(s);if(a.length>1)return null;if(!a.length)return false;const e=a[0],r=e.getBoundingClientRect();return e.checkVisibility({{opacityProperty:true,visibilityProperty:true}})&&r.width>0&&r.height>0&&r.right>0&&r.bottom>0&&r.x<innerWidth&&r.y<innerHeight;}})({})",
                            json!(value)
                        );
                        let r = command(
                            &self.transport,
                            &target.target,
                            Method::Evaluate,
                            json!({"expression":expr,"contextId":ctx,"returnByValue":true}),
                            c,
                        )
                        .await?;
                        r["result"]["value"]
                            .as_bool()
                            .ok_or(BrowserError::Protocol)?
                            == visible
                    }
                };
                if matched {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {biased;_=c.cancelled()=>Err(BrowserError::Cancelled),r=tokio::time::timeout(limit.min(Duration::from_secs(30)),run)=>r.map_err(|_|BrowserError::Timeout)?}
    }
}
