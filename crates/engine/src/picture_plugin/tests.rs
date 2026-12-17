use super::*;
use craft_plugin_review::tool::{SCHEMA_ID, Tool};
use std::{fs, sync::mpsc, time::Duration};

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", serde_json::json!({"width":128,"height":72,"fps":24})).unwrap();
    s
}

fn package(dir: &Path, command: Command) -> PathBuf {
    let tool = Tool { schema: SCHEMA_ID.into(), id: "studio.example.proof-frame".into(), title: "Proof Frame".into(), version: [1, 0, 0], command };
    let file = dir.join("proof.craftplugin");
    fs::write(&file, tool.pack().unwrap()).unwrap();
    file
}

#[test]
fn moving_away_and_back_or_reopening_breaks_consent() {
    let mut s = session();
    let target = Target::capture(&s).unwrap();
    let start = s.playhead();
    s.set_playhead(s.sequence_rate().tick_of(3));
    s.set_playhead(start);
    assert!(target.check(&s).is_err());
    assert!(target.check(&session()).is_err());
}

#[test]
fn wrong_tool_and_linear_frames_cannot_be_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session();
    let target = Target::capture(&s).unwrap();
    for command in [Command::Captions { max_lines: 2, offset_ms: 0 }, Command::Picture(Picture { profile: Profile::Linear, max_bytes: 1 << 20 })] {
        assert!(Offer::open(&mut s, &target, &package(dir.path(), command)).is_err());
    }
}

