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
    let target = Target::capture_for_review(s).unwrap();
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
        assert!(ready.audition(&s, 0, 48000, || {}).is_err());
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

#[test]
fn audition_is_one_approved_splice_with_original_handles_and_no_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let before = s.project.clone();
    let history = s.history.undo.len();
    let mut p = review(&mut s, dir.path());
    let _slot = super::audio_chain::AUDIO_PREVIEW.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(p.audition(&s, 2, 48000, || {}).is_err());
    let (tx, rx) = mpsc::channel();
    let task = p
        .audition(&s, 0, 48000, move || {
            let _ = tx.send(());
        })
        .unwrap();
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
    let sound = task.poll().unwrap().unwrap();
    // Start at the clip in point, end at the next selected pause.
    assert_eq!(sound.original[0].len(), 1120 * 48);
    assert!(sound.original[0][0] > 0.7 && sound.original[1][0] < -0.7);
    for (dry, cut) in sound.original.iter().zip(&sound.shortened) {
        assert_eq!(cut.len(), 640 * 48);
        assert_eq!(&cut[..240 * 48], &dry[..240 * 48]);
        assert_eq!(&cut[240 * 48..], &dry[720 * 48..]);
    }
    *p.rows().next().unwrap().1 = false;
    assert!(p.audition(&s, 0, 48000, || {}).is_err());
    s.clear_plugin_review();
    assert!(sound.cancelled());
    assert!(p.audition(&s, 1, 48000, || {}).is_err());
    assert!(Arc::ptr_eq(&before, &s.project));
    assert_eq!(s.history.undo.len(), history);
}

