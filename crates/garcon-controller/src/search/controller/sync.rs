use garcon_ledger::store::LedgerKeyError;

use super::*;

const LEDGER_FENCED_VIEW: &str = "ledger-fenced";
const LEDGER_UNADOPTED_VIEW: &str = "ledger-unadopted";

impl TranscriptSearchController {
    pub(super) fn capture_chat_key(&self, chat_id: &str) -> Result<LedgerKey, LedgerKeyError> {
        self.deps.store.capture_chat_key(chat_id)
    }

    pub(super) fn key_is_current(&self, chat_id: &str, key: &LedgerKey) -> bool {
        (self.deps.has_chat)(chat_id)
            && self
                .deps
                .store
                .capture_chat_key(chat_id)
                .is_ok_and(|current| current == *key)
    }

    pub(crate) fn catalog_may_have_changed(&self, chat_id: &str) {
        let Ok(key) = self.capture_chat_key(chat_id) else {
            return;
        };
        {
            let mut state = self.state.borrow_mut();
            state.admissions.adoption_failed.remove(chat_id);
            if !matches!(state.admission, Admission::Enabled(_))
                || state.admissions.adopting.contains(chat_id)
            {
                return;
            }
        }
        self.note_catalog_total();
        self.schedule(
            chat_id,
            "catalog-refresh",
            move |controller, id| async move { controller.sync_catalog_chat(&id, &key).await },
        );
    }

    pub(in crate::search) fn schedule_source_available(self: &Rc<Self>, chat_id: String) {
        let Ok(key) = self.capture_chat_key(&chat_id) else {
            return;
        };
        let index = self.clone();
        self.tasks
            .spawn_local(async move { index.source_available(&chat_id, &key).await });
    }

    pub(super) async fn source_available(&self, chat_id: &str, key: &LedgerKey) {
        let resync = self.state.borrow().resync_tail.clone();
        if let Some(resync) = resync {
            resync.wait().await;
        }
        let tail = self.state.borrow().chat_tails.get(chat_id).cloned();
        if let Some(tail) = tail {
            tail.wait().await;
        }
        if self.key_is_current(chat_id, key)
            && self
                .state
                .borrow()
                .admissions
                .adoption_failed
                .contains_key(chat_id)
        {
            self.catalog_may_have_changed(chat_id);
        }
    }

    pub(crate) fn delete_chat(&self, chat_id: &str) {
        self.forget_chat(chat_id);
        if !self.enabled() {
            return;
        }
        self.note_catalog_total();
        self.schedule(chat_id, "delete", |controller, id| async move {
            controller.deps.service.delete_chat(id).await?;
            Ok(())
        });
    }

    fn note_catalog_total(&self) {
        if let Err(error) = self
            .deps
            .service
            .set_catalog_chat_total((self.deps.list_chat_ids)().len() as u64)
        {
            self.warn_catalog_failure("catalog-total", &error);
        }
    }

    pub(super) fn track_resync(&self) -> Option<Tail> {
        let signal = self.enabled_token()?;
        let controller = self.weak.upgrade()?;
        let (tail, done) = Tail::new();
        let previous = self.state.borrow_mut().resync_tail.replace(tail.clone());
        self.tasks.spawn_local(async move {
            if let Some(previous) = previous {
                previous.wait().await;
            }
            if let Err(error) = controller.resync_all(signal).await {
                controller.warn_catalog_failure("synchronization", error.as_ref());
            }
            drop(done);
        });
        Some(tail)
    }

    async fn catalog_snapshot(
        &self,
        chat_id: &str,
        key: &LedgerKey,
        operation: &str,
    ) -> ExecutorResult<Option<TranscriptWatermark>> {
        let result = self.read_catalog_snapshot(chat_id, key).await;
        if !self.key_is_current(chat_id, key) {
            return Ok(None);
        }
        match result {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => {
                if error.is::<ProbeFailure>() {
                    self.warn_index_failure(chat_id, operation, error.as_ref());
                    return Ok(None);
                }
                {
                    let state = &mut self.state.borrow_mut().admissions;
                    state.adopting.remove(chat_id);
                    state.indexed.remove(chat_id);
                    state.snapshots.remove(chat_id);
                }
                if is_abort(error.as_ref()) && !self.enabled() {
                    return Err(error);
                }
                if !(self.deps.has_chat)(chat_id) {
                    self.forget_chat(chat_id);
                    return Ok(None);
                }
                let code = search_failure_code(error.as_ref());
                let view = if fenced(error.as_ref()) {
                    let state = &mut self.state.borrow_mut().admissions;
                    state.fenced.insert(chat_id.into(), code.clone());
                    state.adoption_failed.remove(chat_id);
                    LEDGER_FENCED_VIEW
                } else {
                    let state = &mut self.state.borrow_mut().admissions;
                    state.fenced.remove(chat_id);
                    state.adoption_failed.insert(chat_id.into(), code.clone());
                    LEDGER_UNADOPTED_VIEW
                };
                if let Err(mark) = self
                    .deps
                    .service
                    .mark_chat_unavailable(chat_id.into(), view.into(), code)
                    .await
                {
                    self.warn_index_failure(chat_id, operation, &mark);
                }
                self.warn_index_failure(chat_id, operation, error.as_ref());
                Ok(None)
            }
        }
    }

