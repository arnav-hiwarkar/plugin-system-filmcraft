use craft_field::pattern::{Motion, Pattern};
use craft_plugin_review::tool::{Command, Tool};
use filmcraft_engine::{
    Session,
    library::{Catalog, Host, Route},
    loop_plugin::{Package, Preview, PreviewTask, Target},
};
use filmcraft_media::{FrameRequest, Generator};
use filmcraft_project::{BinEntry, BinId, ItemId, Label, MediaRef};
use serde_json::json;
use std::{path::Path, sync::mpsc};

fn motion() -> Motion {
    Motion {
        frames: 5,
        period: [37, 23],
        travel: [1, -2],
        pattern: Pattern {
            seed: 17,
            cells: [4, 3],
            detail: 0.6,
            threshold: 0.45,
            feather: 0.2,
            relief: 0.25,
            low_linear_srgba: [0.1, 0.2, 0.3, 1.0],
            high_linear_srgba: [0.9, 0.6, 0.1, 1.0],
        },
    }
}

fn scene(path: &Path) -> (Session, BinId) {
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.loop-test".into(),
        version: [1, 0, 0],
        title: "Loop Test".into(),
        command: Command::TileMotion(motion()),
    };
    std::fs::write(path, tool.pack().unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Loop","width":320,"height":180,"fps":25,"video":1})).unwrap();
    let bin = s.edit("Bin", |p, _| Ok(p.add_bin("Loops", None))).unwrap();
    (s, bin)
}

fn wait(start: impl FnOnce(Box<dyn FnOnce() + Send>) -> Result<PreviewTask<Preview>, String>) -> Preview {
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tx, rx) = mpsc::channel();
    let task = start(Box::new(move || {
        let _ = tx.send(());
    }))
    .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    task.poll().unwrap().unwrap()
}

#[test]
fn private_library_scrub_matches_seek_reopen_and_export_without_the_package() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    let (mut s, bin) = scene(&path);
    let before = s.project.clone();
    let history = s.history.undo.len();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    assert_eq!(entry.target(Host::FilmCraft).unwrap().route, Route::Generator);
    let consent = Target::capture(&s, bin).unwrap().open(&mut s, Package::Library(&entry)).unwrap();
    let first = wait(|wake| consent.preview(&s, wake));
    let start = first.sample().1.to_vec();
    let last = wait(|wake| first.seek(&s, 4, wake));
    assert_ne!(last.sample().1, start);
    let middle = wait(|wake| last.seek(&s, 2, wake));
    let expected = middle.sample().1.to_vec();
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    let id = middle.apply(&mut s, bin).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(s.project.items.len(), before.items.len() + 1);
    assert!(s.project.root.find_bin(bin).unwrap().children.contains(&BinEntry::Item(id)));
    assert!(s.active_sequence().unwrap().video_tracks[0].items.is_empty());
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    let rate = s.sequence_rate();
    let source = s.source(id).unwrap();
    assert_eq!(source.info().duration, rate.tick_of(5));
    assert!(!source.info().has_audio());
    let mut broken = (*s.project).clone();
    let media = broken.item_mut(id).unwrap().as_media_mut().unwrap();
    media.info.duration = rate.tick_of(6);
    assert!(filmcraft_format::decode(&filmcraft_format::encode(&broken, false)).is_err());
    let media = broken.item_mut(id).unwrap().as_media_mut().unwrap();
    media.info.duration = rate.tick_of(5);
    let MediaRef::Generator(Generator::TileMotion(motion)) = &mut media.media else { panic!("expected generated media") };
    motion.period[0] = 0;
    assert!(filmcraft_format::decode(&filmcraft_format::encode(&broken, false)).is_err());
    s.execute("timeline.place", json!({"item":id.0,"track":"V1","seconds":0})).unwrap();
    let project = dir.path().join("loop.fcproj");
    s.execute("file.saveAs", json!({"path":project})).unwrap();
    std::fs::remove_file(path).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":project})).unwrap();
    let source = fresh.source(id).unwrap();
    for (n, want) in [(2, &expected), (5, &start), (0, &start), (7, &expected)] {
        assert_eq!(&source.video_frame(FrameRequest::full(rate.tick_of(n))).unwrap().to_rgba8(), want);
    }
    let media = fresh.project.item(id).unwrap().as_media().unwrap();
    let MediaRef::Generator(Generator::TileMotion(motion)) = &media.media else { panic!("expected loop") };
    let mut scaled = vec![0; 160 * 90 * 4];
    motion.prepare(|| false).unwrap().render_rgba8(2, [320, 180], [160, 90], &mut scaled, || false).unwrap();
    assert_eq!(source.video_frame(FrameRequest { time: rate.tick_of(2), scale: 0.5 }).unwrap().to_rgba8(), scaled);
    let frame = fresh.try_render_program_at(1.0, rate.tick_of(2)).unwrap().over_black_rgba8();
    assert_ne!(fresh.try_render_program_at(1.0, rate.tick_of(0)).unwrap().over_black_rgba8(), frame);
    use filmcraft_export::{ExportSettings, Format, GpuRendering, Progress, export};
    let provider = fresh.media.full_res_provider(fresh.project.clone(), fresh.services.clone());
    let settings = ExportSettings {
        format: Format::PngSequence,
        path: dir.path().join("frame.png").to_string_lossy().into_owned(),
        include_audio: false,
        gpu_rendering: GpuRendering::Off,
        ..Default::default()
    };
    export(&fresh.project, fresh.state.active_sequence.unwrap(), &settings, &provider, &Progress::default()).unwrap();
    assert_eq!(image::open(dir.path().join("frame002.png")).unwrap().into_rgba8().into_raw(), frame);
}

