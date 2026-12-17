# Closing a FilmCraft plug-in review

[Inspect Sequence](inspection-plugins.md) keeps findings in its dialog only.
Closing the review drops them without adding a history entry.

Save Changes holds the review while you decide. Cancel returns to the same
project and review. A refused close, failed open or failed save leaves the
current document in place. Save and Save As keep applied native edits in
the project. Reopening the file requires a fresh review and consent.

Successful New, Open, Close Project, recovery and other document replacements
revoke the package in `Session::begin_document`. Confirmed quit, including
a clean window close or scripted quit, retires the same work. Shutdown
also revokes reviews for engine-only callers. Scripted quit keeps the
existing recovery policy.

The desktop checks the document epoch on hidden ticks and before consuming
dialog answers. It closes the library and its owner, discards late picker
answers, stops owned auditions and drops preview receivers. Cancellation
is cooperative. A worker may finish privately after dismissal. QOI Snapshot
drops any private stage without calling the publication step. A file already
published stays on disk. Delivery forgets its project-specific restore
record. The render queue retains its own export jobs.

## Which file is approved

The desktop picker binds the selected package to its contents. A library
selection also binds the entire suite containing that entry. Repacking the
suite requires a new review even when the chosen entry is identical.
FilmCraft checks at approval and again before committing an edit, accepting
a read-only result or publishing a staged snapshot. These checks read the
local file and can take time on slow storage. They compare contents at those
boundaries and do not lock the file or continuously watch the folder.

Grade, Dialogue, Fill Template and native tools retain the original import
until the review ends. Clipboard presets only change draft control values
for the exact reviewed package. Repaint, scrub and playback can keep using
frozen inputs without reading the package again. Applied native output
remains in the project after the package is removed.

Bundled recipes and explicitly supplied bytes, including automation input,
are snapshots with no permission to reopen a path. Legacy audio-chain JSON
is a separate native settings import and does not create a package grant.

## Grade preset files

On desktop, open **Clip → Color Grade Plugin…**, enable a package with
numeric or color controls and choose **Save preset…**. Pick a new local
JSON filename and confirm the destination. Existing files are protected.
The preset includes all package numbers and colors, including hidden rows,
and the exact package identity. It omits clip data, Strength keys and permissions.

Choose **Load preset…** and pick a file up to 8 KiB. Confirm the read,
review the changes and choose **Use reviewed settings**. This changes only
the draft. Preview again before Apply. Editing the package controls retires
a pending choice. Cancel, closing the review or replacing the project
discards pending choices. File actions are unavailable to automated input.

## Private preview failures

FilmCraft passes the reviewed member’s digest to the SDK when starting a
package preview. Repeated panics or timeouts can prevent another preview
of those same bytes, even after importing a renamed copy. A replacement
with different bytes has its own history and still needs review.

Dialogue keeps that digest with the approved analysis for changes that
rerun the package. Reusing cached votes, listening to a quiet cut, opening
a plain audio chain, picking files and publishing a staged picture stay
outside this history. A refused preview makes no project edit.

## Desktop regression checks

1. Open a dirty sequence and start a review. Ask to quit and cancel.
   Continue working in the same dialog. Repeat with Save, then reopen
   and verify an applied grade survives without a package or grant.
2. Replace the project with a review running, including from a hidden
   window. Try Curves with Match, Audio Chain with Spectrum, Quiet during
   listening, Dialogue during analysis, Grade during scrubbing, Repair,
   Wipe, Cues, Card, Delivery and QOI Snapshot. Repeat with the library
   open. Check for leftover windows, sound, stale status and edits.
3. Close after QOI staging but before publication. Check that no destination
   appears and that the private file disappears. Repeat with a new review
   in the replacement project and verify it receives only its own results.
4. Queue a render, then close the project. Verify the queued export retains
   its original inputs and can finish independently.