    async fn read_catalog_snapshot(
        &self,
        chat_id: &str,
        key: &LedgerKey,
    ) -> ExecutorResult<Option<TranscriptWatermark>> {
        let Some(signal) = self.enabled_token() else {
            return Ok(None);
        };
        let view = self
            .pace("ledger open", async {
                let Some(_pin) = self.deps.store.probe_existing_pinned(key).await? else {
                    return Ok(None);
                };
                Ok::<_, Box<dyn Error>>(self.deps.store.existing_current_view(chat_id)?)
            })
            .await?;
        if !self.key_is_current(chat_id, key) {
            return Ok(None);
        }
        let view = match view {
            Some(view) => view,
            None => {
                if signal.is_cancelled() {
                    return Ok(None);
                }
                self.state
                    .borrow_mut()
                    .admissions
                    .adopting
                    .insert(chat_id.into());
                let adopted = self
                    .pace("adoption", async {
                        if !self.key_is_current(chat_id, key) || signal.is_cancelled() {
                            return Ok(None);
                        }
                        self.deps.adoption.ensure(key, &signal).await.map(Some)
                    })
                    .await;
                if !self.key_is_current(chat_id, key) {
                    return Ok(None);
                }
                self.state.borrow_mut().admissions.adopting.remove(chat_id);
                let Some(view) = adopted? else {
                    return Ok(None);
                };
                view
            }
        };
        let watermark = self
            .pace("watermark", async {
                let _pin = self
                    .deps
                    .store
                    .probe_existing_pinned(key)
                    .await?
                    .ok_or("SEARCH_VIEW_MISMATCH")?;
                if !self.key_is_current(chat_id, key) {
                    return Err("SEARCH_VIEW_MISMATCH".into());
                }
                let watermark = self.deps.store.high_watermark(chat_id)?;
                if watermark.view_id != view.view_id {
                    return Err("SEARCH_VIEW_MISMATCH".into());
                }
                self.set_snapshot(chat_id, Some(watermark.clone()));
                Ok::<_, Box<dyn Error>>(watermark)
            })
            .await?;
        if !self.key_is_current(chat_id, key) {
            return Ok(None);
        }
        Ok(Some(watermark))
    }

