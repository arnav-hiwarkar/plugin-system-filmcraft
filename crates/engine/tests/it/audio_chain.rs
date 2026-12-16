use filmcraft_engine::{
    Session,
    audio_chain::{Preview, Target},
};
use serde_json::json;
use std::{path::Path, sync::mpsc};

fn preview(session: &Session, path: &Path) -> Preview {
    let consent = Target::capture(session).unwrap().import(session, path).unwrap();
    let (send, recv) = mpsc::channel();
    let task = consent
        .preview(session, move || {
            let _ = send.send(());
        })
        .unwrap();
    recv.recv().unwrap();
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
    recv.recv().unwrap();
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
