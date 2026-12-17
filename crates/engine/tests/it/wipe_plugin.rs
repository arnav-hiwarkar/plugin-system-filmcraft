//! Solid test frames generated here. The blue incoming shot has a different source clock.
use craft_field::frames::Wipe;
use craft_plugin_review::tool::{Command, Tool};
use filmcraft_engine::{
    Session,
    wipe_plugin::{Alignment, Consent, Package, Preview, Target, Timing},
};
use filmcraft_time::Tick;
use serde_json::json;
use std::{path::Path, sync::mpsc};

fn scene(dir: &Path) -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Wipe","width":320,"height":180,"fps":25,"video":1})).unwrap();
    for (name, color, start) in [("red.png", [255u8, 0, 0, 255], 0), ("blue.png", [0, 0, 255, 255], 10)] {
        let path = dir.join(name);
        image::RgbaImage::from_pixel(320, 180, image::Rgba(color)).save(&path).unwrap();
        let id = s.execute("file.import", json!({"paths":[path]})).unwrap()["items"][0].as_u64().unwrap();
        s.execute("timeline.place", json!({"item":id,"track":"V1","seconds":start})).unwrap();
    }
    let pair = s
        .edit_sequence("Trim both shots", |q, _, _| {
            let items = &mut q.video_tracks[0].items;
            items[0].start = Tick::ZERO;
            items[0].duration = Tick::from_units(1, 1);
            items[1].start = items[0].end();
            items[1].source_in = Tick::from_units(1, 2);
            items[1].duration = items[0].duration;
            Ok([items[1].id.0, items[0].id.0])
        })
        .unwrap();
    s.execute("timeline.select", json!({"clips":pair})).unwrap();
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.wipe-test".into(),
        version: [1, 0, 0],
        title: "Wipe Test".into(),
        command: Command::Wipe(Wipe { softness: 0.18, slant: 0.35, reverse: true }),
    };
    std::fs::write(dir.join("wipe.craftplugin"), tool.pack().unwrap()).unwrap();
    s
}

fn review(s: &mut Session, dir: &Path) -> Preview {
    timed_review(s, dir, Timing::default())
}

fn timed_review(s: &mut Session, dir: &Path, timing: Timing) -> Preview {
    let consent = Target::with_timing(s, timing).unwrap().open(s, Package::File(&dir.join("wipe.craftplugin"))).unwrap();
    assert!(!consent.package().status.enabled);
    render_review(s, consent)
}

fn render_review(s: &Session, consent: Consent) -> Preview {
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tx, rx) = mpsc::channel();
    let job = consent
        .preview(s, move || {
            let _ = tx.send(());
        })
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    let result = job.poll().unwrap().unwrap();
    assert_eq!(job.completed(), result.samples().len());
    result
}

#[test]
fn exhausted_project_ids_cannot_publish_an_unloadable_wipe() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    std::sync::Arc::make_mut(&mut s.project).next_id = filmcraft_project::Project::MAX_NEXT_ID;
    let before = s.project.clone();
    let history = s.history.undo.len();
    let preview = review(&mut s, dir.path());
    assert!(preview.apply(&mut s).unwrap_err().contains("project ID limit"));
    assert!(std::sync::Arc::ptr_eq(&before, &s.project));
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn mirrored_wipe_uses_both_clips_and_survives_without_package() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let history = s.history.undo.len();
    let preview = review(&mut s, dir.path());
    let samples = preview.samples().to_vec();
    assert_eq!(samples.len(), 3);
    assert_eq!(s.history.undo.len(), history);
    preview.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    assert!(Target::capture(&s).is_err());
    let path = dir.path().join("edit.fcproj");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().video_tracks[0].transitions.is_empty());
    std::fs::remove_file(dir.path().join("wipe.craftplugin")).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":path})).unwrap();
    let cut = Tick::from_units(1, 1);
    let mid = fresh.try_render_program_at(1.0, cut).unwrap();
    assert!(mid.get(20, 90)[0] > 0.9 && mid.get(300, 90)[2] > 0.9);
    for (offset, (_, expected)) in [-3, 0, 3].into_iter().zip(samples) {
        let frame = fresh.try_render_program_at(1.0, cut + fresh.sequence_rate().tick_of(offset)).unwrap();
        assert_eq!(frame.over_black_rgba8(), expected);
    }
}

