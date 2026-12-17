use filmcraft_engine::{
    Session,
    audio_chain::{Consent, Preview, Target},
};
use serde_json::json;
use std::{path::Path, sync::mpsc};

// This integration binary also runs an optical preview. Leave it one of the
// two process-wide slots while an audio request is outstanding, even on cancel.
pub(super) static AUDIO_PREVIEW: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn preview(session: &Session, path: &Path) -> Preview {
    let consent = Target::capture(session).unwrap().import(session, path).unwrap();
    approved_mix(session, consent, 100)
}

fn approved_mix(session: &Session, consent: Consent, wet: u8) -> Preview {
    let slot = AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (send, recv) = mpsc::channel();
    let task = consent
        .preview_mix(session, wet, move || {
            let _ = send.send(());
        })
        .unwrap();
    recv.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    drop(slot);
    task.poll().unwrap().unwrap()
}

fn mix(session: &Session, start: i64, n: usize) -> Vec<f32> {
    let provider = session.media.provider(session.project.clone(), session.services.clone());
    filmcraft_render::audio::mix_sequence(&session.project, session.active_sequence().unwrap(), start, n, &provider).channels.remove(0)
}

fn chain(s: &Session) -> &filmcraft_project::EffectInstance {
    s.active_sequence().unwrap().audio_tracks[0].items[0].effects.iter().find(|e| e.effect == filmcraft_render::audio_fx::AUDIO_CHAIN).unwrap()
}

