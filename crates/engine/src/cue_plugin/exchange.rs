use super::{LIMIT, Row, STALE};
use crate::picture_plugin::destination;
use craft_plugin_review::notes::{self, Note, Sheet};
use filmcraft_project::{MarkerKind, Sequence, bounded_time_range, marked_end};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

const RATE: u64 = TICKS_PER_SECOND as u64;
const RANGE: &str = "Choose a nonempty sequence range. Each comment must fit fully inside it.";

#[derive(Clone, PartialEq)]
pub(super) struct Exchange {
    pub export: bool,
    start: Tick,
    end: Tick,
    file: Option<File>,
}

#[derive(Clone, PartialEq)]
struct File {
    path: PathBuf,
    folder: (u64, u64),
    source: Option<Source>,
}

#[derive(Clone, PartialEq)]
struct Source {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl Source {
    fn capture(meta: &fs::Metadata) -> Result<Self, String> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if !meta.is_file() || meta.len() > notes::MAX_BYTES as u64 {
            return Err("Choose a regular review file up to 1 MiB.".into());
        }
        Ok(Self {
            size: meta.len(),
            modified: meta.modified().map_err(|e| e.to_string())?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
        })
    }
}

impl File {
    fn capture(path: &Path, export: bool) -> Result<Self, String> {
        let (path, folder) = destination::notes(path, export)?;
        let source = if export {
            None
        } else {
            let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
            Some(Source::capture(&meta)?)
        };
        Ok(Self { path, folder, source })
    }

    fn read(&self) -> Result<Vec<u8>, String> {
        if self != &Self::capture(&self.path, false)? {
            return Err(STALE.into());
        }
        let mut bytes = Vec::new();
        let source = self.source.as_ref().ok_or(STALE)?;
        let handle = fs::File::open(&self.path).map_err(|e| e.to_string())?;
        if source != &Source::capture(&handle.metadata().map_err(|e| e.to_string())?)? {
            return Err(STALE.into());
        }
        handle.take(notes::MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() as u64 != source.size || self != &Self::capture(&self.path, false)? {
            return Err(STALE.into());
        }
        Ok(bytes)
    }
}

impl Exchange {
    pub fn new(q: &Sequence, export: bool) -> Result<Self, String> {
        let start = q.mark_in.unwrap_or(Tick::ZERO);
        let end = marked_end(q.mark_out, q.settings.frame_rate).unwrap_or(q.duration()).min(q.duration());
        if start < Tick::ZERO || start >= end || end > Tick::MAX {
            return Err(RANGE.into());
        }
        Ok(Self { export, start, end, file: None })
    }

    pub fn settings(&self) -> String {
        format!("Sequence ticks [{}..{}) · {RATE} ticks/s", self.start.0, self.end.0)
    }

    pub fn path(&self) -> Option<String> {
        self.file.as_ref().map(|f| f.path.display().to_string())
    }

    pub fn choose(&mut self, path: &Path) -> Result<(), String> {
        self.file = None;
        self.file = Some(File::capture(path, self.export)?);
        Ok(())
    }

    pub fn current(&self, q: &Sequence) -> Result<Self, String> {
        let mut current = Self::new(q, self.export)?;
        current.choose(&self.file.as_ref().ok_or("Choose a review file first.")?.path)?;
        Ok(current)
    }

