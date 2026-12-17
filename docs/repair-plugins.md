# Temporal Repair

Choose **Restore** for a one-frame bright speck or dark dropout. Choose
**Flow** to interpolate toward the next frame or add motion blur. Split
the movie at each cut first. FilmCraft treats the visible span of one
timeline clip as one shot.

1. Select one movie on a visible, unlocked video track. Park the playhead
   on it. Choose **Clip → Temporal Repair…** (`plugin.repair`) in the desktop
   editor. Pick a Restore or Flow `.craftplugin` file or browse the local
   library.
2. Check the ID, version, digest and settings. Scrub **Preview source frame**
   to choose a zero-based frame inside the shot without moving the playhead.
   Check the listed reads. **Allow once and preview** requests those frames
   from the original movie. No transition handles or adjacent clips enter
   the repair. A decoder may internally process other pictures during a seek.
3. Compare **Before** and **After**. These show the source over black before
   Motion, Opacity or other tracks. The repair runs at full resolution.
   The dialog reduces the result to at most 512 pixels on the long edge.
   Use **Review another frame** to discard the comparison and approve the
   next window. FilmCraft can reuse listed frames from the last window.
   **Stop preview** cancels cooperatively. A decoder may take time to stop.
   Cancel closes the review without editing.
4. **Apply** adds one native video effect to the entire clip. Audio and clip
   duration stay unchanged. Undo once to remove it. The project stores
   constant settings and renders without the package after reopening.
   Inspect the result at full size in the Program monitor.

## Motion Interpolation and Blur

Flow needs at least two frames and square source pixels. Each seek, playback
frame or export starts from the current source picture and the next one.
The final frame reads only itself. A detected scene change also holds the
current picture. Detection can miss similar edits or reject large motion.
Ambiguous matches can step to the nearer picture.

Adjust the effect in Effect Controls after Apply. **Search radius** covers
1–8 whole pixels per axis. **Time toward next frame** ranges from 0 for
current to 1 for next. Use 0.5 for halfway. **Shutter** ranges from 0 for
interpolation alone to 1 for a full frame of centered spatial blur.
**Minimum blur speed** gates blur at 0–12 pixels per frame. For blur alone
set time to 0 and increase shutter. Fast movement outside the search
radius may remain sharp. Reduce radius if the search exceeds the SDK
budget of 320 million comparisons.

## Restore

Restore needs at least three frames. It reads current, previous and next
within the clip. The first and last frames read only themselves and stay
unchanged. **Threshold** sets the minimum change from both neighbors in
linear, premultiplied RGB. **Tolerance** sets how much the neighbors can
disagree and must be smaller than Threshold. When alpha differs or any
neighboring channel disagrees too much, FilmCraft leaves the pixel alone.
Otherwise each channel that spikes or dips against both neighbors moves
toward their mean by **Strength** (0 to 1). A package with zero strength
is refused.

For example, a white flash between two black frames disappears at full
strength with threshold 0.5 and tolerance 0.05. A black-to-white cut with
different neighbors stays intact. Rapid motion or a deliberate flash can
still look like a defect. Split around intentional flashes or undo the edit.

## Scrubbing HalfStep and DustGuard

Each preview checks the opened movie’s size, modification time and sampled
fingerprint, even if every requested picture overlaps. HalfStep can reuse
the next picture as the new current picture. DustGuard can reuse two
pictures between adjacent interior windows. At a trimmed edge only the
listed pictures remain eligible. Only the listed pictures can be read by the repair pass.

One review keeps at most three decoded CPU frames (128 MiB total) between
requests. Device surfaces and frames that do not fit are decoded again.
The decoder closes after each preview. Cancelling or replacing the review
drops stored frames. An active worker releases its own inputs as it stops.
Applying the edit, playback and export never consult this cache.

## Limits and recovery

Both Flow and Restore save the reviewed item, source in-point, duration,
file size, content fingerprint and modification time. Moving the clip on
the timeline preserves approval. Slipping, splitting, trimming or relinking
to different footage can invalidate it. Undo the change or remove the
effect and review the new shot. Attached or overlapping transitions also
prevent repair.

Older projects still open. If the effect has no saved movie identity,
disable it to continue editing or remove it and review the shot again.
Refresh or relink the movie first if FilmCraft lacks a file record.
The fingerprint samples the first and last MiB. An edit in the middle
that preserves file size and modification time can go undetected.

Use a local online movie with frame-aligned trims at normal speed. Match
the sequence to the movie rate and use standard Rec. 709 and frame sampling.
The rate must have a whole number of ticks per frame. Sampling follows
presentation time at that rate. Variable durations may repeat or skip a
picture. Remove added effects and transitions first. Retiming, interpreted
rates, reverse, holds, multicam, nests, subclips and repair masks are unsupported.

Moving the playhead, changing the selection or edit, or changing media
invalidates review. Refresh or relink changed media and reopen the dialog.
Each newly opened movie decoder carries the size, modification time and
sampled fingerprint from its own reader. Playback, rendered preview reuse
and export check that evidence against the reviewed shot. A replacement
with the same size and timestamp fails the check if its sampled bytes
differ. A decoder already open can keep showing the original. FilmCraft
does not resample the file on every frame, so refresh after editing a file
in place. Preview checks one window only.
An unreadable frame or invalid effect may leave the layer blank in playback
and fails checked export. Disable the effect or restore the original movie
before retrying.

The CPU pass uses original media even with proxies enabled. It accepts up
to 8,847,360 source pixels and 16,384 per side. Working planes and motion
vectors share a 540 MiB budget per window, plus decoder and compositor
memory. Export limits parallel frame batches to one for sequences containing
repair. Playback and export can be slower on large footage.

Temporal review accepts streaming movies and animated GIFs of at most 8 MiB.
When a GIF picture is missing, review reads the compressed file from the
verified reader and checks the sampled fingerprint again on those bytes.
It scans the animation for timing and disposal, checking cancellation
between frames. The canvas must fit in 16 MiB of RGBA and be at most
16,384 pixels per side. Review accepts at most 10,000 raw frames and
64 MiB of decoded RGBA in total, counting repeated pictures. A damaged
frame or an over-limit animation fails review instead of shortening the shot.
For larger GIFs, convert to a streaming movie before review.

The private GIF cache and three approved frames together hold at most
112 MiB of pixels per review, including during a window change. Decoder
scratch, the previous picture for comparison and one possible extra canvas
to detect overflow are separate from that cache. Only approved frames and
metadata survive a preview. When all requested frames overlap, FilmCraft
still opens the file and checks its stamp, sampled fingerprint and GIF
signature, then skips the animation scan.

Apply reopens the source to compare its file stamp and sampled
fingerprint. A change confined to an unsampled part of a large movie with an
unchanged timestamp and size can escape this check.

For whole-file formats such as animated GIF, import, playback and export
sample the same byte buffer passed to the decoder. A later read cannot
supply a different fingerprint for those frames. Streaming movies still
read their index and samples on demand and use the open reader for identity.

The timeline and sequence.renderBar count cached repair frames only while
the pool holds a matching original decoder. Clearing the pool temporarily
removes that coverage until a matching source opens again. Render Selection
can retry uncovered frames. If the movie still differs, the job reports the
source error and leaves the previous preview on disk for the original media.
