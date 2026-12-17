# Shorten Pauses

In the desktop editor, select both members of one linked picture and audio pair.
Align both ends of the pair to sequence frames to avoid short picture fragments.
Choose **Clip → Shorten Pauses…** (`plugin.quiet`) and open a Quiet edits
package such as Silence Lift from disk or the local plug-in library. The SDK
must list FilmCraft as an available target for that package. A pending target
refusal stops the review before audio access.

1. Check the package ID, version, digest, settings, source and track list.
   **Allow once and preview** reads the first audio stream before effects and
   gain. The detector measures absolute peaks on separate channels. Low voices
   can fall below the threshold.
2. Review the original sequence frame and tick ranges. Each starts at the
   displayed first position and excludes its end. Uncheck a range to keep
   that pause. The total and the destinations of later clips update together.
   Zero handles can remove the entire pair. The preview lists edits visually.
   Listen in the timeline before deciding if the thresholds suit the material.
3. **Apply** removes the checked ranges from both tracks and closes each gap.
   The retained pieces stay linked in pairs. Undo restores both tracks in one
   step. Normal project save and reopen retain the native edits without a
   package dependency. Cancel or stop preview to leave the project unchanged.

## Supported material

Both clips need identical sequence bounds, unlocked enabled tracks, normal
speed and online file sources. The source offsets can differ. Use a sample-aligned
audio in point, default channel mapping and a mono or stereo audio track.
Groups, retimes, multicam, frame holds and remapped audio are unsupported.

The review refuses other unlocked sync-locked tracks or captions with material
after the selection starts, transitions that could change, orphan transitions,
and downstream links that would move only one side. These checks are
conservative and run before detection. Sequence edits, changes of selection,
changed file stamps or replacing the review require fresh approval.