    async fn resync_all(self: &Rc<Self>, signal: CancellationToken) -> ExecutorResult<()> {
        let started = Instant::now();
        let scan = tokio::select! { biased;
            () = signal.cancelled() => return Ok(()),
            result = self.deps.service.scan_chat_states() => result,
        };
        let (states, index) = match scan {
            Ok(states) => states,
            Err(error) => {
                self.deps
                    .service
                    .record_resync_failure(&resync_failure_code(&error));
                return Err(error.into());
            }
        };
        let current_scan = {
            let signal = signal.clone();
            let service = Rc::downgrade(&self.deps.service);
            move || {
                !signal.is_cancelled()
                    && service
                        .upgrade()
                        .is_some_and(|service| index.current(&service))
            }
        };
        if !current_scan() {
            return Ok(());
        }
        let by_id: HashMap<_, _> = states
            .iter()
            .map(|state| (state.chat_id.as_str(), state))
            .collect();
        let mut registry = HashSet::new();
        let chat_ids: Vec<_> = (self.deps.list_chat_ids)()
            .into_iter()
            .filter(|id| registry.insert(id.clone()))
            .map(|id| {
                let key = self.capture_chat_key(&id);
                (id, key)
            })
            .collect();
        let scope = self.deps.service.begin_resync(chat_ids.len() as u64)?;
        let (mut current, mut jobs, mut deletions, mut failures) = (0, 0, 0, 0);
        let result = async {
            for (chat_id, key) in chat_ids.iter() {
                if !current_scan() {
                    return Ok(false);
                }
                let Ok(key) = key else {
                    failures += 1;
                    scope.chat_settled()?;
                    continue;
                };
                let snapshot = self.catalog_snapshot(chat_id, key, "resync").await;
                if !current_scan() {
                    return Ok(false);
                }
                if let Ok(Some(snapshot)) = &snapshot
                    && self.key_is_current(chat_id, key)
                {
                    if let Some(state) = by_id.get(chat_id.as_str())
                        && state.status == SearchChatStatus::Indexed
                        && state.transcript_view_id == snapshot.view_id.as_str()
                        && state.indexed_through >= snapshot.ordinal
                    {
                        self.state.borrow_mut().admissions.indexed.insert(
                            chat_id.clone(),
                            TranscriptWatermark {
                                view_id: snapshot.view_id.clone(),
                                ordinal: state.indexed_through,
                            },
                        );
                        current += 1;
                    } else {
                        jobs += 1;
                        let key = key.clone();
                        let admitted = current_scan.clone();
                        let run =
                            self.schedule(chat_id, "resync", move |controller, id| async move {
                                if !admitted() {
                                    return Ok(());
                                }
                                controller.sync_current_chat(&id, &key).await
                            });
                        if let Some(run) = run {
                            run.wait().await;
                            if !current_scan() {
                                return Ok(false);
                            }
                        }
                    }
                } else {
                    failures += 1;
                }
                scope.chat_settled()?;
                snapshot?;
            }
            for state in &states {
                if !current_scan() {
                    return Ok(false);
                }
                let id = &state.chat_id;
                if registry.contains(id) || (self.deps.has_chat)(id) {
                    continue;
                }
                {
                    let admissions = &mut self.state.borrow_mut().admissions;
                    admissions.snapshots.remove(id);
                    admissions.fenced.remove(id);
                }
                deletions += 1;
                let admitted = current_scan.clone();
                let run = self.schedule(id, "prune", move |controller, id| async move {
                    if admitted() && !(controller.deps.has_chat)(&id) {
                        let has_chat = controller.deps.has_chat.clone();
                        controller
                            .deps
                            .service
                            .prune_chat(id, Rc::new(move |id| admitted() && !has_chat(id)))
                            .await?;
                    }
                    Ok(())
                });
                if let Some(run) = run {
                    run.wait().await;
                }
            }
            if !current_scan() {
                return Ok(false);
            }
            scope.complete()?;
            Ok::<_, Box<dyn Error>>(true)
        }
        .await;
        match result {
            Err(error) => {
                scope.fail(&resync_failure_code(error.as_ref()));
                Err(error)
            }
            Ok(false) => {
                if !signal.is_cancelled() && self.enabled_token().as_ref() == Some(&signal) {
                    scope.fail(&resync_failure_code(&SearchServiceError::Unavailable));
                }
                Ok(())
            }
            Ok(true) => {
                self.deps.logger.info(
                    "Transcript search resync complete",
                    Some(&fields(
                        "SEARCH_RESYNC_COMPLETE",
                        [
                            ("chats", json!(chat_ids.len())),
                            ("current", json!(current)),
                            ("jobs", json!(jobs)),
                            ("deletions", json!(deletions)),
                            ("failures", json!(failures)),
                            ("wallMs", json!(elapsed_ms(started))),
                        ],
                    )),
                );
                Ok(())
            }
        }
    }

    async fn sync_catalog_chat(&self, chat_id: &str, key: &LedgerKey) -> ExecutorResult<()> {
        if !self.enabled() || (!self.key_is_current(chat_id, key)) {
            return Ok(());
        }
        if !(self.deps.has_chat)(chat_id) {
            self.forget_chat(chat_id);
            self.deps.service.delete_chat(chat_id.into()).await?;
            return Ok(());
        }
        if let Some(snapshot) = self
            .catalog_snapshot(chat_id, key, "catalog-refresh")
            .await?
        {
            let current = self
                .state
                .borrow()
                .admissions
                .indexed
                .get(chat_id)
                .is_some_and(|cached| {
                    cached.view_id == snapshot.view_id && cached.ordinal >= snapshot.ordinal
                });
            if !current {
                self.sync_current_chat(chat_id, key).await?;
            }
        }
        Ok(())
    }

