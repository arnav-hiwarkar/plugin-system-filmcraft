# Curve Adjustment

In the desktop editor, select one movie or still on an enabled, unlocked
video track. Park on a frame where only that clip is visible, outside a
transition. Use an online local file. Private preview accepts stills up to
64 MiB. If the clip already has Color Grading, edit that effect directly.

1. For a masked adjustment, select a closed, active shape mask on the clip.
   FilmCraft copies this mask and its animation into the new effect. Clear
   the mask selection to grade the whole clip. A mask from another clip or
   a mask with a color range cannot be used.
2. Open **Clip → Curve Adjustment…** (`plugin.curves`). Choose a local
   Curves `.craftplugin` file or browse the library. Check the target,
   mask, package ID, version and digest.
3. Review the luma, red, green and blue input and output levels. Each row
   has 2–16 points. Inputs must stay in increasing order. Outputs may
   reverse. Adjust either coordinate on the 0–255 scale.
4. **Allow once and preview** renders the current sequence frame before
   and after the proposed change using a private decoder and a copy of
   the project. The compositor renders at full resolution, then reduces
   the display samples to at most 512 pixels on the long edge. Effects
   that need other tracks or temporal sampling can prevent review.
5. **Edit points and review again** discards the proposal. Approve the
   revised points before applying. **Stop preview** requests cancellation.
   Cancel leaves the project and undo history alone. Reopen the dialog
   if the selection, playhead, project or media changes.
6. **Apply** appends one native Color Grading effect for the duration of
   the clip. Undo once to remove it. Existing effects and audio stay intact.
   The saved project retains editable curve points and any copied mask.
   Playback and export use FilmCraft’s own curve interpolation and color
   pipeline, even after the package is removed.
