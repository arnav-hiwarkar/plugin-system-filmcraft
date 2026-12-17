# Temporal Repair

Use this for a one-frame bright speck or dark dropout. Split the movie at
each cut first. FilmCraft treats the visible span of one timeline clip as
one shot. It cannot detect a scene change inside that clip.

1. Select one movie on a visible, unlocked video track. Park the playhead
   on the defect. Choose **Clip → Temporal Repair…** (`plugin.repair`) in
   the desktop editor. Pick a Restore `.craftplugin` file or browse the
   local library.
2. Check the ID, version, digest, settings and zero-based source frame
   numbers. **Allow once and preview** lets FilmCraft request the current
   frame, then the previous and next frames of this clip from the original
   movie. On the first or last frame it requests only that frame and leaves
   it unchanged. No transition handles or adjacent clips enter the repair.
   A decoder may internally process other pictures to seek to a frame.
3. Compare **Before** and **After**. These show the source over black before
   Motion, Opacity or other tracks. The repair runs at full resolution.
   The dialog reduces the result to at most 512 pixels on the long edge,
   so inspect small defects at full size in the Program monitor after Apply.
   **Stop preview** cancels cooperatively. A decoder may take time to stop.
   Cancel closes the review without editing.
4. **Apply** adds one native video effect to the entire clip. Each interior
   frame gets its own three-frame window during playback and export. Audio
   stays unchanged. Undo once to remove the effect. Save and reopen as usual.
   The project stores three numbers and needs no package to render.

## Choosing settings

**Threshold** sets the minimum change from both neighbors in linear,
premultiplied RGB. **Tolerance** sets how much the neighbors can disagree
and must be smaller than Threshold. When alpha differs or any neighboring
channel disagrees too much, FilmCraft leaves the pixel alone. Otherwise
each channel that spikes or dips against both neighbors moves toward their
mean by **Strength** (0 to 1). A package with zero strength is refused.

For example, a white flash between two black frames disappears at full
strength with threshold 0.5 and tolerance 0.05. A black-to-white cut with
different neighbors stays intact. Rapid motion or a deliberate flash can
still look like a defect. Split around intentional flashes or undo the edit.

## Limits and recovery

Use a local online movie with at least three frame-aligned frames at normal
speed. Match the sequence to the movie rate and use standard Rec. 709 and
frame sampling. Sampling follows presentation time at that rate. Variable
frame durations may repeat or skip a picture. Remove added effects and
overlapping transitions first. Retiming, interpreted rates, reverse, holds,
multicam, nests, subclips and repair masks are unsupported.

Moving the playhead, changing the selection or edit, or changing media
invalidates review. Refresh or relink changed media and reopen the dialog.
File checks use the resolved path, size and modification time. Replacement
that preserves them can escape detection. Preview checks one window only.
An unreadable frame may leave the layer blank in playback and fails checked
export. Disable the effect or restore the original movie before retrying.

The CPU pass uses original media even with proxies enabled. It accepts up
to 8,847,360 source pixels and 16,384 per side. Four working planes can
use 540 MiB per window, plus decoder and compositor memory. Export limits
parallel frame batches to one for sequences containing repair. Playback
and export can be slower on large footage.
