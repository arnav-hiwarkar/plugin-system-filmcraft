//! Generated still and anti-phase stereo with two known pauses, created here.
use craft_plugin_review::{
    field::quiet::Quiet,
    tool::{Command, Tool},
};
use filmcraft_engine::{
    Session,
    quiet_plugin::{Package, Preview, Target},
};
use filmcraft_project::{CaptionTrack, ClipId, TrackId, Transition, TransitionId};
use filmcraft_time::Tick;
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, mpsc},
};

fn ms(n: i64) -> Tick {
    Tick::from_units(n, 1000)
}

fn scene(dir: &Path) -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Pauses","fps":25,"audio":2,"video":1})).unwrap();
    let picture = dir.join("solid.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([100, 20, 30, 255])).save(&picture).unwrap();
    let wav = dir.join("voice.wav");
    let mut pcm = Vec::new();
    for sample in 0..48000 * 3 {
        let t = sample / 48 - 500;
        let level = if (100..800).contains(&t) || (1000..1800).contains(&t) { 0.0 } else { 0.75 };
        pcm.extend([level, -level]);
    }
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&pcm, 48000)).unwrap();
    let v = s.execute("file.import", json!({"paths":[picture]})).unwrap()["items"][0].as_u64().unwrap();
    let a = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":v,"track":"V1","seconds":2})).unwrap();
    s.execute("timeline.place", json!({"item":a,"audioTrack":"A1","seconds":2})).unwrap();
    s.execute("timeline.place", json!({"item":a,"audioTrack":"A1","seconds":6})).unwrap();
    let pair = s
        .edit_sequence("Link test pair", |q, ctx, _| {
            let link = ctx.alloc();
            let v = &mut q.video_tracks[0].items[0];
            let a = &mut q.audio_tracks[0].items[0];
            v.duration = ms(2000);
            a.duration = v.duration;
            a.source_in = ms(500);
            v.link = Some(link);
            a.link = v.link;
            Ok([v.id.0, a.id.0])
        })
        .unwrap();
    s.execute("timeline.select", json!({"clips":pair})).unwrap();
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.pause-test".into(),
        version: [1, 0, 0],
        title: "Shorten Pauses".into(),
        command: Command::Quiet(Quiet::default()),
    };
    std::fs::write(dir.join("pause.craftplugin"), tool.pack().unwrap()).unwrap();
    s
}

fn review(s: &mut Session, dir: &Path) -> Preview {
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let target = Target::capture(s).unwrap();
    assert_eq!(target.affected().len(), 3);
    assert!(target.affected().iter().any(|row| row.downstream && row.start == ms(6000)));
    let consent = target.open(s, Package::File(&dir.join("pause.craftplugin"))).unwrap();
    assert!(!consent.package().status.enabled);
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
fn exact_ranges_exclusion_and_atomic_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let before = s.active_sequence().unwrap().clone();
    let history = s.history.undo.len();
    let mut preview = review(&mut s, dir.path());
    let cuts: Vec<_> = preview.rows().map(|(span, _)| (Tick(span.start), Tick(span.end))).collect();
    assert_eq!(cuts, [(ms(2240), ms(2720)), (ms(3120), ms(3720))]);
    *preview.rows().nth(1).unwrap().1 = false;
    assert_eq!(preview.shift(), ms(480));
    assert_eq!(s.active_sequence().unwrap(), &before);
    preview.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let check = |s: &Session| {
        let q = s.active_sequence().unwrap();
        let v = &q.video_tracks[0].items;
        let a = &q.audio_tracks[0].items;
        assert_eq!((v.len(), a.len()), (2, 3));
        assert_ne!(v[0].link, v[1].link);
        for (video, audio) in v.iter().zip(a) {
            assert!(video.link.is_some());
            assert_eq!((video.link, video.range()), (audio.link, audio.range()));
            assert_eq!(video.source_in + ms(500), audio.source_in);
        }
        assert_eq!(v[0].end(), ms(2240));
        assert_eq!(v[1].source_in, ms(720));
        assert_eq!(v[1].end(), ms(3520));
        assert_eq!(a[2].start, ms(5520));
    };
    check(&s);
    let path = dir.path().join("short.fcproj");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &before);
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":path})).unwrap();
    check(&fresh);
}

