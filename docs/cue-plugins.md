# Captions and Markers

Open a sequence and choose **Clip → Captions and Markers…** (`plugin.cues`).
Select a local `.craftplugin` or browse a folder. A package supplies settings
only. Check its title, identifier, version, digest, permission and source.
Audio processing packages open separately in **Clip → Audio Chain…**.

* **Caption cues** require a separate **Choose SRT file…** selection.
  Use a numbered UTF-8 SRT up to 2 MiB with increasing, nonoverlapping times
  and one or two lines per cue. The package limits the number of entries
  (up to 512) and shifts times from sequence zero by up to 60 seconds.
  Negative starts, override codes and overlaps with any existing caption
  track block the batch. Markup displays literally. Apply creates a new
  enabled subtitle track. Check captions beyond the media end when exporting.
* **Transient markers** require one selected online audio clip on an enabled,
  unlocked mono or stereo track. Select it before opening the dialog.
  Choose normal forward speed without Remix and at most ten minutes.
  FilmCraft reads the trimmed clip at sequence rate before effects and gain,
  averages left and right, and detects absolute level crossings. Opposite
  channels can cancel. A new attack requires 10 ms below half threshold
  and the displayed minimum spacing. These are candidates, not a tempo
  estimate. More than 1,024 hits, no hits or a collision with a sequence
  marker or its duration blocks the batch.

* **Beat grid** uses the same selected clip and mix as transient markers.
  Check the package’s threshold, spacing and BPM search range before allowing
  analysis. FilmCraft needs at least six matching attacks and a regularity
  score of at least 72%. If no steady beat fits, choose a steadier passage
  or a package with different detection settings. No markers are proposed
  from weak evidence.

  Review the original BPM, matched attacks, phase anchor and confidence.
  Confidence measures agreement with the original fit and stays unchanged
  after manual edits. The anchor is a beat measured in samples from the
  start of the analyzed clip. It need not be the first beat of a bar.
  Adjust **BPM** (20–480) or **Phase anchor**, try half or double the
  detected tempo, or **Reset grid** to restore the estimate. These controls
  regenerate the whole clip, including silence, and discard local edits.

  Then change an individual sample, remove a beat or insert one at a new
  sample. Keep 1–1,024 distinct beats in increasing order inside the clip.
  Compare sequence seconds beside each beat. These markers keep audio
  timing without rounding to video frames. Move or remove conflicts with
  existing markers before Apply. A rejected edit leaves the previous grid
  intact. Make a valid edit or reset the grid to continue.

**Allow once and preview** starts local analysis. Read the proposed times
in sequence seconds and the caption text or marker names. Stop preview
or cancel to leave the sequence unchanged. Replacing the package discards
its preview. Changes to the project, selection or source can require a new
review. Apply inserts the displayed batch once. Undo removes it together.
Save and reopen the project to edit the native captions or markers without
the package or SRT. Automation can open the dialog. Consent and Apply
require interaction in the desktop window.
