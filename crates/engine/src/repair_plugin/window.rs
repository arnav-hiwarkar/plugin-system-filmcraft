//! Only the session owns idle frames. A revision moves the one lease and
//! grant forward. An old worker cannot publish into a replacement review.
use super::{STALE, Target};
use crate::media_pool::PoolProvider;
use filmcraft_frame::{AudioBuffer, PixelData, VideoFrame};
use filmcraft_media::{
    ByteReader,
    animated::{MAX_REVIEW_GIF_BYTES, open_review_gif},
    reader::read_range,
};
use filmcraft_media::{FrameRequest, MediaError, MediaInfo, MediaSource, SharedSource};
use filmcraft_project::{FileStamp, ItemId, MediaIdentity};
use filmcraft_render::SourceProvider;
use filmcraft_time::Tick;
use std::sync::{Arc, Mutex, Weak};

const MAX_BYTES: usize = 128 * 1024 * 1024;
type Frames = Vec<(Tick, Arc<VideoFrame>)>;
pub(crate) type WindowStore = Arc<Mutex<Frames>>;
pub(super) struct Lease {
    store: Weak<Mutex<Frames>>,
    // Metadata only. No reader, encoded file or animation cache survives publication.
    gif: Option<(MediaIdentity, MediaInfo)>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(store) = self.store.upgrade() {
            store.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        }
    }
}

impl Lease {
    pub(super) fn new(store: &WindowStore) -> Self {
        Self { store: Arc::downgrade(store), gif: None }
    }

    fn take(&self, reads: &[Tick]) -> Result<Frames, String> {
        let mut frames = {
            let store = self.store.upgrade().ok_or(STALE)?;
            std::mem::take(&mut *store.lock().map_err(|_| STALE)?)
        };
        frames.retain(|(t, _)| reads.contains(t));
        Ok(frames)
    }

    pub(super) fn open(&mut self, provider: &PoolProvider, target: &Target, reads: Vec<Tick>, stop: &dyn Fn() -> bool) -> Result<Window, String> {
        let frames = self.take(&reads)?;
        if provider.pool.offline_status(target.item).is_some() || stop() {
            return Err(STALE.into());
        }
        // Verify the actual decoder input even when every requested frame was cached.
        let movie = provider.project.item(target.item).and_then(|i| i.as_media()).ok_or(STALE)?;
        let expected = movie.last_read.as_ref().and_then(|r| r.identity).ok_or(STALE)?;
        let reader = provider.services.reader(&target.path).ok_or(STALE)?.map_err(|_| STALE)?;
        let stamp = FileStamp::new(reader.len(), reader.modified().ok_or(STALE)?);
        if stamp != target.stamp || stop() {
            return Err(STALE.into());
        }
        let identity = crate::relink::identity_of_reader(&*reader).map_err(|_| STALE)?;
        if identity != expected || stop() {
            return Err(STALE.into());
        }
        let name = target.path.rsplit(['/', '\\']).next().ok_or(STALE)?;
        let mut source = if name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("gif")) {
            self.gif_source(name, &*reader, expected, &reads, &frames, stop)?
        } else {
            filmcraft_media::reader::open_reader_within(name, reader, &filmcraft_codecs::reader_openers(), &[], 0)
                .map_err(|e| format!("Cannot open the repair movie · {e}"))?
        };
        if let Some(raw) = &movie.interpret.raw {
            source = source.with_raw_settings(raw).ok_or(STALE)?;
        }
        let source = crate::dolby_vision::showable(source).map_err(|e| e.to_string())?;
        let source = crate::media_pool::with_origin(source, identity, stamp);
        Ok(Window(target.item, Arc::new(Reader { source, reads, frames: Mutex::new(frames) })))
    }

    fn gif_source(
        &mut self,
        name: &str,
        reader: &dyn ByteReader,
        expected: MediaIdentity,
        reads: &[Tick],
        frames: &[(Tick, Arc<VideoFrame>)],
        stop: &dyn Fn() -> bool,
    ) -> Result<SharedSource, String> {
        let len = usize::try_from(reader.len()).map_err(|_| STALE)?;
        if len > MAX_REVIEW_GIF_BYTES {
            return Err("GIF review supports files up to 8 MiB.".into());
        }
        let magic = read_range(reader, 0, 6).map_err(|_| STALE)?;
        if (magic != b"GIF87a" && magic != b"GIF89a") || stop() {
            return Err(STALE.into());
        }
        if let Some((identity, info)) = &self.gif {
            if *identity != expected {
                return Err(STALE.into());
            }
            if reads.iter().all(|t| frames.iter().any(|(cached, _)| cached == t)) {
                return Ok(Arc::new(CachedGif(info.clone())));
            }
        }
        let bytes = read_range(reader, 0, len).map_err(|_| STALE)?;
        if stop() || crate::relink::identity_of_bytes(&bytes) != expected {
            return Err(STALE.into());
        }
        let source = open_review_gif(name, bytes.into(), stop).map_err(|e| format!("Cannot open the repair movie · {e}"))?;
        self.gif = Some((expected, source.info().clone()));
        Ok(Arc::new(source))
    }

    pub(super) fn publish(&self, window: Window, stop: &dyn Fn() -> bool) -> Result<(), String> {
        let store = self.store.upgrade().ok_or(STALE)?;
        let mut slot = store.lock().map_err(|_| STALE)?;
        if stop() {
            return Err("Preview cancelled.".into());
        }
        *slot = std::mem::take(&mut *window.1.frames.lock().map_err(|_| STALE)?);
        Ok(())
    }
}

