//! Synthetic captions and stereo impulses created here for these tests.
use craft_field::cues::OnsetControls;
use craft_plugin_review::tool::{Command, Tool};
use filmcraft_engine::{
    Session,
    cue_plugin::{Consent, Package, Preview, Target},
    library::Catalog,
};
use filmcraft_time::Tick;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

fn package(dir: &Path, command: Command) -> PathBuf {
    let file = dir.join("cue.craftplugin");
    let tool = Tool { schema: "craft.tool.1".into(), id: "studio.example.cue-test".into(), version: [1, 0, 0], title: "Cue Test".into(), command };
    std::fs::write(&file, tool.pack().unwrap()).unwrap();
    file
}

fn sequence() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Cues","audio":1,"video":1})).unwrap();
    s
}

fn review(s: &Session, consent: Consent) -> Result<Preview, String> {
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tx, rx) = mpsc::channel();
    let task = consent.preview(s, move || {
        let _ = tx.send(());
    })?;
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    task.poll().unwrap()
}

fn reopen_and_undo(s: &mut Session, dir: &Path) -> Session {
    let path = dir.join("cues.fcproj");
    s.execute("file.saveAs", json!({"path":path})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":path})).unwrap();
    fresh
}

#[test]
fn separate_subtitles_shift_literal_text_conflicts_and_atomic_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path(), Command::Captions { max_lines: 2, offset_ms: -100 });
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let mut s = sequence();
    let srt = dir.path().join("voice.srt");
    let valid = "1\n00:00:00,100 --> 00:00:01,000\n<i>One</i>\n& two\n\n2\n00:00:01,000 --> 00:00:02,000\nThree\n";
    let open = |s: &mut Session| Target::capture(s).unwrap().open(s, Package::Library(&entry)).unwrap();
    let history = s.history.undo.len();
    let mut missing = open(&mut s);
    assert!(!missing.package().status.enabled);
    assert!(missing.choose_srt(&path).is_err());
    assert!(missing.preview(&s, || {}).is_err());
    let propose = |s: &mut Session| {
        let mut consent = open(s);
        consent.choose_srt(&srt).unwrap();
        review(s, consent)
    };
    for bad in [valid.replace(",100", ",099"), format!("{valid}\n3\n00:00:02,000 --> 00:00:03,000\nFour\n")] {
        std::fs::write(&srt, bad).unwrap();
        assert!(propose(&mut s).is_err());
    }
    std::fs::write(&srt, valid).unwrap();
    let changed = propose(&mut s).unwrap();
    std::fs::write(&srt, valid.replace("Three", "Seven")).unwrap();
    assert!(changed.apply(&mut s).is_err());
    let cancelled = propose(&mut s).unwrap();
    s.clear_plugin_review();
    assert!(cancelled.apply(&mut s).is_err());
    let ready = propose(&mut s).unwrap();
    assert_eq!(ready.rows()[0].start, Tick::ZERO);
    assert_eq!(s.history.undo.len(), history);
    ready.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    assert!(propose(&mut s).is_err());
    std::fs::remove_file(srt).unwrap();
    let fresh = reopen_and_undo(&mut s, dir.path());
    assert!(s.active_sequence().unwrap().caption_tracks.is_empty());
    let rows = &fresh.active_sequence().unwrap().caption_tracks[0].captions;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].end(), rows[1].start);
    assert_eq!(rows[0].plain_lines(), ["<i>One</i>", "& two"]);
    assert_eq!(rows[1].text, "Seven");
}

#[test]
fn transient_positions_selection_change_conflict_and_atomic_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path(), Command::Markers(OnsetControls { threshold: 0.5, spacing_ms: 50 }));
    let mut s = sequence();
    let propose = |s: &mut Session| {
        let consent = Target::capture(s)?.open(s, Package::File(&path))?;
        review(s, consent)
    };
    assert!(propose(&mut s).is_err());
    let wav = dir.path().join("hits.wav");
    let mut pcm = vec![0.0; 48000 * 2];
    for frame in [1000, 2000, 12000] {
        pcm[frame * 2..frame * 2 + 2].fill(0.8);
    }
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&pcm, 48000)).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":2.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let stale = propose(&mut s).unwrap();
    s.execute("timeline.select", json!({"clips":[]})).unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    assert!(stale.apply(&mut s).is_err());
    let history = s.history.undo.len();
    let ready = propose(&mut s).unwrap();
    let times: Vec<_> = ready.rows().iter().map(|r| r.start).collect();
    let start = s.active_sequence().unwrap().audio_tracks[0].items[0].start;
    assert_eq!(times, [start + Tick::from_units(1000, 48000), start + Tick::from_units(12000, 48000)]);
    assert!(s.active_sequence().unwrap().markers.is_empty());
    ready.apply(&mut s).unwrap();
    assert!(propose(&mut s).is_err());
    assert_eq!(s.history.undo.len(), history + 1);
    let fresh = reopen_and_undo(&mut s, dir.path());
    assert!(s.active_sequence().unwrap().markers.is_empty());
    assert_eq!(fresh.active_sequence().unwrap().markers.iter().map(|m| m.start).collect::<Vec<_>>(), times);
}

