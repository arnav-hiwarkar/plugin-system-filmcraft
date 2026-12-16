# Audio Chain

In the desktop editor, select one audio clip on an enabled, unlocked mono or stereo track. A linked video selection can stay selected. Use online file media at normal speed without Remix. The sequence rate must be 8–192 kHz.

1. Open **Clip → Audio Chain…** and choose a local JSON file. Try `examples/audio/voice.json` or `examples/audio/echo.json` from the plugin kit.
2. Check the clip name and ordered stages. **Allow once and preview** opens a private reader for this source. The two waveforms share a scale and show stereo peaks over the first two seconds or the whole clip if shorter. They compare the source with the proposed chain before other clip effects, gain, transitions and mixing. This preview is silent.
3. **Stop preview** discards the work. Cancel closes without changing the project. If the selection, project or source changes, reopen the dialog. The editor checks file size and modification time when it receives the preview and again on Apply.
4. **Apply** stores a copy of the validated chain on the entire clip, replacing any previous Audio Chain in one undo step. Save the project and reopen it without the JSON file. Use Effect Controls to bypass or remove the effect.

Only version 1 data up to 16 KiB with 1–12 built-in gain, filter, compressor, echo or clipping stages is accepted. The editor never launches a program from the file. Here is a complete example.

```json
{"version":1,"stages":[{"HighPass":{"hz":85}},{"Gain":{"db":-3}}]}
```

Playback and mixed audio export run stereo PCM through the chain before the native clip rack. The chain stops at the clip boundary. Continuous reads retain filter, compressor and echo state while the clip stays cached. A forward seek of up to ten seconds can continue from that state by processing just the gap. The editor keeps up to eight recently used clip states across playback and export. Changing the source reader, trim, channel selection, chain or native rack parameters starts a separate state.

On a backward seek or cache miss, the editor reads up to 60 seconds of earlier audio for chains containing echo and ten seconds for other filters or compressors. Gain and clipping alone need no history. Native effects can also require their own warm-up and look-ahead. The editor processes history in blocks of at most 4,096 frames. Seeking far into a file can take longer than playing straight through the same section, especially with compressed sources. Tails extending beyond the available history can differ from continuous playback. For the most consistent long echoes, export from the start of the clip.

A chain moved to a 5.1 track or invalidated by a sample rate change is bypassed if it cannot be prepared. The private reader must support the selected file. The preview cannot show the final mix or any effects of compressed export.
