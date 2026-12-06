//! Publish a new canonical generation before retiring the old coordination sources.
use super::{CoordinationError as Error, CoordinationSnapshot, CoordinationStore, Storage};
use peer_protocol::{CoordinationReducer, javascript_json_string};
use serde_json::{Value, json};
use std::{fs, io::Write};

const LIVE: &str = "coordination-v2";
const STAGED: &str = ".coordination-erase-staged";
const RETIRED: &str = ".coordination-erase-retired";

impl CoordinationStore {
    pub const ERASURE_INTENT: &str = "coordination-erase.json";

    pub fn pending_erasure(&self) -> Result<Option<Value>, Error> {
        let storage = Storage::new(&self.lease, None)?;
        storage.guard()?;
        let pending = storage.json(Self::ERASURE_INTENT)?;
        if pending.as_ref().is_some_and(|intent| {
            intent["schemaVersion"] != 1
                || intent["generation"]
                    .as_str()
                    .is_none_or(|id| uuid::Uuid::parse_str(id).is_err())
                || !intent["sessionIds"]
                    .as_array()
                    .is_some_and(|ids| !ids.is_empty() && ids.iter().all(Value::is_string))
        }) {
            return Err(Error::Corrupt);
        }
        Ok(pending)
    }

    /// The sanitizer receives the full canonical state, including facts omitted from the
    /// SQL projection. Staging and the durable intent contain only sanitized data and IDs.
    pub fn stage_erasure(
        &mut self,
        sessions: &[String],
        reducer: &impl CoordinationReducer,
        sanitize: impl FnOnce(&mut Value, &str),
    ) -> Result<(), Error> {
        if sessions.is_empty() || self.pending_erasure()?.is_some() {
            return Err(Error::Invalid);
        }
        if let Some(cache) = self.replay_cache.as_mut() {
            *cache.get_mut().unwrap_or_else(|error| error.into_inner()) = Default::default();
        }
        let raw = std::sync::Arc::unwrap_or_clone(self.read_inner(reducer, None, false, false)?);
        if !raw.physically_fenced
            || raw.state["revision"].as_u64() != Some(raw.durable_head_revision)
        {
            return Err(Error::HeadPending);
        }
        let storage = Storage::new(&self.lease, None)?;
        if storage.is_directory(RETIRED)? {
            return Err(Error::Changed);
        }
        remove_tree(&storage, STAGED)?;
        let generation = uuid::Uuid::new_v4().to_string();
        let revision = raw
            .durable_head_revision
            .checked_add(1)
            .ok_or(Error::Limit)?;
        let mut state = raw.state;
        sanitize(&mut state, &generation);
        state["revision"] = json!(revision);
        state["parentCoordination"]["erasureGeneration"] = json!(generation);
        reducer.validate_state(&state).map_err(Error::Reducer)?;
        let record = json!({"schemaVersion":1,"revision":revision,"kind":"coordination_erased_checkpoint","state":state});
        reducer
            .reduce(&json!({"revision":0}), &record)
            .map_err(Error::Reducer)?;
        let mut bytes = javascript_json_string(&record)
            .map_err(|_| Error::Limit)?
            .into_bytes();
        bytes.push(b'\n');
        if bytes.len() > 1024 * 1024 {
            return Err(Error::Limit);
        }
        peer_protocol::decode_json_bounded(
            &bytes,
            peer_protocol::JsonLimits {
                bytes: 1024 * 1024,
                nodes: 32_768,
                depth: 64,
                string_bytes: 1024 * 1024,
            },
        )
        .map_err(|_| Error::Limit)?;

        storage.mkdir_new(STAGED)?;
        let baseline = format!("{STAGED}/baseline.jsonl");
        let mut file =
            tempfile::NamedTempFile::new_in(storage.path(STAGED)?).map_err(|_| Error::Read)?;
        file.write_all(&bytes)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| Error::Read)?;
        storage.guard()?;
        file.persist_noclobber(storage.path(&baseline)?)
            .map_err(|_| Error::Read)?;
        let proof = storage.hash(&baseline)?;
        let floor = raw
            .minimum_writer_version
            .max(peer_protocol::PARENT_COORDINATION_WRITER_FLOOR);
        storage.publish(&format!("{STAGED}/manifest.json"), &json!({
            "schemaVersion":2,"minimumReaderVersion":floor,"minimumWriterVersion":floor,
            "legacyFile":"coordination.jsonl","frozenLegacyFile":"baseline.jsonl","legacyVersion":proof.version,"generation":generation
        }), &[None])?;
        storage.publish(&format!("{STAGED}/legacy-seal.json"), &json!({
            "schemaVersion":1,"generation":generation,"legacyVersion":proof.version,"sha256":proof.sha256,"bytes":proof.bytes
        }), &[None])?;
        storage.publish(&format!("{STAGED}/head.json"), &json!({
            "revision":revision,"hash":"","generation":generation,"erasureGeneration":generation,"legacyVersion":proof.version,"minimumWriterVersion":floor
        }), &[None])?;
        storage.publish(
            Self::ERASURE_INTENT,
            &json!({"schemaVersion":1,"generation":generation,"sessionIds":sessions}),
            &[None],
        )?;
        Ok(())
    }

    pub fn publish_erasure(
        &self,
        reducer: &impl CoordinationReducer,
    ) -> Result<CoordinationSnapshot, Error> {
        let intent = self.pending_erasure()?.ok_or(Error::Invalid)?;
        let storage = Storage::new(&self.lease, None)?;
        if storage.is_directory(STAGED)? {
            if storage.is_directory(LIVE)? {
                if storage.is_directory(RETIRED)? {
                    return Err(Error::Changed);
                }
                storage.rename(LIVE, RETIRED)?;
            }
            storage.rename(STAGED, LIVE)?;
        }
        let snapshot = self.read_inner(reducer, None, true, true)?;
        if intent["generation"] != snapshot.generation {
            return Err(Error::Changed);
        }
        remove_tree(&storage, RETIRED)?;
        Ok(std::sync::Arc::unwrap_or_clone(snapshot))
    }

    /// The owning host calls this only after its derivatives are clean and published.
    pub fn finish_erasure(&self, generation: &str) -> Result<(), Error> {
        let intent = self.pending_erasure()?.ok_or(Error::Invalid)?;
        let storage = Storage::new(&self.lease, None)?;
        if intent["generation"] != generation
            || storage.is_directory(RETIRED)?
            || storage.is_directory(STAGED)?
        {
            return Err(Error::Changed);
        }
        storage.guard()?;
        let path = storage.path(Self::ERASURE_INTENT)?;
        fs::remove_file(&path).map_err(|_| Error::Read)?;
        crate::platform::sync_dir(path.parent().ok_or(Error::Invalid)?).map_err(|_| Error::Read)
    }
}

fn remove_tree(storage: &Storage<'_>, name: &str) -> Result<(), Error> {
    if storage.is_directory(name)? {
        storage.guard()?;
        let path = storage.path(name)?;
        fs::remove_dir_all(&path).map_err(|_| Error::Read)?;
        crate::platform::sync_dir(path.parent().ok_or(Error::Invalid)?).map_err(|_| Error::Read)?;
    }
    Ok(())
}