    async fn sync_current_chat(&self, chat_id: &str, key: &LedgerKey) -> ExecutorResult<()> {
        let snapshot = async {
            let Some(_pin) = self.deps.store.probe_existing_pinned(key).await? else {
                return Ok(None);
            };
            let Some(view) = self.deps.store.existing_current_view(chat_id)? else {
                return Ok(None);
            };
            let ordinal = self.deps.store.high_watermark(chat_id)?.ordinal;
            Ok::<_, Box<dyn Error>>(Some(TranscriptWatermark {
                view_id: view.view_id,
                ordinal,
            }))
        }
        .await;
        if !self.key_is_current(chat_id, key) {
            return Ok(());
        }
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(error) if fenced(error.as_ref()) => {
                let code = search_failure_code(error.as_ref());
                {
                    let state = &mut self.state.borrow_mut().admissions;
                    state.indexed.remove(chat_id);
                    state.snapshots.remove(chat_id);
                    state.fenced.insert(chat_id.into(), code.clone());
                }
                self.deps
                    .service
                    .mark_chat_unavailable(chat_id.into(), LEDGER_FENCED_VIEW.into(), code)
                    .await?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        self.set_snapshot(chat_id, snapshot.clone());
        let Some(snapshot) = snapshot else {
            self.state.borrow_mut().admissions.indexed.remove(chat_id);
            return Ok(());
        };
        self.sync_chat(chat_id, key, &snapshot, SearchSyncMode::Replace, 0)
            .await?;
        self.indexed(chat_id, key, snapshot);
        Ok(())
    }

    pub(super) fn on_commit(&self, event: &TranscriptCommitEvent) {
        if !self.enabled() {
            return;
        }
        let (chat, snapshot) = match event {
            TranscriptCommitEvent::Rows {
                chat_id,
                view_id,
                rows,
                ..
            } => {
                let Some(row) = rows.last() else {
                    return;
                };
                (
                    chat_id,
                    Some(TranscriptWatermark {
                        view_id: view_id.clone(),
                        ordinal: row.ordinal,
                    }),
                )
            }
            TranscriptCommitEvent::Session {
                chat_id,
                view_id,
                row,
            }
            | TranscriptCommitEvent::Permission {
                chat_id,
                view_id,
                row,
                ..
            }
            | TranscriptCommitEvent::RunEnded {
                chat_id,
                view_id,
                row,
                ..
            } => (
                chat_id,
                Some(TranscriptWatermark {
                    view_id: view_id.clone(),
                    ordinal: row.ordinal,
                }),
            ),
            TranscriptCommitEvent::ViewReplaced { chat_id, .. } => (chat_id, None),
        };
        if !(self.deps.has_chat)(chat) {
            self.forget_chat(chat);
            return;
        }
        let Ok(key) = self.capture_chat_key(chat) else {
            return;
        };
        self.set_snapshot(chat, snapshot);
        {
            let mut state = self.state.borrow_mut();
            state.admissions.adoption_failed.remove(chat);
            state.dirty.insert(chat.clone());
            let jobs = &mut state.commit_jobs;
            if jobs.get(chat) == Some(&key) {
                return;
            }
            jobs.insert(chat.clone(), key.clone());
        }
        self.schedule(chat, "commit", move |controller, id| async move {
            while controller.enabled()
                && controller.key_is_current(&id, &key)
                && controller.state.borrow_mut().dirty.remove(&id)
            {
                if let Err(error) = controller.sync_committed_chat(&id, &key).await {
                    controller.warn_index_failure(&id, "append", error.as_ref());
                }
            }
            let jobs = &mut controller.state.borrow_mut().commit_jobs;
            if jobs.get(&id) == Some(&key) {
                jobs.remove(&id);
            }
            Ok(())
        });
    }

    async fn sync_committed_chat(&self, chat_id: &str, key: &LedgerKey) -> ExecutorResult<()> {
        if !self.key_is_current(chat_id, key) {
            return Ok(());
        }
        let (target, indexed) = {
            let state = &self.state.borrow().admissions;
            (
                state.snapshots.get(chat_id).cloned(),
                state.indexed.get(chat_id).cloned(),
            )
        };
        let (Some(target), Some(indexed)) = (target, indexed) else {
            return self.sync_current_chat(chat_id, key).await;
        };
        if target.view_id != indexed.view_id {
            return self.sync_current_chat(chat_id, key).await;
        }
        if indexed.ordinal >= target.ordinal {
            return Ok(());
        }
        match self
            .sync_chat(
                chat_id,
                key,
                &target,
                SearchSyncMode::Append,
                indexed.ordinal,
            )
            .await
        {
            Ok(()) => {
                self.indexed(chat_id, key, target);
                Ok(())
            }
            Err(error)
                if matches!(
                    error.to_string().as_str(),
                    "SEARCH_INDEX_GAP" | "SEARCH_VIEW_MISMATCH"
                ) =>
            {
                if self.key_is_current(chat_id, key) {
                    self.sync_current_chat(chat_id, key).await?;
                }
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn sync_chat(
        &self,
        chat_id: &str,
        key: &LedgerKey,
        snapshot: &TranscriptWatermark,
        mode: SearchSyncMode,
        after: u64,
    ) -> Result<(), SearchServiceError> {
        let (chat, view, through) = (
            chat_id.to_owned(),
            snapshot.view_id.clone(),
            snapshot.ordinal,
        );
        let controller = self.weak.clone();
        let key = key.clone();
        self.deps
            .service
            .sync_chat(TranscriptSearchSyncRequest {
                mode,
                chat_id: chat.clone(),
                transcript_view_id: view.to_string(),
                expected_after_ordinal: after,
                target_through: through,
                source: Rc::new(move |cursor| {
                    Box::new(LedgerFrames {
                        owner: controller.clone(),
                        chat_id: chat.clone(),
                        key: key.clone(),
                        view: view.clone(),
                        through,
                        cursor,
                    })
                }),
            })
            .await
    }

    fn schedule<F, Fut>(&self, chat_id: &str, operation: &'static str, work: F) -> Option<Tail>
    where
        F: FnOnce(Rc<Self>, String) -> Fut + 'static,
        Fut: Future<Output = ExecutorResult<()>> + 'static,
    {
        let owner = self.weak.upgrade()?;
        let id = chat_id.to_owned();
        let (tail, done) = Tail::new();
        let previous = self
            .state
            .borrow_mut()
            .chat_tails
            .insert(id.clone(), tail.clone());
        let key = tail.key.clone();
        self.tasks.spawn_local(async move {
            if let Some(previous) = previous {
                previous.wait().await;
            }
            if let Err(error) = work(owner.clone(), id.clone()).await {
                owner.warn_index_failure(&id, operation, error.as_ref());
            }
            let retired = {
                let tails = &mut owner.state.borrow_mut().chat_tails;
                if tails
                    .get(&id)
                    .is_some_and(|tail| Rc::ptr_eq(&tail.key, &key))
                {
                    tails.remove(&id)
                } else {
                    None
                }
            };
            drop(retired);
            drop(done);
        });
        Some(tail)
    }

    fn set_snapshot(&self, chat_id: &str, snapshot: Option<TranscriptWatermark>) {
        let state = &mut self.state.borrow_mut().admissions;
        state.fenced.remove(chat_id);
        if let Some(snapshot) = snapshot {
            state.adoption_failed.remove(chat_id);
            state.snapshots.insert(chat_id.into(), snapshot);
        } else {
            state.snapshots.remove(chat_id);
        }
    }

    fn indexed(&self, chat_id: &str, key: &LedgerKey, snapshot: TranscriptWatermark) {
        if self.key_is_current(chat_id, key) {
            self.state
                .borrow_mut()
                .admissions
                .indexed
                .insert(chat_id.into(), snapshot);
        }
    }

    fn forget_chat(&self, chat_id: &str) {
        let mut search = self.state.borrow_mut();
        search.dirty.remove(chat_id);
        search.commit_jobs.remove(chat_id);
        let state = &mut search.admissions;
        state.indexed.remove(chat_id);
        state.snapshots.remove(chat_id);
        state.adoption_failed.remove(chat_id);
        state.adopting.remove(chat_id);
        state.fenced.remove(chat_id);
    }

    fn warn_index_failure(&self, chat_id: &str, operation: &str, error: &(dyn Error + 'static)) {
        self.warn(
            "Transcript search indexing job failed",
            &search_failure_code(error),
            [("chatId", json!(chat_id)), ("operation", json!(operation))],
        );
    }

    fn warn_catalog_failure(&self, operation: &str, error: &(dyn Error + 'static)) {
        self.warn(
            "Transcript search catalog job failed",
            &resync_failure_code(error),
            [("operation", json!(operation))],
        );
    }
}

fn search_failure_code(error: &(dyn Error + 'static)) -> String {
    if fenced(error) {
        let cause = safe_fence_diagnostic(error).cause_code;
        return if cause == "UNKNOWN" {
            "LEDGER_FENCED".into()
        } else {
            cause
        };
    }
    let metadata = if error.is::<ProbeFailure>() {
        garcon_ledger::errors::transcript_failure_metadata(error)
    } else {
        error_metadata(error)
    };
    if let Some(code) = metadata.code.and_then(safe_code) {
        return code.into();
    }
    safe_code(&error.to_string())
        .unwrap_or("SEARCH_INDEX_UNAVAILABLE")
        .to_owned()
}

fn resync_failure_code(error: &(dyn Error + 'static)) -> String {
    safe_code(&error.to_string())
        .unwrap_or("SEARCH_RESYNC_FAILED")
        .into()
}