fn add_lanes(s: &mut Session) {
    s.edit_sequence("Caption fixture", |q, ctx, _| {
        for n in 0..4 {
            let id = TrackId(900 + n);
            q.caption_tracks.push(CaptionTrack::new(id, format!("Lane {n}"), Default::default()));
            for (start, end) in [(1000, 2240), (2300, 2500), (2600, 2800), (2900, 3800), (5000, 5500)] {
                filmcraft_edit::captions::add_caption(q, id, ms(start), ms(end - start), "fixture", ctx).unwrap();
            }
            let t = q.caption_tracks.last_mut().unwrap();
            t.captions[2].speaker = Some("Narrator".into());
            t.locked = n == 2;
            t.sync_lock = n != 3;
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn caption_decisions_are_required_per_track_and_specific_to_the_cut_mask() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    add_lanes(&mut s);
    let before = s.project.clone();
    let history = s.history.undo.len();
    let mut p = review(&mut s, dir.path());
    assert!(!p.captions_reviewed());
    assert!(p.review_captions(TrackId(902), true).is_err());
    assert!(p.review_captions(TrackId(903), true).is_err());
    assert!(p.review_captions(TrackId(999), true).is_err());
    p.review_captions(TrackId(900), true).unwrap();
    assert!(!p.captions_reviewed());
    p.review_captions(TrackId(901), false).unwrap();
    assert!(p.captions_reviewed());
    *p.rows().next().unwrap().1 = false;
    assert!(!p.captions_reviewed());
    assert!(p.apply(&mut s).is_err());
    assert!(Arc::ptr_eq(&before, &s.project));
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn caption_crossings_deletion_and_shifts_round_trip_with_one_linked_edit() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    add_lanes(&mut s);
    let before = s.active_sequence().unwrap().clone();
    let history = s.history.undo.len();
    let target = Target::capture_for_review(&s).unwrap();
    let mut p = review(&mut s, dir.path());
    let ripple = p.ripple();
    let changes: Vec<_> = ripple.changes(&target.captions()[0]).collect();
    assert_eq!(changes.len(), 4);
    assert_eq!(changes.iter().filter(|c| c.crosses()).count(), 3);
    assert_eq!(changes[0].to.0, changes[0].to.1);
    p.review_captions(TrackId(900), true).unwrap();
    p.review_captions(TrackId(901), false).unwrap();
    p.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let after = s.active_sequence().unwrap().clone();
    assert_eq!(&after.caption_tracks[1..], &before.caption_tracks[1..]);
    let cues = &after.caption_tracks[0].captions;
    let old = &before.caption_tracks[0].captions;
    assert_eq!(cues.len(), 4);
    assert_eq!(cues[0], old[0]);
    assert_eq!(cues[1].id, old[2].id);
    assert_eq!(cues[1].speaker, old[2].speaker);
    assert_eq!((cues[1].start, cues[1].end()), (ms(2240), ms(2320)));
    assert_eq!((cues[2].start, cues[2].end()), (ms(2420), ms(2720)));
    assert_eq!(cues[3].start, ms(3920));
    let file = dir.path().join("caption-review.fcproj");
    s.execute("file.saveAs", json!({"path":file})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &before);
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":file})).unwrap();
    assert_eq!(fresh.active_sequence().unwrap(), &after);
}

#[test]
fn one_cue_across_both_cuts_joins_once_and_a_new_lock_invalidates_approval() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let id = TrackId(900);
    s.edit_sequence("Spanning cue", |q, ctx, _| {
        q.caption_tracks.push(CaptionTrack::new(id, "Spanning".into(), Default::default()));
        filmcraft_edit::captions::add_caption(q, id, ms(2200), ms(1600), "one thought", ctx).unwrap();
        Ok(())
    })
    .unwrap();
    let mut p = review(&mut s, dir.path());
    let target = Target::capture_for_review(&s).unwrap();
    let ripple = p.ripple();
    let change = ripple.changes(&target.captions()[0]).next().unwrap();
    assert!(change.crosses());
    assert_eq!(change.to, (ms(2200), ms(2720)));
    p.review_captions(id, true).unwrap();
    s.edit_sequence("Lock reviewed track", |q, _, _| {
        q.caption_tracks[0].locked = true;
        Ok(())
    })
    .unwrap();
    let locked = s.project.clone();
    assert!(p.apply(&mut s).is_err());
    assert!(Arc::ptr_eq(&s.project, &locked));
}

#[test]
fn linked_movie_with_reviewed_trim_is_refused_before_pause_analysis() {
    use filmcraft_project::{
        ItemId,
        effect::{package_flow_def, package_repair_def},
    };
    let dir = tempfile::tempdir().unwrap();
    let mut s = scene(dir.path());
    let path = dir.path().join("picture.gif");
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(std::fs::File::create(&path).unwrap());
        encoder
            .encode_frames((0..50).map(|i| {
                let frame = image::RgbaImage::from_pixel(16, 16, image::Rgba([i, 20, 30, 255]));
                image::Frame::from_parts(frame, 0, 0, image::Delay::from_numer_denom_ms(40, 1))
            }))
            .unwrap();
    }
    let item = ItemId(s.execute("file.import", json!({"paths":[path]})).unwrap()["items"][0].as_u64().unwrap());
    let pair = s
        .edit_sequence("Use linked movie", |q, _, _| {
            let picture = &mut q.video_tracks[0].items[0];
            picture.item = item;
            Ok([picture.id.0, q.audio_tracks[0].items[0].id.0])
        })
        .unwrap();
    s.execute("timeline.select", json!({"clips":pair})).unwrap();
    assert!(Target::capture_for_review(&s).is_ok());
    for prefix in ["spectrum.1:", "spectrum.2:"] {
        for enabled in [true, false] {
            s.edit_sequence("Attach Spectrum", |q, _, _| {
                // Even unreadable settings bind the trim. Do not decode or analyze them.
                let mut effect = filmcraft_project::EffectInstance::new_audio_chain(format!("{prefix}{{}}"));
                effect.enabled = enabled;
                q.audio_tracks[0].items[0].effects.push(effect);
                Ok(())
            })
            .unwrap();
            let history = s.history.undo.len();
            assert!(Target::capture_for_review(&s).err().unwrap().contains("Spectrum"));
            assert!(Target::capture(&s).err().unwrap().contains("Spectrum"));
            assert_eq!(s.history.undo.len(), history);
            s.execute("edit.undo", json!({})).unwrap();
        }
    }
    for def in [package_flow_def(), package_repair_def()] {
        for enabled in [true, false] {
            s.edit_sequence("Add trim-bound effect", |q, _, _| {
                let mut effect = def.instance();
                effect.enabled = enabled;
                q.video_tracks[0].items[0].effects.push(effect);
                Ok(())
            })
            .unwrap();
            let history = s.history.undo.len();
            assert!(Target::capture_for_review(&s).err().unwrap().contains("reviewed trim"));
            assert!(Target::capture(&s).err().unwrap().contains("Flow"));
            assert_eq!(s.history.undo.len(), history);
            s.execute("edit.undo", json!({})).unwrap();
        }
    }
}

fn cut_notes(dir: &Path) -> Session {
    let s = scene(dir);
    let tool = Tool {
        schema: "craft.tool.1".into(),
        id: "studio.example.join-test".into(),
        version: [1, 0, 0],
        title: "Cut Notes".into(),
        command: Command::CutNotes { quiet: Quiet::default(), prefix: "Dialogue".into() },
    };
    std::fs::write(dir.join("pause.craftplugin"), tool.pack().unwrap()).unwrap();
    s
}

fn existing_marker(s: &mut Session, start: i64, duration: i64) {
    use filmcraft_project::{Label, Marker, MarkerId, MarkerKind};
    s.edit_sequence("Existing chapter", |q, ctx, _| {
        q.markers.push(Marker {
            id: MarkerId(ctx.alloc()),
            start: ms(start),
            duration: ms(duration),
            name: "Act two".into(),
            comment: "Preserve this".into(),
            kind: MarkerKind::Chapter,
            color: Label::Green,
            custom_color: None,
            author: String::new(),
            url: String::new(),
        });
        Ok(())
    })
    .unwrap();
}

#[test]
fn only_cut_notes_can_offer_markers_and_every_choice_starts_off() {
    for notes in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = if notes { cut_notes(dir.path()) } else { scene(dir.path()) };
        s.state.ripple_sequence_markers = true;
        existing_marker(&mut s, 5000, 300);
        let before = s.active_sequence().unwrap().markers.clone();
        let mut p = review(&mut s, dir.path());
        if notes {
            assert_eq!(p.marker_rows().unwrap().map(|(_, yes)| *yes).collect::<Vec<_>>(), [false; 3]);
        } else {
            assert!(p.marker_rows().is_none());
        }
        p.apply(&mut s).unwrap();
        assert_eq!(s.active_sequence().unwrap().markers, before);
    }
}

