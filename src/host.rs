//! Optional host connection for configuration-independent status and action rows.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

/// Refresh the session snapshot at least every two seconds for directory clients.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HostState {
    pub version: u32,
    pub session: String,
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    #[serde(default)]
    pub actions: BTreeSet<String>,
    #[serde(default)]
    pub results: BTreeMap<String, ActionResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ActionResult {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ActionRequest {
    pub version: u32,
    pub session: String,
    pub id: String,
    pub action: String,
}

/// Implementations return promptly; the host performs long-running work asynchronously.
pub trait SettingsHost {
    fn snapshot(&mut self) -> Option<HostState>;
    fn submit(&mut self, request: &ActionRequest) -> io::Result<()>;
}

pub(crate) struct DirectoryHost(pub PathBuf);

impl SettingsHost for DirectoryHost {
    fn snapshot(&mut self) -> Option<HostState> {
        let file = File::open(self.0.join("state.json")).ok()?;
        let age = file
            .metadata()
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .unwrap_or_default();
        if age > Duration::from_secs(10) {
            return None;
        }
        serde_json::from_reader(file).ok()
    }

    fn submit(&mut self, request: &ActionRequest) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
        serde_json::to_writer(&mut file, request)?;
        let name = format!("request-{}.json", request.id);
        file.persist_noclobber(self.0.join(name))?;
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct HostRows {
    host: Option<Box<dyn SettingsHost>>,
    state: Option<HostState>,
    session: Option<String>,
    next_poll: Option<Instant>,
    pending: BTreeMap<String, String>,
    feedback: BTreeMap<String, ActionResult>,
}

impl HostRows {
    pub fn new(host: Option<Box<dyn SettingsHost>>) -> Self {
        Self {
            host,
            ..Self::default()
        }
    }

    fn refresh(&mut self) {
        let Some(host) = self.host.as_mut() else {
            return;
        };
        let now = Instant::now();
        if self.next_poll.is_some_and(|next| next > now) {
            return;
        }
        self.next_poll = Some(now + Duration::from_millis(300));
        let next = host
            .snapshot()
            .filter(|state| state.version == 1 && !state.session.is_empty());
        if let Some(state) = &next {
            // A temporarily missing snapshot may belong to the same live host.
            // Keep outstanding IDs until a new session ends their lifetime.
            if self.session.as_ref() != Some(&state.session) {
                self.feedback.clear();
                for (action, _) in std::mem::take(&mut self.pending) {
                    self.feedback.insert(
                        action,
                        ActionResult {
                            ok: false,
                            message: crate::i18n::t().action_interrupted.into(),
                        },
                    );
                }
                self.session = Some(state.session.clone());
            }
            self.pending.retain(|action, id| {
                if let Some(result) = state.results.get(id) {
                    self.feedback.insert(action.clone(), result.clone());
                    false
                } else {
                    true
                }
            });
        }
        self.state = next;
    }

    fn submit(&mut self, action: &str) {
        let (Some(host), Some(state)) = (self.host.as_mut(), self.state.as_ref()) else {
            return;
        };
        if self.pending.contains_key(action) || !state.actions.contains(action) {
            return;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let request = ActionRequest {
            version: 1,
            id: id.clone(),
            session: state.session.clone(),
            action: action.to_owned(),
        };
        match host.submit(&request) {
            Ok(()) => {
                self.feedback.remove(action);
                self.pending.insert(action.to_owned(), id);
            }
            Err(err) => {
                self.feedback.insert(
                    action.to_owned(),
                    ActionResult {
                        ok: false,
                        message: err.to_string(),
                    },
                );
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, field: &crate::schema::Field) {
        self.refresh();
        if self.host.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(350));
        }
        let strings = crate::i18n::t();
        if let Some(source) = &field.source {
            ui.label(field.label.get());
            let text = match &self.state {
                None => strings.host_disconnected,
                Some(state) => state
                    .values
                    .get(source)
                    .map(String::as_str)
                    .unwrap_or(strings.host_waiting),
            };
            ui.label(text);
        } else if let Some(action) = &field.action_id {
            ui.label("");
            ui.vertical(|ui| {
                let available = self
                    .state
                    .as_ref()
                    .is_some_and(|s| s.actions.contains(action));
                let busy = self.pending.contains_key(action);
                if ui
                    .add_enabled(available && !busy, egui::Button::new(field.label.get()))
                    .clicked()
                {
                    self.submit(action);
                }
                if self.pending.contains_key(action) && self.state.is_none() {
                    ui.weak(strings.action_interrupted);
                } else if self.pending.contains_key(action) {
                    ui.spinner();
                } else if let Some(result) = self.feedback.get(action) {
                    let status = if result.ok {
                        strings.action_done
                    } else {
                        strings.action_failed
                    };
                    ui.label(format!("{status} {}", result.message));
                } else if !available {
                    ui.weak(if self.state.is_none() {
                        strings.host_disconnected
                    } else {
                        strings.host_unavailable
                    });
                }
            });
        }
        ui.end_row();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    fn state(session: &str) -> serde_json::Value {
        json!({"version": 1, "session": session, "actions": ["probe"], "values": {"connection": "up"}})
    }

    fn publish(dir: &std::path::Path, state: serde_json::Value, rows: &mut HostRows) {
        fs::write(dir.join("state.json"), state.to_string()).unwrap();
        rows.next_poll = None;
        rows.refresh();
    }

    #[test]
    fn dispatch_once_and_match_results_across_outages() {
        let dir = tempdir().unwrap();
        let mut rows = HostRows::new(Some(Box::new(DirectoryHost(dir.path().into()))));
        publish(dir.path(), state("first"), &mut rows);
        rows.submit("unknown");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        rows.submit("probe");
        rows.submit("probe");
        let id = rows.pending["probe"].clone();
        let path = dir.path().join(format!("request-{id}.json"));
        let request: ActionRequest = serde_json::from_reader(File::open(path).unwrap()).unwrap();
        assert_eq!(
            (request.id, request.action, request.session),
            (id.clone(), "probe".into(), "first".into())
        );
        assert_eq!(dir.path().read_dir().unwrap().count(), 2);

        publish(dir.path(), json!({"version": 2}), &mut rows);
        assert!(rows.state.is_none());
        assert_eq!(rows.pending["probe"], id);
        let mut response = state("first");
        response["results"] = json!({&id: {"ok": false, "message": "Offline"}});
        publish(dir.path(), response.clone(), &mut rows);
        publish(dir.path(), response, &mut rows);
        assert!(rows.pending.is_empty());
        assert!(!rows.feedback["probe"].ok);
        assert_eq!(rows.feedback["probe"].message, "Offline");
        rows.submit("probe");
        assert_ne!(rows.pending["probe"], id);
        publish(dir.path(), state("second"), &mut rows);
        assert!(rows.pending.is_empty());
        assert!(!rows.feedback["probe"].ok);
        assert_eq!(dir.path().read_dir().unwrap().count(), 3);
    }

    #[test]
    fn stale_heartbeat_disconnects() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, state("session").to_string()).unwrap();
        let mut host = DirectoryHost(dir.path().into());
        assert!(host.snapshot().is_some());
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(20))
            .unwrap();
        assert!(host.snapshot().is_none());
    }
}