#[test]
fn anamorphic_loop_keeps_its_aspect_across_pool_eviction_and_reopen() {
    use filmcraft_engine::media_pool::media_key;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    let (mut s, bin) = scene(&path);
    s.edit_sequence("Anamorphic sequence", |q, _, _| {
        q.settings.width = 1440;
        q.settings.height = 1080;
        q.settings.par = (4, 3);
        Ok(())
    })
    .unwrap();
    let target = Target::capture(&s, bin).unwrap();
    assert_eq!(target.pixel_aspect(), 4.0 / 3.0);
    let consent = target.open(&mut s, Package::File(&path)).unwrap();
    let preview = wait(|wake| consent.preview(&s, wake));
    let id = preview.apply(&mut s, bin).unwrap();
    let source = s.media.cached(id).unwrap();
    assert_eq!(source.info().video.as_ref().unwrap().par, (4, 3));
    assert!(Arc::ptr_eq(&s.source(id).unwrap(), &source));
    let item = s.project.item(id).unwrap().as_media().unwrap();
    assert_eq!(item.info.video.as_ref().unwrap().par, (4, 3));
    let mut square = item.clone();
    square.info.video.as_mut().unwrap().par = (1, 1);
    assert_ne!(media_key(item), media_key(&square));

    let pixels = source.video_frame(FrameRequest::full(s.sequence_rate().tick_of(1))).unwrap();
    let cached = Arc::downgrade(&pixels);
    drop(pixels);
    drop(source);
    assert!(cached.upgrade().is_some());
    s.undo().unwrap();
    assert!(s.media.cached(id).is_none());
    assert!(cached.upgrade().is_none());
    s.redo().unwrap();
    assert_eq!(s.source(id).unwrap().info().video.as_ref().unwrap().par, (4, 3));
    assert!(s.execute("file.closeProject", json!({})).is_err());
    assert!(s.media.cached(id).is_some());
    let project = dir.path().join("anamorphic.fcproj");
    s.execute("file.saveAs", json!({"path":project})).unwrap();
    s.execute("file.closeProject", json!({})).unwrap();
    assert!(s.media.cached(id).is_none());
    s.execute("file.open", json!({"path":project})).unwrap();
    assert_eq!(s.source(id).unwrap().info().video.as_ref().unwrap().par, (4, 3));
    let mut invalid = (*s.project).clone();
    invalid.item_mut(id).unwrap().as_media_mut().unwrap().info.video.as_mut().unwrap().par = (4, 0);
    assert!(filmcraft_format::decode(&filmcraft_format::encode(&invalid, false)).is_err());
}

