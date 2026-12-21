use super::super::{errors::Fault, journal::turns, records::CheckpointCapture};
use super::*;
use garcon_contract::workflows::{WorkflowSettings, WorkflowTurnReceipt, WorkflowTurnResult};

enum SettingsWrite {
    Resume,
    Launch(String),
    PrepareTurn(String),
}

impl WorkflowJournal {
    pub async fn claim_read(&self, run_id: String, operation_id: String) -> WorkflowResult<u32> {
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                let number = journal::claim_read(db, &run_id, &operation_id, now)?;
                changes.mark_run(&run_id);
                Ok(number)
            },
        )
        .await
    }

    pub async fn reserve_turn(&self, attempt: AttemptRef) -> WorkflowResult<()> {
        let run_id = attempt.run_id.clone();
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, _| {
                turns::reserve(db, &attempt)?;
                changes.mark_run(&run_id);
                Ok(())
            },
        )
        .await
    }

    pub async fn confirm_turn(
        &self,
        attempt: AttemptRef,
        receipt: WorkflowTurnReceipt,
    ) -> WorkflowResult<()> {
        let run_id = attempt.run_id.clone();
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                turns::confirm(db, changes, &attempt, &receipt, now)?;
                changes.mark_run(&run_id);
                Ok(())
            },
        )
        .await
    }

    pub async fn save_settings(
        &self,
        attempt: AttemptRef,
        settings: WorkflowSettings,
    ) -> WorkflowResult<()> {
        self.record_settings(attempt, settings, SettingsWrite::Resume)
            .await
    }

    pub async fn save_launch_settings(
        &self,
        attempt: AttemptRef,
        settings: WorkflowSettings,
        requested_project_path: String,
    ) -> WorkflowResult<()> {
        self.record_settings(
            attempt,
            settings,
            SettingsWrite::Launch(requested_project_path),
        )
        .await
    }

    pub async fn prepare_turn(
        &self,
        attempt: AttemptRef,
        settings: WorkflowSettings,
        requested_project_path: String,
    ) -> WorkflowResult<()> {
        self.record_settings(
            attempt,
            settings,
            SettingsWrite::PrepareTurn(requested_project_path),
        )
        .await
    }

    async fn record_settings(
        &self,
        attempt: AttemptRef,
        settings: WorkflowSettings,
        write: SettingsWrite,
    ) -> WorkflowResult<()> {
        let run_id = attempt.run_id.clone();
        let leases = self.retain(Retained {
            executors: settings.executor_id.iter().cloned().collect(),
            api_providers: settings.api_provider_id.iter().cloned().collect(),
            chats: Vec::new(),
        })?;
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            leases,
            move |db, changes, _| {
                turns::settings(db, &attempt, &settings)?;
                let prepare = matches!(write, SettingsWrite::PrepareTurn(_));
                if let SettingsWrite::Launch(requested) | SettingsWrite::PrepareTurn(requested) =
                    write
                {
                    super::super::selections::bind_project(
                        db, changes, &run_id, &settings, requested,
                    )?;
                }
                turns::retain_settings(db, changes, &run_id, &settings)?;
                changes.mark_run(&run_id);
                if prepare {
                    match turns::reserve(db, &attempt) {
                        Err(Fault::Domain(error))
                            if error.kind == WorkflowStoreErrorKind::LimitReached =>
                        {
                            return Ok(Err(error));
                        }
                        result => result?,
                    }
                }
                Ok(Ok(()))
            },
        )
        .await?
    }

    pub async fn save_turn(
        &self,
        run_id: String,
        receipt: WorkflowTurnReceipt,
        result: WorkflowTurnResult,
        checkpoint: Option<CheckpointCapture>,
    ) -> WorkflowResult<WorkflowTurnResult> {
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            Vec::new(),
            move |db, changes, now| {
                let outcome = turns::save(
                    db,
                    changes,
                    &run_id,
                    &receipt,
                    result,
                    checkpoint.as_ref(),
                    now,
                )?;
                changes.mark_run(&run_id);
                Ok(outcome)
            },
        )
        .await
    }

    pub async fn request_bypass(
        &self,
        run_id: String,
        operation_id: String,
        settings: WorkflowSettings,
    ) -> WorkflowResult<()> {
        let leases = self.retain(Retained {
            executors: settings.executor_id.iter().cloned().collect(),
            api_providers: settings.api_provider_id.iter().cloned().collect(),
            chats: Vec::new(),
        })?;
        self.write_run(
            run_id.clone(),
            Class::Lifecycle,
            leases,
            move |db, changes, _| {
                turns::request(db, &run_id, &operation_id, &settings)?;
                turns::retain_settings(db, changes, &run_id, &settings)?;
                changes.mark_run(&run_id);
                Ok(())
            },
        )
        .await
    }

    pub async fn turn(
        &self,
        run_id: String,
        receipt: WorkflowTurnReceipt,
    ) -> WorkflowResult<Option<WorkflowTurnResult>> {
        self.read_run(run_id, move |db| turns::read(db, &receipt))
            .await
    }

    pub async fn cancellation_targets(
        &self,
        run_id: String,
    ) -> WorkflowResult<Vec<WorkflowTurnReceipt>> {
        self.read_run(run_id, turns::cancellation_targets).await
    }

    pub async fn pending_turns(&self, run_id: String) -> WorkflowResult<Vec<WorkflowTurnReceipt>> {
        self.read_run(run_id, turns::pending).await
    }

    pub async fn owned_settings(
        &self,
        run_id: String,
        chat_id: String,
    ) -> WorkflowResult<Option<WorkflowSettings>> {
        self.read_run(run_id, move |db| turns::owned(db, &chat_id))
            .await
    }
}
