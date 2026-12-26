//! Direct candidates use only private steps of a bound foreground attempt.
//! The public review retains digests, never the tool transcript.
use super::*;

pub(in crate::matter) struct Observation {
    pub row: Value,
    pub output: Value,
    generation: i64,
    digest: String,
}

impl MatterService {
    pub(in crate::matter) fn bound_observations(
        &self,
        tx: &dyn ReviewSource,
        id: &str,
        refs: &[String],
    ) -> Result<Vec<Observation>> {
        let doc = tx.get(id)?;
        self.foreground_observations(
            tx,
            doc["workspaceId"].as_str().ok_or_else(invalid)?,
            Some(id),
            refs,
        )
    }

    pub fn foreground_evidence(
        &self,
        scope: &str,
        id: Option<&str>,
        refs: &[String],
    ) -> Result<Vec<Value>> {
        let facts = self
            .observe(
                scope,
                peer_store::matter::MatterQuery::foreground_evidence(id, refs),
            )?
            .ok_or_else(unknown_evidence)?;
        Ok(self
            .foreground_observations(&facts, scope, id, refs)?
            .into_iter()
            .map(|o| o.row)
            .collect())
    }

    fn foreground_observations(
        &self,
        tx: &dyn ReviewSource,
        scope: &str,
        id: Option<&str>,
        refs: &[String],
    ) -> Result<Vec<Observation>> {
        let mut indexed = BTreeMap::new();
        if refs.is_empty() {
            return Ok(vec![]);
        }

        for (logical, generation, digest, message) in tx
            .foreground_tool_steps(id, refs)
            .map_err(|_| unknown_evidence())?
        {
            let turn = message["turnId"].as_str().ok_or_else(unknown_evidence)?;
            for segment in message["segments"].as_array().into_iter().flatten() {
                let result = &segment["result"];
                if segment["type"] != "tool-call" || result["status"] != "success" {
                    continue;
                }
                let call = segment["toolCallId"]
                    .as_str()
                    .ok_or_else(unknown_evidence)?;
                let capability = result["capabilityId"]
                    .as_str()
                    .ok_or_else(unknown_evidence)?;
                if !crate::verifier::WORKER_CAPABILITY_CEILING.contains(&capability)
                    && !capability.starts_with("local.mcp.")
                    && !capability.starts_with("local.skill.")
                {
                    continue;
                }
                if result["evidence"]["hostPlanId"].is_string()
                    || message["nativeGoalPlanId"].is_string()
                {
                    continue;
                }
                let mut grants = message["permissionGrants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|g| g["toolCallId"] == call);
                let grant = grants.next().ok_or_else(unknown_evidence)?;
                if grants.next().is_some()
                    || grant["granted"] != true
                    || !grant["grantId"].is_string()
                    || result["evidence"]["permissionGrantId"] != grant["grantId"]
                {
                    return Err(unknown_evidence());
                }
                let report = peer_store::HostToolEvidence {
                    conversation_id: &logical,
                    plan_id: None,
                    stream_id: Some(turn),
                    tool_name: segment["tool"].as_str().ok_or_else(unknown_evidence)?,
                    capability_id: capability,
                    tool_call_id: call,
                    grant,
                    result,
                };
                for mut row in report
                    .project(&self.home, None)
                    .map_err(|_| unknown_evidence())?
                {
                    let Some(reference) = positive_result_ref(&row, &message).map(str::to_owned)
                    else {
                        continue;
                    };
                    if !refs.contains(&reference) || reference.starts_with("tool-attempt://") {
                        continue;
                    }
                    if !self.project_browser_row(
                        &mut row,
                        &json!({"workspaceId":scope,"matterId":id,"turnId":turn}),
                    ) {
                        return Err(unknown_evidence());
                    }
                    if indexed
                        .insert(
                            reference,
                            Observation {
                                row,
                                output: result["output"].clone(),
                                generation,
                                digest: digest.clone(),
                            },
                        )
                        .is_some()
                    {
                        return Err(unknown_evidence());
                    }
                }
            }
        }
        if id.is_none() {
            return Ok(indexed.into_values().collect());
        }
        refs.iter()
            .map(|r| indexed.remove(r).ok_or_else(unknown_evidence))
            .collect()
    }

    pub(super) fn direct_candidate(
        &self,
        tx: &dyn ReviewSource,
        doc: &Value,
        refs: &[String],
    ) -> Result<CandidateFacts> {
        let id = matter_id(doc)?;
        tx.require_never_dispatched(id)
            .map_err(|_| unknown_evidence())?;
        let observations = self.bound_observations(tx, id, refs)?;
        let generation = observations
            .first()
            .ok_or_else(unknown_evidence)?
            .generation;
        let digest = crate::sha256_json(&json!(
            observations
                .iter()
                .map(|o| json!([
                    o.row["conversationId"],
                    o.row["streamId"],
                    o.row["evidenceRef"],
                    o.digest
                ]))
                .collect::<Vec<_>>()
        ));
        let version = json!({"kind":"direct","matterId":id,"briefRevision":doc["briefRevision"],
            "reopenEpoch":doc["deliveryHistory"].as_array().map_or(0,Vec::len),"generation":generation,"evidenceDigest":digest});
        Ok(CandidateFacts {
            version,
            plan: None,
            run: Value::Null,
            rows: observations.into_iter().map(|o| o.row).collect(),
        })
    }
}
