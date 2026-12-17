//! Original synthetic sequences and packages built in memory for these checks.
use craft_plugin_review::{
    inspection::{MAX_ITEMS, MAX_LABEL_BYTES, Rules},
    suite::Suite,
    tool::{Command, Tool},
};
use filmcraft_engine::{
    Session,
    inspection_plugin::{Consent, Package, Target},
    library::Catalog,
};
use filmcraft_project::{ClipId, Sequence};
use serde_json::json;
use std::{path::Path, sync::Arc};

fn package() -> Vec<u8> {
    Tool {
        schema: "craft.tool.1".into(),
        id: "org.example.inspect".into(),
        title: "Inspect".into(),
        version: [1, 0, 0],
        command: Command::Inspect(Rules { locked: true, max_pixels: 1, max_items: 1, ..Rules::default() }),
    }
    .pack()
    .unwrap()
}

fn sequence() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Layout", "video":1, "audio":1})).unwrap();
    let q = change(&mut s);
    q.video_tracks[0].name = "Scene".into();
    q.video_tracks[0].locked = true;
    q.audio_tracks[0].name = " scene ".into();
    q.audio_tracks[0].muted = true;
    s
}

fn change(s: &mut Session) -> &mut Sequence {
    Arc::make_mut(&mut s.project).sequence_mut(s.state.active_sequence.unwrap()).unwrap()
}

fn review(s: &mut Session, path: &Path) -> Consent {
    Target::capture(s).unwrap().open(s, Package::File(path)).unwrap()
}

#[test]
fn navigation_resolves_local_track_numbers_without_editing_or_leaking_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inspection.craftplugin");
    std::fs::write(&path, package()).unwrap();
    let mut s = sequence();
    let before = (s.revision, s.history.undo.len(), s.playhead(), s.state.selection.clone());
    let project = s.project.clone();
    let results = review(&mut s, &path).inspect(&s).unwrap();
    let report = results.report(&s).unwrap();
    assert_eq!(report.checked, 2);
    assert!(report.findings.iter().all(|f| !f.message.to_lowercase().contains("scene")));
    assert_eq!(report.findings.iter().filter(|f| f.index.is_none()).count(), 2);
    for audio in [true, false] {
        let index = report.findings.iter().position(|f| f.index == Some(usize::from(audio))).unwrap();
        let row = results.row(&s, index).unwrap();
        let track = row.track.unwrap();
        assert_eq!((track.audio, track.number), (audio, 1));
        assert_eq!(track.name, if audio { " scene " } else { "Scene" });
        assert!(row.message.contains("Duplicate"));
        assert!(row.message.contains(if audio { "Hidden" } else { "Locked" }));
    }
    assert!(results.row(&s, report.findings.len()).is_err());
    assert!(Arc::ptr_eq(&project, &s.project));
    assert_eq!(before, (s.revision, s.history.undo.len(), s.playhead(), s.state.selection.clone()));
}

#[test]
fn selection_round_trip_snapshot_detachment_and_reimport_revoke_access() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inspection.craftplugin");
    std::fs::write(&path, package()).unwrap();
    let mut s = sequence();
    let pending = review(&mut s, &path);
    s.replace_timeline_selection(vec![ClipId(77)]);
    s.replace_timeline_selection(vec![]);
    assert!(pending.inspect(&s).is_err());
    let results = review(&mut s, &path).inspect(&s).unwrap();
    change(&mut s).audio_tracks[0].muted = false;
    assert!(results.row(&s, 0).is_err());
    let results = review(&mut s, &path).inspect(&s).unwrap();
    let pending = review(&mut s, &path);
    assert!(results.report(&s).is_err());
    s.compare_plugin_receipt("invalid").unwrap();
    assert!(pending.inspect(&s).is_err());
    let results = review(&mut s, &path).inspect(&s).unwrap();
    s.execute("file.newProject", json!({"force":true})).unwrap();
    assert!(results.report(&s).is_err());
}

#[test]
fn suite_member_requires_unchanged_outer_package_at_inspect() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("suite.craftplugin");
    let make =
        |title: &str| Suite::build("org.example.layout", title, [1, 0, 0], &[package(), craft_plugin_review::card::Card::guest().pack().unwrap()]).unwrap();
    std::fs::write(&path, make("Layout")).unwrap();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.into_iter().find(|e| e.descriptor.status.id == "org.example.inspect").unwrap();
    let mut s = sequence();
    let target = Target::capture(&s).unwrap();
    assert!(target.open(&mut s, Package::Library(&entry)).unwrap().inspect(&s).is_ok());
    let pending = target.open(&mut s, Package::Library(&entry)).unwrap();
    std::fs::write(&path, make("Changed")).unwrap();
    assert!(pending.inspect(&s).is_err());
}

#[test]
fn combined_limits_never_return_partial_results() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inspection.craftplugin");
    std::fs::write(&path, package()).unwrap();
    let mut s = sequence();
    change(&mut s).video_tracks[0].name = "a".repeat(MAX_LABEL_BYTES);
    assert!(review(&mut s, &path).inspect(&s).is_err());
    let q = change(&mut s);
    q.video_tracks[0].name.clear();
    let video = q.video_tracks[0].clone();
    q.video_tracks.resize(MAX_ITEMS, video);
    assert!(review(&mut s, &path).inspect(&s).is_err());
}