#[test]
fn revoked_review_changed_media_and_missing_handles_leave_the_cut_alone() {
    for name in ["red.png", "blue.png"] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = scene(dir.path());
        let history = s.history.undo.len();
        let cancelled = review(&mut s, dir.path());
        s.clear_plugin_review();
        assert!(cancelled.apply(&mut s).is_err());
        let stale = review(&mut s, dir.path());
        std::fs::write(dir.path().join(name), b"changed").unwrap();
        assert!(stale.apply(&mut s).is_err());
        assert_eq!(s.history.undo.len(), history);
    }
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let stale = review(&mut s, dir.path());
    s.edit_sequence("Remove incoming handle", |q, _, _| {
        q.video_tracks[0].items[1].source_in = Tick::ZERO;
        Ok(())
    })
    .unwrap();
    assert!(stale.apply(&mut s).is_err());
    assert!(Target::capture(&s).is_err());
    assert!(s.active_sequence().unwrap().video_tracks[0].transitions.is_empty());
}

#[test]
fn checked_render_reads_each_source_clock_and_refuses_a_missing_handle() {
    use filmcraft_frame::{AudioBuffer, VideoFrame};
    use filmcraft_media::{FrameRequest, MediaInfo, MediaSource, SharedSource};
    use filmcraft_render::{SourceProvider, optics::checked_frame, render_sequence};
    use std::sync::{Arc, Mutex};
    struct Recorded {
        source: SharedSource,
        times: Mutex<Vec<Tick>>,
    }
    impl MediaSource for Recorded {
        fn info(&self) -> &MediaInfo {
            self.source.info()
        }
        fn video_frame(&self, req: FrameRequest) -> filmcraft_media::Result<Arc<VideoFrame>> {
            self.times.lock().unwrap().push(req.time);
            self.source.video_frame_online(req)
        }
        fn audio(&self, start: i64, frames: usize, rate: u32) -> filmcraft_media::Result<AudioBuffer> {
            self.source.audio(start, frames, rate)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let clips = &s.active_sequence().unwrap().video_tracks[0].items;
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let sources = [&clips[0], &clips[1]].map(|clip| Arc::new(Recorded { source: provider.source(clip.item).unwrap(), times: Mutex::new(Vec::new()) }));
    let render = |provider: &dyn SourceProvider| checked_frame(provider, |p| render_sequence(&s.project, seq, Tick::from_units(1, 1), Default::default(), p));
    render(&|id| -> Option<SharedSource> {
        let index = clips.iter().position(|clip| clip.item == id)?;
        Some(sources[index].clone())
    })
    .unwrap();
    assert_eq!(*sources[0].times.lock().unwrap(), vec![Tick::from_units(1, 1)]);
    assert_eq!(*sources[1].times.lock().unwrap(), vec![Tick::from_units(1, 2)]);
    assert!(render(&|id| if id == clips[0].item { provider.source(id) } else { None }).is_err());
}

#[test]
fn asymmetric_wipes_use_only_the_required_handle_and_revoke_prior_review() {
    for (align, before) in [(Alignment::StartAtCut, 0), (Alignment::CenterAtCut, 3), (Alignment::EndAtCut, 7)] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = scene(dir.path());
        let timing = Timing { frames: 7, align };
        let rate = s.sequence_rate();
        s.edit_sequence("Leave just the reviewed head", |q, _, _| {
            q.video_tracks[0].items[1].source_in = rate.tick_of(before);
            Ok(())
        })
        .unwrap();
        let history = s.history.undo.len();
        assert!(Target::with_timing(&s, Timing { frames: before + 1, align: Alignment::EndAtCut }).is_err());
        assert!(Target::with_timing(&s, Timing { frames: 26, align: Alignment::StartAtCut }).is_err());
        let old = timed_review(&mut s, dir.path(), Timing { frames: 4, align: Alignment::StartAtCut });
        let preview = timed_review(&mut s, dir.path(), timing);
        assert!(old.apply(&mut s).is_err());
        let samples = preview.samples().to_vec();
        preview.apply(&mut s).unwrap();
        assert_eq!(s.history.undo.len(), history + 1);
        let transition = &s.active_sequence().unwrap().video_tracks[0].transitions[0];
        assert_eq!(transition.align, align);
        assert_eq!(transition.start, rate.tick_of(25 - before));
        assert_eq!(transition.duration, rate.tick_of(7));
        for (offset, (_, pixels)) in [1, 3, 5].into_iter().zip(samples) {
            let rendered = s.try_render_program_at(1.0, rate.tick_of(25 - before + offset)).unwrap();
            assert_eq!(rendered.over_black_rgba8(), pixels);
        }
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().video_tracks[0].transitions.is_empty());
    }
}

