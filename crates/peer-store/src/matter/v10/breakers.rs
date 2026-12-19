use super::*;
#[derive(Debug, Serialize, serde::Deserialize)]
pub struct ModelBreakerState {
    pub failures: i64,
    pub probe_at: Option<i64>,
    pub revision: i64,
}
#[derive(Debug, PartialEq)]
pub enum ModelBreakerDecision {
    Closed,
    Open,
    ProbeDue,
}
impl MatterKernelV10 {
    pub fn record_model_breaker_failure(
        &mut self,
        op: Operation,
        p: &str,
        c: &str,
        g: i64,
        deterministic: bool,
    ) -> Result<ModelBreakerState> {
        let receipt = self.write_tx(
            op,
            "breaker_failure",
            None,
            (p, c, g, deterministic),
            |db| {
                let probe = if deterministic {
                    None
                } else {
                    Some(op.fence.now.checked_add(60000).ok_or(Error::Invalid)?)
                };
                let state =
                    db.query_row("INSERT INTO model_breakers VALUES(?,?,?,?,1,?,1)
 ON CONFLICT(scope,provider_ref,cause_code,generation) DO UPDATE SET failures=failures+1,probe_at=NULL,revision=revision+1 RETURNING failures,probe_at,revision", params![op.fence.workspace, p, c, g, probe], |r| {
                        Ok(ModelBreakerState {
                            failures: r.get(0)?,
                            probe_at: r.get(1)?,
                            revision: r.get(2)?,
                        })
                    })?;
                Ok(serde_json::to_string(&state)?)
            },
        )?;
        Ok(serde_json::from_str(&receipt)?)
    }
    pub fn claim_model_breaker_probe(
        &mut self,
        op: Operation,
        p: &str,
        c: &str,
        g: i64,
    ) -> Result<bool> {
        Ok(self.write_tx(op, "probe", None, (p, c, g), |db| {
            Ok(db
                .execute("UPDATE model_breakers SET probe_at=NULL,revision=revision+1 WHERE scope=? AND provider_ref=? AND
            cause_code=? AND generation=? AND failures=1 AND probe_at<=?", params![op.fence.workspace, p, c, g, op.fence.now])?
                .to_string())
        })? == "1")
    }
    pub fn reset_model_breaker_on_success(
        &mut self,
        op: Operation,
        p: &str,
        c: &str,
        g: i64,
    ) -> Result<()> {
        self.write_tx(op, "breaker_reset", None, (p, c, g), |db| {
            db.execute("DELETE FROM model_breakers WHERE scope=? AND provider_ref=? AND cause_code=? AND generation=?", params![op.fence.workspace, p, c, g])?;
            Ok(String::new())
        })?;
        Ok(())
    }
    pub fn is_model_breaker_open(
        &self,
        w: &str,
        p: &str,
        c: &str,
        g: i64,
        now: i64,
    ) -> Result<ModelBreakerDecision> {
        use ModelBreakerDecision::*;
        Ok(
            match self
                .db
                .query_row("SELECT probe_at FROM model_breakers WHERE scope=? AND provider_ref=? AND cause_code=? AND generation=?", params![w, p, c, g], |r| r.get::<_, Option<i64>>(0))
                .optional()?
            {
                None => Closed,
                Some(Some(t)) if t <= now => ProbeDue,
                _ => Open,
            },
        )
    }
}
