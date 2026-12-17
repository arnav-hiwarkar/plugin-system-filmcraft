# Inspect a sequence before handoff

Open the sequence you want to check. You can leave clips unselected.
Finish recording or trim playback first.

1. Choose **Clip → Inspect Sequence…** in the desktop editor.
2. Choose a single inspection `.craftplugin` file, or select **Browse local
   plug-ins…** and choose a folder. For a suite, select its inspection entry
   in the browser.
3. Confirm the sequence name and number, package identity, version, digest
   and listed checks. **Inspect once** approves just this check. Opening a
   package alone does not inspect the tracks.
4. Use **Previous finding** and **Next finding** to read the results. A
   sequence finding covers the whole canvas or track count. A track finding
   gives its video or audio number, name and issues. Long names end in an
   ellipsis in the dialog. Checks use the full name.
5. Close the window to discard the results. Make any edits yourself, then
   reopen the inspector for a fresh check.

The inspector checks video tracks first, then audio tracks. It counts empty
tracks too. Duplicate names are compared across both groups, ignoring case
and surrounding spaces. Disabled output or mute counts as hidden. Lock
checks use the track lock. Solo and sync lock do not affect those checks.
Each package decides which checks run and may set a target track count or
canvas pixel count (width × height).

The check reads only track names, output and mute states, locks, track count
and sequence dimensions. It skips clips, captions, submixes, nested sequence
contents, source paths and media. It refuses more than 4,096 tracks combined
or over 4 MiB of track names instead of returning a partial report.

Navigation leaves selection, playhead and Undo history alone. There is no
report file or background monitoring. Changing the project, active sequence,
timeline selection or package review invalidates this review. If the package
or containing suite changes before approval, choose it again.