    pub fn preview(&self, q: &Sequence, cancelled: impl Fn() -> bool) -> Result<(Vec<Row>, Vec<u8>), String> {
        let (sheet, bytes) = if self.export {
            let mut entries = Vec::new();
            let mut size = 0;
            for m in &q.markers {
                if cancelled() {
                    return Err("Cancelled.".into());
                }
                if m.kind != MarkerKind::Comment || m.start < self.start || m.start >= self.end {
                    continue;
                }
                if entries.len() == LIMIT || m.duration < Tick::ZERO || m.start + m.duration > self.end {
                    return Err("Choose up to 1,024 complete comments inside the range.".into());
                }
                size += m.name.len() + m.comment.len();
                if size > notes::MAX_BYTES {
                    return Err("Reduce the range to fit 1 MiB.".into());
                }
                entries.push(Note { at: m.start.0 as u64, duration: m.duration.0 as u64, title: m.name.clone(), body: m.comment.clone() });
            }
            entries.sort_by_key(|n| n.at);
            let sheet = Sheet::new(RATE, entries)?;
            let bytes = sheet.write()?;
            (sheet, bytes)
        } else {
            let bytes = self.file.as_ref().ok_or(STALE)?.read()?;
            (Sheet::read(&bytes)?, bytes)
        };
        if sheet.ticks_per_second != RATE {
            return Err("Review file uses a different timebase.".into());
        }
        if !(1..=LIMIT).contains(&sheet.notes.len()) || bytes.len() > notes::MAX_BYTES {
            return Err("Choose 1–1,024 comments and at most 1 MiB.".into());
        }
        let mut rows = Vec::new();
        let mut next = self.start;
        for note in sheet.notes {
            if cancelled() {
                return Err("Cancelled.".into());
            }
            let start = Tick(i64::try_from(note.at).map_err(|_| RANGE)?);
            let duration = Tick(i64::try_from(note.duration).map_err(|_| RANGE)?);
            if start < next || start >= self.end || !bounded_time_range(start, duration) || start + duration > self.end {
                return Err("Comments must be distinct, ordered and fully inside the range without overlaps.".into());
            }
            next = start + duration.max(Tick(1));
            rows.push(Row { start, duration, text: note.title, comment: note.body });
        }
        Ok((rows, bytes))
    }

    pub fn verify(&self, bytes: &[u8], digest: &str) -> Result<(), String> {
        if notes::digest(bytes) != digest || (!self.export && self.file.as_ref().ok_or(STALE)?.read()? != bytes) {
            return Err(STALE.into());
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn publish(&self, bytes: &[u8], finish: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        use std::io::{Seek, Write};
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = self.file.as_ref().ok_or(STALE)?;
        let path = file.path.with_file_name(format!(".review-{}-{}.tmp", std::process::id(), notes::digest(bytes)));
        let stage = fs::OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path).map_err(|e| e.to_string())?;
        let same = |links| stage.metadata().is_ok_and(|a| path.symlink_metadata().is_ok_and(|b| (a.dev(), a.ino(), b.nlink()) == (b.dev(), b.ino(), links)));
        let mut handle = &stage;
        let result = (|| {
            handle.write_all(bytes).and_then(|_| handle.sync_all()).map_err(|e| e.to_string())?;
            let mut check = Vec::with_capacity(bytes.len() + 1);
            let mut verify = || -> Result<(), String> {
                check.clear();
                handle.rewind().and_then(|_| (&mut handle).take(bytes.len() as u64 + 1).read_to_end(&mut check)).map_err(|e| e.to_string())?;
                if check != bytes || file != &File::capture(&file.path, true)? || !same(1) {
                    return Err(STALE.into());
                }
                Ok(())
            };
            verify()?;
            finish()?;
            verify()?;
            fs::hard_link(&path, &file.path).map_err(|e| e.to_string())
        })();
        if same(if result.is_ok() { 2 } else { 1 }) {
            let _ = fs::remove_file(path);
        }
        result
    }

    #[cfg(not(unix))]
    pub fn publish(&self, _: &[u8], _: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        Err("Cannot verify a local review folder on this platform.".into())
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn final_cancel_and_late_collision_leave_no_staged_file() {
    let dir = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let output = dir.path().join("review.json");
    let mut exchange = Exchange { export: true, start: Tick::ZERO, end: Tick(1), file: None };
    exchange.choose(&output).unwrap();
    assert!(exchange.publish(b"reviewed", || Err("Cancelled".into())).is_err());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    let changed = exchange.publish(b"reviewed", || {
        let staged = dir.path().read_dir().unwrap().next().unwrap().unwrap().path();
        fs::write(staged, b"replaced").map_err(|e| e.to_string())
    });
    assert!(changed.is_err());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    let result = exchange.publish(b"reviewed", || fs::write(&output, b"another writer").map_err(|e| e.to_string()));
    assert!(result.is_err());
    assert_eq!(fs::read(output).unwrap(), b"another writer");
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
}
