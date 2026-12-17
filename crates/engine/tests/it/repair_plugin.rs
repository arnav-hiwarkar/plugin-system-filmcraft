//! Generated five-frame GIFs trimmed to leave real handles on both sides.
use craft_field::{flow::Flow, frames::Restore};
use craft_plugin_review::tool::{Command, Tool};
use filmcraft_engine::{
    Session,
    repair_plugin::{Package, Preview, Target},
};
use filmcraft_frame::{AudioBuffer, VideoFrame};
use filmcraft_media::{FrameRequest, MediaInfo, MediaSource, SharedSource};
use filmcraft_render::{SourceProvider, optics::checked_frame, render_sequence};
use filmcraft_time::Tick;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::{path::Path, sync::mpsc};

fn scene(dir: &Path) -> Session {
    fixture(
        dir,
        Command::Restore(Restore { threshold: 0.5, tolerance: 0.05, strength: 0.75 }),
        |i, x, _| {
            if i % 2 == 1 && (x < 160 || i == 1) { 255 } else { 0 }
        },
    )
}

fn moving(dir: &Path) -> Session {
    fixture(dir, Command::Flow(Flow { shutter: 0.8, ..Flow::default() }), |i, x, y| {
        // A reproducible textured card moves two pixels per frame.
        let u = x + 10 - i * 2;
        if (u * 37 + y * 71 + u * y * 13) % 101 < 50 { 255 } else { 0 }
    })
}

