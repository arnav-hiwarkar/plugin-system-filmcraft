//! Solid test frames generated here. The blue incoming shot has a different source clock.
use craft_field::frames::Wipe;
use craft_plugin_review::tool::{Command, Tool};
use filmcraft_engine::{
    Session,
    wipe_plugin::{Alignment, Package, Preview, Target, Timing},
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
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let consent = Target::with_timing(s, timing).unwrap().open(s, Package::File(&dir.join("wipe.craftplugin"))).unwrap();
    assert!(!consent.package().status.enabled);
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
