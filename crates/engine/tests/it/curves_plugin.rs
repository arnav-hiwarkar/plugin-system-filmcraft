//! Local generated ramp and package. No external fixtures or plug-in installation.
use craft_plugin_review::tool::{Command, Tool};
use filmcraft_engine::{
    Session,
    curves_plugin::{Channel, Consent, Curves, Package, Preview, Target},
    library::{Catalog, Host, Route},
};
use filmcraft_project::ParamValue;
use serde_json::json;
use std::{path::Path, sync::mpsc};

fn scene(dir: &Path) -> Session {
    scene_with_blue(dir, |_| 100)
}

fn scene_with_blue(dir: &Path, blue: impl Fn(u32) -> u8) -> Session {
    let path = dir.join("ramp.png");
    image::RgbaImage::from_fn(320, 180, |x, y| image::Rgba([x as u8, y as u8, blue(y), 255])).save(&path).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Ramp","width":320,"height":180,"fps":25,"video":1})).unwrap();
    let id = s.execute("file.import", json!({"paths":[path]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":id,"track":"V1","seconds":0})).unwrap();
    let clip = s
        .edit_sequence("Trim ramp", |q, _, _| {
            let duration = q.settings.frame_rate.tick_of(2);
            let c = &mut q.video_tracks[0].items[0];
            c.duration = duration;
            Ok(c.id.0)
        })
        .unwrap();
    s.set_playhead(filmcraft_time::Tick::ZERO);
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let points = Curves {
        master: vec![[0, 0], [80, 110], [255, 255]],
        red: vec![[6, 20], [130, 160], [250, 230]],
        green: vec![[0, 255], [255, 0]],
        blue: vec![[0, 10], [255, 245]],
    };
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.curves-test".into(),
        version: [1, 0, 0],
        title: "Curve Test".into(),
        command: Command::Curves(points),
    };
    std::fs::write(dir.join("ramp.craftplugin"), tool.pack().unwrap()).unwrap();
    s
}

fn open(s: &mut Session, dir: &Path) -> Consent {
    Target::capture(s).unwrap().open(s, Package::File(&dir.join("ramp.craftplugin"))).unwrap()
}

fn preview(s: &Session, consent: Consent) -> Preview {
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tx, rx) = mpsc::channel();
    let task = consent
        .preview(s, move || {
            let _ = tx.send(());
        })
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    task.poll().unwrap().unwrap()
}

#[test]
fn edited_library_points_are_private_until_apply_and_export_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let history = s.history.undo.len();
    let catalog = Catalog::scan(dir.path(), || false).unwrap();
    let entry = &catalog.entries[0];
    assert_eq!(entry.target(Host::FilmCraft).unwrap().route, Route::Curves);
    let consent = Target::capture(&s).unwrap().open(&mut s, Package::Library(entry)).unwrap();
    let first = preview(&s, consent);
    let initial = first.samples()[1].1.clone();
    let mut revised = first.revise();
    assert!(revised.set_control(Channel::Red, 1, [250, 20]).is_err());
    revised.set_control(Channel::Red, 1, [120, 20]).unwrap();
    let points = revised.points().clone();
    let ready = preview(&s, revised);
    let before = ready.samples()[0].1.clone();
    let after = ready.samples()[1].1.clone();
    assert_ne!(initial, after);
    assert_ne!(before, after);
    assert_eq!(s.try_render_program_at(1.0, s.playhead()).unwrap().over_black_rgba8(), before);
    assert_eq!(s.history.undo.len(), history);
    ready.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    assert!(Target::capture(&s).is_err(), "refuse a second grade");
    let path = dir.path().join("graded.fcproj");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.try_render_program_at(1.0, s.playhead()).unwrap().over_black_rgba8(), before);
    std::fs::remove_file(dir.path().join("ramp.craftplugin")).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":path})).unwrap();
    let grade = fresh.active_sequence().unwrap().video_tracks[0].items[0].effect("lumetri").unwrap();
    for (channel, id) in Channel::ALL.into_iter().zip(["curve_luma", "curve_red", "curve_green", "curve_blue"]) {
        assert_eq!(grade.param(id).unwrap().value, ParamValue::Curve(points.normalized(channel).unwrap()));
    }
    assert_eq!(fresh.try_render_program_at(1.0, fresh.playhead()).unwrap().over_black_rgba8(), after);
    check_export(&fresh, dir.path(), &after);
}

fn check_export(fresh: &Session, dir: &Path, after: &[u8]) {
    use filmcraft_export::{ExportSettings, Format, GpuRendering, Progress, export};
    let provider = fresh.media.full_res_provider(fresh.project.clone(), fresh.services.clone());
    let settings = ExportSettings {
        format: Format::PngSequence,
        path: dir.join("graded.png").to_string_lossy().into_owned(),
        include_audio: false,
        gpu_rendering: GpuRendering::Off,
        ..Default::default()
    };
    export(&fresh.project, fresh.state.active_sequence.unwrap(), &settings, &provider, &Progress::default()).unwrap();
    assert_eq!(image::open(dir.join("graded000.png")).unwrap().into_rgba8().into_raw(), after);
}

