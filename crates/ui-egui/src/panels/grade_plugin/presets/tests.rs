use super::*;
use crate::framework::{HostServices, install_headless_with};
use craft::host::{PickKind, ScriptedFiles};
use craft::window::system::NoWindows;
use filmcraft_engine::{PluginReviewStatus, Session};
use std::sync::Arc;

fn status() -> PluginReviewStatus {
    PluginReviewStatus {
        id: "custom.color".into(),
        version: [1, 2, 0],
        digest: "b".repeat(64),
        schema: "recipe",
        finishes: vec!["preview"],
        comparison: None,
        enabled: true,
    }
}

fn desktop() -> (egui::Context, FilmcraftApp, Arc<ScriptedFiles>) {
    let ctx = egui::Context::default();
    let files = Arc::new(ScriptedFiles::held());
    let services = HostServices { files: files.clone(), ..HostServices::headless() };
    install_headless_with(&ctx, Arc::new(NoWindows), services);
    let app = FilmcraftApp::new(Session::default(), &ctx);
    (ctx, app, files)
}

#[test]
fn native_save_and_load_answers_wait_for_separate_confirmation() {
    let (ctx, mut app, files) = desktop();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preset.json");
    let mut review = Review::default();
    let mut draft = [0.25, 0.5, 0.75, 0.0, 1.0, 0.125];
    let saved = draft;
    review.request = Some(review.files.request(true, &status(), &[], &draft).unwrap());
    review.pump(&mut app, &ctx);
    app.poll_native_dialog(&ctx);
    let save = &files.requests()[0];
    assert_eq!(save.kind, PickKind::Save);
    assert_eq!(save.file_name.as_deref(), Some("preset.json"));
    assert_eq!(save.filters[0].extensions, ["json"]);
    assert!(files.answer(Picked::Saved { path: path.clone(), file_type: None }).is_some());
    app.poll_native_dialog(&ctx);
    review.pump(&mut app, &ctx);
    assert!(!path.exists());
    assert!(review.pending());
    assert!(!review.files.confirm(&status(), &[], &mut draft).unwrap());
    assert!(path.is_file());
    assert!(!review.pending());

    draft = [0.0; 6];
    review.request = Some(review.files.request(false, &status(), &[], &draft).unwrap());
    review.pump(&mut app, &ctx);
    app.poll_native_dialog(&ctx);
    assert_eq!(files.requests()[1].kind, PickKind::Open);
    assert!(files.answer(Picked::Paths(vec![path])).is_some());
    app.poll_native_dialog(&ctx);
    review.pump(&mut app, &ctx);
    assert!(!review.files.confirm(&status(), &[], &mut draft).unwrap());
    assert_eq!(draft, [0.0; 6]);
    assert!(review.pending());
    assert!(review.files.confirm(&status(), &[], &mut draft).unwrap());
    assert_eq!(draft, saved);
    assert!(!review.pending());
}

#[test]
fn automation_cannot_launch_and_retired_answers_cannot_cancel_a_new_choice() {
    let (ctx, mut app, files) = desktop();
    let mut review = Review::default();
    let old = review.files.request(false, &status(), &[], &[0.0; 3]).unwrap();
    review.request = Some(old.clone());
    app.synthetic_pass = true;
    review.pump(&mut app, &ctx);
    assert!(!app.pending_pick());
    app.synthetic_pass = false;
    app.control_input_only = true;
    review.pump(&mut app, &ctx);
    assert!(!app.pending_pick());
    app.control_input_only = false;
    review.pump(&mut app, &ctx);
    app.poll_native_dialog(&ctx);
    review.request = review.files.retry();
    review.pump(&mut app, &ctx);
    assert_eq!(files.requests().len(), 1);
    assert!(old.live());
    review.retire(&mut app);
    assert!(!old.live());
    assert!(!app.pending_pick());
    let new = review.files.request(true, &status(), &[], &[1.0; 3]).unwrap();
    review.answer(old, Picked::Cancelled);
    assert!(new.live());
    review.answer(new.clone(), Picked::Cancelled);
    assert!(!new.live());
}

#[test]
fn refusal_preserves_an_unrelated_picker_and_allows_another_attempt() {
    let (ctx, mut app, _) = desktop();
    app.pick(PickRequest::save("project"), |_, _| {}).unwrap();
    let mut review = Review::default();
    let token = review.files.request(false, &status(), &[], &[0.0; 3]).unwrap();
    review.request = Some(token.clone());
    review.pump(&mut app, &ctx);
    assert!(!token.live());
    assert!(!review.pending());
    assert!(review.files.message().is_some());
    review.retire(&mut app);
    assert!(app.pending_pick());
    assert!(review.files.request(false, &status(), &[], &[0.0; 3]).is_ok());
}

#[test]
fn dropping_the_preset_review_releases_its_native_request() {
    let (ctx, mut app, files) = desktop();
    let mut review = Review::default();
    review.request = Some(review.files.request(true, &status(), &[], &[0.0; 3]).unwrap());
    review.pump(&mut app, &ctx);
    app.poll_native_dialog(&ctx);
    assert_eq!(files.open(), 1);
    drop(review);
    app.poll_native_dialog(&ctx);
    assert_eq!(files.open(), 0);
    assert!(!app.pending_pick());
    assert!(files.written().is_empty());
}
