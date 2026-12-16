use filmcraft_engine::{
    Session,
    audio_chain::{Preview, Target},
};
use serde_json::json;
use std::{path::Path, sync::mpsc};

// This integration binary also runs an optical preview. Leave it one of the
// two process-wide slots while an audio request is outstanding, even on cancel.
static AUDIO_PREVIEW: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn preview(session: &Session, path: &Path) -> Preview {
    let consent = Target::capture(session).unwrap().import(session, path).unwrap();
    let slot = AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (send, recv) = mpsc::channel();
    let task = consent
        .preview(session, move || {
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

#[test]
fn audio_chain_private_preview_clip_mix_seek_undo_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let wav = dir.path().join("pulse.wav");
    let mut pcm = vec![0.0; 3 * 48000 * 2];
    pcm[200] = 0.8;
    pcm[201] = -0.4;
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
    assert_ne!(result.before, result.after);
    assert_eq!(mix(&s, 0, 24000), before);
    std::fs::remove_file(&path).unwrap();
    result.apply(&mut s).unwrap();
    let after = mix(&s, 0, 24000);
    assert_ne!(before, after);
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