#[test]
fn marker_moves_without_comments_cannot_commit_unloadable_clip_ids() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = cut_notes(dir.path());
    existing_marker(&mut s, 5000, 300);
    Arc::make_mut(&mut s.project).next_id = filmcraft_project::Project::MAX_NEXT_ID;
    let before = s.active_sequence().unwrap().clone();
    let history = s.history.undo.len();
    let mut p = review(&mut s, dir.path());
    for (row, yes) in p.marker_rows().unwrap() {
        *yes = row.start == ms(5000);
    }
    assert!(p.apply(&mut s).unwrap_err().contains("project ID limit"));
    assert_eq!(s.project.next_id, filmcraft_project::Project::MAX_NEXT_ID);
    assert_eq!(s.active_sequence().unwrap(), &before);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn one_note_one_move_captions_and_downstream_edits_round_trip_and_undo_together() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = cut_notes(dir.path());
    add_lanes(&mut s);
    // The caption fixture uses hard-coded track IDs through 903.
    Arc::make_mut(&mut s.project).next_id = 1000;
    existing_marker(&mut s, 5000, 300);
    existing_marker(&mut s, 5800, 0);
    let before = s.active_sequence().unwrap().clone();
    let history = s.history.undo.len();
    let mut p = review(&mut s, dir.path());
    for (row, yes) in p.marker_rows().unwrap() {
        *yes = row.start == ms(3120) || row.start == ms(5000);
    }
    p.review_captions(TrackId(900), true).unwrap();
    p.review_captions(TrackId(901), false).unwrap();
    p.apply(&mut s).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    let after = s.active_sequence().unwrap().clone();
    assert_eq!(after.markers.len(), 3);
    let note = &after.markers[0];
    assert_eq!((note.start, note.duration), (ms(2640), Tick::ZERO));
    assert_eq!(note.name, "Dialogue · Pause cut · frames [78, 93)");
    assert_eq!(note.kind, filmcraft_project::MarkerKind::Comment);
    assert!(note.comment.contains(&ms(3720).0.to_string()));
    let mut moved = before.markers[0].clone();
    moved.start = ms(3920);
    assert_eq!(after.markers[1], moved);
    assert_eq!(after.markers[2], before.markers[1]);
    assert_eq!(after.caption_tracks[0].captions.last().unwrap().start, ms(3920));
    assert_eq!(after.caption_tracks[1], before.caption_tracks[1]);
    assert_eq!(after.audio_tracks[0].items.last().unwrap().start, ms(4920));
    let file = dir.path().join("cut-notes.fcproj");
    s.execute("file.saveAs", json!({"path":file})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &before);
    let mut fresh = Session::default();
    fresh.execute("file.open", json!({"path":file})).unwrap();
    assert_eq!(fresh.active_sequence().unwrap(), &after);
}

#[test]
fn changing_cuts_rebuilds_destinations_and_revokes_old_marker_choices() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = cut_notes(dir.path());
    let mut p = review(&mut s, dir.path());
    *p.marker_rows().unwrap().nth(1).unwrap().1 = true;
    *p.rows().next().unwrap().1 = false;
    assert!(p.marker_check().is_err());
    let fresh: Vec<_> = p.marker_rows().unwrap().map(|(edit, yes)| (edit.to, *yes)).collect();
    assert_eq!(fresh, [(ms(3120), false)]);
    *p.marker_rows().unwrap().next().unwrap().1 = true;
    s.clear_plugin_review();
    let before = s.project.clone();
    assert!(p.apply(&mut s).is_err());
    assert!(Arc::ptr_eq(&before, &s.project));
    let mut p = review(&mut s, dir.path());
    *p.marker_rows().unwrap().next().unwrap().1 = true;
    existing_marker(&mut s, 6000, 0);
    let changed = s.project.clone();
    assert!(p.apply(&mut s).is_err());
    assert!(Arc::ptr_eq(&changed, &s.project));
}

#[test]
fn conflicting_point_range_or_moved_marker_blocks_the_whole_transaction() {
    for (start, duration, move_it) in [(2240, 0, false), (2200, 80, false), (2500, 0, true)] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = cut_notes(dir.path());
        existing_marker(&mut s, start, duration);
        let mut p = review(&mut s, dir.path());
        for (edit, yes) in p.marker_rows().unwrap() {
            *yes = edit.existing.is_none() || move_it;
        }
        assert!(p.marker_check().unwrap_err().contains("conflict"));
        let before = s.project.clone();
        let history = s.history.undo.len();
        assert!(p.apply(&mut s).is_err());
        assert!(Arc::ptr_eq(&before, &s.project));
        assert_eq!(s.history.undo.len(), history);
    }
}