pub(super) struct Window(ItemId, Arc<Reader>);
impl SourceProvider for Window {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        if item == self.0 { Some(self.1.clone()) } else { None }
    }
}

// On complete overlap the outer Reader serves every approved tick. Fail
// closed if a missing picture nevertheless reaches the metadata source.
struct CachedGif(MediaInfo);

impl MediaSource for CachedGif {
    fn info(&self) -> &MediaInfo {
        &self.0
    }
    fn video_frame(&self, _: FrameRequest) -> filmcraft_media::Result<Arc<VideoFrame>> {
        Err(MediaError::NoStream("video"))
    }
    fn audio(&self, _: i64, _: usize, _: u32) -> filmcraft_media::Result<AudioBuffer> {
        Err(MediaError::NoStream("audio"))
    }
}

struct Reader {
    source: SharedSource,
    reads: Vec<Tick>,
    frames: Mutex<Frames>,
}

// Charge backing allocations, including spare capacity. A device surface
// could retain the decoder and cannot be charged to this CPU budget.
fn retained_bytes(frame: &VideoFrame) -> usize {
    match &frame.data {
        PixelData::Nv12(_) => usize::MAX,
        PixelData::Rgba8(p) => p.capacity(),
        PixelData::RgbaF32(p) => p.capacity() * 4,
        PixelData::Yuv8 { planes, alpha, .. } => planes.iter().chain(alpha).map(|p| p.capacity()).sum(),
        PixelData::Yuv16 { planes, alpha, .. } => planes.iter().chain(alpha).map(|p| p.capacity() * 2).sum(),
    }
}