fn select_wipe(s: &mut Session) {
    let id = s.active_sequence().unwrap().video_tracks[0].transitions[0].id;
    s.execute("timeline.select", json!({"transitions":[id.0]})).unwrap();
}

#[test]
fn reopen_reapprove_compare_and_retime_only_the_selected_instance() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = scene(dir.path());
    let initial = Timing { frames: 9, align: Alignment::StartAtCut };
    timed_review(&mut first, dir.path(), initial).apply(&mut first).unwrap();
    assert!(Target::with_timing(&first, Timing { frames: 7, align: Alignment::EndAtCut }).is_err());
    let path = dir.path().join("instance.fcproj");
    first.execute("file.saveAs", json!({"path":path})).unwrap();
    let mut s = Session::default();
    s.execute("file.open", json!({"path":path})).unwrap();
    select_wipe(&mut s);
    let original = s.active_sequence().unwrap().video_tracks[0].transitions.clone();
    let target = Target::capture(&s).unwrap();
    assert!(target.editing() && target.timing() == initial);
    let package = dir.path().join("wipe.craftplugin");
    let timing = Timing { frames: 7, align: Alignment::EndAtCut };
    let target = Target::with_timing(&s, timing).unwrap();
    let mut consent = target.open(&mut s, Package::File(&package)).unwrap();
    assert!(!consent.package().status.enabled);
    let defaults = consent.settings();
    let (wipe, offset) = consent.controls();
    wipe.reverse = false;
    wipe.softness = 0.7;
    wipe.slant = -0.4;
    *offset = 5;
    let edited = consent.settings();
    let preview = render_review(&s, consent);
    assert_eq!(preview.consent().offsets(), [1, 5, 6]);
    assert_eq!(preview.samples().len(), preview.comparison().len());
    assert_ne!(preview.samples()[1], preview.comparison()[1]);
    let history = s.history.undo.len();
    preview.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let changed = s.active_sequence().unwrap().video_tracks[0].transitions.clone();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].id, original[0].id);
    assert_eq!(changed[0].align, timing.align);
    assert_ne!(changed[0].duration, original[0].duration);
    let mut again = Target::capture(&s).unwrap().open(&mut s, Package::File(&package)).unwrap();
    assert_eq!(again.settings(), edited);
    again.reset();
    assert_eq!(again.settings(), defaults);
    let revised = render_review(&s, again).revise();
    let second = render_review(&s, revised);
    s.clear_plugin_review();
    assert!(second.apply(&mut s).is_err());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions, original);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions, changed);
}

