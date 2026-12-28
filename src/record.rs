//! Local edits to one identified record. Preview and external host actions are independent.
use crate::config::{ConfigStore, NumberRepr};
use crate::schema::{Field, WidgetKind};
use std::collections::HashSet;
use std::sync::Mutex;

/// Snapshot taken after schema defaults or immediately before a button action.
pub struct RecordDraft {
    /// Schema callback name from `on_add` or `record_actions`.
    pub callback: String,
    /// Current indexed path. Reordering can change this path.
    pub record: String,
    /// Persistent identity from `record_id_key`.
    pub id: String,
    /// Relative item keys and current values in schema order, as in a preview.
    pub values: Vec<(String, String)>,
}

/// An edit to an ordinary text, boolean, or numeric control.
#[derive(Debug, PartialEq)]
pub enum RecordValue {
    Text(String),
    Bool(bool),
    Number(f64),
}

type Edits = Vec<(String, RecordValue)>;
type Hook = Box<dyn FnMut(&RecordDraft) -> Edits + Send>;
static HOOK: Mutex<Option<Hook>> = Mutex::new(None);

/// Register a synchronous draft initializer and button handler before `run`.
/// Return an empty vector to leave the record unchanged. Keys are relative to
/// the selected row. An invalid key or value rejects the entire response.
pub fn set_record_hook(hook: impl FnMut(&RecordDraft) -> Edits + Send + 'static) {
    *HOOK.lock().expect("record hook") = Some(Box::new(hook));
}

pub(crate) fn available() -> bool {
    HOOK.lock().expect("record hook").is_some()
}

pub(crate) fn values(field: &Field, record: &str, config: &ConfigStore) -> Vec<(String, String)> {
    field
        .item_fields
        .iter()
        .flat_map(|item| std::iter::once(item.key.as_str()).chain(item.legacy_hue_key.as_deref()))
        .map(|key| {
            let path = format!("{record}.{key}");
            let value = config
                .get_str(&path)
                .map(str::to_owned)
                .or_else(|| config.get_number(&path).map(|n| n.to_string()))
                .or_else(|| config.get_bool(&path).map(|b| b.to_string()));
            (key.to_owned(), value.unwrap_or_default())
        })
        .collect()
}

pub(crate) fn add(field: &Field, list: &str, config: &mut ConfigStore) -> Option<String> {
    let index = config.record_push(list)?;
    let record = format!("{list}[{index}]");
    let id = if let Some(key) = &field.record_id_key {
        let id = uuid::Uuid::new_v4().to_string();
        config.set_str(&format!("{record}.{key}"), &id);
        id
    } else {
        format!("legacy-{index}")
    };
    for item in &field.item_fields {
        if let Some(initial) = item.initial {
            config.set_number(
                &format!("{record}.{}", item.key),
                initial,
                NumberRepr::from_step(item.step.unwrap_or(1.0)),
            );
        }
    }
    if let Some(callback) = &field.on_add {
        invoke(field, &record, &id, callback, config);
    }
    Some(id)
}

pub(crate) fn invoke(
    field: &Field,
    record: &str,
    id: &str,
    callback: &str,
    config: &mut ConfigStore,
) {
    let edits = {
        let mut guard = HOOK.lock().expect("record hook");
        let Some(hook) = guard.as_mut() else { return };
        hook(&RecordDraft {
            callback: callback.to_owned(),
            record: record.to_owned(),
            id: id.to_owned(),
            values: values(field, record, config),
        })
    };
    if !edits.is_empty() && !apply(field, record, id, edits, config) {
        eprintln!("Rejected invalid edits from record callback {callback:?}");
    }
}

