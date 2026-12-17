# Shorten Pauses

In the desktop editor, select both members of one linked picture and audio pair.
Align both ends of the pair to sequence frames to avoid short picture fragments.
Choose **Clip → Shorten Pauses…** (`plugin.quiet`) and open a Quiet edits
package such as SilenceLift from disk or the local plug-in library. The SDK
must list FilmCraft as an available target for that package. A pending target
refusal stops the review before audio access.

Remove Spectrum from the linked audio and Flow or Temporal Repair from
the linked picture before analysis, even if the effects are disabled. Cutting pauses changes the trim those
effects were approved for. Review each retained shot after the cuts.

1. Check the package ID, version, digest, settings, source and track list.
   **Allow once and preview** reads the first audio stream before effects and
   gain. The detector measures absolute peaks on separate channels. Low voices
   can fall below the threshold.
2. Review the original sequence frame and tick ranges. Each starts at the
   displayed first position and excludes its end. Uncheck a range to keep
   that pause. The total and the destinations of later clips update together.
   Zero handles can remove the entire pair. Use **Play original** and **Play cut**
   under a checked pause to compare it with the gap closed. Both use the same
   private, pre-gain samples and up to one second of context on either side,
   bounded by the selected clip and neighboring checked cuts. The timeline
   and playhead stay untouched. **Stop audition** cancels preparation or
   playback. Changing the checked ranges, replacing the package or closing
   the dialog also discards the comparison.
3. Review **Caption tracks**. For each affected unlocked track with sync lock
   on, choose **Keep original times** or **Accept listed caption edits**.
   Keeping times may break sync. Check every flagged crossing before accepting.
   Locked tracks and tracks with sync lock off always keep their original cues.
   The decision applies to the displayed set of cuts.
4. **Apply** removes the checked ranges from both tracks and closes each gap.
   The retained pieces stay linked in pairs. Undo restores both tracks and caption edits in one
   step. Normal project save and reopen retain the native edits without a
   package dependency. Cancel or stop preview to leave the project unchanged.

## How captions move

FilmCraft maps each endpoint in original sequence ticks by subtracting all
checked time before it. An endpoint inside a cut lands at the closed gap.
A cue spanning a cut remains one shorter cue. A cue entirely inside removed
time disappears. Cues ending exactly at a cut start do not overlap that cut.
Later cues move by the accumulated duration. Surviving cues retain their IDs,
text, speaker and formatting. The package receives no caption text.

## Supported material

Both clips need identical sequence bounds, unlocked enabled tracks, normal
speed and online file sources. The source offsets can differ. Use a sample-aligned
audio in point, default channel mapping and a mono or stereo audio track.
Groups, retimes, multicam, frame holds and remapped audio are unsupported.

Stop transport playback and recording before listening. Comparison requires
a mono or stereo source, source and device rates of 8–192 kHz, retained audio
and a window of at most 30 seconds including context. If a comparison is
unavailable, FilmCraft leaves the proposal open without playing other media.

The review refuses other unlocked sync-locked media tracks with material
after the selection starts, transitions that could change, orphan transitions,
and downstream links that would move only one side. These checks are
conservative and run before detection. Sequence edits, changes of selection,
changed file stamps or replacing the review require fresh approval.
