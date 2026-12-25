use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use uare_engine::ErrorGraceful;
use uare_storage::db::ChatDb;

pub const DEFAULT_MAX_CONCURRENT: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GenerationPhase {
    Thinking,
    DeepThinking,
    Typing,
}

#[derive(Debug, Clone)]
pub struct ActiveGeneration {
    pub generation_id: u64,
    pub cancel_token: CancellationToken,
    pub phase: GenerationPhase,
    pub started_at_ms: i64,
    pub partial_text: String,
    pub deleting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeSnapshot {
    pub conversation_id: String,
    pub generation_id: u64,
    pub phase: GenerationPhase,
    pub started_at_ms: i64,
    pub partial_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReserveError {
    SameConversation,
    TooMany,
}

#[derive(Debug)]
pub struct Reservation {
    pub generation_id: u64,
    pub cancel_token: CancellationToken,
}

pub struct GenerationRegistry {
    next_id: AtomicU64,
    max_concurrent: usize,
    tasks: Mutex<HashMap<String, ActiveGeneration>>,
}

impl GenerationRegistry {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            next_id: AtomicU64::new(0),
            max_concurrent: max_concurrent.max(1),
            tasks: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, ActiveGeneration>> {
        self.tasks.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn try_start(&self, conversation_id: &str) -> Result<Reservation, ReserveError> {
        let mut tasks = self.lock();
        if tasks.contains_key(conversation_id) {
            return Err(ReserveError::SameConversation);
        }
        if tasks.len() >= self.max_concurrent {
            return Err(ReserveError::TooMany);
        }
        let generation_id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel_token = CancellationToken::new();
        tasks.insert(
            conversation_id.to_string(),
            ActiveGeneration {
                generation_id,
                cancel_token: cancel_token.clone(),
                phase: GenerationPhase::Thinking,
                started_at_ms: now_ms(),
                partial_text: String::new(),
                deleting: false,
            },
        );
        Ok(Reservation {
            generation_id,
            cancel_token,
        })
    }

    pub fn finish(&self, conversation_id: &str, generation_id: u64) -> Option<ActiveGeneration> {
        let mut tasks = self.lock();
        let matches = tasks
            .get(conversation_id)
            .map(|entry| entry.generation_id == generation_id)
            .unwrap_or(false);
        if !matches {
            return None;
        }
        tasks.remove(conversation_id)
    }

    pub fn is_deleting(&self, conversation_id: &str, generation_id: u64) -> bool {
        self.lock()
            .get(conversation_id)
            .map(|entry| entry.generation_id == generation_id && entry.deleting)
            .unwrap_or(false)
    }

    pub fn set_phase(
        &self,
        conversation_id: &str,
        generation_id: u64,
        phase: GenerationPhase,
    ) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry)
                if entry.generation_id == generation_id
                    && !entry.deleting
                    && entry.phase != phase =>
            {
                entry.phase = phase;
                true
            }
            _ => false,
        }
    }

