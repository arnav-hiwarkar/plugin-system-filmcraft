# Package Wipe

Select the two video clips that meet at a cut. Selection order does not
matter. A is the outgoing clip on the left, B the incoming clip on the right.
Choose **Duration in frames** (at least three) and alignment before selecting a
package. The default is 12 frames centered on the cut. Three frames give
the minimum of three distinct preview samples.

* **Start at cut** uses the full duration from A’s unused tail and B’s
  visible beginning.
* **End at cut** uses A’s visible end and the full duration from B’s
  unused head.
* **Center at cut** puts half before and half after, with any odd frame
  after the cut. For seven frames, leave three frames visible on A and
  four on B, plus three unused at B’s head and four at A’s tail.

Adjust timing if there is too little media. FilmCraft does not extend movie
handles by repeating end frames. Changing timing discards the package,
preview and approval. Choose the package again to review the new ranges.

1. In the desktop editor choose **Clip → Package Wipe…** (`plugin.wipe`).
   Choose a Wipe .craftplugin file or browse the local library. The SDK must
   enable the FilmCraft route in the version used by the editor.
2. Check the package ID, digest, version, source ranges and settings.
   The sequence and each source show seconds and exact ticks. The first
   tick is included and the last is excluded.
   **Allow once and preview** permits private decoding of the two clips.
   The package supplies softness, slant and horizontal mirroring. The editor
   reads each clip at its own source time, including its handle.
3. Inspect the three samples, labeled by frame offset from the start.
   Quarter, half and three-quarter positions round down to whole frames.
   The counter advances per completed frame. **Stop preview** or cancel to discard the proposal. Cancellation is
   cooperative and may wait for a decoder. If the edit, selection, media
   status or file stamps change, reopen the review.
4. **Apply** adds one video transition at the reviewed duration and alignment.
   Audio stays untouched. Undo removes it in one step. Save and reopen normally.
   The project stores both clip IDs and the three parameters. Playback and
   export use the editor’s CPU wipe renderer without reopening the package.

## Limits

Use two enabled, normal-speed local movies or stills on one unlocked, visible
track with frame sampling in a standard Rec. 709 sequence. No overlapping transition, interpreted
rate, freeze, reverse playback, multicamera, nested sequence, subclip or
added effects. Stills need a nonnegative source range and are limited to
64 MiB each. Source dimensions must pass the optical decoder limits. The
output grid is limited to 8,847,360 pixels and 16,384 per axis.

Review shows only the selected track over black, up to 384 pixels on the
long edge. Check other tracks, captions and full-resolution detail in the
timeline. File checks use the resolved path and host file stamp. Changes
preserving those values can escape detection. Review does not decode every
frame. Later trimming, relinking or extending the transition can exhaust a
handle. Missing frames can leave the track blank in playback and fail export.