#[test]
fn reject_relative_parent_device_and_wrong_extension() {
    for bad in ["frame.qoi", "../other.qoi", "/dev/null", "/frames/../frame.qoi", r"\\host\share\frame.qoi", "frame.png"] {
        assert!(destination::chosen(Path::new(bad)).is_err());
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn one_review_one_new_file_no_document_edit() {
    let dir = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let command = Command::Picture(Picture { profile: Profile::Srgb, max_bytes: 1 << 20 });
    let file = package(dir.path(), command);
    let output = dir.path().join("frame.qoi");
    let mut s = session();
    let before = (s.project.to_json(), s.revision);
    let render = |s: &Session, offer: Offer| {
        let (tx, rx) = mpsc::channel();
        let task = offer.preview(s, &output, move || tx.send(()).unwrap()).unwrap();
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let review = task.poll().unwrap().unwrap();
        assert!(!output.exists());
        assert_eq!(review.pixels().len(), 128 * 72 * 4);
        review
    };
    let stage = |s: &mut Session| {
        let target = Target::capture(s).unwrap();
        let offer = Offer::open(s, &target, &file).unwrap();
        render(s, offer)
    };
    let cancelled = stage(&mut s);
    cancelled.ticket.cancellation().cancel();
    assert!(cancelled.publish(&s, || {}).is_err());
    assert!(!output.exists());
    let revoked = stage(&mut s);
    s.clear_plugin_review();
    assert!(revoked.publish(&s, || {}).is_err());
    let stale = stage(&mut s);
    s.set_playhead(s.sequence_rate().tick_of(2));
    assert!(stale.publish(&s, || {}).is_err());
    let collision = stage(&mut s);
    fs::write(&output, b"existing").unwrap();
    assert!(collision.publish(&s, || {}).is_err());
    assert_eq!(fs::read(&output).unwrap(), b"existing");
    fs::remove_file(&output).unwrap();
    let prepare = |s: &Session, review: Review| {
        let (tx, rx) = mpsc::channel();
        let job = review.publish(s, move || tx.send(()).unwrap()).unwrap();
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!output.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "package and private stage");
        job
    };
    let ready = |s: &mut Session| {
        let review = stage(s);
        prepare(s, review)
    };

    let package_bytes = fs::read(&file).unwrap();
    let missing = ready(&mut s);
    fs::remove_file(&file).unwrap();
    assert!(missing.poll(&s).unwrap().is_err());
    assert!(!output.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

    // The member stays identical, but changing the containing suite between
    // the worker's completion and the UI poll must invalidate publication.
    let members = [package_bytes.clone(), craft_plugin_review::card::Card::guest().pack().unwrap()];
    let suite = |title| craft_plugin_review::suite::Suite::build("org.example.proofs", title, [1, 0, 0], &members).unwrap();
    fs::write(&file, suite("Proofs")).unwrap();
    let entry = crate::library::Catalog::scan(dir.path(), || false)
        .unwrap()
        .entries
        .into_iter()
        .find(|entry| entry.descriptor.status.id == "studio.example.proof-frame")
        .unwrap();
    let target = Target::capture(&s).unwrap();
    let offer = Offer::from_entry(&mut s, &target, &entry).unwrap();
    let changed = prepare(&s, render(&s, offer));
    fs::write(&file, suite("Repacked")).unwrap();
    assert!(changed.poll(&s).unwrap().is_err());
    assert!(!output.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    fs::write(&file, &package_bytes).unwrap();

    // A completed private stage cannot be adopted after shutdown even if
    // the project and playhead have not moved.
    let mut quitting = session();
    let pending = ready(&mut quitting);
    quitting.shutdown();
    assert!(pending.ticket.is_cancelled());
    assert!(pending.poll(&quitting).unwrap().is_err());
    assert!(!output.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let mut closing = session();
    let pending = ready(&mut closing);
    closing.execute("file.closeProject", serde_json::json!({"force":true})).unwrap();
    assert!(pending.ticket.is_cancelled());
    drop(pending);
    assert!(!output.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let stale = ready(&mut s);
    s.set_playhead(s.sequence_rate().tick_of(4));
    assert!(stale.poll(&s).unwrap().is_err());
    assert!(!output.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let cancelled = ready(&mut s);
    cancelled.cancel();
    assert!(cancelled.poll(&s).unwrap().is_err());
    assert!(!output.exists());
    let revoked = ready(&mut s);
    s.clear_plugin_review();
    assert!(revoked.poll(&s).unwrap().is_err());
    assert!(!output.exists());
    drop(ready(&mut s));
    assert!(!output.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    let collision = ready(&mut s);
    fs::write(&output, b"existing").unwrap();
    assert!(collision.poll(&s).unwrap().is_err());
    assert_eq!(fs::read(&output).unwrap(), b"existing");
    fs::remove_file(&output).unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

    let review = stage(&mut s);
    let expected = review.preview.bytes().to_vec();
    let hash = review.receipt().sha256.clone();
    let (tx, rx) = mpsc::channel();
    let job = review.publish(&s, move || tx.send(()).unwrap()).unwrap();
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let receipt = job.poll(&s).unwrap().unwrap();
    assert_eq!(receipt.sha256, hash);
    assert_eq!(receipt.destination, output);
    assert_eq!(fs::read(&output).unwrap(), expected);
    assert_eq!((s.project.to_json(), s.revision), before);
}

#[cfg(unix)]
#[test]
fn reject_symlink_parent_and_dangling_leaf() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let alias = dir.path().join("alias");
    symlink(dir.path(), &alias).unwrap();
    assert!(destination::chosen(&alias.join("frame.qoi")).is_err());
    let leaf = dir.path().join("frame.qoi");
    symlink(dir.path().join("missing"), &leaf).unwrap();
    assert!(destination::chosen(&leaf).is_err());
}

#[test]
fn display_copies_stay_small_even_on_skinny_frames() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Picture { profile: Profile::Srgb, max_bytes: 1 << 20 };
    for (width, height) in [(1920, 1080), (1, 16384), (728, 1)] {
        let rgba = vec![7; (width * height * 4) as usize];
        let frame = Frame { width, height, profile: Profile::Srgb, rgba: &rgba };
        let preview = settings.preview(frame, &dir.path().join("frame.qoi"), || false).unwrap();
        let (size, bytes) = preview.thumbnail();
        assert_eq!(*size.iter().max().unwrap(), 720);
        assert!(size[0] > 0 && size[1] > 0);
        assert_eq!(bytes, vec![7; size[0] * size[1] * 4]);
    }
}

#[cfg(unix)]
#[test]
fn replacing_a_folder_at_the_same_path_changes_its_binding() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("frames");
    std::fs::create_dir(&original).unwrap();
    let target = original.join("image.qoi");
    let before = destination::folder(&target).unwrap();
    std::fs::rename(&original, dir.path().join("before")).unwrap();
    std::fs::create_dir(&original).unwrap();
    assert_ne!(destination::folder(&target).unwrap(), before);
}
