use craft_plugin_review::{
    SDK_PIN,
    glow::{Package, ReceiptComparison, SCHEMA_ID},
};
use filmcraft_engine::Session;

#[test]
fn plugin_review_is_session_local_and_stays_disabled_after_a_match() {
    let package = Package::encode("org.example.glow", [0, 1, 0], SDK_PIN, &["exact", "EC255", "PC255"]).unwrap();
    let line = format!("{} {SCHEMA_ID}", package.digest());
    let mut session = Session::default();

    assert!(session.compare_plugin_receipt(&line).is_err());
    let imported = session.import_plugin_for_review(package.bytes()).unwrap();
    assert_eq!(imported.id, package.id());
    assert!(!imported.enabled);

    let compared = session.compare_plugin_receipt(&line).unwrap();
    assert_eq!(compared.comparison, Some(ReceiptComparison::Match));
    assert!(!compared.enabled);
    assert_eq!(session.plugin_review_status(), Some(compared));
    assert!(Session::default().plugin_review_status().is_none());

    session.clear_plugin_review();
    assert!(session.plugin_review_status().is_none());
}

#[test]
fn optical_scrub_preserves_playhead_and_applies_one_native_keyed_effect() {
    for version in [1, 3, 4, 5, 6, 7] {
        check_keyed_optics(version);
    }
}

