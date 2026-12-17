use craft_plugin_review::card::Card;
use filmcraft_engine::{
    Session,
    card_plugin::{Enabled, Package, Target, Values},
};
use filmcraft_project::{
    ParamValue, TrackItem, Transition, TransitionId,
    gtemplate::{ControlKind, layer_uid},
};
use filmcraft_time::Tick;
use serde_json::json;
use std::sync::Arc;

fn scene() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Titles","width":640,"height":360})).unwrap();
    for _ in 0..2 {
        s.execute("graphics.template.apply", json!({"template":"builtin:callout-tag"})).unwrap();
    }
    s
}

fn selected(s: &Session) -> &TrackItem {
    s.active_sequence().unwrap().find_item(s.state.selection[0]).unwrap().1
}

fn change(s: &mut Session, f: impl FnOnce(&mut TrackItem)) {
    let id = s.state.selection[0];
    s.edit_sequence("Edit title", |q, _, _| {
        f(q.find_item_mut(id).unwrap().1);
        Ok(())
    })
    .unwrap();
}

fn enable(s: &mut Session) -> (tempfile::TempDir, Enabled) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.craftplugin");
    std::fs::write(&path, Card::guest().pack().unwrap()).unwrap();
    let enabled = Package::load(s, &path).unwrap().enable(s, &Target::capture(s).unwrap(), "text", "show_dot").unwrap();
    (dir, enabled)
}

fn values() -> Values {
    Values { headline: "Zoë".into(), badge: false }
}

#[test]
fn fills_only_the_selected_copy_and_survives_without_the_package() {
    let mut s = scene();
    change(&mut s, |it| {
        let meta = it.graphic.as_mut().unwrap();
        meta.intro = Tick(123);
        meta.outro = Tick(456);
        meta.design_duration = it.duration;
        let controls = &mut meta.template.as_mut().unwrap().controls;
        controls.reverse();
        for c in controls {
            c.name = "Same label".into()
        }
    });
    let before = s.project.clone();
    let history = s.history.undo.len();
    let (package_dir, mut e) = enable(&mut s);
    let v = values();
    let frame = e.preview(&s, &v).unwrap();
    assert!(frame.rgba.chunks_exact(4).any(|pixel| pixel[3] != 0));
    assert!(Arc::ptr_eq(&before, &s.project));
    assert_eq!(history, s.history.undo.len());
    let mut expected = (*before).clone();
    let seq = s.state.active_sequence.unwrap();
    let clip = selected(&s).id;
    let it = expected.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap().1;
    for layer in &mut it.effects {
        match layer_uid(layer) {
            2 => layer.params.get_mut("text").unwrap().value = ParamValue::Text(v.headline.clone()),
            3 => layer.enabled = v.badge,
            _ => {}
        }
    }
    e.apply(&mut s, &v).unwrap();
    drop(package_dir);
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(s.project.to_json(), expected.to_json());
    s.undo().unwrap();
    assert_eq!(s.project.to_json(), before.to_json());
    s.redo().unwrap();
    let reopened = filmcraft_format::decode(&filmcraft_format::encode(&s.project, false)).unwrap().project;
    let saved = reopened.sequence(seq).unwrap().find_item(clip).unwrap().1;
    let text = saved.effects.iter().find(|e| layer_uid(e) == 2).unwrap();
    assert_eq!(text.params["text"].value, ParamValue::Text(v.headline));
    assert!(!saved.effects.iter().find(|e| layer_uid(e) == 3).unwrap().enabled);
}

#[test]
fn invalid_template_bindings_are_ineligible() {
    for case in 0..8 {
        let mut s = scene();
        change(&mut s, |it| {
            let controls = &mut it.graphic.as_mut().unwrap().template.as_mut().unwrap().controls;
            let e = it.effects.iter_mut().find(|e| layer_uid(e) == 2).unwrap();
            match case {
                0 => controls[0].layer = 999,
                1 => controls[0].kind = ControlKind::Checkbox,
                2 => controls[0].id = "show_dot".into(),
                3 => e.params.get_mut("text").unwrap().value = ParamValue::Bool(true),
                4 => e.params.get_mut("text").unwrap().put_keyframe(Tick::ZERO, ParamValue::Text("key".into())),
                5 => e.layer.as_mut().unwrap().runs.push(Default::default()),
                6 => e.layer.as_mut().unwrap().uid = 3,
                _ => controls.iter_mut().find(|c| c.id == "show_dot").unwrap().layer = 2,
            }
        });
        assert!(Target::capture(&s).is_err(), "case {case}");
    }
}

#[test]
fn edits_after_preview_never_partially_commit() {
    for case in 0..5 {
        let mut s = scene();
        let (_package, mut e) = enable(&mut s);
        let mut v = values();
        e.preview(&s, &v).unwrap();
        match case {
            0 => {
                let selection = s.state.selection.clone();
                s.replace_timeline_selection(vec![]);
                s.replace_timeline_selection(selection);
            }
            1 => {
                let track = s.active_sequence().unwrap().find_item(selected(&s).id).unwrap().0;
                s.edit_sequence("Lock", |q, _, _| {
                    q.all_tracks_mut().find(|t| t.id == track).unwrap().locked = true;
                    Ok(())
                })
                .unwrap();
            }
            2 => {
                change(&mut s, |it| it.name.push('!'));
                s.undo().unwrap();
            }
            3 => v.badge = !v.badge,
            _ => change(&mut s, |it| it.graphic.as_mut().unwrap().template.as_mut().unwrap().controls.clear()),
        }
        let before = s.project.clone();
        let history = s.history.undo.len();
        assert!(e.apply(&mut s, &v).is_err());
        assert!(Arc::ptr_eq(&before, &s.project));
        assert_eq!(s.history.undo.len(), history);
    }
}