fn fixture(dir: &Path, command: Command, pixel: impl Fn(u32, u32, u32) -> u8) -> Session {
    let path = dir.join("flash.gif");
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
        encoder
            .encode_frames((0..5).map(|i| {
                let frame = image::RgbaImage::from_fn(320, 180, |x, y| {
                    let v = pixel(i, x, y);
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
    let tool = Tool { schema: "craft.tool.1".into(), id: "studio.example.repair-test".into(), version: [1, 0, 0], title: "Repair Test".into(), command };
    std::fs::write(dir.join("repair.craftplugin"), tool.pack().unwrap()).unwrap();
    s
}

fn review(s: &mut Session, dir: &Path) -> Preview {
    let consent = Target::capture(s).unwrap().open(s, Package::File(&dir.join("repair.craftplugin"))).unwrap();
    preview_at(s, consent)
}

fn preview_at(s: &Session, consent: filmcraft_engine::repair_plugin::Consent) -> Preview {
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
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

struct Recorded {
    source: SharedSource,
    times: Mutex<Vec<Tick>>,
    missing: Option<Tick>,
}
impl MediaSource for Recorded {
    fn video_origin(&self) -> Option<filmcraft_media::ReaderOrigin> {
        self.source.video_origin()
    }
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

#[test]
fn flow_reads_only_forward_and_stops_during_estimation() {
    use filmcraft_render::repair::{Settings, frame};
    let dir = tempfile::tempdir().unwrap();
    let s = moving(dir.path());
    let q = s.active_sequence().unwrap();
    let clip = &q.video_tracks[0].items[0];
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let source = Arc::new(Recorded { source: provider.source(clip.item).unwrap(), times: Mutex::new(Vec::new()), missing: None });
    let get = |_| -> Option<SharedSource> { Some(source.clone()) };
    let rate = s.sequence_rate();
    let render = |i, stop: &dyn Fn() -> bool| frame(&s.project, q, clip, rate.tick_of(i), Settings::Flow(Flow::default()), &get, stop);
    let (a, b) = render(2, &|| false).unwrap();
    assert_eq!(a, b);
    assert_eq!(*source.times.lock().unwrap(), vec![rate.tick_of(3)]);
    source.times.lock().unwrap().clear();
    let calls = std::cell::Cell::new(0);
    let error = render(0, &|| {
        calls.set(calls.get() + 1);
        calls.get() > 150
    })
    .unwrap_err();
    assert!(error.contains("cancelled"));
    assert_eq!(*source.times.lock().unwrap(), vec![rate.tick_of(1), rate.tick_of(2)]);
}

#[test]
fn trimmed_edges_read_only_current_and_missing_neighbors_fail_checked_render() {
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
        let q = s.active_sequence().unwrap();
        let clip = &q.video_tracks[0].items[0];
        let settings = filmcraft_render::repair::Settings::Flow(Flow::default());
        let result = filmcraft_render::repair::plan(&s.project, q, clip, s.playhead(), settings);
        assert!(matches!(result, Err(error) if error.contains("transitions")));
    }
}

#[test]
fn flow_scrubs_inside_trim_then_survives_seek_undo_reopen_and_export() {
    use filmcraft_export::{ExportSettings, Format, GpuRendering, Progress, export};
    let dir = tempfile::tempdir().unwrap();
    let mut s = moving(dir.path());
    let history = s.history.undo.len();
    let time = s.playhead();
    let mut consent = review(&mut s, dir.path()).revise();
    consent.scrub(i64::MAX);
    assert_eq!(consent.reads(), "3");
    let edge = preview_at(&s, consent);
    assert_eq!(edge.samples()[0], edge.samples()[1]);
    let mut consent = edge.revise();
    consent.scrub(1);
    assert_eq!(consent.reads(), "1, 2");
    let preview = preview_at(&s, consent);
    assert_eq!(s.playhead(), time);
    let before = preview.samples()[0].1.clone();
    let after = preview.samples()[1].1.clone();
    assert_ne!(after, before);
    assert_eq!(s.history.undo.len(), history);
    preview.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let path = dir.path().join("motion.fcproj");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.try_render_program_at(1.0, Tick::ZERO).unwrap().over_black_rgba8(), before);
    std::fs::remove_file(dir.path().join("repair.craftplugin")).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":path})).unwrap();
    for i in [0, 2, 1, 0] {
        let out = fresh.try_render_program_at(1.0, fresh.sequence_rate().tick_of(i)).unwrap();
        if i == 0 {
            assert_eq!(out.over_black_rgba8(), after);
        }
    }
    let provider = fresh.media.full_res_provider(fresh.project.clone(), fresh.services.clone());
    let seq = fresh.state.active_sequence.unwrap();
    let settings = ExportSettings {
        format: Format::PngSequence,
        path: dir.path().join("motion.png").to_string_lossy().into_owned(),
        include_audio: false,
        gpu_rendering: GpuRendering::Off,
        ..Default::default()
    };
    export(&fresh.project, seq, &settings, &provider, &Progress::default()).unwrap();
    assert_eq!(image::open(dir.path().join("motion000.png")).unwrap().into_rgba8().into_raw(), after);
    fresh
        .edit_sequence("Turn off interpolation and blur", |q, _, _| {
            let effect = q.video_tracks[0].items[0].effect_mut(filmcraft_project::effect::PACKAGE_FLOW).unwrap();
            for key in ["time", "shutter"] {
                effect.param_mut(key).unwrap().value = filmcraft_project::ParamValue::Float(0.0);
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(fresh.try_render_program_at(1.0, Tick::ZERO).unwrap().over_black_rgba8(), before);
}

#[test]
fn flow_holds_current_across_detected_cut_and_refuses_extended_shot() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = fixture(dir.path(), Command::Flow(Flow { time: 1.0, ..Flow::default() }), |i, _, _| [0, 1, 0, 255, 254][i as usize]);
    let preview = review(&mut s, dir.path());
    assert_eq!(preview.samples()[0], preview.samples()[1]);
    preview.apply(&mut s).unwrap();
    let rate = s.sequence_rate();
    s.edit_sequence("Extend shot", |q, _, _| {
        q.video_tracks[0].items[0].duration = rate.tick_of(4);
        Ok(())
    })
    .unwrap();
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let seq = s.state.active_sequence.unwrap();
    let result =
        filmcraft_render::optics::checked_frame(&provider, |p| filmcraft_render::render_sequence(&s.project, seq, s.playhead(), Default::default(), p));
    assert!(result.unwrap_err().contains("approved flow shot"));
}

fn checked_shot(s: &Session) -> Result<filmcraft_render::Image, String> {
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
    let seq = s.state.active_sequence.unwrap();
    checked_frame(&provider, |p| render_sequence(&s.project, seq, Tick::ZERO, Default::default(), p))
}

#[test]
fn force_relink_invalidates_review_even_with_identical_geometry_and_timing() {
    for flow in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut s = if flow { moving(dir.path()) } else { scene(dir.path()) };
        drop(fixture(other.path(), Command::Flow(Flow::default()), |i, _, _| (i * 40) as u8));
        review(&mut s, dir.path()).apply(&mut s).unwrap();
        let before = checked_shot(&s).unwrap();
        let item = s.active_sequence().unwrap().video_tracks[0].items[0].item;
        s.execute("media.relink", json!({"item":item.0,"path":other.path().join("flash.gif"),"force":true,"relinkOthers":false})).unwrap();
        assert!(checked_shot(&s).unwrap_err().contains("remove the effect"));
        let path = dir.path().join("relinked.fcproj");
        s.execute("file.saveAs", json!({"path":path})).unwrap();
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(checked_shot(&s).unwrap(), before);
        let mut reopened = Session::default();
        reopened.execute("file.open", json!({"path":path})).unwrap();
        assert!(checked_shot(&reopened).unwrap_err().contains("remove the effect"));
    }
}

#[test]
fn legacy_effects_open_without_granting_a_new_movie_approval() {
    use filmcraft_project::{
        ParamValue,
        effect::{PACKAGE_FLOW, PACKAGE_REPAIR},
    };
    for flow in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = if flow { moving(dir.path()) } else { scene(dir.path()) };
        review(&mut s, dir.path()).apply(&mut s).unwrap();
        s.edit_sequence("Earlier project format", |q, _, _| {
            let clip = &mut q.video_tracks[0].items[0];
            if flow {
                let trim = format!("{}:{}:{}", clip.item.0, clip.source_in.0, clip.duration.0);
                clip.effect_mut(PACKAGE_FLOW).unwrap().params.get_mut("shot").unwrap().value = ParamValue::Text(trim);
            } else {
                clip.effect_mut(PACKAGE_REPAIR).unwrap().params.remove("shot");
            }
            Ok(())
        })
        .unwrap();
        let path = dir.path().join("legacy.fcproj");
        s.execute("file.saveAs", json!({"path":path})).unwrap();
        let mut reopened = Session::default();
        reopened.execute("file.open", json!({"path":path})).unwrap();
        assert!(checked_shot(&reopened).unwrap_err().contains("cannot be verified"));
    }
}

#[test]
fn revised_windows_match_cold_previews_and_require_the_original_import() {
    for flow in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = if flow { moving(dir.path()) } else { scene(dir.path()) };
        let path = dir.path().join("repair.craftplugin");
        let mut preview = review(&mut s, dir.path());
        let original = preview.samples().to_vec();
        for frame in [3, 2, 1, 2] {
            let mut consent = preview.revise();
            consent.scrub(frame);
            preview = preview_at(&s, consent);
            if frame == 2 {
                assert_eq!(preview.samples(), original.as_slice());
            }
        }
        let old = preview.revise();
        let fresh = Target::capture(&s).unwrap().open(&mut s, Package::File(&path)).unwrap();
        assert!(old.preview(&s, || {}).is_err());
        let revised = preview_at(&s, fresh).revise();
        s.clear_plugin_review();
        assert!(revised.preview(&s, || {}).is_err());
    }
}

#[test]
fn complete_overlap_still_checks_the_reader_when_the_stamp_matches() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = moving(dir.path());
    let revised = review(&mut s, dir.path()).revise();
    change_palette(dir.path());
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tx, rx) = mpsc::channel();
    let job = revised
        .preview(&s, move || {
            let _ = tx.send(());
        })
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    assert!(matches!(job.poll(), Some(Err(reason)) if reason.contains("Reopen Temporal Repair")));
}

fn change_palette(dir: &Path) {
    let path = dir.join("flash.gif");
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    // Change one palette byte without changing the file length or frame plan.
    bytes[13] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
}

#[test]
fn applying_a_preview_checks_file_content_even_with_an_unchanged_stamp() {
    for make in [moving as fn(&Path) -> Session, scene] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = make(dir.path());
        let preview = review(&mut s, dir.path());
        change_palette(dir.path());
        assert!(preview.apply(&mut s).is_err());
        assert!(Target::capture(&s).is_ok(), "no effect should have been inserted");
    }
}

#[test]
fn reopened_decoder_must_match_even_for_a_rendered_shot_with_an_unchanged_stamp() {
    use filmcraft_export::{ExportError, ExportSettings, Format, GpuRendering, Progress, export};

    for make in [moving as fn(&Path) -> Session, scene] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = make(dir.path());
        review(&mut s, dir.path()).apply(&mut s).unwrap();
        let file = dir.path().join("reviewed.fcproj");
        s.execute("file.saveAs", json!({"path":file})).unwrap();
        let mut fresh = Session::default();
        fresh.execute("file.open", json!({"path":file})).unwrap();
        let seq = fresh.state.active_sequence.unwrap();
        let clip = &fresh.active_sequence().unwrap().video_tracks[0].items[0];
        let (item, clip_id) = (clip.item, clip.id);
        let proxy_path = dir.path().join("proxy.gif");
        std::fs::copy(dir.path().join("flash.gif"), &proxy_path).unwrap();
        let media = Arc::make_mut(&mut fresh.project).item_mut(item).unwrap().as_media_mut().unwrap();
        media.attach_proxy(filmcraft_project::MediaRef::File { path: proxy_path.to_string_lossy().into_owned() }, media.last_read.clone());
        fresh.media.set_use_proxies(true);
        fresh.state.selection = vec![clip_id];
        fresh.previews.set_dir(Some(dir.path().join("previews")));
        fresh.execute("sequence.renderSelection", json!({"wait":true})).unwrap();
        let project = fresh.project.clone();
        let original = fresh.media.provider(project.clone(), fresh.services.clone());
        let reader = original.repair_source(item).unwrap();
        let old = reader.video_origin().unwrap();
        let segments = fresh.previews.segments(&project, seq);
        assert!(segments[0].matches_sources(&project, &original));
        assert!(fresh.previews.frame_with_sources(&fresh.media, &project, seq, 1, 1.0, &original).is_some());
        let revision = fresh.media.source_revision();
        let bar = fresh.execute("sequence.renderBar", json!({})).unwrap();
        assert_eq!(bar["segments"][0]["state"], "green");
        assert_eq!(bar["segments"][0]["renderedFrames"], segments[0].frames);
        assert!(fresh.execute("sequence.renderSelection", json!({"wait":true})).unwrap()["job"].is_null());
        let proxy = original.source(item).unwrap();
        assert!(proxy.video_origin().is_none());
        let substitute = |_| Some(proxy.clone());
        assert!(!segments[0].matches_sources(&project, &substitute));
        assert!(checked_frame(&substitute, |p| render_sequence(&project, seq, Tick::ZERO, Default::default(), p)).is_err());
        let mut changed = (*project).clone();
        changed.item_mut(item).unwrap().as_media_mut().unwrap().last_read.as_mut().unwrap().stamp.as_mut().unwrap().modified ^= 1;
        assert_ne!(segments[0].hash, filmcraft_render::preview::video_segments(&changed, seq)[0].hash);
        assert!(!segments[0].matches_sources(&changed, &original));

        change_palette(dir.path());
        fresh.media.clear();
        let job = fresh.media.full_res_provider(project.clone(), fresh.services.clone()).own_sources();
        let opened = job.repair_source(item).unwrap();
        let new = opened.video_origin().unwrap();
        assert_eq!((old.size, old.modified), (new.size, new.modified));
        assert_ne!(old.fingerprint, new.fingerprint);
        assert_eq!(reader.video_origin(), Some(old));
        assert!(!segments[0].matches_sources(&project, &job));
        assert!(fresh.previews.frame_with_sources(&fresh.media, &project, seq, 1, 1.0, &original).is_none());
        assert!(fresh.previews.frame(&fresh.media, &project, seq, 1, 1.0).is_none());
        assert_ne!(revision, fresh.media.source_revision());
        let bar = fresh.execute("sequence.renderBar", json!({})).unwrap();
        assert_ne!(bar["segments"][0]["state"], "green");
        assert_eq!(bar["segments"][0]["renderedFrames"], 0);
        assert!(fresh.previews.bar(&fresh.media, &project, seq).iter().all(|span| span.state != filmcraft_engine::previews::BarState::Green));
        let retry = fresh.execute("sequence.renderSelection", json!({"wait":true})).unwrap();
        assert_eq!(retry["frames"], segments[0].frames);
        let job_id = retry["job"].as_u64().unwrap();
        let failed = fresh.jobs.iter().find(|j| j.id == job_id).unwrap().to_json();
        assert!(failed["result"]["error"].as_str().unwrap().contains("opened movie"));
        assert!(checked_shot(&fresh).unwrap_err().contains("opened movie"));
        let time = fresh.sequence_rate().tick_of(1);
        let playback = fresh.try_render_program_at(1.0, time).unwrap();
        assert!(playback.over_black_rgba8().chunks_exact(4).all(|pixel| pixel[..3] == [0; 3]));
        let settings = ExportSettings {
            format: Format::PngSequence,
            path: dir.path().join("refused.png").to_string_lossy().into_owned(),
            include_audio: false,
            gpu_rendering: GpuRendering::Off,
            ..Default::default()
        };
        let result = export(&project, seq, &settings, &job, &Progress::default());
        assert!(matches!(result, Err(ExportError::Render(message)) if message.contains("opened movie")));
        assert!(!dir.path().join("refused000.png").exists());
    }
}