impl MediaSource for Reader {
    fn video_origin(&self) -> Option<filmcraft_media::ReaderOrigin> {
        self.source.video_origin()
    }
    fn info(&self) -> &MediaInfo {
        self.source.info()
    }
    fn video_frame(&self, request: FrameRequest) -> filmcraft_media::Result<Arc<VideoFrame>> {
        if request.scale != 1.0 || !self.reads.contains(&request.time) {
            return Err(MediaError::NoStream("video"));
        }
        let mut frames = self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, frame)) = frames.iter().find(|(t, _)| *t == request.time) {
            return Ok(frame.clone());
        }
        let frame = self.source.video_frame_online(request)?;
        if frames.len() < 3 && retained_bytes(&frame) <= MAX_BYTES - frames.iter().map(|(_, f)| retained_bytes(f)).sum::<usize>() {
            frames.push((request.time, frame.clone()));
        }
        Ok(frame)
    }
    fn audio(&self, _: i64, _: usize, _: u32) -> filmcraft_media::Result<AudioBuffer> {
        Err(MediaError::NoStream("audio"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Counted(Mutex<Vec<Tick>>);

    impl MediaSource for Counted {
        fn info(&self) -> &MediaInfo {
            unreachable!()
        }
        fn video_frame(&self, request: FrameRequest) -> filmcraft_media::Result<Arc<VideoFrame>> {
            self.0.lock().unwrap().push(request.time);
            Ok(Arc::new(VideoFrame::rgba8(1, 1, vec![request.time.0 as u8, 0, 0, 255])))
        }
        fn audio(&self, _: i64, _: usize, _: u32) -> filmcraft_media::Result<AudioBuffer> {
            unreachable!()
        }
    }

    fn window(lease: &Lease, source: &Arc<Counted>, indices: &[i64]) -> Window {
        let reads: Vec<_> = indices.iter().copied().map(Tick).collect();
        let frames = Mutex::new(lease.take(&reads).unwrap());
        let reader = Arc::new(Reader { source: source.clone(), reads, frames });
        for &time in &reader.reads {
            reader.video_frame_online(FrameRequest::full(time)).unwrap();
        }
        assert!(reader.video_frame_online(FrameRequest::full(Tick(99))).is_err());
        Window(ItemId(1), reader)
    }

    #[test]
    fn adjacent_windows_decode_only_entering_frames_and_evict_departures() {
        for (first, next, expected) in [(vec![2, 3], vec![3, 4], vec![2, 3, 4, 2]), (vec![2, 1, 3], vec![3, 2, 4], vec![2, 1, 3, 4, 1])] {
            let source = Arc::new(Counted::default());
            let store = WindowStore::default();
            let lease = Lease::new(&store);
            for indices in [&first, &next, &next, &first] {
                lease.publish(window(&lease, &source, indices), &|| false).unwrap();
                assert_eq!(store.lock().unwrap().len(), indices.len());
            }
            assert_eq!(*source.0.lock().unwrap(), expected.into_iter().map(Tick).collect::<Vec<_>>());
            drop(lease);
            assert!(store.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn cancelled_and_superseded_workers_cannot_repopulate_a_review() {
        let mut session = crate::Session::default();
        let source = Arc::new(Counted::default());
        let lease = Lease::new(session.repair_window.insert(WindowStore::default()));
        assert!(lease.publish(window(&lease, &source, &[1]), &|| true).is_err());
        lease.publish(window(&lease, &source, &[1]), &|| false).unwrap();
        assert_eq!(source.0.lock().unwrap().len(), 2);
        let frame = Arc::downgrade(&session.repair_window.as_ref().unwrap().lock().unwrap()[0].1);
        session.clear_plugin_review();
        assert!(frame.upgrade().is_none());
        let old = Lease::new(session.repair_window.insert(WindowStore::default()));
        let late = window(&old, &source, &[1]);
        session.clear_plugin_review();
        let fresh = session.repair_window.insert(WindowStore::default());
        assert!(old.publish(late, &|| false).is_err());
        assert!(fresh.lock().unwrap().is_empty());
    }

    #[test]
    fn gif_revisions_skip_decode_only_for_complete_overlap_and_matching_identity() {
        use filmcraft_media::reader::MemReader;
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for red in [0, 255] {
                encoder.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(1, 1, image::Rgba([red, 0, 0, 255])))).unwrap();
            }
        }
        let expected = crate::relink::identity_of_bytes(&bytes);
        let reader = MemReader(bytes.into());
        let store = WindowStore::default();
        let mut lease = Lease::new(&store);
        let reads = [Tick::ZERO];
        let source = lease.gif_source("a.gif", &reader, expected, &reads, &[], &|| false).unwrap();
        let request = FrameRequest::full(Tick::ZERO);
        let first = source.video_frame(request).unwrap();
        let frames = vec![(Tick::ZERO, first.clone())];
        let hit = lease.gif_source("a.gif", &reader, expected, &reads, &frames, &|| false).unwrap();
        assert_eq!(hit.info(), source.info());
        assert!(hit.video_frame(request).is_err(), "no decoder behind a complete hit");
        let window = Reader { source: hit, reads: reads.to_vec(), frames: Mutex::new(frames.clone()) };
        assert!(Arc::ptr_eq(&first, &window.video_frame(request).unwrap()));
        let partial = lease.gif_source("a.gif", &reader, expected, &[Tick::ZERO, Tick(1)], &frames, &|| false).unwrap();
        assert!(partial.video_frame(FrameRequest::full(Tick(1))).is_ok());
        let changed = crate::relink::identity_of_bytes(b"GIF89a");
        assert!(lease.gif_source("a.gif", &reader, changed, &reads, &frames, &|| false).is_err());
    }
}