#[test]
fn delayed_loop_sources_cannot_repopulate_the_pool_after_undo_or_close() {
    use filmcraft_render::SourceProvider;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    let (mut s, bin) = scene(&path);
    let consent = Target::capture(&s, bin).unwrap().open(&mut s, Package::File(&path)).unwrap();
    let preview = wait(|wake| consent.preview(&s, wake));
    let frame = FrameRequest::full(s.sequence_rate().tick_of(0));
    let expected = preview.sample().1.to_vec();
    let id = preview.apply(&mut s, bin).unwrap();
    let snapshot = s.project.clone();
    let export = s.media.full_res_provider(snapshot.clone(), s.services.clone()).own_sources();
    let playback = s.media.provider(snapshot.clone(), s.services.clone());
    s.undo().unwrap();
    assert!(s.media.cached(id).is_none());
    let revision = s.media.source_revision();
    let private = export.source(id).unwrap();
    assert_eq!(private.video_frame(frame).unwrap().to_rgba8(), expected);
    assert!(Arc::ptr_eq(&private, &export.source(id).unwrap()));
    drop(private);
    drop(export);
    assert!(s.media.cached(id).is_none());
    assert!(playback.source(id).is_some());
    assert!(s.media.cached(id).is_none());
    assert_eq!(s.media.source_revision(), revision);

    s.redo().unwrap();
    let live = s.source(id).unwrap();
    assert!(Arc::ptr_eq(&live, &s.media.cached(id).unwrap()));
    let queued = s.media.full_res_provider(s.project.clone(), s.services.clone()).own_sources();
    s.execute("file.closeProject", json!({"force":true})).unwrap();
    assert!(s.media.cached(id).is_none());
    // A frame server can take the old project first and create its provider
    // after the change. Its fresh generation cannot authorize an old item.
    let late = s.media.provider(snapshot, s.services.clone());
    assert!(late.source(id).is_some());
    assert!(queued.source(id).is_some());
    drop(queued);
    drop(late);
    assert!(s.media.cached(id).is_none());
}

#[test]
fn successful_reopen_retires_the_outgoing_pool_even_when_ids_and_settings_match() {
    use filmcraft_render::SourceProvider;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    let project = dir.path().join("loop.fcproj");
    let (mut s, bin) = scene(&path);
    let review = |s: &mut Session| {
        let consent = Target::capture(s, bin).unwrap().open(s, Package::File(&path)).unwrap();
        wait(|wake| consent.preview(s, wake))
    };
    let preview = review(&mut s);
    let expected = preview.sample().1.to_vec();
    let id = preview.apply(&mut s, bin).unwrap();
    s.execute("file.saveAs", json!({"path":project})).unwrap();
    let pool = s.media.clone();
    let old = Arc::downgrade(&s.source(id).unwrap());
    let playback = pool.provider(s.project.clone(), s.services.clone());
    let export = pool.full_res_provider(s.project.clone(), s.services.clone()).own_sources();
    let pending = review(&mut s);
    assert!(s.execute("file.open", json!({"path":dir.path().join("missing.fcproj")})).is_err());
    pending.check(&s, bin).unwrap();
    assert!(Arc::ptr_eq(&pool, &s.media));
    assert!(old.upgrade().is_some());

    s.execute("file.open", json!({"path":project})).unwrap();
    assert!(pending.check(&s, bin).is_err());
    assert!(!Arc::ptr_eq(&pool, &s.media));
    assert!(old.upgrade().is_none());
    assert!(pool.cached(id).is_none());
    let current = s.source(id).unwrap();
    let fresh = review(&mut s);
    drop(pending);
    for provider in [playback, export] {
        pool.clear();
        let src = provider.source(id).unwrap();
        assert_eq!(src.video_frame(FrameRequest::full(s.sequence_rate().tick_of(0))).unwrap().to_rgba8(), expected);
        assert!(pool.cached(id).is_none());
    }
    assert!(Arc::ptr_eq(&current, &s.media.cached(id).unwrap()));
    fresh.check(&s, bin).unwrap();
}