#[test]
fn window_sweep_close_reopen_retires_preview_and_preserves_manual_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let package = dir.path().join("wipe.craftplugin");
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.window-sweep".into(),
        version: [1, 0, 0],
        title: "Window Sweep".into(),
        command: Command::Wipe(Wipe { softness: 0.18, slant: 0.35, reverse: false }),
    };
    std::fs::write(&package, tool.pack().unwrap()).unwrap();
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    let project = dir.path().join("sweep.fcproj");
    s.execute("file.saveAs", json!({"path":project})).unwrap();
    select_wipe(&mut s);
    let record = record_text(&s).to_owned();
    let cut = Tick::from_units(1, 1);
    let pixels = |s: &Session| s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8();
    let saved = pixels(&s);
    let mut edit = Target::capture(&s).unwrap().open(&mut s, Package::File(&package)).unwrap();
    edit.controls().0.reverse = true;
    let pending = render_review(&s, edit);
    let reopen = |s: &mut Session| {
        s.execute("file.closeProject", json!({})).unwrap();
        assert!(s.plugin_review_status().is_none());
        s.execute("file.open", json!({"path":project})).unwrap();
        select_wipe(s);
        assert!(s.plugin_review_status().is_none());
    };
    reopen(&mut s);
    assert!(pending.apply(&mut s).is_err());
    std::fs::remove_file(&package).unwrap();
    let target = Target::capture(&s).unwrap();
    assert!(target.open(&mut s, Package::File(&package)).is_err());
    replacement(&package, &tool.id, [1, 1, 0]);
    assert!(target.open(&mut s, Package::File(&package)).is_err());
    assert_eq!(record_text(&s), record);
    assert_eq!(pixels(&s), saved);
    let update = target.open_update(&mut s, Package::File(&package)).unwrap();
    let pending = render_review(&s, update);
    let id = s.active_sequence().unwrap().video_tracks[0].transitions[0].id;
    s.execute("sequence.setTransition", json!({"transition":id.0,"params":{"mirror":true}})).unwrap();
    let manual = pixels(&s);
    assert_ne!(manual, saved);
    assert!(pending.apply(&mut s).is_err());
    s.execute("file.save", json!({})).unwrap();
    reopen(&mut s);
    assert!(Target::capture(&s).is_err());
    assert_eq!(record_text(&s), record);
    assert_eq!(pixels(&s), manual);
    s.edit_sequence("Remove the optional record", |q, _, _| {
        q.video_tracks[0].transitions[0].effect.params.remove("craft_wipe_instance").unwrap();
        Ok(())
    })
    .unwrap();
    s.execute("file.save", json!({})).unwrap();
    reopen(&mut s);
    assert!(Target::capture(&s).is_err());
    assert!(!s.active_sequence().unwrap().video_tracks[0].transitions[0].effect.params.contains_key("craft_wipe_instance"));
    assert_eq!(pixels(&s), manual);
}

#[test]
fn selection_round_trip_or_replaced_package_cannot_commit_a_preview() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    select_wipe(&mut s);
    let history = s.history.undo.len();
    let stale = review(&mut s, dir.path());
    s.execute("timeline.select", json!({"transitions":[]})).unwrap();
    select_wipe(&mut s);
    assert!(stale.apply(&mut s).is_err());
    let package = dir.path().join("wipe.craftplugin");
    let entry = craft_plugin_review::library::Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let consent = Target::capture(&s).unwrap().open(&mut s, Package::Library(&entry)).unwrap();
    let mut stale = Some(render_review(&s, consent));
    for version in [[1, 0, 0], [2, 0, 0]] {
        let tool = Tool {
            schema: "craft.tool.1".into(),
            id: "studio.example.wipe-test".into(),
            version,
            title: "Replacement".into(),
            command: Command::Wipe(Wipe { softness: 0.4, slant: 0.0, reverse: false }),
        };
        std::fs::write(&package, tool.pack().unwrap()).unwrap();
        if let Some(preview) = stale.take() {
            assert!(preview.apply(&mut s).is_err());
        }
        assert!(Target::capture(&s).unwrap().open(&mut s, Package::File(&package)).is_err());
    }
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn legacy_or_modified_native_data_is_never_adopted() {
    use filmcraft_project::ParamValue;
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    for case in 0..9 {
        select_wipe(&mut s);
        assert!(Target::capture(&s).is_ok());
        s.edit_sequence("Independent edit", |q, _, _| {
            let track = &mut q.video_tracks[0];
            let tr = &mut track.transitions[0];
            let params = &mut tr.effect.params;
            match case {
                0 => {
                    params.remove("craft_wipe_instance");
                }
                1 => params.get_mut("craft_wipe_instance").unwrap().value = ParamValue::Text("x".repeat(2049)),
                2 => tr.duration = tr.duration - Tick(1),
                3 => tr.reverse = true,
                4 => params.get_mut("slant").unwrap().value = ParamValue::Float(0.55),
                5 => track.items[1].source_in += Tick(1),
                6 => tr.from = tr.to,
                7 => {
                    let ParamValue::Text(text) = &mut params.get_mut("craft_wipe_instance").unwrap().value else { panic!() };
                    let changed = text.replace("\"frames\":12", "\"frames\":10");
                    assert_ne!(*text, changed);
                    *text = changed;
                }
                _ => {
                    let ParamValue::Text(text) = &mut params.get_mut("craft_wipe_instance").unwrap().value else { panic!() };
                    *text = text.replace("\"schema\":2", "\"schema\":3");
                }
            }
            Ok(())
        })
        .unwrap();
        assert!(Target::capture(&s).is_err());
        s.execute("edit.undo", json!({})).unwrap();
    }
}