#[test]
fn stale_cancelled_and_empty_reviews_cannot_commit() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let history = s.history.undo.len();
    let mut none = review(&mut s, dir.path());
    for (_, include) in none.rows() {
        *include = false;
    }
    assert!(none.apply(&mut s).is_err());
    let cancelled = review(&mut s, dir.path());
    s.clear_plugin_review();
    assert!(cancelled.apply(&mut s).is_err());
    let stale = review(&mut s, dir.path());
    s.execute("timeline.select", json!({"clips":[]})).unwrap();
    assert!(stale.apply(&mut s).is_err());
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn rejects_unapproved_sync_tracks_captions_transitions_and_retimes() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    Target::capture(&s).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let original = s.project.clone();
    for case in 0..5 {
        s.project = original.clone();
        let q = Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap();
        let v = &mut q.video_tracks[0];
        match case {
            0 => {
                let mut other = q.audio_tracks[0].items[1].clone();
                other.id = ClipId(999);
                q.audio_tracks[1].sync_lock = true;
                q.audio_tracks[1].items.push(other);
            }
            1 => {
                let id = TrackId(900);
                q.caption_tracks.push(CaptionTrack::new(id, "Speech".into(), Default::default()));
                s.edit_sequence("Add caption", |q, ctx, _| {
                    filmcraft_edit::captions::add_caption(q, id, ms(5000), ms(500), "later", ctx).unwrap();
                    Ok(())
                })
                .unwrap();
            }
            2 => v.transitions.push(Transition {
                id: TransitionId(901),
                effect: v.items[0].effects[0].clone(),
                start: v.items[0].start,
                duration: ms(200),
                from: None,
                to: Some(v.items[0].id),
                align: Default::default(),
                reverse: false,
            }),
            3 => v.items[0].speed = 2.0,
            _ => v.locked = true,
        }
        let before = s.project.clone();
        assert!(Target::capture(&s).is_err(), "case {case}");
        assert!(Arc::ptr_eq(&before, &s.project));
    }
}

#[test]
fn multiple_cuts_use_original_coordinates_and_distinct_link_groups() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let before = s.active_sequence().unwrap().clone();
    review(&mut s, dir.path()).apply(&mut s).unwrap();
    let q = s.active_sequence().unwrap();
    let v = &q.video_tracks[0].items;
    let a = &q.audio_tracks[0].items;
    assert_eq!((v.len(), a.len()), (3, 4));
    let mut groups = std::collections::HashSet::new();
    for (video, audio) in v.iter().zip(a) {
        assert!(groups.insert(video.link.unwrap()));
        assert_eq!(video.link, audio.link);
        assert_eq!(video.range(), audio.range());
        assert_eq!(video.source_in + ms(500), audio.source_in);
    }
    assert_eq!(v[2].start, ms(2640));
    assert_eq!(v[2].source_in, ms(1720));
    assert_eq!(a[3].start, ms(4920));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &before);
}

#[test]
fn replacement_of_either_reviewed_source_invalidates_the_proposal() {
    for source in ["solid.png", "voice.wav"] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = scene(dir.path());
        let ready = review(&mut s, dir.path());
        let history = s.history.undo.len();
        let before = s.project.clone();
        std::fs::write(dir.path().join(source), b"changed").unwrap();
        assert!(ready.apply(&mut s).is_err());
        assert!(Arc::ptr_eq(&before, &s.project));
        assert_eq!(s.history.undo.len(), history);
    }
}

#[test]
fn quiet_refuses_subframe_link_boundaries_before_sampling() {
    for trim_start in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = scene(dir.path());
        assert!(Target::capture(&s).is_ok());
        s.edit_sequence("Slip pair off the grid", |q, _, _| {
            for item in [&mut q.video_tracks[0].items[0], &mut q.audio_tracks[0].items[0]] {
                if trim_start {
                    item.start = item.start + ms(1);
                }
                item.duration = item.duration - ms(1);
            }
            Ok(())
        })
        .unwrap();
        let error = Target::capture(&s).err().unwrap();
        assert!(error.contains("Align both ends"), "{error}");
    }
}
