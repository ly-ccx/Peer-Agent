use super::*;

impl NativeProjectHost {
    /// Preempt any in-flight background `wake` turn for `workspace_id` so fresh user input
    /// takes priority immediately without emitting a user-stopped card or advancing inbox cursor.
    /// Independent `matter_id` candidate reviews run off the workspace serial slot and are not
    /// preempted by main-chat input.
    pub fn preempt_active_wake(&self, workspace_id: &str) -> bool {
        let Ok(guard) = self.active_wakes.lock() else {
            return false;
        };
        let Some(entry) = guard.get(workspace_id) else {
            return false;
        };
        entry.preempted.store(true, Ordering::SeqCst);
        entry.cancel.cancel();
        true
    }

    pub fn active_candidate_review_count(&self, workspace_id: &str) -> usize {
        self.active_candidate_reviews
            .lock()
            .map(|active| active.keys().filter(|(ws, _)| ws == workspace_id).count())
            .unwrap_or(0)
    }

    pub fn active_candidate_review_workspaces(&self) -> Vec<String> {
        self.active_candidate_reviews
            .lock()
            .map(|active| {
                active
                    .keys()
                    .map(|(ws, _)| ws.clone())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn is_candidate_review_active(&self, workspace_id: &str, matter_id: &str) -> bool {
        self.active_candidate_reviews.lock().is_ok_and(|active| {
            active.contains_key(&(workspace_id.to_owned(), matter_id.to_owned()))
        })
    }

    /// Preempt an active concurrent candidate review for `(workspace_id, matter_id)`.
    /// Returns `true` only on the first preemption transition (`false -> true`) so callers
    /// avoid spinning while the previous candidate review unwinds.
    pub fn preempt_candidate_review(&self, workspace_id: &str, matter_id: &str) -> bool {
        let Ok(guard) = self.active_candidate_reviews.lock() else {
            return false;
        };
        let Some(entry) = guard.get(&(workspace_id.to_owned(), matter_id.to_owned())) else {
            return false;
        };
        let newly_preempted = !entry.preempted.swap(true, Ordering::SeqCst);
        entry.cancel.cancel();
        newly_preempted
    }

    /// Preempt only those active concurrent candidate reviews in `workspace_id` whose own
    /// `matter_id` currently has pending user input. Main-chat inputs and unrelated Matters
    /// are left untouched.
    pub fn preempt_candidate_reviews_for_pending_inputs(&self, workspace_id: &str) -> usize {
        let active_matters: Vec<String> = self
            .active_candidate_reviews
            .lock()
            .map(|active| {
                active
                    .keys()
                    .filter(|(ws, _)| ws == workspace_id)
                    .map(|(_, matter_id)| matter_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        if active_matters.is_empty() {
            return 0;
        }
        active_matters
            .iter()
            .filter(|id| {
                self.has_pending_input_for_matter(workspace_id, id)
                    && self.preempt_candidate_review(workspace_id, id)
            })
            .count()
    }

    pub fn has_pending_input_for_matter(&self, workspace_id: &str, matter_id: &str) -> bool {
        self.profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|p| foreground::Foreground::open(self, &p).ok())
            .is_some_and(|fg| {
                fg.kernel
                    .pending_foreground_count(workspace_id, &fg.bot, &fg.logical, Some(matter_id))
                    .is_ok_and(|n| n > 0)
            })
    }

    /// Cancel one specific active concurrent candidate review (for explicit user stop)
    /// without marking it as user-input preemption or affecting other turns.
    pub fn cancel_candidate_review(&self, workspace_id: &str, matter_id: &str) -> bool {
        let Ok(guard) = self.active_candidate_reviews.lock() else {
            return false;
        };
        let Some(entry) = guard.get(&(workspace_id.to_owned(), matter_id.to_owned())) else {
            return false;
        };
        entry.cancel.cancel();
        true
    }

    pub fn cancel_candidate_reviews(&self, workspace_id: Option<&str>) {
        if let Ok(guard) = self.active_candidate_reviews.lock() {
            for ((ws, _), entry) in guard.iter() {
                if workspace_id.is_none_or(|scope| ws == scope) {
                    entry.cancel.cancel();
                }
            }
        }
    }

    pub fn scoped_turn_id(&self, ws: &str, matter: &str) -> Option<String> {
        self.active_candidate_reviews
            .lock()
            .ok()?
            .get(&(ws.into(), matter.into()))
            .map(|entry| entry.turn_id.clone())
    }
    pub fn cancel_scoped_turn(&self, ws: &str, turn: &str) -> bool {
        let Ok(active) = self.active_candidate_reviews.lock() else {
            return false;
        };
        let Some(entry) = active.iter().find_map(|((workspace, _), entry)| {
            (workspace == ws && entry.turn_id == turn).then_some(entry)
        }) else {
            return false;
        };
        entry.cancel.cancel();
        true
    }
    pub fn try_claim_candidate_review(
        &self,
        workspace_id: &str,
        matter_id: &str,
        parent_cancel: &CancellationToken,
    ) -> Option<CandidateReviewPermit> {
        if parent_cancel.is_cancelled() {
            return None;
        }
        let mut active = self.active_candidate_reviews.lock().ok()?;
        let key = (workspace_id.to_owned(), matter_id.to_owned());
        if active.contains_key(&key) {
            return None;
        }
        let current = active.keys().filter(|(ws, _)| ws == workspace_id).count();
        if current >= MAX_CONCURRENT_CANDIDATE_REVIEWS {
            return None;
        }
        let cancel = parent_cancel.child_token();
        let preempted = Arc::new(AtomicBool::new(false));
        let turn_id = uuid::Uuid::new_v4().to_string();
        active.insert(
            key,
            ActiveWakeEntry {
                turn_id: turn_id.clone(),
                cancel: cancel.clone(),
                preempted: Arc::clone(&preempted),
            },
        );
        Some(CandidateReviewPermit {
            turn_id,
            active: Arc::clone(&self.active_candidate_reviews),
            workspace_id: workspace_id.to_owned(),
            matter_id: matter_id.to_owned(),
            cancel,
            preempted,
        })
    }
}