fn replacement(path: &Path, id: &str, version: [u32; 3]) {
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: id.into(),
        version,
        title: "Updated wipe".into(),
        command: Command::Wipe(Wipe { softness: 0.42, slant: -0.3, reverse: false }),
    };
    std::fs::write(path, tool.pack().unwrap()).unwrap();
}

#[test]
fn update_needs_a_new_review_and_undo_restores_native_pixels_and_identity() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let file = dir.path().join("wipe.craftplugin");
    let next = dir.path().join("next.craftplugin");
    replacement(&next, "studio.example.wipe-test", [1, 0, 1]);
    assert!(Target::capture(&s).unwrap().open_update(&mut s, Package::File(&next)).is_err());
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    select_wipe(&mut s);
    let target = Target::capture(&s).unwrap();
    let before = s.active_sequence().unwrap().video_tracks[0].transitions.clone();
    let cut = Tick::from_units(1, 1);
    let old_pixels = s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8();
    let history = s.history.undo.len();
    assert!(target.open(&mut s, Package::File(&next)).is_err());
    let prior = review(&mut s, dir.path());
    let consent = target.open_update(&mut s, Package::File(&next)).unwrap();
    assert!(!consent.package().status.enabled);
    assert!(prior.apply(&mut s).is_err());
    let preview = render_review(&s, consent);
    assert_eq!(preview.comparison()[1].1, old_pixels);
    let pixels = preview.samples()[1].1.clone();
    assert_ne!(pixels, old_pixels);
    assert_eq!(s.history.undo.len(), history);
    preview.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let updated = Target::capture(&s).unwrap();
    assert_ne!(updated.original(), target.original());
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions[0].id, before[0].id);
    assert!(updated.open(&mut s, Package::File(&next)).is_ok());
    assert!(updated.open_update(&mut s, Package::File(&file)).is_err());
    std::fs::remove_file(&next).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8(), pixels);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions, before);
    assert_eq!(s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8(), old_pixels);
    s.execute("edit.redo", json!({})).unwrap();
    select_wipe(&mut s);
    assert_eq!(Target::capture(&s).unwrap().original(), updated.original());
    assert_eq!(s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8(), pixels);
}

