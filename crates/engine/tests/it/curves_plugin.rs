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
    let path = dir.join("ramp.png");
    image::RgbaImage::from_fn(320, 180, |x, y| image::Rgba([x as u8, y as u8, 100, 255])).save(&path).unwrap();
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
    use filmcraft_export::{ExportSettings, Format, GpuRendering, Progress, export};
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
    let provider = fresh.media.full_res_provider(fresh.project.clone(), fresh.services.clone());
    let settings = ExportSettings {
        format: Format::PngSequence,
        path: dir.path().join("graded.png").to_string_lossy().into_owned(),
        include_audio: false,
        gpu_rendering: GpuRendering::Off,
        ..Default::default()
    };
    export(&fresh.project, fresh.state.active_sequence.unwrap(), &settings, &provider, &Progress::default()).unwrap();
    assert_eq!(image::open(dir.path().join("graded000.png")).unwrap().into_rgba8().into_raw(), after);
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