#[test]
fn beat_grid_corrections_survive_reopen_as_one_native_edit() {
    use filmcraft_engine::cue_plugin::BeatEdit;
    let dir = tempfile::tempdir().unwrap();
    package(dir.path(), Command::Beats(Default::default()));
    let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
    let mut s = sequence();
    let wav = dir.path().join("pulse.wav");
    let mut pcm = vec![0.0; 48000 * 2 * 5];
    for i in [0, 1, 2, 4, 5, 6, 7, 8, 9] {
        let at = 2 * (1200 + i * 24000);
        pcm[at..at + 2].fill(0.9);
    }
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&pcm, 48000)).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":2.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let propose = |s: &mut Session| {
        let consent = Target::capture(s)?.open(s, Package::Library(&entry))?;
        review(s, consent)
    };
    let mut cancelled = propose(&mut s).unwrap();
    s.clear_plugin_review();
    assert!(cancelled.edit_beats(&s, BeatEdit::Half).is_err());
    assert!(cancelled.apply(&mut s).is_err());
    let stale = propose(&mut s).unwrap();
    s.execute("timeline.select", json!({"clips":[]})).unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    assert!(stale.apply(&mut s).is_err());
    let history = s.history.undo.len();
    let mut preview = propose(&mut s).unwrap();
    let fit = preview.beats().unwrap();
    assert_eq!(fit.samples()[3], 73200);
    assert_eq!(fit.bpm(), 120.0);
    preview.edit_beats(&s, BeatEdit::Half).unwrap();
    assert_eq!(preview.rows().len(), 5);
    preview.edit_beats(&s, BeatEdit::Double).unwrap();
    assert_eq!(preview.rows().len(), 20);
    preview.edit_beats(&s, BeatEdit::Rebuild { bpm: 60.0, anchor: 2400 }).unwrap();
    assert!(preview.edit_beats(&s, BeatEdit::Move(0, 50400)).is_err());
    assert_eq!(preview.beats().unwrap().samples()[0], 2400);
    preview.edit_beats(&s, BeatEdit::Move(0, 3200)).unwrap();
    preview.edit_beats(&s, BeatEdit::Remove(1)).unwrap();
    preview.edit_beats(&s, BeatEdit::Insert(36000)).unwrap();
    let origin = s.active_sequence().unwrap().audio_tracks[0].items[0].start;
    let expected = [3200, 36000, 98400, 146400, 194400].map(|sample| origin + Tick::from_units(sample, 48000));
    assert_eq!(preview.rows().iter().map(|r| r.start).collect::<Vec<_>>(), expected);
    assert_eq!(s.history.undo.len(), history);
    preview.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let mut conflict = propose(&mut s).unwrap();
    conflict.edit_beats(&s, BeatEdit::Rebuild { bpm: 60.0, anchor: 3200 }).unwrap();
    assert!(conflict.problem().is_some());
    conflict.edit_beats(&s, BeatEdit::Remove(0)).unwrap();
    assert!(conflict.problem().is_none());
    s.clear_plugin_review();
    let fresh = reopen_and_undo(&mut s, dir.path());
    assert!(s.active_sequence().unwrap().markers.is_empty());
    let markers = &fresh.active_sequence().unwrap().markers;
    assert_eq!(markers.iter().map(|m| m.start).collect::<Vec<_>>(), expected);
    assert!(markers.iter().all(|m| m.name.starts_with("Beat ") && m.duration == Tick::ZERO));
}

