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
   Adjust softness, slant and horizontal mirroring before approval.
   **Reset to package settings** restores the package values and the midpoint.
   Duration and alignment stay as chosen. The editor
   reads each clip at its own source time, including its handle.
3. Inspect the three samples, labeled by frame offset from the start.
   Select a frame button to enlarge that sample. The defaults are quarter,
   half and three-quarter positions rounded down to whole frames. Move
   **Comparison frame offset** to any interior frame. The outer samples move
   if needed to keep one earlier and one later. When settings differ, compare
   package defaults (or saved settings for an edit) beside proposed settings.
   Both use the proposed timing and the same source clocks. **Adjust settings
   and review again** discards Apply access until you approve another preview.
   The counter advances per completed frame. **Stop preview** or cancel to discard the proposal. Cancellation is
   cooperative and may wait for a decoder. If the edit, selection, media
   status or file stamps change, reopen the review.
4. **Apply** adds one video transition at the reviewed duration and alignment.
   Audio stays untouched. Undo removes it in one step. Save and reopen normally.
   The project stores both clip IDs and the three parameters. Playback and
   export use the editor’s CPU wipe renderer without reopening the package.

## Edit a saved WindowSweep

Select the transition itself in the timeline and choose **Clip → Package
Wipe…** again. Selecting the clips starts a new placement and never replaces
an overlapping transition. Check the saved package ID, version and digest.
Choose the same package file or its exact local library entry, including
when several tools share a suite. Review the saved settings, adjust them
or the timing, and allow a fresh preview. Apply keeps the transition ID
and replaces that instance in one undo step. Redo restores the revision.

If the package is missing or changed, playback and export still use the
saved native transition. No package loads on project open. Restore the
original package for exact review or explicitly review an update below.
Earlier wipes without a record, unsupported
records, copies with new IDs and manually changed transitions or inputs
stay native and cannot be adopted by package review. Undo the independent
change or remove the transition and review a new placement if desired.

New wipes carry a private version 2 JSON text parameter
`craft_wipe_instance` capped at 2,048 bytes. It records package identity,
transition and input IDs, timing, settings and two 64-bit change detectors
covering the clips, resolved source paths, stamps, interpretation, media
information and sequence settings. This conservative check can also refuse
a renamed clip or moved source. It detects accidental edits and does not
authenticate project files. The record contains no paths, package bytes,
preview pixels or approval. File and library identities are checked before
preview and again on Apply. Changing selection and returning to it also
invalidates an open review.

Closing the project discards a pending preview. After reopening, a
missing package, a malformed package identity or an absent or newer
editing record leaves the native wipe playable. Saving again keeps any
unrecognized record intact. If you change a native control in Effect
Controls, the changed wipe stays in the project and package editing and
updates stop until you restore the recorded settings.

Version 2 also stores the exact sequence frame rate as a numerator and
denominator, ticks per second and the native duration of one frame in ticks.
FilmCraft checks all four against the sequence before package review. A
mismatch leaves playback intact. Restore the original sequence rate to
review again. A newer record may need a newer FilmCraft. Keep the native
transition while moving the project to a compatible editor.

## Migrate a version 1 WindowSweep

Opening, playing, exporting and saving an older project leave its saved
record alone. Select the wipe and open **Clip → Package Wipe…**. Choose
the exact original package and **Allow once and preview** to inspect the
saved wipe without editing it. Close the dialog to keep version 1.

1. Choose **Review migration to v2…**. This discards any prior preview
   and permission. Choose the original package again. If it is missing,
   keep using the native wipe until you can restore the original file.
2. Choose **Allow once and preview migration**. Compare the three private
   samples with the saved result. Settings and timing stay fixed. Cancel
   to keep the original record.
3. Choose **Migrate record to v2** to bind the saved settings to this
   sequence clock. Only the private text parameter changes. One Undo
   restores the original v1 bytes. Redo restores v2. Neither needs a
   package. Reopen the dialog for edits or a separate package update.

## Update one saved WindowSweep

1. Select the transition and open **Clip → Package Wipe…**. Choose
   **Review a newer version…**. Switching modes discards the previous
   proposal and returns to the saved duration and alignment.
2. Choose a local file or library entry. The original file can be missing.
   Only a `craft.tool.1` Wipe with the same package ID, a different digest
   and a higher numeric major, minor or patch version qualifies. A repack
   at the same version cannot replace the saved wipe. A matching ID alone
   does not prove authorship.
3. Compare both versions and full digests. The proposal starts with the
   new defaults. Check the saved and proposed softness, slant and mirror
   values after any adjustments. Choose **Allow once and preview update**
   to read the two sources privately and compare three frames, even when
   the settings match. Cancel to leave the sequence unchanged.
4. Choose **Apply update** to replace only this transition. Undo restores
   the prior native result and package record together. Redo restores the
   update. Neither operation needs either package. For a subsequent exact
   edit, choose the package recorded on the current transition.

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
