# Audio Chain

In the desktop editor, select one audio clip on an enabled, unlocked mono or stereo track. A linked video selection can stay selected. Use online file media at normal speed without Remix or a frame hold. The sequence rate must be 8–192 kHz.

1. Open **Clip → Audio Chain…** and choose an audio `.craftplugin` or a local JSON file. **Browse local plug-ins…** scans a folder for packages. Only audio tools can be used here. Try `examples/audio/voice.json` or `examples/audio/echo.json` from the plugin kit.
2. Check the clip name and ordered stages. For packages also check the title, ID, version, digest and requested permission. Set **Wet** from 0% (source only) to 100% (processed only). At 50% the two signals contribute equally before the clip rack. **Allow once and preview** opens a private reader for this source. For ordinary chains the two waveforms share a scale and show stereo peaks over the first two seconds or the whole clip if shorter. They compare the source with the proposed chain before other clip effects, gain, transitions and mixing. For VoiceLift and other ordinary chains, use **Listen to source** and **Listen to mix** to compare that same excerpt. Each starts at the beginning and uses the stored preview without decoding again. Stop transport first. Use **Stop audition** or let the excerpt finish before applying. Spectral packages use the full-clip review below.
3. **Adjust mix…** discards the proposal and requires a fresh approval and preview. **Reset Wet to 100%** restores full processing. **Stop preview** discards the work. Cancel closes without changing the project. If the selection, project or source changes, reopen the dialog. The editor checks the private decoder against the imported file identity before processing. Apply reopens the path and checks size, modification time and content fingerprint again. Refresh or relink if the identity is missing or has changed. FilmCraft samples up to the first and last MiB for this check. Changes confined to the middle of a larger file can go undetected if the size and timestamp also stay the same.
4. **Apply** stores a copy of the validated chain and wet percentage on the entire clip, replacing any previous Audio Chain in one undo step. Save the project and reopen it without the package or JSON file. Use Effect Controls to bypass or remove the effect.

### Edit a saved package

Select the clip and reopen **Clip → Audio Chain…**. For a package such as VoiceLift, FilmCraft shows the saved ID, version, digest and Wet level. The optional record is limited to 512 bytes. The native chain contains the stages. The record contains no package path, package bytes or approval. Opening the project or dialog does not search for files or grant access.

- Use **Locate original audio package…** or **Browse local plug-ins…**. After you choose a folder, the browser offers **Review exact match for saved Audio Chain** when available. A missing match applies only to the scanned folder. If the version or digest differs, try another copy. Conflicting entries must be resolved or opened directly.
- Review the stages and adjust Wet. Choose **Allow once and preview**, compare source and mix, stop listening and apply. Editing preserves the effect position and bypass state. The package must still match at preview and Apply. Spectrum also requires the original reviewed range and file identity.
- To replace the chain instead, clear **Require the original package and restore saved Wet** before choosing a file. Replacement starts at 100% Wet. Plain JSON, older chains without a record and unrecognized records can be kept, replaced or removed. If the native settings no longer match the package, use replacement to start a new review.
- **Remove Audio Chain and close** removes a single chain immediately, without the package. Undo restores it. For multiple chains, use Effect Controls to choose which to remove.

### Compare the result

For a voice comparison, choose a clip that starts with speech. Try 50% Wet, then listen for changes to the consonants and quieter syllables. The device uses the configured output channels and limits samples to full scale. A different device rate also requires resampling. Use the shared waveform scale to check peaks before device clipping. Save and reopen the project, then compare playback with a floating-point WAV export at the sequence rate. Clip gain and the rest of the rack affect both of those outputs.

Existing projects with plain chains play at 100% wet. For standalone JSON, only version 1 data up to 16 KiB with 1–12 built-in gain, filter, compressor, echo or clipping stages is accepted. The editor never launches a program from the file. Here is a complete example.

```json
{"version":1,"stages":[{"HighPass":{"hz":85}},{"Gain":{"db":-3}}]}
```

Playback and mixed audio export run stereo PCM through the chain before the native clip rack. The chain stops at the clip boundary. For a chain containing Echo or a compressor, playback and range export can resume from several positions on the same clip. At normal forward speed without Remix, each saved processor keeps its last 262,144 stereo output frames (about 5.46 seconds at 48 kHz). Seeking inside that window reuses the exact processed samples. A read that crosses its end decodes only the new tail. For a forward gap, the mixer advances the closest eligible processor. If no position covers or precedes the request, it replays from the clip start, including history older than one minute. Replay time grows with the amount of audio to decode and process. A long seek can stall playback.

Replay processes history in blocks of at most 4,096 timeline frames and checks cancellation between blocks. An individual decoder read can take longer. Playback and export share up to eight recent clip states in memory, with up to 2 MiB of stereo history per state (16 MiB total in the cache, in addition to processor state). Distant positions compete for these slots across clips. Reuse requires the same reader allocation, clip and media IDs, timeline placement, trim, speed and direction, hold and pitch settings, stream and channels, processing rate and width, chain text, Remix and native rack settings. A settings key larger than 64 KiB skips caching. Cancelled replay and failed or short source reads do not populate the chain cache. Replacing media in place requires reloading the reader.

Filters without Echo or a compressor use up to ten seconds of history. Gain and clipping alone need none. At 0% Wet the mixer skips the chain and its history entirely. Native effects and mixer inserts have separate warm-up and look-ahead rules. A seek can differ from continuous output when those effects retain longer histories or when decoding, resampling or speed changes yield different samples at different read boundaries. The exact comparison covers normal-speed stereo PCM at the sequence rate and floating-point WAV export.

A chain moved to a 5.1 track or invalidated by a sample rate change is bypassed if it cannot be prepared. The private reader must support the selected file. The preview cannot show the final mix or any effects of compressed export.


## Spectral cleanup packages

Choose a spectral `.craftplugin` through the same Audio Chain dialog. The approved range is the entire selected audio clip. Trim or split first to isolate a shorter repair. Select at most ten seconds of online audio with no attached proxy, transition handles, interpretation, speed change, frame hold, channel remapping or Remix. Use the first mono or stereo stream at the sequence rate. The rate must divide the project tick rate exactly. Timeline start, source start and duration must all fall on sample boundaries, with the entire range inside the source.

Review the source sample offset, frame count, hum harmonics, frequency bands and reductions. The package may specify a noise print in milliseconds relative to the clip start. The start is inclusive and the end exclusive. Both positions round up to sample boundaries. The interval must fit inside the clip and contain a full analysis window (8,192 frames at 48 kHz). Reject the proposal if that interval contains material you want to keep. Processing links both channels and duplicates mono to stereo.

**Allow once and preview** reads only this range into memory. **Listen to source** and **Listen to mix** play the full dry and wet-adjusted versions before the rest of the clip rack. Stop listening before Apply. Changing Wet requires fresh consent. Stop, cancel or close to discard a preview. No source or replacement media is written.

Apply stores the recipe, mix, range, file size, content fingerprint and modification time in the project. Refresh or relink the source first if its identity is unavailable. Playback and mixed export render from the beginning of that range even for a seek, without shifting the samples. A first read can stall while the offline pass runs. Up to four processed clips stay in memory for reuse.

An enabled Spectrum effect must still match the reviewed file and range, even on a cache hit. A forced relink to different audio can invalidate it even when the duration and format match. Earlier Spectrum settings without a file identity require a new review. If verification or processing fails, playback silences that clip and logs a warning. Rendering audio previews and exporting the mix report the failure and stop. Undo the change or preview and apply Spectrum again. To hear or export the original audio, explicitly disable or remove the effect.
