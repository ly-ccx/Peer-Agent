//! Capture an owned viewport and produce a bounded, opaque-masked derivative.
use crate::{
    BrowserError, CancellationToken,
    managed::ManagedTarget,
    observation::{Frame, Viewport, index_layout, string_at, viewport, world},
    supervisor::command,
    transport::Method,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageFormat, Rgba};
use serde_json::json;
use std::io::Cursor;

type Result<T> = std::result::Result<T, BrowserError>;
pub struct Screenshot {
    pub raw: Vec<u8>,
    pub model: Vec<u8>,
    pub viewport: Viewport,
    pub epoch: u64,
    pub sensitive_surface: bool,
    pub output_scale: [f64; 2],
}
/// The desktop Goal ledger accepts PNG. Only its verified, masked model derivative
/// crosses this boundary, with the dimensions rechecked before decoding.
pub fn goal_preview_png(masked: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width.max(height) > 1280 || masked.len() > 256 * 1024 {
        return Err(BrowserError::Protocol);
    }
    let reader = image::ImageReader::with_format(Cursor::new(masked), ImageFormat::WebP);
    if reader
        .into_dimensions()
        .map_err(|_| BrowserError::Protocol)?
        != (width, height)
    {
        return Err(BrowserError::Protocol);
    }
    let image = image::load_from_memory_with_format(masked, ImageFormat::WebP)
        .map_err(|_| BrowserError::Protocol)?;
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|_| BrowserError::Protocol)?;
    Ok(png.into_inner())
}