#[test]
fn whole_gif_decoder_cannot_borrow_the_import_fingerprint_from_a_later_read() {
    use filmcraft_export::{ExportError, ExportSettings, Format, GpuRendering, Progress, export};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SwitchingGif {
        original: Vec<u8>,
        modified: std::time::SystemTime,
        reads: AtomicUsize,
    }

    impl filmcraft_media::ByteReader for SwitchingGif {
        fn len(&self) -> u64 {
            self.original.len() as u64
        }
        fn modified(&self) -> Option<std::time::SystemTime> {
            Some(self.modified)
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
            let start = offset as usize;
            buf.copy_from_slice(&self.original[start..start + buf.len()]);
            let read = self.reads.fetch_add(1, Ordering::Relaxed);
            if read < 2 && start == 0 && buf.len() == self.original.len() {
                buf[13] ^= 1;
            }
            Ok(())
        }
    }

    struct Host(Arc<SwitchingGif>);
    impl filmcraft_engine::Services for Host {
        fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
            std::fs::read(path)
        }
        fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
            std::fs::write(path, data)
        }
        fn reader(&self, _: &str) -> Option<std::io::Result<filmcraft_media::SharedReader>> {
            Some(Ok(self.0.clone()))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    let path = dir.path().join("flash.gif");
    let reader =
        Arc::new(SwitchingGif { original: std::fs::read(&path).unwrap(), modified: path.metadata().unwrap().modified().unwrap(), reads: AtomicUsize::new(0) });
    s.services = Arc::new(Host(reader.clone()));
    s.media.clear();
    assert!(checked_shot(&s).unwrap_err().contains("opened movie"));
    assert!(reader.reads.load(Ordering::Relaxed) <= 2);
    s.media.clear();
    reader.reads.store(0, Ordering::Relaxed);
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).own_sources();
    let settings = ExportSettings {
        format: Format::PngSequence,
        path: dir.path().join("refused.png").to_string_lossy().into_owned(),
        include_audio: false,
        gpu_rendering: GpuRendering::Off,
        ..Default::default()
    };
    let result = export(&s.project, s.state.active_sequence.unwrap(), &settings, &provider, &Progress::default());
    assert!(matches!(result, Err(ExportError::Render(message)) if message.contains("opened movie")));
}