#[test]
fn update_rejects_repacked_peers_other_ids_and_stale_sources() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    select_wipe(&mut s);
    let history = s.history.undo.len();
    let target = Target::capture(&s).unwrap();
    let file = dir.path().join("wipe.craftplugin");
    let id = "studio.example.wipe-test";
    for (name, version) in [(id, [1, 0, 0]), ("studio.example.other", [2, 0, 0])] {
        replacement(&file, name, version);
        assert!(target.open_update(&mut s, Package::File(&file)).is_err());
        assert!(s.plugin_review_status().is_none());
    }
    replacement(&file, id, [2, 0, 0]);
    let entry = craft_plugin_review::library::Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let consent = target.open_update(&mut s, Package::Library(&entry)).unwrap();
    replacement(&file, id, [2, 1, 0]);
    assert!(consent.preview(&s, || {}).is_err());
    let consent = target.open_update(&mut s, Package::File(&file)).unwrap();
    let preview = render_review(&s, consent);
    replacement(&file, id, [2, 2, 0]);
    assert!(preview.apply(&mut s).is_err());
    let consent = target.open_update(&mut s, Package::File(&file)).unwrap();
    let preview = render_review(&s, consent);
    std::fs::write(dir.path().join("blue.png"), b"replaced").unwrap();
    assert!(preview.apply(&mut s).is_err());
    assert!(target.open_update(&mut s, Package::File(&file)).is_err());
    assert_eq!(s.history.undo.len(), history);
}

fn record_text(s: &Session) -> &str {
    let tr = &s.active_sequence().unwrap().video_tracks[0].transitions[0];
    let filmcraft_project::ParamValue::Text(text) = &tr.effect.params["craft_wipe_instance"].value else { panic!() };
    text
}

fn replace_record(s: &mut Session, text: String) {
    s.edit_sequence("Load fixture record", |q, _, _| {
        let tr = &mut q.video_tracks[0].transitions[0];
        tr.effect.params.get_mut("craft_wipe_instance").unwrap().value = filmcraft_project::ParamValue::Text(text);
        Ok(())
    })
    .unwrap();
    select_wipe(s);
}

// Locally generated scene and package. Freeze the 38ed345a0 v1 wire layout
// independently of the current writer. IDs, file stamps and paths vary per run.
fn legacy_scene(dir: &Path) -> Session {
    let mut s = scene(dir);
    let mut consent = Target::capture(&s).unwrap().open(&mut s, Package::File(&dir.join("wipe.craftplugin"))).unwrap();
    consent.controls().0.slant = -0.25;
    render_review(&s, consent).apply(&mut s).unwrap();
    let fields: serde_json::Value = serde_json::from_str(record_text(&s)).unwrap();
    assert_eq!(fields["schema"], 2);
    let package = &fields["package"];
    let timing = &fields["timing"];
    let text = format!(
        concat!(
            r#"{{"schema":1,"package":{{"id":{},"version":{},"digest":{}}},"sequence":{},"track":{},"id":{},"inputs":{},"clips":{},"#,
            r#""start":{},"duration":{},"timing":{{"frames":{},"align":{}}},"softness":{},"slant":{},"mirror":{}}}"#
        ),
        package["id"],
        package["version"],
        package["digest"],
        fields["sequence"],
        fields["track"],
        fields["id"],
        fields["inputs"],
        fields["clips"],
        fields["start"],
        fields["duration"],
        timing["frames"],
        timing["align"],
        fields["softness"],
        fields["slant"],
        fields["mirror"]
    );
    replace_record(&mut s, text);
    s
}

