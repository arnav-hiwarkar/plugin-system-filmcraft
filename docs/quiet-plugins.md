# Shorten Pauses

In the desktop editor, select both members of one linked picture and audio pair.
Align both ends of the pair to sequence frames to avoid short picture fragments.
Choose **Clip → Shorten Pauses…** (`plugin.quiet`) and open a Quiet edits
package such as SilenceLift or a Cut Notes package from disk or the local plug-in library. The SDK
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
3. With Cut Notes, review **Sequence markers**. Check each comment you want
   to add and each existing marker you want to move. All start unchecked.
   Changing the checked pauses clears these choices.
4. Review **Caption tracks**. For each affected unlocked track with sync lock
   on, choose **Keep original times** or **Accept listed caption edits**.
   Keeping times may break sync. Check every flagged crossing before accepting.
   Locked tracks and tracks with sync lock off always keep their original cues.
   The decision applies to the displayed set of cuts.
5. **Apply** removes the checked ranges from both tracks and closes each gap.
   The retained pieces stay linked in pairs. Undo restores clips, markers and captions in one
   step. Normal project save and reopen retain the native edits without a
   package dependency. Cancel or stop preview to leave the project unchanged.

## Marking the joins

Cut Notes requests separate access. Check the prefix and permission before
allowing preview. The package supplies the pause settings and a nonblank
prefix of 1–32 Unicode characters without controls. It receives no marker
text. Ordinary Quiet packages leave sequence markers untouched.

Each **Add** row shows the original interval and the destination tick after
all checked cuts. A green sequence comment names the original frame range
and records its tick range. For example, removing frames [56, 68) and
[78, 93) places the second comment at frame 66. Adjacent removals share
one comment. A trim at either end has no join between retained pieces.

Each **Move** row shows an existing sequence marker, its old and new start
and its duration. A checked marker follows the closed gaps. A start inside
removed time moves to the join. Its duration, type and notes stay intact.
No marker is deleted. These choices apply independently of the timeline
marker ripple preference. Clip and source markers stay with their owners.

If a checked move or comment would land on another point or overlap a
marker range, Apply waits. Uncheck the conflicting edit, or cancel and
adjust the original marker before reopening. A range ending exactly at a
join leaves that join free. Check the choice again after changing cuts.
Cancel discards every proposed marker edit along with the cuts.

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
