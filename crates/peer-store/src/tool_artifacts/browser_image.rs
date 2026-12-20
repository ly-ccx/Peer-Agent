//! Frozen browser evidence. Raw images and derivatives have separate read purposes.
use super::*;
use image::{ImageFormat, ImageReader};
use std::io::Cursor;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SensitivityClass {
    D1,
    D2,
    D3,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageCapture {
    pub owner_bot_id: String,
    pub conversation_id: String,
    pub tool_call_id: String,
    pub grant_id: String,
    pub document_epoch: u64,
    pub logical_width: u32,
    pub logical_height: u32,
    pub dpr: f64,
    pub crop_scale_transform: [f64; 6],
    pub sensitivity_class: SensitivityClass,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageEvidence {
    pub capture: ImageCapture,
    pub physical_width: u32,
    pub physical_height: u32,
    pub actual_mime: String,
    pub model_width: u32,
    pub model_height: u32,
    pub raw: ToolArtifactRef,
    #[serde(default)]
    pub raw_digest_only: bool,
    pub model: Option<ToolArtifactRef>,
}

pub struct ImageAccess<'a> {
    pub owner_bot_id: &'a str,
    pub conversation_id: &'a str,
    pub tool_call_id: &'a str,
    /// Host-owned live Grant lookup, checked before and after reading bytes.
    pub grant_active: &'a dyn Fn(&str) -> bool,
}

fn dimensions(bytes: &[u8]) -> Result<(&'static str, u32, u32), Error> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Error::Corrupt)?;
    let format = reader.format().ok_or(Error::Invalid)?;
    let mime = match Some(format) {
        Some(ImageFormat::WebP) => "image/webp",
        Some(ImageFormat::Png) => "image/png",
        _ => return Err(Error::Invalid),
    };
    let (w, h) = reader.into_dimensions().map_err(|_| Error::Corrupt)?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 32_000_000 {
        return Err(Error::Limit);
    }
    let image = image::load_from_memory_with_format(bytes, format).map_err(|_| Error::Corrupt)?;
    if (image.width(), image.height()) != (w, h) {
        return Err(Error::Corrupt);
    }
    Ok((mime, w, h))
}

impl ToolArtifactStore {
    pub fn publish_browser_image(
        &self,
        capture: ImageCapture,
        raw: &[u8],
        masked: Option<&[u8]>,
        cancel: &impl Fn() -> bool,
    ) -> Result<ToolArtifactRef, Error> {
        if capture.owner_bot_id.is_empty()
            || capture.tool_call_id.is_empty()
            || capture.grant_id.is_empty()
            || capture.expires_at <= chrono::Utc::now().timestamp()
            || capture.logical_width == 0
            || capture.logical_height == 0
            || !capture.dpr.is_finite()
            || capture.dpr <= 0.0
            || !capture.crop_scale_transform.iter().all(|x| x.is_finite())
            || capture.sensitivity_class == SensitivityClass::D3 && masked.is_some()
        {
            return Err(Error::Invalid);
        }
        if raw.len() > 32 * 1024 * 1024 {
            return Err(Error::Limit);
        }
        let (raw_mime, physical_width, physical_height) = dimensions(raw)?;
        let put = |bytes: &[u8]| {
            self.publish(
                &capture.conversation_id,
                ToolArtifactFormat::Image,
                cancel,
                |out| out.write_all(bytes),
            )
        };
        let (model, mime, model_width, model_height) = if let Some(bytes) = masked {
            if bytes.len() > WINDOW {
                return Err(Error::Limit);
            }
            let (mime, w, h) = dimensions(bytes)?;
            if w.max(h) > 1280 {
                return Err(Error::Limit);
            }
            (Some(put(bytes)?), mime, w, h)
        } else {
            (None, raw_mime, 0, 0)
        };
        // D3 keeps the source digest for audit without persisting the original pixels.
        let raw_digest_only = capture.sensitivity_class == SensitivityClass::D3;
        let raw = if raw_digest_only {
            Self::describe(
                &capture.conversation_id,
                ToolArtifactFormat::Image,
                cancel,
                &mut |out| out.write_all(raw),
            )?
        } else {
            put(raw)?
        };
        let evidence = ImageEvidence {
            capture,
            raw_digest_only,
            physical_width,
            physical_height,
            actual_mime: mime.into(),
            model_width,
            model_height,
            raw,
            model,
        };
        self.publish(
            &evidence.capture.conversation_id,
            ToolArtifactFormat::ImageManifest,
            cancel,
            |out| serde_json::to_writer(out, &evidence).map_err(io::Error::other),
        )
    }

    pub fn check_transfer_header(
        &self,
        gate: &crate::vault_rules::browser::BrowserImageGate,
        workspace: &str,
        conversation: &str,
        call: &str,
    ) -> Result<crate::vault_rules::browser::TransferReceipt, Error> {
        let receipt = gate
            .transfer(workspace, conversation, call)
            .map_err(|_| Error::Invalid)?;
        let dir = storage::Directory::open(&self.home, conversation, false, &|| false)?;
        self.verify(&dir, conversation, &receipt.binding.artifact, &|| false)?;
        if let Some(ref frozen) = receipt.published {
            self.verify(&dir, conversation, frozen, &|| false)?;
        }
        Ok(receipt)
    }
    pub fn publish_browser_observation(
        &self,
        conversation: &str,
        text: &str,
        cancel: &impl Fn() -> bool,
    ) -> Result<ToolArtifactRef, Error> {
        self.publish(
            conversation,
            ToolArtifactFormat::BrowserObservation,
            cancel,
            |out| out.write_all(text.as_bytes()),
        )
    }

    /// Open and hash the whole frozen observation, returning only a bounded UTF-8 preview.
    pub fn browser_observation_summary(
        &self,
        binding: &crate::vault_rules::browser::ObservationReceipt,
        gate: &crate::vault_rules::browser::BrowserImageGate,
    ) -> Result<String, Error> {
        let bound = &binding.observation;
        if gate
            .observation(
                &bound.workspace_id,
                &bound.conversation_id,
                &bound.tool_call_id,
            )
            .ok()
            .as_ref()
            != Some(binding)
            || bound.artifact.format != ToolArtifactFormat::BrowserObservation
        {
            return Err(Error::Invalid);
        }
        let cancel = || false;
        let dir = storage::Directory::open(&self.home, &bound.conversation_id, false, &cancel)?;
        let header = self.verify(&dir, &bound.conversation_id, &bound.artifact, &cancel)?;
        let view = verified_window(&dir, &bound.artifact, header, (0, 4096), &cancel)?;
        let text = match std::str::from_utf8(&view.bytes) {
            Ok(s) => s,
            Err(e) if !view.complete && e.error_len().is_none() => {
                std::str::from_utf8(&view.bytes[..e.valid_up_to()]).map_err(|_| Error::Corrupt)?
            }
            Err(_) => return Err(Error::Corrupt),
        };
        Ok(text.to_owned())
    }

    /// Revalidate the immutable manifest plus both content digests. No pixel bytes
    /// leave this function. The caller holds the active Vault gate through projection.
    pub fn browser_image_header(
        &self,
        manifest: &ToolArtifactRef,
        access: &ImageAccess<'_>,
        cancel: &impl Fn() -> bool,
    ) -> Result<ImageEvidence, Error> {
        let (dir, evidence) = self.image_manifest(manifest, access, cancel)?;
        if evidence.raw.format != ToolArtifactFormat::Image || evidence.raw.bytes > 32 * 1024 * 1024
        {
            return Err(Error::Invalid);
        }
        if evidence.raw_digest_only {
            if evidence.capture.sensitivity_class != SensitivityClass::D3 {
                return Err(Error::Invalid);
            }
            evidence.raw.validate(access.conversation_id)?;
        } else {
            self.verify(&dir, access.conversation_id, &evidence.raw, cancel)?;
        }
        if let Some(model) = &evidence.model {
            if model.format != ToolArtifactFormat::Image
                || model.bytes > WINDOW as u64
                || evidence.capture.sensitivity_class == SensitivityClass::D3
            {
                return Err(Error::Invalid);
            }
            self.verify(&dir, access.conversation_id, model, cancel)?;
        }
        if !(access.grant_active)(&evidence.capture.grant_id) {
            return Err(Error::Invalid);
        }
        Ok(evidence)
    }

    fn image_manifest(
        &self,
        manifest: &ToolArtifactRef,
        access: &ImageAccess<'_>,
        cancel: &impl Fn() -> bool,
    ) -> Result<(storage::Directory, ImageEvidence), Error> {
        if manifest.format != ToolArtifactFormat::ImageManifest || manifest.bytes > 8192 {
            return Err(Error::Invalid);
        }
        let dir = storage::Directory::open(&self.home, access.conversation_id, false, cancel)?;
        let header = self.verify(&dir, access.conversation_id, manifest, cancel)?;
        let meta = verified_window(&dir, manifest, header, (0, 8192), cancel)?;
        let evidence: ImageEvidence =
            serde_json::from_slice(&meta.bytes).map_err(|_| Error::Invalid)?;
        let bound = &evidence.capture;
        let current = || {
            bound.conversation_id == access.conversation_id
                && bound.owner_bot_id == access.owner_bot_id
                && bound.tool_call_id == access.tool_call_id
                && bound.expires_at > chrono::Utc::now().timestamp()
                && (access.grant_active)(&bound.grant_id)
        };
        if !current() {
            return Err(Error::Invalid);
        }
        Ok((dir, evidence))
    }

    pub fn read_browser_pixels(
        &self,
        manifest: &ToolArtifactRef,
        access: &ImageAccess<'_>,
        cancel: &impl Fn() -> bool,
    ) -> Result<(ImageEvidence, Vec<u8>), Error> {
        let (dir, evidence) = self.image_manifest(manifest, access, cancel)?;
        if evidence.capture.sensitivity_class == SensitivityClass::D3 {
            return Err(Error::Invalid);
        }
        let img = evidence
            .model
            .as_ref()
            .filter(|r| r.format == ToolArtifactFormat::Image && r.bytes <= WINDOW as u64)
            .ok_or(Error::Invalid)?;
        let verified = self.verify(&dir, access.conversation_id, img, cancel)?;
        let view = verified_window(&dir, img, verified, (0, WINDOW), cancel)?;
        let (mime, w, h) = dimensions(&view.bytes)?;
        if !view.complete
            || (mime, w, h)
                != (
                    evidence.actual_mime.as_str(),
                    evidence.model_width,
                    evidence.model_height,
                )
            || w.max(h) > 1280
            || evidence.capture.expires_at <= chrono::Utc::now().timestamp()
            || !(access.grant_active)(&evidence.capture.grant_id)
        {
            return Err(Error::Corrupt);
        }
        Ok((evidence, view.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owner_and_live_grant_are_checked_on_each_read() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("conversations");
        std::fs::create_dir(&dir).unwrap();
        let conversation = uuid::Uuid::new_v4().to_string();
        std::fs::write(dir.join(format!("{conversation}.jsonl")), []).unwrap();
        let store = ToolArtifactStore::new(root.path());
        let rgb = image::RgbImage::from_pixel(6, 4, image::Rgb([13, 79, 147]));
        let mut encoded = Cursor::new(Vec::new());
        rgb.write_to(&mut encoded, ImageFormat::Png).unwrap();
        let pixels = encoded.into_inner();
        let capture = ImageCapture {
            owner_bot_id: "bot".into(),
            conversation_id: conversation.clone(),
            tool_call_id: "call".into(),
            grant_id: "grant".into(),
            document_epoch: 4,
            logical_width: 6,
            logical_height: 4,
            dpr: 1.,
            crop_scale_transform: [1., 0., 0., 1., 0., 0.],
            sensitivity_class: SensitivityClass::D2,
            expires_at: chrono::Utc::now().timestamp() + 300,
        };
        let cancel = || false;
        let header = store
            .publish_browser_image(capture.clone(), &pixels, Some(&pixels), &cancel)
            .unwrap();
        let active = std::cell::Cell::new(true);
        let grant = |id: &str| id == "grant" && active.get();
        let access = ImageAccess {
            owner_bot_id: "bot",
            conversation_id: &conversation,
            tool_call_id: "call",
            grant_active: &grant,
        };
        let (evidence, actual) = store
            .read_browser_pixels(&header, &access, &cancel)
            .unwrap();
        assert_eq!(image::load_from_memory(&actual).unwrap().to_rgb8(), rgb);
        assert_eq!(evidence.actual_mime, "image/png");
        assert!(
            store
                .read_window(&conversation, &evidence.raw, 0, 128, &cancel)
                .is_err()
        );
        assert!(
            store
                .read_browser_pixels(
                    &header,
                    &ImageAccess {
                        owner_bot_id: "other",
                        ..access
                    },
                    &cancel
                )
                .is_err()
        );
        active.set(false);
        assert!(
            store
                .read_browser_pixels(&header, &access, &cancel)
                .is_err()
        );
        let high = ImageCapture {
            sensitivity_class: SensitivityClass::D3,
            ..capture
        };
        assert!(
            store
                .publish_browser_image(high.clone(), &pixels, Some(&pixels), &cancel)
                .is_err()
        );
        let audit = store
            .publish_browser_image(high, &pixels, None, &cancel)
            .unwrap();
        active.set(true);
        assert!(store.read_browser_pixels(&audit, &access, &cancel).is_err());
    }
}