#[test]
fn shutdown_and_drop_retire_only_the_owning_sessions_loops() {
    use filmcraft_render::SourceProvider;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    for shutdown in [false, true] {
        let (mut s, bin) = scene(&path);
        let consent = Target::capture(&s, bin).unwrap().open(&mut s, Package::File(&path)).unwrap();
        let preview = wait(|wake| consent.preview(&s, wake));
        let id = preview.apply(&mut s, bin).unwrap();
        let pool = s.media.clone();
        let playback = pool.provider(s.project.clone(), s.services.clone());
        let export = pool.full_res_provider(s.project.clone(), s.services.clone()).own_sources();
        let source = Arc::downgrade(&s.source(id).unwrap());
        // The Help monitor borrows the editor's pool with a private document.
        let mut monitor = Session::default();
        monitor.media = pool.clone();
        monitor.execute("file.newProject", json!({})).unwrap();
        monitor.shutdown();
        drop(monitor);
        assert!(source.upgrade().is_some());
        if shutdown {
            s.shutdown();
            assert!(pool.cached(id).is_none());
            assert!(playback.source(id).is_some());
            assert!(pool.cached(id).is_none());
        }
        drop(s);
        assert!(source.upgrade().is_none());
        assert!(playback.source(id).is_some());
        assert!(export.source(id).is_some());
        assert!(pool.cached(id).is_none());
    }
}

fn populated_pool() -> (Session, ItemId, [ItemId; 5]) {
    use filmcraft_engine::demo::add_generator;
    use filmcraft_media::generators::GeneratorSource;

    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":512,"height":256,"fps":25})).unwrap();
    let pool = s.media.clone();
    let rate = s.sequence_rate();
    let make = |generator| GeneratorSource::new(generator, 512, 256, rate, rate.tick_of(5));
    let ordinary = s.edit("Add black video", |p, _| Ok(add_generator(p, &pool, make(Generator::BlackVideo), "Black", Label::Iris, None))).unwrap();
    let ids = s
        .edit("Add five loops", |p, _| {
            Ok(std::array::from_fn(|i| {
                let mut recipe = motion();
                recipe.pattern.seed += i as u32;
                add_generator(p, &pool, make(Generator::TileMotion(Box::new(recipe))), "Loop", Label::Iris, None)
            }))
        })
        .unwrap();
    (s, ordinary, ids)
}

#[test]
fn loop_eviction_keeps_recent_sources_and_never_evicts_other_media() {
    use std::sync::Arc;

    let (mut s, ordinary, [a, b, c, d, e]) = populated_pool();
    let black = s.media.cached(ordinary).unwrap();
    assert!(s.media.cached(a).is_none());
    let key = s.media.picture_key(&s.project, c);
    let victim = Arc::downgrade(&s.media.cached(c).unwrap());
    let warm = s.source(b).unwrap();
    let frame = FrameRequest::full(s.sequence_rate().tick_of(0));
    let pixels = warm.video_frame(frame).unwrap();
    s.source(a).unwrap();
    assert!(victim.upgrade().is_none());
    assert_eq!(s.media.picture_key(&s.project, c), key);
    assert!(Arc::ptr_eq(&pixels, &s.source(b).unwrap().video_frame(frame).unwrap()));
    assert!(Arc::ptr_eq(&black, &s.media.cached(ordinary).unwrap()));
    // A replaced slot must leave the loop order, too.
    s.media.insert(d, black.clone());
    s.source(c).unwrap();
    assert!(s.media.cached(e).is_some());
    assert!(Arc::ptr_eq(&black, &s.media.cached(d).unwrap()));
    s.media.remove(d);
    s.undo().unwrap();
    s.redo().unwrap();
    for id in [a, b, c, d, e] {
        assert!(s.media.cached(id).is_none(), "redo should not open loop sources");
    }
    assert!(Arc::ptr_eq(&black, &s.media.cached(ordinary).unwrap()));
    assert_eq!(s.source(b).unwrap().video_frame(frame).unwrap().to_rgba8(), pixels.to_rgba8());
}