#[derive(PartialEq)]
struct MaskPlan {
    masks: Vec<[f64; 4]>,
    width: f64,
    height: f64,
}
async fn mask_plan(
    target: &ManagedTarget,
    root: &Frame,
    v: Viewport,
    c: &CancellationToken,
) -> Result<MaskPlan> {
    let (metrics, mut dom) = tokio::try_join!(
        command(
            &target.transport,
            &root.target,
            Method::LayoutMetrics,
            json!({}),
            c
        ),
        command(
            &target.transport,
            &root.target,
            Method::Snapshot,
            json!({"computedStyles":["overflow-x","overflow-y","filter","-webkit-box-reflect","animation-name","transition-duration","text-shadow","box-shadow"]}),
            c
        )
    )?;
    let invalid = || BrowserError::SensitiveControl;
    let visual = &metrics["cssVisualViewport"];
    if visual["scale"].as_f64() != Some(1.) || v.zoom != 1. {
        return Err(invalid());
    }
    let strings = dom["strings"].take();
    let doc = dom["documents"]
        .as_array_mut()
        .and_then(|docs| {
            docs.iter_mut()
                .find(|d| string_at(&strings, &d["frameId"]) == Some(root.id.as_str()))
        })
        .ok_or_else(invalid)?;
    doc["_cssContentWidth"] = metrics["cssContentSize"]["width"].clone();
    doc["_cssScrollX"] = visual["pageX"].clone();
    doc["_cssScrollY"] = visual["pageY"].clone();
    let layout = index_layout(doc, &strings, v)?;
    let mut masks: Vec<_> = layout.values().filter_map(|n| n.mask).collect();
    masks.sort_by(|a, b| {
        a.iter()
            .zip(b)
            .find_map(|(a, b)| (a != b).then(|| a.total_cmp(b)))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    // A reflected or animated subtree cannot be redacted from a single box.
    for (j, style) in doc["layout"]["styles"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .enumerate()
    {
        let node = doc["layout"]["nodeIndex"][j].as_u64().ok_or_else(invalid)? as usize;
        if doc["nodes"]["nodeType"][node] == 9 && style.as_array().is_some_and(Vec::is_empty) {
            continue;
        }
        let cols = style
            .as_array()
            .filter(|v| v.len() == 8)
            .ok_or_else(invalid)?;
        for i in [2, 3, 4, 5, 6, 7] {
            let value = string_at(&strings, &cols[i]).ok_or_else(invalid)?;
            if !matches!(value, "" | "none" | "0s") {
                return Err(invalid());
            }
        }
    }
    Ok(MaskPlan {
        masks,
        width: v.width,
        height: v.height,
    })
}
fn encode(raw: Vec<u8>, plan: MaskPlan, v: Viewport, epoch: u64) -> Result<Screenshot> {
    let invalid = || BrowserError::SensitiveControl;
    let reader = image::ImageReader::with_format(Cursor::new(&raw), ImageFormat::Png);
    let (w, h) = reader.into_dimensions().map_err(|_| invalid())?;
    if w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > 16 * 1024 * 1024
        || (f64::from(w) - v.width * v.dpr).abs() > 1.
        || (f64::from(h) - v.height * v.dpr).abs() > 1.
    {
        return Err(invalid());
    }
    let mut rgba = image::load_from_memory_with_format(&raw, ImageFormat::Png)
        .map_err(|_| invalid())?
        .into_rgba8();
    let sx = f64::from(w) / plan.width;
    let sy = f64::from(h) / plan.height;
    let sensitive_surface = !plan.masks.is_empty();
    for [x, y, r, b] in plan.masks {
        if ![x, y, r, b].iter().all(|n| n.is_finite()) {
            return Err(invalid());
        }
        let left = ((x * sx).floor() - 2.).max(0.) as u32;
        let top = ((y * sy).floor() - 2.).max(0.) as u32;
        let right = ((r * sx).ceil() + 2.).min(w.into()) as u32;
        let bottom = ((b * sy).ceil() + 2.).min(h.into()) as u32;
        for row in top..bottom {
            for col in left..right {
                rgba.put_pixel(col, row, Rgba([0, 0, 0, 255]));
            }
        }
    }
    let mut img = DynamicImage::ImageRgba8(rgba);
    if w.max(h) > 1280 {
        img = img.thumbnail(1280, 1280);
    }
    loop {
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::WebP)
            .map_err(|_| invalid())?;
        if buf.position() <= 256 * 1024 {
            return Ok(Screenshot {
                raw,
                sensitive_surface,
                model: buf.into_inner(),
                viewport: v,
                epoch,
                output_scale: [
                    f64::from(img.width()) / v.width,
                    f64::from(img.height()) / v.height,
                ],
            });
        }
        if img.width().max(img.height()) <= 64 {
            return Err(invalid());
        }
        img = img.thumbnail((img.width() * 3 / 4).max(1), (img.height() * 3 / 4).max(1));
    }
}
impl ManagedTarget {
    pub async fn screenshot(&self, c: &CancellationToken) -> Result<Screenshot> {
        let epoch = self.supervisor.document_epoch()?;
        let frames = self.frames(c).await?;
        for frame in &frames {
            self.proxy.check_request(&frame.url, "GET").await?;
        }
        let main = self
            .supervisor
            .documents()?
            .into_iter()
            .find(|doc| doc.main)
            .ok_or(BrowserError::Disconnected)?;
        let root = frames
            .iter()
            .find(|f| f.root_frame && f.target == main.target)
            .ok_or(BrowserError::SensitiveControl)?;
        let context = world(self, &root.target, &root.id, c).await?;
        let v = viewport(self, &root.target, context, c).await?;
        let _gate = self.capture_gate.lock().await;
        // In this exclusively managed page, stop new script execution while taking
        // the layout and compositor observations. Opaque masks cover child surfaces.
        let result = async {
            command(
                &self.transport,
                &root.target,
                Method::ScriptDisabled,
                json!({"value":true}),
                c,
            )
            .await?;
            let before = mask_plan(self, root, v, c).await?;
            let reply = command(
                &self.transport,
                &root.target,
                Method::CaptureScreenshot,
                json!({"format":"png","fromSurface":true,"captureBeyondViewport":false}),
                c,
            )
            .await?;
            let after = mask_plan(self, root, v, c).await?;
            if before != after || self.supervisor.document_epoch()? != epoch {
                return Err(BrowserError::StaleElementRef);
            }
            self.proxy.check_request(&root.url, "GET").await?;
            let data = reply["data"]
                .as_str()
                .filter(|s| s.len() <= 32 * 1024 * 1024)
                .ok_or(BrowserError::Protocol)?;
            let raw = STANDARD.decode(data).map_err(|_| BrowserError::Protocol)?;
            tokio::task::spawn_blocking(move || encode(raw, before, v, epoch))
                .await
                .map_err(|_| BrowserError::Protocol)?
        }
        .await;
        command(
            &self.transport,
            &root.target,
            Method::ScriptDisabled,
            json!({"value":false}),
            &CancellationToken::new(),
        )
        .await?;
        result
    }
}

#[cfg(test)]
mod goal_preview_tests {
    use super::*;

    #[test]
    fn goal_png_preserves_verified_pixel_values_and_dimensions() {
        let image = image::RgbaImage::from_pixel(3, 2, Rgba([31, 61, 59, 255]));
        let mut masked = Cursor::new(Vec::new());
        image.write_to(&mut masked, ImageFormat::WebP).unwrap();
        let png = goal_preview_png(masked.get_ref(), 3, 2).unwrap();
        assert_eq!(
            image::load_from_memory_with_format(&png, ImageFormat::Png)
                .unwrap()
                .into_rgba8(),
            image
        );
        assert!(goal_preview_png(masked.get_ref(), 2, 3).is_err());
        assert!(goal_preview_png(&png, 3, 2).is_err());
    }
}
