//! Strict GIF admission for a single temporal preview. Ordinary import and
//! playback allow a truncated prefix and use the process cache. Neither is
//! appropriate for a review of specific media times.
use super::{AnimatedSource, AnimationDecoder, Cursor, Format, FrameCache, GifDecoder, ImageDecoder, Limits, MAX_FRAMES, MediaError, Result, rgba_bytes};
use std::sync::Arc;

/// Maximum encoded file size for a GIF review.
pub const MAX_REVIEW_GIF_BYTES: usize = 8 << 20;
const CANVAS: usize = 16 << 20;
const DECODED: usize = 64 << 20;

/// Decode into a private, non-evicting working set. Every raw canvas counts,
/// including repeats. No subsequent request needs a second decoder pass.
pub fn open_review_gif(name: &str, bytes: Arc<[u8]>, stop: &dyn Fn() -> bool) -> Result<AnimatedSource> {
    decode(name, bytes, stop, DECODED)
}

pub(super) fn decode(name: &str, bytes: Arc<[u8]>, stop: &dyn Fn() -> bool, budget: usize) -> Result<AnimatedSource> {
    if stop() {
        return Err(MediaError::Cancelled);
    }
    if bytes.len() > MAX_REVIEW_GIF_BYTES || Format::sniff(&bytes) != Some(Format::Gif) {
        return Err(MediaError::Unsupported("Review requires an animated GIF up to 8 MiB.".into()));
    }
    let mut decoder = GifDecoder::new(Cursor::new(&bytes[..])).map_err(|e| MediaError::Decode(e.to_string()))?;
    // Header only so far. Check before into_frames can allocate a disposal canvas.
    let (w, h) = decoder.dimensions();
    let canvas = rgba_bytes(w, h)
        .filter(|&n| n != 0 && n <= CANVAS && n <= budget && w.max(h) <= 16_384)
        .ok_or_else(|| MediaError::Unsupported("GIF review canvas exceeds 16 MiB RGBA or 16,384 pixels per side, or is empty.".into()))?;
    let mut limits = Limits::default();
    // Bound decoder scratch too, including partial frame rectangles.
    limits.max_alloc = Some((3 * CANVAS) as u64);
    decoder.set_limits(limits).map_err(|e| MediaError::Decode(e.to_string()))?;
    let mut frames = decoder.into_frames();
    let mut remaining = (budget / canvas).min(MAX_FRAMES);
    let mut failure = None;
    let mut checked = std::iter::from_fn(|| {
        if stop() {
            failure = Some(MediaError::Cancelled);
            return None;
        }
        let frame = match frames.next()? {
            Ok(frame) => frame,
            Err(e) => {
                failure = Some(MediaError::Decode(e.to_string()));
                return None;
            }
        };
        // At the limit, distinguishing EOF from overflow may require one
        // more bounded frame. Never pass that probe to the cache.
        if remaining == 0 || frame.buffer().dimensions() != (w, h) || frame.buffer().len() != canvas {
            failure = Some(MediaError::Unsupported("GIF exceeds the review frame or decoded byte limit.".into()));
            return None;
        }
        remaining -= 1;
        Some(Ok(frame))
    })
    .fuse();
    let cache = Arc::new(FrameCache::new(budget));
    let source = AnimatedSource::from_frames(name, Format::Gif, bytes.clone(), &mut checked, cache, budget);
    // from_frames stops at MAX_FRAMES even when the iterator has more.
    let _ = checked.next();
    if stop() {
        return Err(MediaError::Cancelled);
    }
    if let Some(error) = failure {
        return Err(error);
    }
    source.ok_or_else(|| MediaError::Decode("Review requires an animated GIF with distinct pictures.".into()))
}
