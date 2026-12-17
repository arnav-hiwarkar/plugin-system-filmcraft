# QOI Snapshot

Pause the sequence on the desired frame. In the desktop editor choose **File → Export → QOI Snapshot…**. Open the SDK’s ProofFrame.craftplugin or another sRGB Picture package. Check the package identity, digest and byte limit. Choose a new .qoi filename in a trusted folder under your home directory.

**Allow and preview this frame** renders the full-resolution Program frame, including captions, into private memory. Inspect the sampled thumbnail (up to 720 pixels on its long edge), resolved path, dimensions, sRGB profile, encoded size and SHA-256. **Write new file** publishes those exact bytes once. Check the status bar for the publication receipt. The editor does not import the file or change project history. Undo cannot delete it.

Cancel before publication to discard the request. Cancellation during blocking I/O can be delayed. A file already published remains. Changing the frame, project or package requires a fresh review. After staging, FilmCraft checks the selected package again before publishing. Removing the file or repacking its suite invalidates the write even if the chosen member is unchanged. A competing file wins.

Use a stable folder without symlinks or group or public write access. The adapter accepts the macOS startup data volume and local Linux ext4, XFS, Btrfs or F2FS home volumes with readable mount information. Other volumes and platforms are refused. Hard links are required. Avoid synced or shared folders. The host cannot detect a sync client or prevent another process from replacing a directory during a write.