#[test]
fn revoked_or_stale_preview_cannot_attach_and_mask_copy_is_independent() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let clip = s.state.selection[0].0;
    s.execute("masks.add", json!({"clip":clip,"effect":"opacity","shape":"ellipse"})).unwrap();
    let history = s.history.undo.len();
    let consent = open(&mut s, dir.path());
    let revoked = preview(&s, consent);
    s.clear_plugin_review();
    assert!(revoked.apply(&mut s).is_err());
    let consent = open(&mut s, dir.path());
    let stale = preview(&s, consent);
    s.execute("masks.select", json!({"none":true})).unwrap();
    assert!(stale.apply(&mut s).is_err());
    let consent = open(&mut s, dir.path());
    let moved = preview(&s, consent);
    s.set_playhead(s.sequence_rate().tick_of(1));
    assert!(moved.apply(&mut s).is_err());
    assert_eq!(s.history.undo.len(), history);
    s.execute("masks.select", json!({"clip":clip,"effect":"opacity","mask":0})).unwrap();
    let consent = open(&mut s, dir.path());
    preview(&s, consent).apply(&mut s).unwrap();
    let clip = &s.active_sequence().unwrap().video_tracks[0].items[0];
    let original = &clip.effect("opacity").unwrap().masks;
    assert_eq!(original.len(), 1);
    assert_eq!(&clip.effect("lumetri").unwrap().masks, original);
    assert_eq!(s.history.undo.len(), history + 1);
}

fn pair(dir: &Path) -> Session {
    let mut s = scene_with_blue(dir, |y| y as u8);
    let target = s.state.selection[0];
    let path = dir.join("reference.png");
    image::RgbaImage::from_fn(320, 180, |x, y| image::Rgba([x as u8, (y + 30) as u8, (y + 45) as u8, 255])).save(&path).unwrap();
    let item = s.execute("file.import", json!({"paths":[path]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":item,"track":"V1","seconds":0.08})).unwrap();
    s.edit_sequence("Trim reference", |q, _, _| {
        let duration = q.settings.frame_rate.tick_of(2);
        q.video_tracks[0].items[1].duration = duration;
        Ok(())
    })
    .unwrap();
    s.set_playhead(filmcraft_time::Tick::ZERO);
    s.execute("timeline.select", json!({"clips":[target.0]})).unwrap();
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.match-test".into(),
        version: [1, 0, 0],
        title: "Match Test".into(),
        command: Command::Match(Default::default()),
    };
    std::fs::write(dir.join("ramp.craftplugin"), tool.pack().unwrap()).unwrap();
    s
}

#[test]
fn matched_points_can_be_revised_and_export_without_package_or_reference_grade() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = pair(dir.path());
    let undo = s.history.undo.len();
    let catalog = Catalog::scan(dir.path(), || false).unwrap();
    let entry = &catalog.entries[0];
    assert_eq!(entry.target(Host::FilmCraft).unwrap().route, Route::Curves);
    let mut consent = Target::capture(&s).unwrap().open(&mut s, Package::Library(entry)).unwrap();
    consent.select_reference(&s, 3).unwrap();
    let first = preview(&s, consent);
    let m = first.measurements().unwrap();
    assert!(m.reference_rgb[2] > m.target_rgb[2] && m.confidence > 0.);
    assert_ne!(first.samples()[0], first.samples()[1]);
    let mut revised = first.revise();
    let [x, y] = revised.points().points(Channel::Green)[1];
    revised.set_control(Channel::Green, 1, [x, y.abs_diff(255)]).unwrap();
    let expected = revised.points().normalized(Channel::Green).unwrap();
    let ready = preview(&s, revised);
    let before = ready.samples()[0].1.clone();
    let after = ready.samples()[1].1.clone();
    assert_eq!(s.history.undo.len(), undo);
    assert_eq!(s.try_render_program_at(1., s.playhead()).unwrap().over_black_rgba8(), before);
    ready.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    let path = dir.path().join("matched.fcproj");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.try_render_program_at(1., s.playhead()).unwrap().over_black_rgba8(), before);
    std::fs::remove_file(dir.path().join("ramp.craftplugin")).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":path})).unwrap();
    let clips = &fresh.active_sequence().unwrap().video_tracks[0].items;
    assert!(clips[1].effect("lumetri").is_none());
    assert_eq!(clips[0].effect("lumetri").unwrap().param("curve_green").unwrap().value, ParamValue::Curve(expected));
    check_export(&fresh, dir.path(), &after);
}

#[test]
fn matching_requires_distinct_approved_frames_and_unchanged_reference() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = pair(dir.path());
    let undo = s.history.undo.len();
    let mut consent = open(&mut s, dir.path());
    assert!(consent.select_reference(&s, 1).is_err());
    assert!(consent.select_reference(&s, 4).is_err());
    assert!(consent.preview(&s, || {}).is_err());
    let mut consent = open(&mut s, dir.path());
    consent.select_reference(&s, 2).unwrap();
    let revoked = preview(&s, consent);
    s.clear_plugin_review();
    assert!(revoked.apply(&mut s).is_err());
    let mut consent = open(&mut s, dir.path());
    consent.select_reference(&s, 3).unwrap();
    let ready = preview(&s, consent);
    std::fs::write(dir.path().join("reference.png"), b"changed").unwrap();
    assert!(ready.check(&s).is_err());
    assert!(ready.apply(&mut s).is_err());
    assert_eq!(s.history.undo.len(), undo);
}

#[test]
fn matching_refuses_hdr_working_space_without_restricting_native_curve_packages() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = pair(dir.path());
    s.edit_sequence("Use HDR", |q, _, _| {
        q.settings.color.working = filmcraft_color::WorkingSpace::Rec2100Pq;
        Ok(())
    })
    .unwrap();
    let target = Target::capture(&s).unwrap();
    let path = dir.path().join("ramp.craftplugin");
    assert!(target.open(&mut s, Package::File(&path)).is_err());
    assert!(s.plugin_review_status().is_none());
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.native-test".into(),
        version: [1, 0, 0],
        title: "Native Test".into(),
        command: Command::Curves(Curves::default()),
    };
    std::fs::write(&path, tool.pack().unwrap()).unwrap();
    assert!(target.open(&mut s, Package::File(&path)).is_ok());
}
