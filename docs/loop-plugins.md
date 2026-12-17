# Generate Loop

1. Open a sequence with an unlocked video track. Select the destination bin in the Project panel. With no bin selected or with media selected, the current Project view supplies the bin.
2. Choose **Clip → Generate Loop…** (`plugin.generateLoop`). Choose a local
   `.craftplugin` file or **Browse local plug-ins…** and select a loop.
3. Check the sequence size, pixel aspect ratio, frame rate, bin, package ID, version, digest,
   permission, duration and tile travel. **Allow once and preview** renders a
   private sample. Drag **Loop frame** to seek from frame zero through the last
   frame. Stop or close the dialog to discard the preview.
4. **Add to Bin** creates one silent media item. Undo removes it in one step.
   Place it on the timeline yourself. Put copies end to end for more cycles.

Changing the document, selection or destination during review can invalidate
the preview. Reopen the dialog and review again if the package changes.
The editor checks the local package or enclosing suite when you allow the
preview and before adding the item. Scrubbing reuses the reviewed tile.
If the file changes during a scrub, **Add to Bin** refuses the old preview.
The project saves the native motion settings, so reopening, seeking and
exporting the item need no package, footage or generated image files.

A cycle spans 2–1,800 frames at the original sequence rate. The source uses
the sequence canvas up to 8,847,360 pixels, a tile of 8–512 pixels on each
axis and up to eight whole tiles of travel per axis in either direction.
Review keeps one frame at up to 384 pixels on its longest side. Playback
reuses a prepared tile per open source and caches at most 36 MiB of frames
per source. Smaller frames below 65,536 pixels bypass that cache.

Playback and each independent export keep their four most recently used
loop sources. A cache holds up to 160 MiB of pixel data, including up to
4 MiB per prepared tile. This limit excludes active frames and sources
still held by callers, temporary render buffers and bookkeeping. Concurrent
exports each have their own limit. Returning to an evicted loop rebuilds
it on demand, so switching among more than four can require extra work.

Preview and playback use the sequence pixel aspect ratio captured at approval.
Removing a loop with Undo or closing its project releases the media pool’s
reference to its prepared tile and frames. A queued frame from an earlier project
can still render from its snapshot without putting a removed loop back into
the live cache. Redo rebuilds the source from the saved settings on first use.
Opening another project or quitting also releases the previous playback
cache, even if a frame request still holds the old project. A failed open
leaves the current loop and its review in place.