#[test]
fn v1_reopens_read_only_then_migrates_once_with_fresh_review_and_exact_undo() {
    let dir = tempfile::tempdir().unwrap();
    let mut old = legacy_scene(dir.path());
    let v1 = record_text(&old).to_owned();
    let path = dir.path().join("legacy.fcproj");
    old.execute("file.saveAs", json!({"path":path})).unwrap();
    let mut s = Session::default();
    s.execute("file.open", json!({"path":path})).unwrap();
    assert!(s.plugin_review_status().is_none());
    select_wipe(&mut s);
    assert_eq!(record_text(&s), v1);
    let history = s.history.undo.len();
    let cut = Tick::from_units(1, 1);
    let pixels = s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8();
    let file = dir.path().join("wipe.craftplugin");
    let next = dir.path().join("next.craftplugin");
    replacement(&next, "studio.example.wipe-test", [1, 0, 1]);
    let target = Target::capture(&s).unwrap();
    assert!(target.legacy());
    assert!(target.open_update(&mut s, Package::File(&next)).is_err());
    assert!(target.open_migration(&mut s, Package::File(&next)).is_err());
    assert!(Target::with_timing(&s, Timing { frames: 8, ..Timing::default() }).is_err());
    let exact = review(&mut s, dir.path());
    assert_eq!(exact.samples()[1].1, pixels);
    assert!(exact.apply(&mut s).is_err());
    let mut changed = target.open_migration(&mut s, Package::File(&file)).unwrap();
    changed.reset();
    assert!(changed.preview(&s, || {}).is_err());
    let consent = target.open_migration(&mut s, Package::File(&file)).unwrap();
    let cancelled = render_review(&s, consent);
    s.clear_plugin_review();
    assert!(cancelled.apply(&mut s).is_err());
    let consent = target.open_migration(&mut s, Package::File(&file)).unwrap();
    assert!(!consent.package().status.enabled);
    let preview = render_review(&s, consent);
    assert_eq!(preview.samples(), preview.comparison());
    assert_eq!(preview.samples()[1].1, pixels);
    assert_eq!(record_text(&s), v1);
    assert_eq!(s.history.undo.len(), history);
    let original = s.active_sequence().unwrap().video_tracks[0].transitions.clone();
    preview.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let v2 = record_text(&s).to_owned();
    let record: serde_json::Value = serde_json::from_str(&v2).unwrap();
    assert_eq!(record["schema"], 2);
    assert_eq!(record["timebase"]["ticks_per_second"], filmcraft_time::TICKS_PER_SECOND);
    assert_eq!(record["timebase"]["ticks_per_frame"], json!(s.sequence_rate().frame_duration()));
    let migrated = Target::capture(&s).unwrap();
    assert_eq!(migrated.original(), target.original());
    assert!(migrated.open_migration(&mut s, Package::File(&file)).is_err());
    assert!(migrated.open_update(&mut s, Package::File(&next)).is_ok());
    s.clear_plugin_review();
    std::fs::remove_file(file).unwrap();
    assert_eq!(s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8(), pixels);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(record_text(&s), v1);
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].transitions, original);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(record_text(&s), v2);
}

#[test]
fn future_records_and_inconsistent_clocks_remain_native() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    let saved = record_text(&s).to_owned();
    let cut = Tick::from_units(1, 1);
    let pixels = s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8();
    for text in [
        saved.replace(r#""schema":2"#, r#""schema":3,"future":true"#),
        saved.replace("studio.example.wipe-test", "studio..wipe-test"),
        saved.replace(r#""digest":""#, r#""digest":"!"#),
        saved.replace(r#""version":[1,0,0]"#, r#""version":[4294967296,0,0]"#),
        saved.replace(r#""numerator":25"#, r#""numerator":24"#),
        saved.replace(&format!(r#""ticks_per_frame":{}"#, s.sequence_rate().frame_duration().0), r#""ticks_per_frame":1"#),
        saved.replace(r#""schema":2"#, r#""schema":1"#),
    ] {
        assert_ne!(saved, text);
        replace_record(&mut s, text.clone());
        let history = s.history.undo.len();
        let Err(reason) = Target::capture(&s) else { panic!() };
        if text.contains("future") {
            assert!(reason.contains("newer FilmCraft"));
            let path = dir.path().join("future.fcproj");
            s.execute("file.saveAs", json!({"path":path})).unwrap();
            let mut reopened = Session::default();
            reopened.execute("file.open", json!({"path":path})).unwrap();
            select_wipe(&mut reopened);
            assert!(Target::capture(&reopened).is_err());
            reopened.execute("file.save", json!({})).unwrap();
            reopened.execute("file.closeProject", json!({})).unwrap();
            reopened.execute("file.open", json!({"path":path})).unwrap();
            assert_eq!(record_text(&reopened), text);
            assert!(reopened.plugin_review_status().is_none());
            assert_eq!(reopened.try_render_program_at(1.0, cut).unwrap().over_black_rgba8(), pixels);
        }
        assert_eq!(s.try_render_program_at(1.0, cut).unwrap().over_black_rgba8(), pixels);
        assert_eq!(record_text(&s), text);
        assert_eq!(s.history.undo.len(), history);
    }
}