#[test]
fn five_attacks_cannot_authorize_an_invented_grid() {
    let dir = tempfile::tempdir().unwrap();
    let path = package(dir.path(), Command::Beats(Default::default()));
    let mut s = sequence();
    let wav = dir.path().join("brief.wav");
    let mut pcm = vec![0.0; 48000 * 2 * 3];
    for i in 0..5 {
        let at = 2 * (1000 + i * 24000);
        pcm[at..at + 2].fill(0.8);
    }
    std::fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&pcm, 48000)).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    let clip = s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":0.0})).unwrap()["clips"][0].as_u64().unwrap();
    s.execute("timeline.select", json!({"clips":[clip]})).unwrap();
    let history = s.history.undo.len();
    let consent = Target::capture(&s).unwrap().open(&mut s, Package::File(&path)).unwrap();
    assert!(review(&s, consent).is_err_and(|reason| reason.contains("No steady beat")));
    assert!(s.active_sequence().unwrap().markers.is_empty());
    assert_eq!(s.history.undo.len(), history);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn review_comments_are_bound_to_the_file_range_and_single_undo() {
    use craft_plugin_review::notes::{self, Note, Sheet};
    use filmcraft_engine::library::{Host, Route};
    use std::fs;

    let dir = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let mut s = sequence();
    let wav = dir.path().join("bed.wav");
    fs::write(&wav, filmcraft_engine::previews::write_wav_f32(&vec![0.0; 96000], 48000)).unwrap();
    let item = s.execute("file.import", json!({"paths":[wav]})).unwrap()["items"][0].as_u64().unwrap();
    s.execute("timeline.place", json!({"item":item,"audioTrack":"A1","seconds":0.0})).unwrap();
    let rate = filmcraft_time::TICKS_PER_SECOND as u64;
    let note = |at, duration, body: &str| Note { at, duration, title: "Cut".into(), body: body.into() };
    let bytes = |body: &str| Sheet::new(rate, vec![note(rate / 4, rate / 8, body), note(rate / 2, 0, "Hold")]).unwrap().write().unwrap();
    let input = dir.path().join("input.craftnotes");
    let output = dir.path().join("output.craftnotes");
    package(dir.path(), Command::ReviewNotes { export: false });
    let entry =
        Catalog::scan(dir.path(), || false).unwrap().entries.into_iter().find(|e| e.target(Host::FilmCraft).is_ok_and(|t| t.route == Route::Cues)).unwrap();
    let import = |s: &mut Session| {
        let mut consent = Target::capture(s)?.open(s, Package::Library(&entry))?;
        consent.choose_notes(&input)?;
        review(s, consent)
    };
    let end = s.active_sequence().unwrap().duration().0 as u64;
    for invalid in [Sheet::new(1000, vec![note(10, 0, "Early")]), Sheet::new(rate, vec![note(end - 1, 2, "Late")])] {
        fs::write(&input, invalid.unwrap().write().unwrap()).unwrap();
        assert!(import(&mut s).is_err());
    }
    fs::write(&input, bytes("Trim")).unwrap();
    let changed = import(&mut s).unwrap();
    let stamp = input.metadata().unwrap().modified().unwrap();
    fs::write(&input, bytes("Soft")).unwrap();
    fs::File::options().write(true).open(&input).unwrap().set_modified(stamp).unwrap();
    assert!(changed.apply(&mut s).is_err());
    let cancelled = import(&mut s).unwrap();
    s.clear_plugin_review();
    assert!(cancelled.apply(&mut s).is_err());
    let before = s.history.undo.len();
    let ready = import(&mut s).unwrap();
    assert_eq!(ready.rows()[0].comment, "Soft");
    assert_eq!(ready.receipt().unwrap().digest, notes::digest(&bytes("Soft")));
    assert!(s.active_sequence().unwrap().markers.is_empty());
    ready.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), before + 1);
    assert!(import(&mut s).is_err());
    fs::write(&input, Sheet::new(rate, vec![note(1, rate / 3, "Crosses existing marker")]).unwrap().write().unwrap()).unwrap();
    assert!(import(&mut s).is_err());
    fs::remove_file(&input).unwrap();
    let mut fresh = reopen_and_undo(&mut s, dir.path());
    assert!(s.active_sequence().unwrap().markers.is_empty());
    let markers = &fresh.active_sequence().unwrap().markers;
    assert_eq!(markers.len(), 2);
    assert_eq!(markers[0].duration.0 as u64, rate / 8);
    assert_eq!(markers[0].comment, "Soft");
    let path = package(dir.path(), Command::ReviewNotes { export: true });
    let export = |s: &mut Session| {
        let mut consent = Target::capture(s)?.open(s, Package::File(&path))?;
        consent.choose_notes(&output)?;
        review(s, consent)
    };
    let stale = export(&mut fresh).unwrap();
    fresh
        .edit_sequence("Set In", |q, _, _| {
            q.mark_in = Some(Tick((rate / 2) as i64));
            Ok(())
        })
        .unwrap();
    assert!(stale.apply(&mut fresh).is_err());
    let before = fresh.history.undo.len();
    let collision = export(&mut fresh).unwrap();
    assert!(!output.exists());
    fs::write(&output, b"keep").unwrap();
    assert!(collision.apply(&mut fresh).is_err());
    assert_eq!(fs::read(&output).unwrap(), b"keep");
    fs::remove_file(&output).unwrap();
    let ready = export(&mut fresh).unwrap();
    let digest = ready.receipt().unwrap().digest.clone();
    ready.apply(&mut fresh).unwrap();
    let written = fs::read(&output).unwrap();
    assert_eq!(notes::digest(&written), digest);
    let sheet = Sheet::read(&written).unwrap();
    assert_eq!(sheet.notes.len(), 1);
    assert_eq!(sheet.notes[0].at, rate / 2);
    assert_eq!(sheet.notes[0].body, "Hold");
    assert_eq!(fresh.history.undo.len(), before);
    assert!(export(&mut fresh).is_err());
}