#[test]
fn cancellation_noop_and_incidental_transition_cleanup_leave_history_alone() {
    let mut s = scene();
    let history = s.history.undo.len();
    let (_package, mut e) = enable(&mut s);
    assert!(e.preview(&s, &e.original().clone()).is_err());
    e.preview(&s, &values()).unwrap();
    drop(e);
    assert_eq!(s.history.undo.len(), history);
    let seq = s.state.active_sequence.unwrap();
    let effect = selected(&s).effects[0].clone();
    Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap().video_tracks[0].transitions.push(Transition {
        id: TransitionId(901),
        effect,
        start: Tick::ZERO,
        duration: Tick(100),
        from: None,
        to: None,
        align: Default::default(),
        reverse: false,
    });
    let before = s.project.clone();
    let (_package, mut e) = enable(&mut s);
    e.preview(&s, &values()).unwrap();
    assert!(e.apply(&mut s, &values()).unwrap_err().contains("orphan"));
    assert!(Arc::ptr_eq(&before, &s.project));
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn replacement_at_the_same_path_requires_new_review() {
    let mut s = scene();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.craftplugin");
    let mut card = Card::guest();
    std::fs::write(&path, card.pack().unwrap()).unwrap();
    let package = Package::load(&mut s, &path).unwrap();
    card.headline.default = "Another guest".into();
    std::fs::write(&path, card.pack().unwrap()).unwrap();
    assert!(package.enable(&s, &Target::capture(&s).unwrap(), "text", "show_dot").is_err());
}

#[test]
fn refuses_shared_masters_and_does_not_reuse_a_failed_preview() {
    let mut s = scene();
    let (_package, mut e) = enable(&mut s);
    let before = s.project.clone();
    let v = values();
    e.preview(&s, &v).unwrap();
    let invalid = Values { headline: "é".repeat(100), badge: true };
    assert!(e.preview(&s, &invalid).is_err());
    assert!(e.apply(&mut s, &v).is_err());
    assert!(Arc::ptr_eq(&before, &s.project));
    s.execute("graphics.upgradeToSourceGraphic", json!({})).unwrap();
    assert!(Target::capture(&s).is_err());
}

#[test]
fn library_replacement_revokes_the_private_card_even_when_open_fails() {
    use filmcraft_engine::{
        library::{Catalog, Route},
        multicam::dialogue,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.craftplugin");
    let bytes = Card::guest().pack().unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let mut s = scene();
    let before = s.project.clone();
    let history = s.history.undo.len();
    for case in 0..6 {
        let package = Package::from_entry(&mut s, &entry).unwrap();
        assert!(!package.offer().status.enabled);
        let mut enabled = package.enable(&s, &Target::capture(&s).unwrap(), "text", "show_dot").unwrap();
        enabled.preview(&s, &values()).unwrap();
        match case {
            0 => s.clear_plugin_review(),
            1 => assert!(!dialogue::import_bundled(&mut s).unwrap().enabled),
            2 => assert!(s.import_library_entry(&entry, Route::Dialogue).is_err()),
            3 => assert!(Package::load(&mut s, &dir.path().join("missing.craftplugin")).is_err()),
            4 => {
                let mut replacement = Card::guest();
                replacement.headline.default = "Another guest".into();
                std::fs::write(&path, replacement.pack().unwrap()).unwrap();
                assert!(Package::from_entry(&mut s, &entry).is_err());
                std::fs::write(&path, &bytes).unwrap();
            }
            _ => assert!(!Package::from_entry(&mut s, &entry).unwrap().offer().status.enabled),
        }
        assert!(enabled.check(&s).is_err());
        assert!(enabled.apply(&mut s, &values()).is_err());
        assert!(Arc::ptr_eq(&before, &s.project));
        assert_eq!(history, s.history.undo.len());
    }
}

#[test]
fn selecting_a_card_in_a_suite_binds_the_exact_outer_revision() {
    use craft_plugin_review::suite::Suite;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("titles.craftplugin");
    let make = |name: &str| {
        let mut another = Card::guest();
        another.id = "org.example.second".into();
        another.title = name.into();
        Suite::build("org.example.titles", "Titles", [1, 0, 0], &[another.pack().unwrap(), Card::guest().pack().unwrap()]).unwrap()
    };
    std::fs::write(&path, make("First")).unwrap();
    let entry = filmcraft_engine::library::Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let mut s = scene();
    let target = Target::capture(&s).unwrap();
    let open = |s: &mut Session| Package::from_entry(s, &entry).unwrap();
    assert!(open(&mut s).enable(&s, &target, "text", "show_dot").is_ok());
    let reviewed = open(&mut s);
    std::fs::write(&path, make("Replacement")).unwrap();
    assert!(reviewed.enable(&s, &target, "text", "show_dot").is_err());
}