fn saved_audio_remains_native(project: &Path, package: &Path, tool: &craft_plugin_review::tool::Tool, start: i64, wet: u8, samples: &[f32]) {
    use filmcraft_engine::{
        audio_chain::{Package, Recovery},
        library::Catalog,
    };
    use filmcraft_project::{ParamValue, effect::AUDIO_CHAIN};

    let mut s = Session::default();
    s.execute("file.open", json!({"path":project})).unwrap();
    let clip = s.active_sequence().unwrap().audio_tracks[0].items[0].id.0;
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let target = Target::capture(&s).unwrap();
    let saved = target.saved().unwrap().unwrap();
    let history = s.history.undo.len();
    let scan = || Catalog::scan(package.parent().unwrap(), || false).unwrap();
    assert!(matches!(saved.resolve(&scan()), Recovery::Missing));
    assert!(target.edit(&mut s, Package::File(package)).is_err());
    let mut newer = tool.clone();
    newer.version[2] += 1;
    std::fs::write(package, newer.pack().unwrap()).unwrap();
    assert!(matches!(saved.resolve(&scan()), Recovery::Changed));
    assert!(target.edit(&mut s, Package::File(package)).is_err());
    assert!(s.plugin_review_status().is_none());
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(mix(&s, start, samples.len()), samples);

    std::fs::write(package, tool.pack().unwrap()).unwrap();
    let duplicate = package.with_file_name("duplicate.craftplugin");
    std::fs::copy(package, &duplicate).unwrap();
    assert!(matches!(saved.resolve(&scan()), Recovery::Conflict));
    std::fs::remove_file(duplicate).unwrap();
    let report = scan();
    let Recovery::Current(entry) = saved.resolve(&report) else { panic!() };
    let review = target.edit(&mut s, Package::Library(entry)).unwrap();
    assert_eq!(review.saved_wet(), Some(wet));
    assert!(!review.package().unwrap().status.enabled);
    s.execute("file.closeProject", json!({})).unwrap();
    assert!(s.plugin_review_status().is_none());
    s.execute("file.open", json!({"path":project})).unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    assert!(review.preview(&s, || {}).is_err());
    assert_eq!(mix(&s, start, samples.len()), samples);

    s.edit_sequence("Load a future audio record", |q, _, _| {
        let effect = q.audio_tracks[0].items[0].effects.iter_mut().find(|e| e.effect == AUDIO_CHAIN).unwrap();
        let ParamValue::Text(text) = &mut effect.params.get_mut("craft_audio_instance").unwrap().value else { panic!() };
        *text = text.replace(r#""schema":1"#, r#""schema":2, "future":[3, 4]"#);
        Ok(())
    })
    .unwrap();
    let future = chain(&s).clone();
    let copy = project.with_file_name("future.fcproj");
    s.execute("file.saveAs", json!({"path":copy})).unwrap();
    s.execute("file.closeProject", json!({})).unwrap();
    s.execute("file.open", json!({"path":copy})).unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let target = Target::capture(&s).unwrap();
    let Err(reason) = target.saved() else { panic!() };
    assert!(reason.contains("newer FilmCraft"));
    assert!(target.edit(&mut s, Package::File(package)).is_err());
    assert!(s.plugin_review_status().is_none());
    std::fs::remove_file(package).unwrap();
    s.execute("file.save", json!({})).unwrap();
    s.execute("file.closeProject", json!({})).unwrap();
    s.execute("file.open", json!({"path":copy})).unwrap();
    assert_eq!(chain(&s), &future);
    assert_eq!(mix(&s, start, samples.len()), samples);
}

#[test]
fn audio_chain_private_preview_clip_mix_seek_undo_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("pulse.wav");
    let mut pcm = vec![0.0; 3 * 48000 * 2];
    pcm[200] = 0.8;
    pcm[201] = -0.4;
    pcm[2 * 48000 * 2 + 100] = 0.6; // Beyond the approved excerpt.
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&pcm, 48000)).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Sound","audio":2,"video":1})).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":0.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let before = mix(&s, 0, 24000);
    assert!(before.iter().any(|x| x.abs() > 0.1));
    let path = dir.path().join("test.json");
    let target = Target::capture(&s).unwrap();
    for invalid in [
        r#"{"version":1,"stages":[{"Gain":{"db":90}}]}"#,
        r#"{"version":1,"stages":[{"Run":{"path":"program"}}]}"#,
        r#"{"version":1,"stages":[{"Gain":{"db":0}}],"extra":true}"#,
    ] {
        std::fs::write(&path, invalid).unwrap();
        assert!(target.import(&s, &path).is_err());
    }
    std::fs::write(&path, vec![b' '; 16385]).unwrap();
    assert!(target.import(&s, &path).is_err());
    std::fs::write(&path, r#"{"version":1,"stages":[{"Gain":{"db":-4}},{"LowPass":{"hz":3200}},{"Echo":{"delay_ms":250,"feedback":0.38,"mix":0.3}}]}"#)
        .unwrap();
    let slot = AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (send, recv) = mpsc::channel();
    drop(
        target
            .import(&s, &path)
            .unwrap()
            .preview(&s, move || {
                let _ = send.send(());
            })
            .unwrap(),
    );
    recv.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    drop(slot);
    assert_eq!(mix(&s, 0, 24000), before);
    let stale = preview(&s, &path);
    s.execute("timeline.select", json!({"clips":[]})).unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    assert!(stale.apply(&mut s).is_err());
    let result = preview(&s, &path);
    assert!(result.seconds < 3.0 && result.before.len() <= 64);
    let excerpt = result.audition(&s).unwrap().upgrade().unwrap();
    let mut dry = vec![1.; pcm.len()];
    assert!(excerpt.fill(false, 48000, &mut 0, &mut dry, 2, [0, 1]));
    assert_eq!(&dry[..2 * 48000 * 2], &pcm[..2 * 48000 * 2]);
    assert!(dry[2 * 48000 * 2..].iter().all(|&x| x == 0.));
    let mut wet = vec![0.; 24000 * 2];
    let mut cursor = 0;
    for block in wet.chunks_mut(514) {
        assert!(!excerpt.fill(true, 48000, &mut cursor, block, 2, [0, 1]));
    }
    assert_ne!(result.before, result.after);
    assert_eq!(mix(&s, 0, 24000), before);
    std::fs::remove_file(&path).unwrap();
    result.apply(&mut s).unwrap();
    let after = mix(&s, 0, 24000);
    assert_ne!(before, after);
    assert!(wet.chunks_exact(2).zip(&after).all(|(pair, &sample)| (pair[0] - sample).abs() < 1e-6));
    let mut stopped = [1.; 256];
    assert!(excerpt.fill(false, 48000, &mut 0, &mut stopped, 2, [0, 1]));
    assert_eq!(stopped, [0.; 256]);
    assert!(after[11000..14000].iter().any(|x| x.abs() > 0.001));
    assert_eq!(mix(&s, 10000, 4000), after[10000..14000]);
    let mut split = mix(&s, 0, 7777);
    split.extend(mix(&s, 7777, 24000 - 7777));
    assert_eq!(split, after);
    let saved = dir.path().join("sound.fcproj");
    s.execute("file.saveAs", json!({"path":saved})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(mix(&s, 0, 24000), before);
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":saved})).unwrap();
    assert_eq!(mix(&fresh, 0, 24000), after);
    fresh.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    std::fs::write(&path, r#"{"version":1,"stages":[{"Gain":{"db":-12}}]}"#).unwrap();
    assert!(Target::capture(&fresh).unwrap().saved().unwrap().is_none());
    let changed = preview(&fresh, &path);
    std::fs::rename(&wav, dir.path().join("moved.wav")).unwrap();
    assert!(changed.apply(&mut fresh).is_err());
}

#[test]
fn audio_chain_long_echo_seeks_and_stereo_wav_export_match_continuous_mix() {
    use filmcraft_export::{ExportSettings, Format, Progress, SampleFormat, export};
    use filmcraft_time::{Tick, TimeRange};

    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Echo mix","audio":2,"video":1})).unwrap();
    let frames = 65 * 48000;
    let mut pcm = vec![0.0; frames * 2];
    pcm[200..202].copy_from_slice(&[0.7, -0.4]);
    let mut place = |track: &str, samples: &[f32]| {
        let wav = dir.path().join(format!("{track}.wav"));
        std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(samples, 48000)).unwrap();
        let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
        s.execute("timeline.place", json!({"item":item,"audioTrack":track,"seconds":0.0})).unwrap()["clips"][0].as_u64().unwrap()
    };
    let clip = place("A1", &pcm);
    pcm.fill(0.0);
    pcm[2 * 48000 + 30] = 0.25;
    pcm[2 * 62 * 48000 + 30] = 0.25;
    place("A2", &pcm);
    drop(pcm);
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let path = dir.path().join("echo.json");
    std::fs::write(&path, r#"{"version":1,"stages":[{"Echo":{"delay_ms":1000,"feedback":0.95,"mix":0.5}}]}"#).unwrap();
    preview(&s, &path).apply(&mut s).unwrap();
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mix_at = |start, n| filmcraft_render::audio::mix_sequence(&s.project, s.active_sequence().unwrap(), start, n, &provider).channels;
    let reference = mix_at(0, frames);
    assert!(reference[0][48000 + 15] > 0.1);
    assert!(reference[0][62 * 48000 + 15] > 0.1);
    for channel in &reference {
        assert!(channel[62 * 48000 + 100].abs() > 0.001);
    }
    for second in [12, 13, 11, 62, 64, 61] {
        let start = second * 48000 - 37;
        let seek = mix_at(start as i64, 777);
        for (actual, expected) in seek.iter().zip(&reference) {
            assert!(actual.iter().any(|x| x.abs() > 1e-6));
            assert_eq!(actual, &expected[start..start + 777]);
        }
    }
    for start in [0, 62 * 48000, 12 * 48000] {
        let path = dir.path().join(format!("mixed-{start}.wav"));
        let mut settings = ExportSettings {
            format: Format::Wav,
            path: path.to_string_lossy().into_owned(),
            range: Some(TimeRange::new(Tick::from_units(start as i64, 48000), Tick::from_units((frames - start) as i64, 48000))),
            ..Default::default()
        };
        settings.audio.set_sample_format(SampleFormat::Float32);
        export(&s.project, s.state.active_sequence.unwrap(), &settings, &provider, &Progress::default()).unwrap();
        let source = filmcraft_codecs::open_bytes("mixed.wav", std::fs::read(path).unwrap().into()).unwrap();
        let decoded = source.audio(0, frames - start, 48000).unwrap();
        assert_eq!(decoded.channels.len(), 2);
        for (actual, expected) in decoded.channels.iter().zip(&reference) {
            assert!(actual.as_slice() == &expected[start..], "stereo PCM differs for range starting at {start}");
        }
    }
}

#[test]
fn audio_package_approval_is_bound_to_import_clip_and_mix() {
    use craft_field::audio::{Chain, Stage};
    use craft_plugin_review::tool::{Command, Tool};
    use filmcraft_engine::library::Catalog;
    use filmcraft_export::{ExportSettings, Format, Progress, SampleFormat, export};
    use filmcraft_time::{Tick, TimeRange};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gain.craftplugin");
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.voice-gain".into(),
        version: [1, 0, 0],
        title: "Voice Gain".into(),
        command: Command::Audio(Chain { version: 1, stages: vec![Stage::Gain { db: -12.0 }] }),
    };
    std::fs::write(&path, tool.pack().unwrap()).unwrap();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let wav = dir.path().join("voice.wav");
    let mut pcm = vec![0.0; 48000 * 2];
    pcm[200..202].copy_from_slice(&[0.8, -0.4]);
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&pcm, 48000)).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Voice","audio":1,"video":1,"fps":25})).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":0.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let before = mix(&s, 0, 4800);
    let target = Target::capture(&s).unwrap();
    let card = dir.path().join("card.craftplugin");
    std::fs::write(&card, craft_plugin_review::card::Card::guest().pack().unwrap()).unwrap();
    assert!(target.choose(&mut s, &card).is_err());
    assert!(s.plugin_review_status().is_none());
    let consent = target.choose(&mut s, &path).unwrap();
    assert!(!consent.package().unwrap().status.enabled);
    let earlier = approved_mix(&s, consent.clone(), 25);
    let old_audio = earlier.audition(&s).unwrap().upgrade().unwrap();
    let latest = approved_mix(&s, consent.clone(), 75);
    let mut stopped = [1.; 256];
    assert!(old_audio.fill(true, 48000, &mut 0, &mut stopped, 2, [0, 1]));
    assert_eq!(stopped, [0.; 256]);
    assert!(earlier.check(&s).is_err());
    assert!(earlier.apply(&mut s).is_err());
    latest.check(&s).unwrap();
    assert!(consent.clone().preview_mix(&s, 101, || {}).is_err());
    assert!(latest.apply(&mut s).is_err());
    assert_eq!(before, mix(&s, 0, 4800));
    let dry = approved_mix(&s, consent, 0);
    assert_eq!(dry.before, dry.after);
    let consent = target.from_entry(&mut s, &entry).unwrap();
    assert!(dry.apply(&mut s).is_err());
    let stale = approved_mix(&s, consent, 50);
    assert!(target.choose(&mut s, &dir.path().join("missing.craftplugin")).is_err());
    assert!(stale.apply(&mut s).is_err());
    let consent = target.choose(&mut s, &path).unwrap();
    let stale = approved_mix(&s, consent, 50);
    s.execute("timeline.select", json!({"clips":[]})).unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    assert!(stale.apply(&mut s).is_err());
    assert_eq!(mix(&s, 0, 4800), before);

    let history = s.history.undo.len();
    let consent = Target::capture(&s).unwrap().from_entry(&mut s, &entry).unwrap();
    let result = approved_mix(&s, consent, 50);
    let ratio = 0.5 * (1.0 + 10f32.powf(-12.0 / 20.0));
    let audio = result.audition(&s).unwrap().upgrade().unwrap();
    let mut swapped = vec![0.; pcm.len()];
    assert!(audio.fill(true, 48000, &mut 0, &mut swapped, 2, [1, 0]));
    assert!((swapped[200] - pcm[201] * ratio).abs() < 1e-6);
    assert!((swapped[201] - pcm[200] * ratio).abs() < 1e-6);
    assert!(result.before[0] > 0.1);
    assert!((result.after[0] - result.before[0] * ratio).abs() < 1e-6);
    std::fs::remove_file(&path).unwrap();
    assert!(result.apply(&mut s).is_err());
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(mix(&s, 0, 4800), before);
    std::fs::write(&path, tool.pack().unwrap()).unwrap();
    let consent = Target::capture(&s).unwrap().from_entry(&mut s, &entry).unwrap();
    approved_mix(&s, consent, 50).apply(&mut s).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let after = mix(&s, 0, 4800);
    assert_ne!(after, before);
    assert!(after.iter().zip(&before).all(|(a, b)| (a - b * ratio).abs() < 1e-6));
    let saved = dir.path().join("voice.fcproj");
    s.execute("file.saveAs", json!({"path":saved})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(mix(&s, 0, 4800), before);
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":saved})).unwrap();
    assert_eq!(mix(&fresh, 0, 4800), after);

    let output = dir.path().join("mix.wav");
    let mut settings = ExportSettings {
        format: Format::Wav,
        path: output.to_string_lossy().into_owned(),
        range: Some(TimeRange::new(Tick(0), Tick::from_units(4800, 48000))),
        ..Default::default()
    };
    settings.audio.set_sample_format(SampleFormat::Float32);
    let provider = fresh.media.provider(fresh.project.clone(), fresh.services.clone());
    export(&fresh.project, fresh.state.active_sequence.unwrap(), &settings, &provider, &Progress::default()).unwrap();
    let source = filmcraft_codecs::open_bytes("mix.wav", std::fs::read(output).unwrap().into()).unwrap();
    let exported = source.audio(0, 4800, 48000).unwrap();
    assert_eq!(exported.channels[0], after);
    for (frame, pair) in swapped.chunks_exact(2).take(4800).enumerate() {
        assert!((exported.channels[0][frame] - pair[1]).abs() < 1e-6);
        assert!((exported.channels[1][frame] - pair[0]).abs() < 1e-6);
    }

    use filmcraft_engine::audio_chain::Package;
    fresh.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let reopened = Target::capture(&fresh).unwrap();
    let saved = reopened.saved().unwrap().unwrap();
    assert!(saved.matches(&entry.descriptor.status));
    assert!(fresh.plugin_review_status().is_none());
    assert!(reopened.edit(&mut fresh, Package::File(&path)).is_err());
    let mut changed = tool;
    let original = changed.pack().unwrap();
    changed.title = "Changed Voice Gain".into();
    std::fs::write(&path, changed.pack().unwrap()).unwrap();
    assert!(reopened.edit(&mut fresh, Package::File(&path)).is_err());
    assert!(fresh.plugin_review_status().is_none());
    assert_eq!(mix(&fresh, 0, 4800), after);

    std::fs::write(&path, &original).unwrap();
    let consent = reopened.edit(&mut fresh, Package::Library(&entry)).unwrap();
    assert_eq!(consent.saved_wet(), Some(50));
    assert!(!consent.package().unwrap().status.enabled);
    let pending = approved_mix(&fresh, consent, 100);
    std::fs::write(&path, changed.pack().unwrap()).unwrap();
    assert!(pending.apply(&mut fresh).is_err());
    assert_eq!(mix(&fresh, 0, 4800), after);

    std::fs::write(&path, original).unwrap();
    let consent = reopened.edit(&mut fresh, Package::File(&path)).unwrap();
    let retired = approved_mix(&fresh, consent, 75);
    let audio = retired.audition(&fresh).unwrap().upgrade().unwrap();
    fresh.retire_plugin_work();
    stopped.fill(1.);
    assert!(audio.fill(true, 48000, &mut 0, &mut stopped, 2, [0, 1]));
    assert_eq!(stopped, [0.; 256]);
    assert!(retired.apply(&mut fresh).is_err());
    let reopened = Target::capture(&fresh).unwrap();
    let consent = reopened.edit(&mut fresh, Package::File(&path)).unwrap();
    let pending = approved_mix(&fresh, consent, 0);
    let audition = pending.audition(&fresh).unwrap().upgrade().unwrap();
    let mut dry = vec![0.; pcm.len()];
    assert!(audition.fill(true, 48000, &mut 0, &mut dry, 2, [0, 1]));
    assert!((dry[200] - pcm[200]).abs() < 1e-6);
    pending.apply(&mut fresh).unwrap();
    assert_eq!(mix(&fresh, 0, 4800), before);
    assert!(reopened.remove(&mut fresh).is_err());
    fresh.execute("edit.undo", json!({})).unwrap();
    assert_eq!(mix(&fresh, 0, 4800), after);
    std::fs::remove_file(&path).unwrap();
    fresh.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    Target::capture(&fresh).unwrap().remove(&mut fresh).unwrap();
    assert_eq!(mix(&fresh, 0, 4800), before);
    fresh.execute("edit.undo", json!({})).unwrap();
    assert_eq!(mix(&fresh, 0, 4800), after);
}