fn check_keyed_optics(version: u8) {
    use craft_plugin_review::{
        Settings,
        recipe::{
            Recipe,
            optics::{Optics, Pass},
        },
    };
    use filmcraft_engine::grade_plugin::{PreviewView, PulseAccess, Target};
    use serde_json::json;
    use std::sync::mpsc;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("patch.png");
    image::RgbaImage::from_pixel(96, 64, image::Rgba([202, 111, 42, 255])).save(&file).unwrap();
    let path = dir.path().join("grid.craftplugin");
    let mut recipe = Recipe::new("org.example.grid", [1, 0, 0], Settings::Grade { contrast: 1.0, saturation: 1.0, strength: 1.0 }).unwrap();
    let passes = if version == 7 {
        vec![Pass::Aperture { radius: 8, threshold: 0.1, knee: 0.01, gain: 1.2, tint: [1.0, 0.75, 0.3], blades: 5, angle: 23., aspect: 0.7 }]
    } else if version == 6 {
        vec![
            Pass::Contour {
                threshold: 0.05,
                softness: 0.1,
                gain: 1.4,
                colors: [[1., 0.1, 0.], [0.1, 1., 0.2], [0.2, 0.3, 1.]],
                vertical: true,
                alpha_edges: false,
                background: 0.45,
            },
            Pass::Bloom { radius: 3, threshold: 0., knee: 0., gain: 0.7, tint: [1.; 3] },
        ]
    } else if version == 5 {
        vec![Pass::Lens { bend: 0.16, fringe: 0.31, shade: 0.4 }, Pass::Grain { amount: 0.02, chroma: 0.3, cell: 3, seed: 132 }]
    } else if version == 4 {
        vec![Pass::Diffusion { radius: 8, threshold: 0.2, knee: 0.01, gain: 1.2, tint: [1.0, 0.75, 0.3], perceptual: true }]
    } else if version == 3 {
        vec![
            Pass::SoftGlow { radius: 5, threshold: 0.1, knee: 0.02, gain: 0.5, tint: [1.0, 0.8, 0.4] },
            Pass::Raster { lines: 12, depth: 0.7, phase: 0.4, gain: 1.0 },
        ]
    } else {
        vec![Pass::Crt { pitch: 4, scan: 0.5, grille: 0.2, split: 1 }]
    };
    recipe.optics = Some(Optics { version, passes });
    std::fs::write(&path, recipe.pack().unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Screen","width":320,"height":180})).unwrap();
    let item = s.execute("file.import", json!({"paths":[file]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":item,"track":"V1","seconds":0.0})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let id = s.project.sequence(seq).unwrap().video_tracks[0].items[0].id;
    s.execute("timeline.select", json!({"clips":[id.0]})).unwrap();
    let at = s.playhead();
    let effects = |s: &Session| s.project.sequence(seq).unwrap().video_tracks[0].items[0].effects.clone();
    let before = effects(&s);
    let target = Target::capture(&s).unwrap();
    let consent = target.import(&mut s, Some(&path)).unwrap();
    assert!(!consent.package().status.enabled);
    let mut enabled = consent.enable(&s, PulseAccess::default()).unwrap();
    let range = enabled.optical_range().unwrap();
    assert!(range.first < range.last);
    let mut request = |frame| {
        let (done, ready) = mpsc::channel();
        let view = PreviewView::Optics { frame, keys: [(range.first, 0.0), (range.last, 85.0)].into(), compare_gpu: true };
        let task = enabled
            .preview(&s, &[], 1.0, view, move || {
                let _ = done.send(());
            })
            .unwrap();
        ready.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        task.poll().unwrap().unwrap()
    };
    let mut old = request(range.first);
    let mut latest = request(range.last);
    assert_eq!(latest.optical_strength, Some(85.0));
    assert!(old.rgba.as_ref() != latest.rgba.as_ref());
    assert!(enabled.accept_preview(&s, &mut old).is_err());
    enabled.accept_preview(&s, &mut latest).unwrap();
    assert_eq!(s.playhead(), at);
    assert_eq!(effects(&s), before);
    enabled.apply(&mut s, latest).unwrap();
    let applied = effects(&s);
    assert_eq!(applied.len(), before.len() + 1);
    assert!(applied.iter().any(|e| e.optical_stack.is_some()));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(effects(&s), before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(effects(&s), applied);
    let saved = dir.path().join("look.fcproj");
    s.execute("file.saveAs", json!({"path":saved})).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":saved})).unwrap();
    assert_eq!(effects(&fresh), applied);
    assert!(fresh.plugin_review_status().is_none());

    if version == 7 {
        // Reuse the same session and clip IDs. The applied effect survives
        // Save, while a new, unapplied review cannot cross the reopen.
        s.import_plugin_for_review(&std::fs::read(&path).unwrap()).unwrap();
        s.execute("file.save", json!({})).unwrap();
        assert!(s.plugin_review_status().is_some());
        s.execute("file.closeProject", json!({})).unwrap();
        assert!(s.plugin_review_status().is_none());
        s.execute("file.open", json!({"path":saved})).unwrap();
        assert_eq!(effects(&s), applied);
        assert!(s.plugin_review_status().is_none());
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_card_open_retires_a_library_grade() {
    use craft_plugin_review::reference::Reference;
    use filmcraft_engine::{
        card_plugin::Package as CardPackage,
        grade_plugin::{PulseAccess, Target},
        library::Catalog,
    };
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grade.craftplugin");
    std::fs::write(&path, Reference::Grade.bundled()).unwrap();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let file = dir.path().join("patch.png");
    image::RgbaImage::from_pixel(96, 64, image::Rgba([202, 111, 42, 255])).save(&file).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Screen","width":320,"height":180})).unwrap();
    let item = s.execute("file.import", json!({"paths":[file]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":item,"track":"V1","seconds":0.0})).unwrap();
    let id = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("timeline.select", json!({"clips":[id.0]})).unwrap();
    let target = Target::capture(&s).unwrap();
    let consent = target.import_entry(&mut s, &entry).unwrap();
    assert!(!consent.package().status.enabled);
    let enabled = consent.enable(&s, PulseAccess::default()).unwrap();
    enabled.check(&s).unwrap();
    assert!(CardPackage::from_entry(&mut s, &entry).is_err());
    assert!(enabled.check(&s).is_err());
}

#[test]
fn review_survives_save_and_refusal_but_never_a_document_boundary() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.fcproj");
    let package = Package::encode("org.example.glow", [0, 1, 0], SDK_PIN, &["exact", "EC255", "PC255"]).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Original","width":320,"height":180})).unwrap();
    let status = s.import_plugin_for_review(package.bytes()).unwrap();
    assert!(s.execute("file.closeProject", json!({})).is_err());
    assert!(s.execute("file.open", json!({"path":path})).is_err());
    assert_eq!(s.plugin_review_status().as_ref(), Some(&status));
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    assert_eq!(s.plugin_review_status(), Some(status));
    for (command, params) in [("file.open", json!({"path":path})), ("file.newProject", json!({})), ("file.closeProject", json!({}))] {
        s.execute(command, params).unwrap();
        assert!(s.plugin_review_status().is_none(), "{command}");
        s.import_plugin_for_review(package.bytes()).unwrap();
    }
    s.shutdown();
    assert!(s.plugin_review_status().is_none());
}