    pub fn advance_to_deep_thinking(&self, conversation_id: &str, generation_id: u64) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry)
                if entry.generation_id == generation_id
                    && !entry.deleting
                    && entry.phase == GenerationPhase::Thinking =>
            {
                entry.phase = GenerationPhase::DeepThinking;
                true
            }
            _ => false,
        }
    }

    pub fn append_partial(&self, conversation_id: &str, generation_id: u64, text: &str) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry) if entry.generation_id == generation_id => {
                entry.partial_text.push_str(text);
                true
            }
            _ => false,
        }
    }

    pub fn stop(&self, conversation_id: &str) -> bool {
        let tasks = self.lock();
        match tasks.get(conversation_id) {
            Some(entry) => {
                entry.cancel_token.cancel();
                true
            }
            None => false,
        }
    }

    pub fn mark_deleting(&self, conversation_id: &str) -> bool {
        let mut tasks = self.lock();
        match tasks.get_mut(conversation_id) {
            Some(entry) => {
                entry.deleting = true;
                entry.cancel_token.cancel();
                true
            }
            None => false,
        }
    }

    pub fn cancel_all(&self) {
        for entry in self.lock().values() {
            entry.cancel_token.cancel();
        }
    }

    #[cfg(test)]
    pub fn is_running(&self, conversation_id: &str) -> bool {
        self.lock().contains_key(conversation_id)
    }

    #[cfg(test)]
    pub fn active_count(&self) -> usize {
        self.lock().len()
    }

    pub fn snapshots(&self) -> Vec<RuntimeSnapshot> {
        let mut out: Vec<RuntimeSnapshot> = self
            .lock()
            .iter()
            .map(|(conversation_id, entry)| RuntimeSnapshot {
                conversation_id: conversation_id.clone(),
                generation_id: entry.generation_id,
                phase: entry.phase,
                started_at_ms: entry.started_at_ms,
                partial_text: entry.partial_text.clone(),
            })
            .collect();
        out.sort_by_key(|item| item.generation_id);
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiPresenceState {
    pub viewing_conversation_id: Option<String>,
    pub window_focused: bool,
    pub window_visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionNotice {
    pub increment_unread: bool,
    pub flash: bool,
    pub sound: bool,
}

impl UiPresenceState {
    pub fn is_actively_viewing(&self, conversation_id: &str) -> bool {
        self.window_visible
            && self.window_focused
            && self.viewing_conversation_id.as_deref() == Some(conversation_id)
    }

    pub fn completion_notice(
        &self,
        conversation_id: &str,
        flash_enabled: bool,
        sound_enabled: bool,
    ) -> CompletionNotice {
        if self.is_actively_viewing(conversation_id) {
            CompletionNotice {
                increment_unread: false,
                flash: false,
                sound: sound_enabled,
            }
        } else if self.window_visible && self.window_focused {
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: sound_enabled,
            }
        } else {
            CompletionNotice {
                increment_unread: true,
                flash: flash_enabled,
                sound: sound_enabled,
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamEventKind {
    Started,
    PhaseChanged,
    Delta,
    Completed,
    Aborted,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamEvent {
    pub kind: StreamEventKind,
    pub conversation_id: String,
    pub generation_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<GenerationPhase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_message_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_count: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_unread: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorGraceful>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial: Option<String>,
}

impl StreamEvent {
    fn base(kind: StreamEventKind, conversation_id: &str, generation_id: u64) -> Self {
        Self {
            kind,
            conversation_id: conversation_id.to_string(),
            generation_id,
            phase: None,
            text: None,
            message_id: None,
            final_content: None,
            updated_at: None,
            last_message_preview: None,
            unread_count: None,
            total_unread: None,
            error: None,
            partial: None,
        }
    }

    pub fn started(conversation_id: &str, generation_id: u64) -> Self {
        Self {
            phase: Some(GenerationPhase::Thinking),
            ..Self::base(StreamEventKind::Started, conversation_id, generation_id)
        }
    }

    pub fn phase_changed(
        conversation_id: &str,
        generation_id: u64,
        phase: GenerationPhase,
    ) -> Self {
        Self {
            phase: Some(phase),
            ..Self::base(
                StreamEventKind::PhaseChanged,
                conversation_id,
                generation_id,
            )
        }
    }

    pub fn delta(conversation_id: &str, generation_id: u64, text: &str) -> Self {
        Self {
            text: Some(text.to_string()),
            ..Self::base(StreamEventKind::Delta, conversation_id, generation_id)
        }
    }

    pub fn completed(
        conversation_id: &str,
        generation_id: u64,
        message_id: Option<i64>,
        final_content: &str,
        updated_at: i64,
        last_message_preview: &str,
        unread_count: i64,
        total_unread: i64,
    ) -> Self {
        Self {
            message_id,
            final_content: Some(final_content.to_string()),
            updated_at: Some(updated_at),
            last_message_preview: Some(last_message_preview.to_string()),
            unread_count: Some(unread_count),
            total_unread: Some(total_unread),
            ..Self::base(StreamEventKind::Completed, conversation_id, generation_id)
        }
    }

    pub fn aborted(
        conversation_id: &str,
        generation_id: u64,
        message_id: Option<i64>,
        final_content: &str,
        updated_at: Option<i64>,
        last_message_preview: Option<&str>,
        unread_count: Option<i64>,
        total_unread: Option<i64>,
    ) -> Self {
        Self {
            message_id,
            final_content: Some(final_content.to_string()),
            updated_at,
            last_message_preview: last_message_preview.map(|item| item.to_string()),
            unread_count,
            total_unread,
            ..Self::base(StreamEventKind::Aborted, conversation_id, generation_id)
        }
    }

    pub fn failed(
        conversation_id: &str,
        generation_id: u64,
        error: ErrorGraceful,
        partial: &str,
    ) -> Self {
        Self {
            error: Some(error),
            partial: Some(partial.to_string()),
            ..Self::base(StreamEventKind::Failed, conversation_id, generation_id)
        }
    }
}

pub struct AppState {
    pub db: ChatDb,
    pub registry: Arc<GenerationRegistry>,
    pub presence: Arc<Mutex<UiPresenceState>>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn registry_runs_four_conversations_concurrently_and_blocks_fifth() {
        let registry = Arc::new(GenerationRegistry::new(DEFAULT_MAX_CONCURRENT));
        let barrier = Arc::new(Barrier::new(DEFAULT_MAX_CONCURRENT));
        let mut handles = Vec::new();
        for index in 0..DEFAULT_MAX_CONCURRENT {
            let registry = Arc::clone(&registry);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                let id = format!("conv-{index}");
                let reservation = registry.try_start(&id).unwrap();
                barrier.wait();
                assert!(registry.is_running(&id));
                assert!(registry.finish(&id, reservation.generation_id).is_some());
                assert!(!registry.is_running(&id));
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(registry.active_count(), 0);

        let mut reservations = Vec::new();
        for index in 0..DEFAULT_MAX_CONCURRENT {
            let id = format!("full-{index}");
            reservations.push((id.clone(), registry.try_start(&id).unwrap().generation_id));
        }
        assert_eq!(registry.active_count(), 4);
        assert_eq!(
            registry.try_start("overflow").unwrap_err(),
            ReserveError::TooMany
        );
        for (id, generation_id) in reservations {
            assert!(registry.finish(&id, generation_id).is_some());
        }
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn registry_rejects_same_conversation_reentry() {
        let registry = GenerationRegistry::new(DEFAULT_MAX_CONCURRENT);
        let first = registry.try_start("conv-a").unwrap();
        assert_eq!(
            registry.try_start("conv-a").unwrap_err(),
            ReserveError::SameConversation
        );
        assert!(registry.finish("conv-a", first.generation_id).is_some());
        let second = registry.try_start("conv-a").unwrap();
        assert!(second.generation_id > first.generation_id);
    }

    #[test]
    fn cas_cleanup_never_removes_newer_generation_of_same_conversation() {
        let registry = GenerationRegistry::new(DEFAULT_MAX_CONCURRENT);
        let stale = registry.try_start("conv-a").unwrap();
        assert!(registry.finish("conv-a", stale.generation_id).is_some());

        let fresh = registry.try_start("conv-a").unwrap();
        assert!(registry.finish("conv-a", stale.generation_id).is_none());
        assert!(registry.is_running("conv-a"));
        assert!(!registry.append_partial("conv-a", stale.generation_id, "旧"));
        assert!(!registry.set_phase("conv-a", stale.generation_id, GenerationPhase::Typing));
        assert!(registry.append_partial("conv-a", fresh.generation_id, "新"));
        assert!(registry.set_phase("conv-a", fresh.generation_id, GenerationPhase::Typing));

        let snapshots = registry.snapshots();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].generation_id, fresh.generation_id);
        assert_eq!(snapshots[0].phase, GenerationPhase::Typing);
        assert_eq!(snapshots[0].partial_text, "新");
        assert!(registry.finish("conv-a", fresh.generation_id).is_some());
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn deleting_marks_silent_cancel_and_deep_thinking_timer_only_advances_from_thinking() {
        let registry = GenerationRegistry::new(DEFAULT_MAX_CONCURRENT);
        let reservation = registry.try_start("conv-a").unwrap();
        assert!(registry.advance_to_deep_thinking("conv-a", reservation.generation_id));
        assert!(!registry.advance_to_deep_thinking("conv-a", reservation.generation_id));
        assert!(registry.set_phase("conv-a", reservation.generation_id, GenerationPhase::Typing));
        assert_eq!(registry.snapshots()[0].phase, GenerationPhase::Typing);

        let token = reservation.cancel_token.clone();
        assert!(!token.is_cancelled());
        assert!(registry.mark_deleting("conv-a"));
        assert!(token.is_cancelled());
        assert!(registry.is_deleting("conv-a", reservation.generation_id));
        assert!(!registry.set_phase(
            "conv-a",
            reservation.generation_id,
            GenerationPhase::Thinking
        ));
        assert!(!registry.advance_to_deep_thinking("conv-a", reservation.generation_id));

        let removed = registry
            .finish("conv-a", reservation.generation_id)
            .unwrap();
        assert!(removed.deleting);
        assert!(registry
            .finish("conv-a", reservation.generation_id)
            .is_none());
        assert!(!registry.mark_deleting("conv-a"));
    }

    #[test]
    fn presence_matrix_decides_unread_flash_and_sound() {
        let foreground_current = UiPresenceState {
            viewing_conversation_id: Some("conv-a".to_string()),
            window_focused: true,
            window_visible: true,
        };
        assert!(foreground_current.is_actively_viewing("conv-a"));
        let notice = foreground_current.completion_notice("conv-a", true, true);
        assert_eq!(
            notice,
            CompletionNotice {
                increment_unread: false,
                flash: false,
                sound: true
            }
        );

        let notice = foreground_current.completion_notice("conv-b", true, true);
        assert_eq!(
            notice,
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: true
            }
        );

        let foreground_other = UiPresenceState {
            viewing_conversation_id: Some("conv-b".to_string()),
            window_focused: true,
            window_visible: true,
        };
        assert!(!foreground_other.is_actively_viewing("conv-a"));
        assert_eq!(
            foreground_other.completion_notice("conv-a", true, true),
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: true
            }
        );

        let background_current = UiPresenceState {
            viewing_conversation_id: Some("conv-a".to_string()),
            window_focused: false,
            window_visible: true,
        };
        assert!(!background_current.is_actively_viewing("conv-a"));
        assert_eq!(
            background_current.completion_notice("conv-a", true, true),
            CompletionNotice {
                increment_unread: true,
                flash: true,
                sound: true
            }
        );

        let hidden_current = UiPresenceState {
            viewing_conversation_id: Some("conv-a".to_string()),
            window_focused: false,
            window_visible: false,
        };
        assert_eq!(
            hidden_current.completion_notice("conv-a", false, true),
            CompletionNotice {
                increment_unread: true,
                flash: false,
                sound: true
            }
        );
        assert_eq!(
            hidden_current.completion_notice("conv-a", true, false),
            CompletionNotice {
                increment_unread: true,
                flash: true,
                sound: false
            }
        );
    }
}