#[test]
fn voice_lift_reopen_keeps_hand_edits_and_replacement_respects_bypass() {
    use craft_field::audio::{Chain, Stage};
    use craft_plugin_review::tool::{Command, Tool};
    use filmcraft_engine::audio_chain::Package;
    use filmcraft_project::{ParamValue, effect::AUDIO_CHAIN};

    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("VoiceLift.craftplugin");
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.voice-lift".into(),
        version: [1, 0, 0],
        title: "Voice Lift".into(),
        command: Command::Audio(Chain {
            version: 1,
            stages: vec![
                Stage::HighPass { hz: 85.0 },
                Stage::Compressor { threshold_db: -18.0, ratio: 3.0, attack_ms: 8.0, release_ms: 110.0 },
                Stage::Gain { db: 3.0 },
                Stage::Clip { ceiling_db: -1.0 },
            ],
        }),
    };
    let bytes = tool.pack().unwrap();
    std::fs::write(&package, &bytes).unwrap();
    let wav = dir.path().join("voice.wav");
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&vec![0.25; 9600], 48000)).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Dialogue","audio":1,"video":1})).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":0.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let dry = mix(&s, 0, 4800);
    let review = Target::capture(&s).unwrap().choose(&mut s, &package).unwrap();
    approved_mix(&s, review, 50).apply(&mut s).unwrap();
    let saved = dir.path().join("dialogue.fcproj");
    s.execute("file.saveAs", json!({"path":saved})).unwrap();
    let after = mix(&s, 0, 4800);
    assert_ne!(after, dry);
    std::fs::remove_file(&package).unwrap();
    saved_audio_remains_native(&saved, &package, &tool, 0, 50, &after);
    std::fs::write(&package, &bytes).unwrap();

    let review = Target::capture(&s).unwrap().edit(&mut s, Package::File(&package)).unwrap();
    let stale = approved_mix(&s, review, 75);
    s.edit_sequence("Adjust native gain", |q, _, _| {
        let effect = q.audio_tracks[0].items[0].effects.iter_mut().find(|e| e.effect == AUDIO_CHAIN).unwrap();
        effect.params.get_mut("chain").unwrap().value = ParamValue::Text(r#"{"version":1,"stages":[{"Gain":{"db":-6}}]}"#.into());
        Ok(())
    })
    .unwrap();
    let manual = chain(&s).clone();
    let changed = mix(&s, 0, 4800);
    assert_ne!(changed, after);
    assert!(stale.apply(&mut s).is_err());
    s.execute("file.save", json!({})).unwrap();
    s.execute("file.closeProject", json!({})).unwrap();
    s.execute("file.open", json!({"path":saved})).unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    assert!(Target::capture(&s).unwrap().edit(&mut s, Package::File(&package)).is_err());
    assert!(s.plugin_review_status().is_none());
    assert_eq!(chain(&s), &manual);
    assert_eq!(mix(&s, 0, 4800), changed);

    let rack = |s: &Session| s.active_sequence().unwrap().audio_tracks[0].items[0].effects.clone();
    let index = rack(&s).iter().position(|e| e.effect == AUDIO_CHAIN).unwrap();
    s.execute("effects.toggleEnabled", json!({"clip":clip,"index":index})).unwrap();
    s.execute("effects.apply", json!({"clips":[clip],"effect":"mute"})).unwrap();
    let before = rack(&s);
    assert!(before.len() > index + 1);
    let review = Target::capture(&s).unwrap().choose(&mut s, &package).unwrap();
    approved_mix(&s, review, 100).apply(&mut s).unwrap();
    let replaced = rack(&s);
    assert!(!replaced[index].enabled);
    assert_ne!(replaced[index], before[index]);
    assert_eq!(&replaced[..index], &before[..index]);
    assert_eq!(&replaced[index + 1..], &before[index + 1..]);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(rack(&s), before);
    s.edit_sequence("Duplicate Audio Chain", |q, _, _| {
        q.audio_tracks[0].items[0].effects.push(manual);
        Ok(())
    })
    .unwrap();
    let both = rack(&s);
    assert!(Target::capture(&s).unwrap().choose(&mut s, &package).is_err());
    assert_eq!(rack(&s), both);
}

