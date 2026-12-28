use super::*;
use crate::RecordValue::Number;
use egui::{Event, Key, Modifiers, PointerButton};

const MIX: &str = r#"
    [[tabs]]
    id = "mix"
    label = "Mix"
    [[tabs.fields]]
    key = "items"
    widget = "record_list"
    record_title_key = "name"
    record_id_key = "id"
    on_add = "create"
    on_change = "meter"
    record_actions = [{callback = "reset", label = {en = "Reset mix", ja = "ミックスを戻す"}}]
    item_fields = [
        { key = "name", label = "Name", widget = "text_input" },
        { key = "left", label = "Left", widget = "slider", initial = 4, reset = true },
        { key = "right", label = "Right", widget = "slider", initial = 6 }
    ]
"#;

fn key(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        modifiers: Modifiers::NONE,
        repeat: false,
    }
}

#[test]
fn record_keyboard_and_draft_lifecycle() {
    let schema = crate::schema::parse(MIX).unwrap();
    schema.validate().unwrap();
    let field = &schema.tabs[0].fields.as_ref().unwrap()[0];
    let mut validation = ValidationEngine::compile(&schema).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mix.toml");
    std::fs::write(&path, "items = [{id='old', name='Mix', left=8, right=9}]").unwrap();
    let mut config = ConfigStore::load(&path).unwrap();
    let (send, calls) = mpsc::channel();
    crate::set_record_hook(move |draft| {
        send.send((
            draft.callback.clone(),
            draft.id.clone(),
            draft.record.clone(),
            draft.values.clone(),
        ))
        .unwrap();
        let (a, b) = if draft.callback == "create" {
            (14., 16.)
        } else {
            (0., 0.)
        };
        vec![("left".into(), Number(a)), ("right".into(), Number(b))]
    });
    let (images, previews) = mpsc::channel();
    crate::set_on_change(move |change| {
        images.send(change.values.clone()).unwrap();
        Some(crate::Preview {
            width: 1,
            height: 1,
            rgba: vec![255; 4],
        })
    });
    let id = crate::record::add(field, "items", &mut config).unwrap();
    let (callback, created, _, initial) = calls.try_recv().unwrap();
    assert_eq!((callback.as_str(), &created), ("create", &id));
    assert_eq!(initial[1].1, "4");
    assert_eq!(initial[2].1, "6");
    config.set_str("items[1].name", "Mix");
    config.save().unwrap();
    let ctx = egui::Context::default();
    setup_fonts(&ctx);
    setup_style(&ctx);
    let mut frame = |config: &mut ConfigStore, events| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(570., 460.),
            )),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Put the second header near the bottom of the viewport.
                    ui.add_space(320.);
                    render_record_list(
                        ui,
                        field,
                        "items",
                        &schema,
                        &mut validation,
                        config,
                        &mut HashMap::new(),
                        &mut None,
                        theme::current().accent,
                    );
                });
            });
        });
        output
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) if s.clip_rect.contains(t.visual_bounding_rect().center()) => {
                    Some((t.galley.job.text.clone(), t.visual_bounding_rect().center()))
                }
                _ => None,
            })
            .collect::<HashMap<_, _>>()
    };
    let mut click = |config: &mut ConfigStore, label: &str| {
        let mut labels = HashMap::new();
        for _ in 0..18 {
            labels = frame(config, vec![]);
        }
        let pos = labels[label];
        for pressed in [true, false] {
            frame(
                config,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    };
    click(&mut config, "2. Mix");
    // The reset button was below the viewport before expansion.
    click(&mut config, "↺");
    assert_eq!(config.get_number("items[1].left"), Some(4.));
    click(&mut config, "↑");
    assert_eq!(config.get_str("items[0].id"), Some(id.as_str()));
    let label = field.record_actions[0].label.get();
    for _ in 0..20 {
        let labels = frame(&mut config, vec![key(Key::Tab, true), key(Key::Tab, false)]);
        let focused = ctx
            .memory(|m| m.focused())
            .and_then(|id| ctx.read_response(id));
        if focused.is_some_and(|r| r.rect.height() < 42.0 && r.rect.contains(labels[label])) {
            frame(
                &mut config,
                vec![key(Key::Enter, true), key(Key::Enter, false)],
            );
            break;
        }
    }
    let (callback, selected, record, before) = calls.try_recv().unwrap();
    assert_eq!(
        (callback.as_str(), &selected, record.as_str()),
        ("reset", &id, "items[0]")
    );
    assert_eq!(before[1].1, "4");
    assert_eq!(before[2].1, "16");
    assert_eq!(config.get_number("items[0].left"), Some(0.));
    assert_eq!(config.get_number("items[1].left"), Some(8.));
    frame(&mut config, vec![]);
    assert_eq!(previews.try_iter().last().unwrap()[2].1, "0");
    assert!(calls.try_recv().is_err());
    let mut cancelled = ConfigStore::load(&path).unwrap();
    frame(&mut cancelled, vec![]);
    assert_eq!(cancelled.get_number("items[1].left"), Some(14.));
    config.save().unwrap();
    config.reload().unwrap();
    frame(&mut config, vec![]);
    assert_eq!(config.get_number("items[0].right"), Some(0.));
    assert_eq!(config.get_str("items[1].id"), Some("old"));
    assert!(calls.try_recv().is_err());
}