#[test]
fn an_export_bounds_its_own_loop_copies_while_outstanding_frames_stay_readable() {
    use filmcraft_render::SourceProvider;
    use std::sync::Arc;

    let (s, _, [a, b, c, d, e]) = populated_pool();
    let job = s.media.full_res_provider(s.project.clone(), s.services.clone()).own_sources().recording();
    let shared = s.media.cached(b).unwrap();
    let frame = FrameRequest::full(s.sequence_rate().tick_of(1));
    let first = Arc::downgrade(&job.source(a).unwrap());
    let victim = job.source(b).unwrap();
    let pixels = victim.video_frame(frame).unwrap();
    let old = Arc::downgrade(&victim);
    drop(victim);
    for id in [c, d, a, e] {
        job.source(id).unwrap();
    }
    assert!(first.upgrade().is_some());
    assert!(old.upgrade().is_none());
    assert!(s.media.cached(a).is_none());
    assert!(Arc::ptr_eq(&shared, &s.media.cached(b).unwrap()));
    assert_eq!(job.source(b).unwrap().video_frame(frame).unwrap().to_rgba8(), pixels.to_rgba8());
    assert!(job.offline_used().is_empty());
    drop(job);
    assert!(first.upgrade().is_none());
}

#[test]
fn scrub_uses_frozen_tiles_but_cannot_commit_after_a_suite_repack() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    let (mut s, bin) = scene(&path);
    let members = [std::fs::read(&path).unwrap(), craft_plugin_review::card::Card::guest().pack().unwrap()];
    let suite = |title| craft_plugin_review::suite::Suite::build("org.example.loops", title, [1, 0, 0], &members).unwrap();
    std::fs::write(&path, suite("Loops")).unwrap();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.into_iter().find(|e| e.descriptor.status.id == "studio.example.loop-test").unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let consent = Target::capture(&s, bin).unwrap().open(&mut s, Package::Library(&entry)).unwrap();
    let first = wait(|wake| consent.preview(&s, wake));
    std::fs::write(&path, suite("Repacked")).unwrap();
    let next = wait(|wake| first.seek(&s, 3, wake));
    assert_eq!(next.frame(), 3);
    assert!(next.apply(&mut s, bin).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn stale_destination_revocation_changed_package_and_lock_refuse_insertion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    let (mut s, bin) = scene(&path);
    let before = s.project.clone();
    let review = |s: &mut Session| {
        let consent = Target::capture(s, bin).unwrap().open(s, Package::File(&path)).unwrap();
        wait(|wake| consent.preview(s, wake))
    };
    let root = s.project.root.id;
    assert!(review(&mut s).apply(&mut s, root).is_err());
    let revoked = review(&mut s);
    s.clear_plugin_review();
    assert!(revoked.apply(&mut s, bin).is_err());
    let stale = review(&mut s);
    s.edit("Rename", |p, _| {
        p.root.name.push('x');
        Ok(())
    })
    .unwrap();
    s.undo().unwrap();
    assert!(stale.apply(&mut s, bin).is_err());
    let changed = review(&mut s);
    std::fs::write(&path, b"changed").unwrap();
    assert!(changed.apply(&mut s, bin).is_err());
    assert_eq!(s.project, before);
    s.edit_sequence("Lock", |q, _, _| {
        q.video_tracks[0].locked = true;
        Ok(())
    })
    .unwrap();
    assert!(Target::capture(&s, bin).is_err());
}

#[test]
fn converting_a_subclip_admits_an_independent_loop_without_adding_an_item() {
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.craftplugin");
    let (mut s, bin) = scene(&path);
    let consent = Target::capture(&s, bin).unwrap().open(&mut s, Package::File(&path)).unwrap();
    let preview = wait(|wake| consent.preview(&s, wake));
    let master = preview.apply(&mut s, bin).unwrap();
    let made = s.execute("clip.makeSubclip", json!({"item": master.0, "startFrame": 1, "endFrame": 4})).unwrap();
    let sub = ItemId(made["item"].as_u64().unwrap());
    let count = s.project.items.len();
    s.execute("clip.editSubclip", json!({"item": sub.0, "convertToMaster": true})).unwrap();
    assert_eq!(s.project.items.len(), count);
    let first = s.source(sub).unwrap();
    assert!(Arc::ptr_eq(&first, &s.source(sub).unwrap()));
    assert!(!Arc::ptr_eq(&first, &s.source(master).unwrap()));
    s.undo().unwrap();
    assert!(s.media.cached(sub).is_none());
    s.redo().unwrap();
    let restored = s.source(sub).unwrap();
    assert!(Arc::ptr_eq(&restored, &s.source(sub).unwrap()));
}
