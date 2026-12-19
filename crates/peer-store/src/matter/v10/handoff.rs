//! A handoff may abandon only the exact ordinary submissions seen in preview.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoffQueue {
    pub revision: i64,
    pub generation: i64,
    pub discardable: Vec<(String, i64)>,
    pub blockers: Vec<&'static str>,
}

pub(super) fn inspect(db: &Connection, l: &str, head: &ForegroundHead) -> Result<HandoffQueue> {
    let mut snapshot = HandoffQueue {
        revision: head.revision,
        generation: head.generation,
        discardable: vec![],
        blockers: vec![],
    };
    let mut q=db.prepare("SELECT a.attempt_id,a.version,
      CASE WHEN a.state='effect_unknown' THEN 'unknown_outcome'
      WHEN a.state<>'queued' THEN 'active_run'
      WHEN a.parent_attempt_id IS NOT NULL THEN 'retry_input'
      WHEN i.original_attempt_id IS NOT a.attempt_id OR i.generation IS NOT ?2
       OR o.entity_kind IS NOT 'input' OR o.purpose IS NOT 'input'
       OR a.lease_generation<>0 OR a.lease_owner IS NOT NULL OR a.timeline_message_id IS NOT NULL
       OR a.model_turn_id IS NOT NULL THEN 'unknown_outcome'
      WHEN json_type(o.payload_json,'$.matterId') IS NOT NULL THEN 'matter_input'
      WHEN json_extract(o.payload_json,'$.questionId') IS NOT NULL
       OR json_extract(o.payload_json,'$.message.answerTo') IS NOT NULL
       OR json_extract(o.payload_json,'$.answerTo') IS NOT NULL
       OR EXISTS(SELECT 1 FROM foreground_answers f WHERE f.logical_conversation_id=?1 AND f.input_id=a.input_id)
       THEN 'question_answer' END, o.payload_json,o.payload_digest
      FROM turn_attempts a LEFT JOIN input_admissions i USING(logical_conversation_id,input_id)
      LEFT JOIN timeline_outbox o ON o.target_logical_conversation_id=?1 AND o.deterministic_message_id=a.input_ref AND i.input_ref=a.input_ref
      WHERE a.logical_conversation_id=?1 AND a.state IN ('queued','preparing','running','parked','suspended','waiting_children','effect_unknown')
      ORDER BY a.attempt_id")?;
    let mut rows = q.query(params![l, head.generation])?;
    while let Some(r) = rows.next()? {
        let blocker = match r.get::<_, Option<String>>(2)?.as_deref() {
            None => {
                let raw: String = r.get(3)?;
                if hash(raw.as_bytes()) != r.get::<_, String>(4)? {
                    return Err(Error::Corrupt);
                }
                snapshot.discardable.push((r.get(0)?, r.get(1)?));
                continue;
            }
            Some("active_run") => "active_run",
            Some("retry_input") => "retry_input",
            Some("matter_input") => "matter_input",
            Some("question_answer") => "question_answer",
            _ => "unknown_outcome",
        };
        if !snapshot.blockers.contains(&blocker) {
            snapshot.blockers.push(blocker)
        }
    }
    Ok(snapshot)
}

impl MatterKernelV10 {
    pub fn handoff_queue(&self, w: &str, bot: &str, l: &str) -> Result<HandoffQueue> {
        let tx = self.db.unchecked_transaction()?;
        let head = foreground::head(&tx, w, bot, l)?;
        inspect(&tx, l, &head)
    }
}
