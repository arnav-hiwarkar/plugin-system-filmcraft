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
use filmcraft_project::{ClipId, MarkerId, MarkerKind, Sequence};
use filmcraft_time::Tick;
use serde_json::json;
use std::{path::Path, sync::Arc};

fn package() -> Vec<u8> {
    tool(Command::Inspect(Rules { locked: true, max_pixels: 1, max_items: 1, ..Rules::default() }))
}

fn cleanup_package() -> Vec<u8> {
    tool(Command::RemoveMarker { prefix: "Draft ·".into() })
}

fn tool(command: Command) -> Vec<u8> {
    Tool { schema: "craft.tool.1".into(), id: "org.example.inspect".into(), title: "Inspect".into(), version: [1, 0, 0], command }.pack().unwrap()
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

fn add(s: &mut Session, name: &str) -> MarkerId {
    let result = s.execute("markers.add", json!({"name":name, "frame":10, "comment":"Private text", "author":"Editor", "color":"#123456"})).unwrap();
    MarkerId(result["marker"].as_u64().unwrap())
}

#[test]
fn cleanup_is_a_separate_choice_and_removes_only_the_reviewed_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cleanup.craftplugin");
    let mut s = sequence();
    let first = add(&mut s, "Draft · One");
    let second = add(&mut s, "Draft · One");
    add(&mut s, "draft · One");
    add(&mut s, "A Draft · One");
    for kind in [MarkerKind::Chapter, MarkerKind::FlashCue, MarkerKind::Segmentation, MarkerKind::WebLink] {
        add(&mut s, "Draft · Other");
        change(&mut s).markers.last_mut().unwrap().kind = kind;
    }
    add(&mut s, "Draft · Range");
    change(&mut s).markers.last_mut().unwrap().duration = Tick(1);
    add(&mut s, "Draft · Link");
    change(&mut s).markers.last_mut().unwrap().url = "https://example.org".into();
    let referenced = add(&mut s, "Draft · Referenced");
    change(&mut s).video_tracks[0].mixer.output = Some(filmcraft_project::TrackId(referenced.0));
    let before = s.project.clone();
    let steps = s.history.undo.len();
    std::fs::write(&path, package()).unwrap();
    assert!(review(&mut s, &path).cleanup(&s).is_err());
    std::fs::write(&path, cleanup_package()).unwrap();
    assert!(review(&mut s, &path).inspect(&s).is_err());
    assert!(review(&mut s, &path).cleanup(&s).unwrap().confirm(&mut s).is_err());
    let mut pending = review(&mut s, &path).cleanup(&s).unwrap();
    assert!(pending.selected().is_none());
    assert_eq!(pending.choices().iter().map(|m| m.id).collect::<Vec<_>>(), [first, second]);
    pending.select(first).unwrap();
    assert!(pending.select(referenced).is_err());
    assert!(pending.confirm(&mut s).is_err());
    assert!(Arc::ptr_eq(&before, &s.project));
    let mut pending = review(&mut s, &path).cleanup(&s).unwrap();
    pending.select(second).unwrap();
    assert_eq!(pending.selected().unwrap(), &s.active_sequence().unwrap().markers[1]);
    pending.confirm(&mut s).unwrap();
    let mut expected = (*before).clone();
    expected.sequence_mut(s.state.active_sequence.unwrap()).unwrap().markers.remove(1);
    assert_eq!(*s.project, expected);
    assert_eq!(s.history.undo.len(), steps + 1);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(*s.project, expected);
}

#[test]
fn cleanup_rechecks_file_suite_selection_snapshot_and_close_at_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cleanup.craftplugin");
    let mut s = sequence();
    let id = add(&mut s, "Draft · Private");
    let steps = s.history.undo.len();
    std::fs::write(&path, cleanup_package()).unwrap();
    for step in 0..4 {
        let mut pending = review(&mut s, &path).cleanup(&s).unwrap();
        pending.select(id).unwrap();
        match step {
            0 => s.clear_plugin_review(),
            1 => {
                s.replace_timeline_selection(vec![ClipId(77)]);
                s.replace_timeline_selection(vec![]);
            }
            2 => change(&mut s).markers[0].comment.clear(),
            _ => std::fs::write(&path, package()).unwrap(),
        }
        let before = s.project.clone();
        assert!(pending.confirm(&mut s).is_err());
        assert!(Arc::ptr_eq(&before, &s.project));
    }
    let suite = |title: &str| {
        Suite::build("org.example.notes", title, [1, 0, 0], &[cleanup_package(), craft_plugin_review::card::Card::guest().pack().unwrap()]).unwrap()
    };
    std::fs::write(&path, suite("Notes")).unwrap();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.into_iter().find(|e| e.descriptor.status.id == "org.example.inspect").unwrap();
    let mut pending = Target::capture(&s).unwrap().open(&mut s, Package::Library(&entry)).unwrap().cleanup(&s).unwrap();
    pending.select(id).unwrap();
    std::fs::write(&path, suite("Changed")).unwrap();
    assert!(pending.confirm(&mut s).is_err());
    assert_eq!(s.history.undo.len(), steps);
    assert_eq!(s.active_sequence().unwrap().markers[0].id, id);
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.into_iter().find(|e| e.descriptor.status.id == "org.example.inspect").unwrap();
    let mut fresh = Target::capture(&s).unwrap().open(&mut s, Package::Library(&entry)).unwrap().cleanup(&s).unwrap();
    fresh.select(id).unwrap();
    fresh.confirm(&mut s).unwrap();
    assert!(s.active_sequence().unwrap().markers.is_empty());
}

#[test]
fn cleanup_refuses_ambiguous_or_oversized_lists_and_disabled_undo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cleanup.craftplugin");
    std::fs::write(&path, cleanup_package()).unwrap();
    let mut s = sequence();
    let id = add(&mut s, "Draft · One");
    let mut pending = review(&mut s, &path).cleanup(&s).unwrap();
    pending.select(id).unwrap();
    let limit = std::mem::replace(&mut s.history.limit, 0);
    assert!(pending.confirm(&mut s).is_err());
    s.history.limit = limit;
    let marker = change(&mut s).markers[0].clone();
    change(&mut s).markers.push(marker.clone());
    assert!(review(&mut s, &path).cleanup(&s).is_err());
    change(&mut s).markers.truncate(1);
    change(&mut s).markers[0].start = Tick(i64::MAX);
    assert!(review(&mut s, &path).cleanup(&s).is_err());
    change(&mut s).markers[0] = marker.clone();
    change(&mut s).markers[0].comment = "a".repeat(65537);
    assert!(review(&mut s, &path).cleanup(&s).is_err());
    change(&mut s).markers = vec![marker; MAX_ITEMS + 1];
    assert!(review(&mut s, &path).cleanup(&s).is_err());
}
