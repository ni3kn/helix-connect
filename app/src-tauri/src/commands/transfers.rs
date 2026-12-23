use std::sync::Arc;

use helix_fs::FsPath;
use helix_fs::transfer::{Choice, Conflict, Event, Mode};
use tauri::State;
use tauri::ipc::Channel;

use crate::commands::files::get_with_identity;
use crate::error::ApiResult;
use crate::sessions::SessionId;
use crate::state::AppState;
use crate::transfers::{JobId, JobSink, JobSpec};

/// Sends a job's events and conflicts to the webview.
struct ChannelSink {
    events: Channel<Event>,
    conflicts: Channel<Conflict>,
}

impl JobSink for ChannelSink {
    fn event(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn conflict(&self, conflict: &Conflict) {
        let _ = self.conflicts.send(conflict.clone());
    }
}

/// Copies or moves `sources` (in session `src_id`) into `target_dir` (in `dst_id`).
/// Async so the job is spawned on Tauri's tokio runtime.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn transfer_start(
    state: State<'_, AppState>,
    src_id: SessionId,
    sources: Vec<FsPath>,
    dst_id: SessionId,
    target_dir: FsPath,
    mode: Mode,
    on_event: Channel<Event>,
    on_conflict: Channel<Conflict>,
) -> ApiResult<JobId> {
    let sink = ChannelSink {
        events: on_event,
        conflicts: on_conflict,
    };
    start_job(
        &state,
        src_id,
        sources,
        dst_id,
        target_dir,
        mode,
        Arc::new(sink),
    )
}

/// Resolves both sessions and queues the job. Two sessions on the same file system
/// (same identity) count as one, so the move/copy guards and server-side ops apply.
pub(crate) fn start_job(
    state: &AppState,
    src_id: SessionId,
    sources: Vec<FsPath>,
    dst_id: SessionId,
    target_dir: FsPath,
    mode: Mode,
    sink: Arc<dyn JobSink>,
) -> ApiResult<JobId> {
    let (src, src_identity) = get_with_identity(state, src_id)?;
    let (dst, dst_identity) = get_with_identity(state, dst_id)?;
    let spec = JobSpec {
        src,
        dst,
        same_fs: src_identity == dst_identity,
        sources,
        target_dir,
        mode,
    };
    Ok(state.transfers.start(spec, sink))
}

#[tauri::command]
pub fn transfer_resolve(
    state: State<'_, AppState>,
    job_id: JobId,
    choice: Choice,
) -> ApiResult<()> {
    state.require_unlocked()?;
    state.transfers.resolve(job_id, choice)
}

#[tauri::command]
pub fn transfer_cancel(state: State<'_, AppState>, job_id: JobId) -> ApiResult<()> {
    state.transfers.cancel(job_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::files::open_session;
    use helix_fs::LocalFs;
    use helix_vault::{KdfParams, SecretString, Vault};
    use std::sync::Mutex;
    use std::time::Duration;

    #[derive(Default)]
    struct Recorder {
        events: Mutex<Vec<Event>>,
    }

    impl JobSink for Recorder {
        fn event(&self, event: Event) {
            self.events.lock().unwrap().push(event);
        }
        fn conflict(&self, _: &Conflict) {}
    }

    #[test]
    fn a_folder_cannot_go_into_itself_across_two_local_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let vault_dir = dir.path().join("vault");
        let state = AppState::new(
            vault_dir.clone(),
            dir.path().join("settings.json"),
            runtime.handle().clone(),
        );
        let vault = Vault::create(
            &vault_dir,
            &SecretString::from("pw".to_string()),
            KdfParams::INSECURE_FAST,
        )
        .unwrap();
        state.set_vault(Some(vault));
        let work = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(work.path().join("src/sub")).unwrap();
        std::fs::write(work.path().join("src/a.txt"), b"x").unwrap();
        let src = LocalFs::from_native(&work.path().join("src")).unwrap();
        let sub = LocalFs::from_native(&work.path().join("src/sub")).unwrap();
        let rec = Arc::new(Recorder::default());
        runtime.block_on(async {
            let a = open_session(&state, None).await.unwrap().id;
            let b = open_session(&state, None).await.unwrap().id;
            start_job(&state, a, vec![src], b, sub, Mode::Copy, rec.clone()).unwrap();
            for _ in 0..300 {
                if rec
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|e| matches!(e, Event::Finished { .. }))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let events = rec.events.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Finished { copied: 0, .. })),
            "{events:?}"
        );
        assert!(work.path().join("src/a.txt").exists());
        assert!(!work.path().join("src/sub/src").exists());
    }
}