#[test]
fn spectrum_private_interval_audition_seek_export_and_reopen() {
    use craft_field::spectrum::Spectrum;
    use craft_plugin_review::tool::{Command, Tool};
    use filmcraft_engine::library::{Catalog, Host, Route};
    use filmcraft_export::{ExportSettings, Format, Progress, SampleFormat, export};
    use filmcraft_render::{SourceProvider, audio_fx::spectrum::Offline};
    use filmcraft_time::{Tick, TimeRange};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("room.craftplugin");
    let settings: Spectrum = serde_json::from_value(json!({
        "hum":{"hz":50.0,"harmonics":3,"reduction_db":18.0},
        "noise_print":{"start_ms":250,"end_ms":750,"reduction_db":9.0},
        "bands":[{"low_hz":3000.0,"high_hz":3600.0,"reduction_db":6.0}]
    }))
    .unwrap();
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.room".into(),
        version: [1, 0, 0],
        title: "Room".into(),
        command: Command::Spectrum(settings.clone()),
    };
    std::fs::write(&path, tool.pack().unwrap()).unwrap();
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    assert_eq!(entry.target(Host::FilmCraft).unwrap().route, Route::Audio);
    let wav = dir.path().join("room.wav");
    let pcm: Vec<f32> = (0..48000)
        .flat_map(|i| {
            let phase = i as f32 * std::f32::consts::TAU / 48000.;
            let signal = 0.4 * (phase * 50.).sin() + 0.1 * (phase * 3250.).sin();
            [signal, -0.5 * signal]
        })
        .collect();
    let bytes = filmcraft_engine::previews::write_wav_f32(&pcm, 48000);
    std::fs::write(&wav, &bytes).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Room","fps":25,"audio":1,"video":1})).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":1.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let mut trial = s.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let media = s.project.item(trial.item).unwrap().as_media().unwrap();
    let eligible = |item: &filmcraft_project::TrackItem, settings| Offline::new(settings, item, media, 48000, 75).is_ok();
    assert!(eligible(&trial, settings.clone()));
    let mut invalid = settings.clone();
    invalid.noise_print.as_mut().unwrap().end_ms = 1001;
    assert!(!eligible(&trial, invalid));
    let mut invalid = settings.clone();
    invalid.noise_print.as_mut().unwrap().end_ms = 251;
    assert!(!eligible(&trial, invalid));
    trial.source_in = Tick(1);
    assert!(!eligible(&trial, settings.clone()));
    trial.source_in = Tick::from_units(1, 48000);
    assert!(!eligible(&trial, settings.clone()));
    trial.source_in = Tick::from_units(4800, 48000);
    trial.duration = Tick::from_units(38400, 48000);
    let trimmed = Offline::new(settings.clone(), &trial, media, 48000, 75).unwrap();
    let reader = s.media.provider(s.project.clone(), s.services.clone()).source(trial.item).unwrap();
    let calls = std::cell::Cell::new(0);
    assert!(
        trimmed
            .render(&trial, &reader, media, || {
                calls.set(calls.get() + 1);
                calls.get() > 1
            })
            .is_err()
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(trimmed.render(&trial, &reader, media, || false).unwrap().0, pcm[9600..86400]);
    trial.source_in = Tick::from_units(4799, 48000);
    assert!(trimmed.render(&trial, &reader, media, || false).is_err());
    trial.source_in = Tick::ZERO;
    trial.duration = Tick::from_units(11, 1);
    assert!(!eligible(&trial, settings.clone()));

    let before = mix(&s, 48000, 48000);
    let target = Target::capture(&s).unwrap();
    let consent = target.choose(&mut s, &path).unwrap();
    assert!(consent.stages().any(|line| line.contains("[250 ms, 750 ms)")));
    let stale = approved_mix(&s, consent.clone(), 75);
    let audio = stale.audition(&s).unwrap().upgrade().unwrap();
    assert!(consent.preview_mix(&s, 101, || {}).is_err());
    let mut stopped = [1.; 32];
    assert!(audio.fill(true, 48000, &mut 0, &mut stopped, 2, [0, 1]));
    assert_eq!(stopped, [0.; 32]);
    assert!(stale.apply(&mut s).is_err());

    let consent = target.from_entry(&mut s, &entry).unwrap();
    let proposal = approved_mix(&s, consent, 75);
    let audio = proposal.audition(&s).unwrap().upgrade().unwrap();
    let mut dry = vec![0.; pcm.len()];
    let mut wet = vec![0.; pcm.len()];
    assert!(audio.fill(false, 48000, &mut 0, &mut dry, 2, [0, 1]));
    assert!(audio.fill(true, 48000, &mut 0, &mut wet, 2, [0, 1]));
    assert_eq!(dry, pcm);
    let expected = settings.render(&dry, 48000, 2, || false).unwrap();
    assert!(wet.iter().zip(expected).zip(&dry).all(|((&w, e), &d)| (w - (e * 0.75 + d * 0.25)).abs() < 1e-6));
    assert_ne!(wet, dry);
    assert_eq!(mix(&s, 48000, 48000), before);
    let history = s.history.undo.len();
    std::fs::remove_file(&path).unwrap();
    assert!(proposal.apply(&mut s).is_err());
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(mix(&s, 48000, 48000), before);
    std::fs::write(&path, tool.pack().unwrap()).unwrap();
    let consent = target.from_entry(&mut s, &entry).unwrap();
    approved_mix(&s, consent, 75).apply(&mut s).unwrap();
    std::fs::remove_file(&path).unwrap();
    let after = mix(&s, 48000, 48000);
    assert!(after.iter().zip(wet.chunks_exact(2)).all(|(&a, p)| (a - p[0]).abs() < 1e-5));
    assert_eq!(mix(&s, 47999, 1), [0.]);
    assert_eq!(mix(&s, 48000 + 8177, 1057), after[8177..9234]);
    assert_eq!(mix(&s, 96000, 1), [0.]);
    assert_eq!(std::fs::read(&wav).unwrap(), bytes);
    let saved = dir.path().join("room.fcproj");
    s.execute("file.saveAs", json!({"path":saved})).unwrap();
    saved_audio_remains_native(&saved, &path, &tool, 48000, 75, &after);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(mix(&s, 48000, 48000), before);
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":saved})).unwrap();
    assert_eq!(mix(&fresh, 48000, 48000), after);
    let output = dir.path().join("range.wav");
    let mut export_settings = ExportSettings {
        format: Format::Wav,
        path: output.to_string_lossy().into_owned(),
        range: Some(TimeRange::new(Tick::from_units(60000, 48000), Tick::from_units(12000, 48000))),
        ..Default::default()
    };
    export_settings.audio.set_sample_format(SampleFormat::Float32);
    let provider = fresh.media.provider(fresh.project.clone(), fresh.services.clone());
    export(&fresh.project, fresh.state.active_sequence.unwrap(), &export_settings, &provider, &Progress::default()).unwrap();
    let source = filmcraft_codecs::open_bytes("range.wav", std::fs::read(output).unwrap().into()).unwrap();
    assert_eq!(source.audio(0, 12000, 48000).unwrap().channels[0], after[12000..24000]);

    // Keep both the source Arc and the clip settings fixed across a warm cache lookup.
    let seq = fresh.state.active_sequence.unwrap();
    let reader = provider.source(trial.item).unwrap();
    let same_reader = |_| Some(reader.clone());
    let checked = |project: &filmcraft_project::Project| {
        filmcraft_render::optics::checked_frame(&same_reader, |sources| {
            filmcraft_render::audio::mix_sequence(project, project.sequence(seq).unwrap(), 60000, 256, sources)
        })
    };
    assert_eq!(checked(&fresh.project).unwrap().channels[0], after[12000..12256]);
    for change_stamp in [false, true] {
        let mut changed = (*fresh.project).clone();
        let record = changed.item_mut(trial.item).unwrap().as_media_mut().unwrap().last_read.as_mut().unwrap();
        if change_stamp {
            record.stamp.as_mut().unwrap().modified ^= 1;
        } else {
            record.identity.as_mut().unwrap().fingerprint ^= 1;
        }
        assert!(checked(&changed).err().unwrap().contains("Spectrum"));
        assert_ne!(filmcraft_render::preview::audio_segments(&changed, seq)[0].hash, filmcraft_render::preview::audio_segments(&fresh.project, seq)[0].hash);
    }

    fresh.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let voice = dir.path().join("voice.craftplugin");
    let tool = Tool {
        id: "studio.example.voice".into(),
        title: "Voice".into(),
        command: Command::Audio(serde_json::from_str(r#"{"version":1,"stages":[{"HighPass":{"hz":85}},{"Gain":{"db":-3}}]}"#).unwrap()),
        schema: "craft.tool.1".into(),
        version: [1, 0, 0],
    };
    std::fs::write(&voice, tool.pack().unwrap()).unwrap();
    let consent = Target::capture(&fresh).unwrap().choose(&mut fresh, &voice).unwrap();
    let pending = approved_mix(&fresh, consent, 75);
    let replacement = dir.path().join("replacement.wav");
    std::fs::write(&replacement, filmcraft_engine::previews::write_wav_f32(&vec![0.25; pcm.len()], 48000)).unwrap();
    // Keep the pool and project warm. Replace the path with the same format,
    // length and mtime so only the new reader's fingerprint distinguishes it.
    let original = dir.path().join("original.wav");
    let modified = std::fs::metadata(&wav).unwrap().modified().unwrap();
    std::fs::File::options().write(true).open(&replacement).unwrap().set_modified(modified).unwrap();
    std::fs::rename(&wav, &original).unwrap();
    std::fs::rename(&replacement, &wav).unwrap();
    let history = fresh.history.undo.len();
    assert!(pending.apply(&mut fresh).is_err());
    assert_eq!(fresh.history.undo.len(), history);
    // A new approval must also reject the replacement before rendering it.
    {
        let _slot = AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let consent = Target::capture(&fresh).unwrap().choose(&mut fresh, &voice).unwrap();
        let (send, recv) = mpsc::channel();
        let task = consent
            .preview(&fresh, move || {
                let _ = send.send(());
            })
            .unwrap();
        recv.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        assert!(task.poll().unwrap().is_err());
    }
    {
        let job = fresh.media.full_res_provider(fresh.project.clone(), fresh.services.clone()).own_sources();
        let opened = job.source(trial.item).unwrap();
        let old = reader.audio_origin().unwrap();
        let new = opened.audio_origin().unwrap();
        assert_eq!((old.size, old.modified), (new.size, new.modified));
        assert_ne!(old.fingerprint, new.fingerprint);
        let segments = fresh.previews.audio_segments(&fresh.project, seq);
        assert!(segments[0].matches_sources(&fresh.project, &provider));
        assert!(!segments[0].matches_sources(&fresh.project, &job));
        export_settings.path = dir.path().join("external.wav").to_string_lossy().into_owned();
        let error = export(&fresh.project, seq, &export_settings, &job, &Progress::default()).err().unwrap();
        assert!(matches!(error, filmcraft_export::ExportError::Render(message) if message.contains("Spectrum")));
    }
    std::fs::rename(&wav, &replacement).unwrap();
    std::fs::rename(&original, &wav).unwrap();
    fresh.execute("media.relink", json!({"item":item,"path":replacement,"force":true,"relinkOthers":false})).unwrap();
    assert_eq!(mix(&fresh, 60000, 256), vec![0.; 256]);
    let relinked = fresh.media.provider(fresh.project.clone(), fresh.services.clone());
    for measure in [false, true] {
        export_settings.effects.loudness.enabled = measure;
        export_settings.path = dir.path().join(format!("stale-{measure}.wav")).to_string_lossy().into_owned();
        let error = export(&fresh.project, seq, &export_settings, &relinked, &Progress::default()).err().unwrap();
        assert!(matches!(error, filmcraft_export::ExportError::Render(message) if message.contains("Spectrum")));
    }
    fresh.execute("edit.undo", json!({})).unwrap();
    assert_eq!(mix(&fresh, 60000, 256), after[12000..12256]);
}

#[cfg(panic = "unwind")]
#[test]
fn reviewed_audio_failure_follows_bytes_across_imports_and_leaves_plain_chains_available() {
    use craft_field::audio::{Chain, Stage};
    use craft_plugin_review::{
        PreviewTask,
        tool::{Command, Tool},
    };

    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("voice.wav");
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&vec![0.25; 48000 * 2], 48000)).unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Voice","audio":1,"video":1})).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":0.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let before = mix(&s, 0, 4800);
    let target = Target::capture(&s).unwrap();
    let path = dir.path().join("gain.craftplugin");
    let package = |db| Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.private-preview-health".into(),
        version: [1, 0, 0],
        title: "Private Preview Health".into(),
        command: Command::Audio(Chain { version: 1, stages: vec![Stage::Gain { db }] }),
    };
    std::fs::write(&path, package(-6.0).pack().unwrap()).unwrap();
    let consent = target.choose(&mut s, &path).unwrap();
    let digest = &consent.package().unwrap().status.digest;

    // Exercise the SDK's real failure history without requiring a broken decoder
    // or waiting for a deadline. Keep this digest unique to the fixture.
    let slot = AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut failures = 0;
    for _ in 0..8 {
        let (send, recv) = mpsc::channel();
        let task = PreviewTask::<()>::start_reviewed(
            digest,
            |_| panic!("simulated private preview failure"),
            move || {
                let _ = send.send(());
            },
        );
        let Ok(task) = task else { break };
        recv.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        assert!(task.poll().unwrap().is_err());
        failures += 1;
    }
    assert!((2..8).contains(&failures));
    let copy = dir.path().join("copy.craftplugin");
    std::fs::copy(&path, &copy).unwrap();
    let reopened = target.choose(&mut s, &copy).unwrap();
    assert!(reopened.preview(&s, || {}).is_err());
    drop(slot);

    let plain = dir.path().join("gain.json");
    std::fs::write(&plain, r#"{"version":1,"stages":[{"Gain":{"db":-6}}]}"#).unwrap();
    let ordinary = preview(&s, &plain);
    assert_ne!(ordinary.before, ordinary.after);
    std::fs::write(&path, package(-3.0).pack().unwrap()).unwrap();
    let replacement = target.choose(&mut s, &path).unwrap();
    assert_ne!(digest, &replacement.package().unwrap().status.digest);
    let ready = approved_mix(&s, replacement, 100);
    assert_eq!(before, mix(&s, 0, 4800));
    ready.apply(&mut s).unwrap();
    assert_ne!(before, mix(&s, 0, 4800));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(before, mix(&s, 0, 4800));
}
