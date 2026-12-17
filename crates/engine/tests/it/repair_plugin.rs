//! A generated five-frame GIF. Trim to the middle three so both sides have
//! real handles that would change the edge pixels if a read escaped the shot.
use craft_field::frames::Restore;
use craft_plugin_review::tool::{Command, Tool};
use filmcraft_engine::{
    Session,
    repair_plugin::{Package, Preview, Target},
};
use filmcraft_time::Tick;
use serde_json::json;
use std::{path::Path, sync::mpsc};

fn scene(dir: &Path) -> Session {
    let path = dir.join("flash.gif");
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
        encoder
            .encode_frames((0..5).map(|i| {
                let frame = image::RgbaImage::from_fn(320, 180, |x, _| {
                    let v = if i % 2 == 1 && (x < 160 || i == 1) { 255 } else { 0 };
                    image::Rgba([v, v, v, 255])
                });
                image::Frame::from_parts(frame, 0, 0, image::Delay::from_numer_denom_ms(40, 1))
            }))
            .unwrap();
    }
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Shot","width":320,"height":180,"fps":25,"video":1})).unwrap();
    let id = s.execute("file.import", json!({"paths":[path]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":id,"track":"V1","seconds":0})).unwrap();
    let rate = s.sequence_rate();
    let clip = s
        .edit_sequence("Trim handles", |q, _, _| {
            let c = &mut q.video_tracks[0].items[0];
            c.source_in = rate.tick_of(1);
            c.duration = rate.tick_of(3);
            Ok(c.id.0)
        })
        .unwrap();
    s.set_playhead(rate.tick_of(1));
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.repair-test".into(),
        version: [1, 0, 0],
        title: "Repair Test".into(),
        command: Command::Restore(Restore { threshold: 0.5, tolerance: 0.05, strength: 0.75 }),
    };
    std::fs::write(dir.join("repair.craftplugin"), tool.pack().unwrap()).unwrap();
    s
}

fn review(s: &mut Session, dir: &Path) -> Preview {
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let consent = Target::capture(s).unwrap().open(s, Package::File(&dir.join("repair.craftplugin"))).unwrap();
    assert!(!consent.package().status.enabled);
    let (tx, rx) = mpsc::channel();
    let job = consent
        .preview(s, move || {
            let _ = tx.send(());
        })
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    job.poll().unwrap().unwrap()
}

#[test]
fn bilateral_repair_survives_without_package_and_exports_the_reviewed_pixels() {
    use filmcraft_export::{ExportSettings, Format, GpuRendering, Progress, export};
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let history = s.history.undo.len();
    let time = s.playhead();
    let preview = review(&mut s, dir.path());
    let before = preview.samples()[0].1.clone();
    let after = preview.samples()[1].1.clone();
    assert_eq!(s.try_render_program_at(1.0, time).unwrap().over_black_rgba8(), before);
    assert_ne!(after, before);
    assert_eq!(history, s.history.undo.len());
    preview.apply(&mut s).unwrap();
    assert_eq!(history + 1, s.history.undo.len());
    let path = dir.path().join("shot.fcproj");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.try_render_program_at(1.0, time).unwrap().over_black_rgba8(), before);
    std::fs::remove_file(dir.path().join("repair.craftplugin")).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":path})).unwrap();
    let center = fresh.try_render_program_at(1.0, time).unwrap();
    assert_eq!(center.over_black_rgba8(), after);
    assert!((center.get(40, 90)[0] - 0.75).abs() < 0.01);
    assert!(center.get(240, 90)[0] < 0.01, "disagreeing neighbours protect motion");
    let provider = fresh.media.full_res_provider(fresh.project.clone(), fresh.services.clone());
    let seq = fresh.state.active_sequence.unwrap();
    let plan = filmcraft_render::plan::plan_frame(&fresh.project, seq, time, Default::default(), filmcraft_render::plan::DeviceCaps::ALL, &provider);
    assert_eq!(filmcraft_render::plan::execute_cpu(&plan).over_black_rgba8(), after);
    let settings = ExportSettings {
        format: Format::PngSequence,
        path: dir.path().join("shot.png").to_string_lossy().into_owned(),
        include_audio: false,
        gpu_rendering: GpuRendering::Off,
        ..Default::default()
    };
    export(&fresh.project, seq, &settings, &provider, &Progress::default()).unwrap();
    assert_eq!(image::open(dir.path().join("shot001.png")).unwrap().into_rgba8().into_raw(), after);
}

