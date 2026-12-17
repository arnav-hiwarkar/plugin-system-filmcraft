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