fn apply(field: &Field, record: &str, id: &str, edits: Edits, config: &mut ConfigStore) -> bool {
    let Some(identity) = &field.record_id_key else {
        return false;
    };
    if config.get_str(&format!("{record}.{identity}")) != Some(id) {
        return false;
    }

    // Stage the writes so a rejected value or failed TOML write also preserves
    // the original dirty flag and any unrelated pending edits.
    let mut draft = config.clone();
    let mut seen = HashSet::new();
    for (key, value) in &edits {
        if key.is_empty() || key == identity || key.contains(['.', '[', ']']) || !seen.insert(key) {
            return false;
        }
        let Some(item) = field.item_fields.iter().find(|item| item.key == *key) else {
            return false;
        };
        if !item.validate.is_empty() || !item.option_states.is_empty() {
            return false;
        }
        let path = format!("{record}.{key}");
        let ok = match (&item.widget, value) {
            (WidgetKind::TextInput | WidgetKind::Multiline, RecordValue::Text(s)) => {
                draft.set_str(&path, s)
            }
            (WidgetKind::Toggle | WidgetKind::Checkbox, RecordValue::Bool(b)) => {
                draft.set_bool(&path, *b)
            }
            (WidgetKind::Slider | WidgetKind::DragValue, RecordValue::Number(n)) => {
                let min = item.min.unwrap_or(0.0);
                let max = item.max.unwrap_or(100.0);
                let step = item.step.unwrap_or(1.0);
                let ticks = (n - min) / step;
                n.is_finite()
                    && (min..=max).contains(n)
                    && (step.fract() != 0.0
                        || n.fract() != 0.0
                        || (i64::MIN as f64..-(i64::MIN as f64)).contains(n))
                    && step.is_finite()
                    && step > 0.0
                    && (ticks - ticks.round()).abs() <= 1e-8
                    && draft.set_number(&path, *n, NumberRepr::from_step(step))
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    *config = draft;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use RecordValue::{Bool, Number, Text};

    const LIST: &str = r#"
        [[tabs]]
        id = "mix"
        label = "Mix"
        [[tabs.fields]]
        key = "items"
        widget = "record_list"
        record_id_key = "id"
        on_add = "create"
        record_actions = [{callback = "reset", label = { en = "Reset mix", ja = "ミックスを戻す" }}]
        item_fields = [
            { key = "name", widget = "text_input" },
            { key = "mute", widget = "toggle" },
            { key = "left", widget = "slider", min = -10, max = 10, step = 2, initial = 2 },
            { key = "right", widget = "drag_value", step = 0.1, initial = 0.5 },
            { key = "marker", widget = "separator" }
        ]
    "#;

    #[test]
    fn invalid_bindings_fail_schema_checks() {
        for src in [
            LIST.replace("record_id_key = \"id\"", ""),
            LIST.replace("\"id\"", "\"name\""),
            LIST.replace("\"create\"", "\" \""),
            LIST.replace("record_list", "text_input"),
            LIST.replace("key = \"mute\"", "key = \"name\""),
            LIST.replace("callback = \"reset\"", "callback = \"\""),
        ] {
            assert!(crate::schema::parse(&src).unwrap().validate().is_err());
        }
    }

    #[test]
    fn edits_are_atomic_typed_and_bound_to_one_identity() {
        let schema = crate::schema::parse(LIST).unwrap();
        schema.validate().unwrap();
        let field = &schema.tabs[0].fields.as_ref().unwrap()[0];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mix.toml");
        for src in [
            "items = [{id='a'}, {id='b'}]",
            "[[items]]\nid='a'\n[[items]]\nid='b'",
        ] {
            std::fs::write(&path, src).unwrap();
            let mut config = ConfigStore::load(&path).unwrap();
            for (key, value) in [
                ("left", Number(f64::INFINITY)),
                ("left", Number(f64::NAN)),
                ("left", Number(-12.0)),
                ("left", Number(3.0)),
                ("left", Text("4".into())),
                ("unknown", Bool(true)),
                ("id", Text("b".into())),
                ("items[1].left", Number(8.0)),
                ("marker", Text("x".into())),
                ("right", Number(0.1)),
            ] {
                assert!(!apply(
                    field,
                    "items[0]",
                    "a",
                    vec![("right".into(), Number(0.3)), (key.into(), value)],
                    &mut config
                ));
                assert!(!config.is_dirty());
                assert_eq!(config.get_number("items[0].right"), None);
            }
            assert!(!apply(
                field,
                "items[0]",
                "b",
                vec![("mute".into(), Bool(true))],
                &mut config
            ));
            assert!(apply(
                field,
                "items[0]",
                "a",
                vec![
                    ("name".into(), Text("Mix".into())),
                    ("mute".into(), Bool(true)),
                    ("left".into(), Number(-8.0)),
                    ("right".into(), Number(0.3)),
                ],
                &mut config
            ));
            assert!(config.is_dirty());
            assert_eq!(config.get_str("items[0].name"), Some("Mix"));
            assert_eq!(config.get_bool("items[0].mute"), Some(true));
            assert_eq!(config.get_number("items[0].left"), Some(-8.0));
            assert_eq!(config.get_number("items[0].right"), Some(0.3));
            assert_eq!(config.get_number("items[1].right"), None);
        }
    }
}