#[test]
fn trimmed_edges_read_only_current_and_missing_neighbors_fail_checked_render() {
    use filmcraft_frame::{AudioBuffer, VideoFrame};
    use filmcraft_media::{FrameRequest, MediaInfo, MediaSource, SharedSource};
    use filmcraft_render::{SourceProvider, optics::checked_frame, render_sequence};
    use std::sync::{Arc, Mutex};
    struct Recorded {
        source: SharedSource,
        times: Mutex<Vec<Tick>>,
        missing: Option<Tick>,
    }
    impl MediaSource for Recorded {
        fn info(&self) -> &MediaInfo {
            self.source.info()
        }
        fn video_frame(&self, req: FrameRequest) -> filmcraft_media::Result<Arc<VideoFrame>> {
            self.times.lock().unwrap().push(req.time);
            if Some(req.time) == self.missing {
                return Err(filmcraft_media::MediaError::NoStream("video"));
            }
            self.source.video_frame_online(req)
        }
        fn audio(&self, start: i64, frames: usize, rate: u32) -> filmcraft_media::Result<AudioBuffer> {
            self.source.audio(start, frames, rate)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    s.set_playhead(Tick::ZERO);
    let preview = review(&mut s, dir.path());
    assert_eq!(preview.samples()[0], preview.samples()[1]);
    preview.apply(&mut s).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let clip = &s.active_sequence().unwrap().video_tracks[0].items[0];
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let rate = s.sequence_rate();
    for (index, expected) in [(0, vec![1]), (1, vec![2, 1, 3]), (2, vec![3])] {
        let source = Arc::new(Recorded { source: provider.source(clip.item).unwrap(), times: Mutex::new(Vec::new()), missing: None });
        let render = |src: Arc<Recorded>| {
            checked_frame(&move |_| -> Option<SharedSource> { Some(src.clone()) }, |p| {
                render_sequence(&s.project, seq, rate.tick_of(index), Default::default(), p)
            })
        };
        let frame = render(source.clone()).unwrap();
        assert_eq!(*source.times.lock().unwrap(), expected.into_iter().map(|i| rate.tick_of(i)).collect::<Vec<_>>());
        if index == 1 {
            let recorded = source.clone();
            let count = source.times.lock().unwrap().len();
            let result = filmcraft_render::repair::frame(
                &s.project,
                s.active_sequence().unwrap(),
                clip,
                rate.tick_of(index),
                Restore { threshold: 0.5, tolerance: 0.05, strength: 1.0 },
                &move |_| -> Option<SharedSource> { Some(recorded.clone()) },
                &|| source.times.lock().unwrap().len() > count,
            );
            assert!(result.is_err());
            assert_eq!(source.times.lock().unwrap().len(), count + 1, "cancellation stops before the previous frame");
            let broken = Arc::new(Recorded { source: source.source.clone(), times: Mutex::new(Vec::new()), missing: Some(rate.tick_of(3)) });
            assert!(render(broken).is_err());
        } else {
            assert!(frame.get(40, 90)[0] > 0.99);
        }
    }
}

#[test]
fn revoked_moved_and_replaced_reviews_do_not_edit() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let history = s.history.undo.len();
    let canceled = review(&mut s, dir.path());
    s.clear_plugin_review();
    assert!(canceled.apply(&mut s).is_err());
    let stale = review(&mut s, dir.path());
    let t = s.playhead();
    s.set_playhead(Tick::ZERO);
    s.set_playhead(t);
    assert!(stale.apply(&mut s).is_err());
    let replaced = review(&mut s, dir.path());
    std::fs::write(dir.path().join("flash.gif"), b"changed").unwrap();
    assert!(replaced.apply(&mut s).is_err());
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn changed_speed_is_refused_before_review_and_after_apply() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let t = s.playhead();
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    s.edit_sequence("Retime", |q, _, _| {
        q.video_tracks[0].items[0].speed = 0.5;
        Ok(())
    })
    .unwrap();
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let seq = s.state.active_sequence.unwrap();
    let result = filmcraft_render::optics::checked_frame(&provider, |p| filmcraft_render::render_sequence(&s.project, seq, t, Default::default(), p));
    assert!(result.is_err());
    s.edit_sequence("Remove repair", |q, _, _| {
        q.video_tracks[0].items[0].effects.retain(|e| e.effect != filmcraft_project::effect::PACKAGE_REPAIR);
        Ok(())
    })
    .unwrap();
    assert!(Target::capture(&s).is_err());
}

#[test]
fn attached_transition_outside_shot_still_uses_its_handles() {
    use filmcraft_project::{Transition, TransitionAlign, TransitionId, effect::package_wipe_def};
    for outgoing in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = scene(dir.path());
        let id = s.state.active_sequence.unwrap();
        let duration = s.sequence_rate().tick_of(1);
        let track = &mut std::sync::Arc::make_mut(&mut s.project).sequence_mut(id).unwrap().video_tracks[0];
        let c = &track.items[0];
        track.transitions.push(Transition {
            id: TransitionId(900),
            effect: package_wipe_def().instance(),
            start: if outgoing { c.end() } else { c.start - duration },
            duration,
            from: outgoing.then_some(c.id),
            to: (!outgoing).then_some(c.id),
            align: if outgoing { TransitionAlign::StartAtCut } else { TransitionAlign::EndAtCut },
            reverse: false,
        });
        assert!(Target::capture(&s).is_err());
    }
}
