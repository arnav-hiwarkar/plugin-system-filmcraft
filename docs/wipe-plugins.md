# Package Wipe

Select the two video clips that meet at a cut. Selection order does not
matter. A is the outgoing clip on the left, B the incoming clip on the right.
Trim at least six sequence frames off A’s tail and B’s head to provide media
beyond the cut. Leave six frames visible on each side.

1. In the desktop editor choose **Clip → Package Wipe…** (`plugin.wipe`).
   Choose a Wipe .craftplugin file or browse the local library. The SDK must
   enable the FilmCraft route in the version used by the editor.
2. Check the package ID, digest, version, source ranges and settings.
   **Allow once and preview** permits private decoding of the two clips.
   The package supplies softness, slant and horizontal mirroring. The editor
   reads each clip at its own source time, including its handle.
3. Inspect the 25%, 50% and 75% samples. The counter advances per completed
   frame. **Stop preview** or cancel to discard the proposal. Cancellation is
   cooperative and may wait for a decoder. If the edit, selection, media
   status or file stamps change, reopen the review.
4. **Apply** adds one centered 12-frame video transition. Audio stays
   untouched. Undo removes it in one step. Save and reopen normally.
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
