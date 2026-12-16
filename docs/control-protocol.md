# Control protocol & MCP

## Desktop control channel
`filmcraft --control 9886` (or `FILMCRAFT_CONTROL_PORT`) listens on `127.0.0.1:<port>` (loopback only).
The listener requires a 64-character hexadecimal token supplied through `FILMCRAFT_CONTROL_TOKEN`
or an existing token file. Generate a fresh token for each desktop session, then
start the desktop and bridge from that environment:

```sh
export FILMCRAFT_CONTROL_TOKEN="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
filmcraft --control 9886 &
filmcraft-cli mcp --bridge 127.0.0.1:9886
```

The CLI / MCP bridge reads this variable automatically. The desktop also accepts an existing token
file named by `FILMCRAFT_CONTROL_TOKEN_FILE`. Keep the token private. Without a valid supplied token
or file the listener stays closed and no token is generated. Each connection authenticates once with
an `auth` request or the challenge pair before sending ordinary requests. This replaces the
protocol of earlier releases, where the first ordinary request carried a top-level `"token"`: such
a request is now answered `authentication required` and the connection is closed, so an older
client must send the `auth` request first (the bundled CLI / MCP bridge does). Loopback alone does not restrict clients to the
desktop owner's OS account.

Port 9886 is the documented example; the other Craft apps use their own (PhotoCraft 7878,
GridCraft 7979, WordCraft 7981, EffectCraft 9877). Pick a port nothing else listens on: Blender's
MCP add-ons default to 9876, a frequent neighbour of a video editor. If the port can't be bound
(already in use) or the token is missing, the app still starts but says so on stderr, in the log
file and in the status bar, and the app's own `ui.inspect` state (read in-process, by the UI and
test harnesses) reports it under `control` (`{port, listening, error}`). A listener that failed to
start serves no requests, so the CLI / MCP bridge cannot read that state from it. A bridge that reaches a server which is not FilmCraft reports
"not a FilmCraft control server: something else is listening on this port".

An unauthenticated peer is closed at the authentication deadline. A request that waits past its
reply deadline is not run. Socket I/O also has a timeout; reconnect after a closed connection.

One JSON request per line → one JSON reply per line. The app opts out of macOS App Nap
(`apps/filmcraft/src/app_nap.rs`): a hidden window would otherwise drop the whole process to
background priority, and on a busy machine it would stop answering.

The first frame must authenticate; a refused first frame closes the connection. After authentication,
invalid JSON receives an error with a null id and the connection continues. A repeated `auth` receives
an "already authenticated" error. Request lines are limited to 1 MiB; overlong lines are refused.
At most 16 connections are served at once; further ones get an error and are closed. Transport:
`craft_automation::server`.

```json
{"id": 1, "method": "auth", "params": {"token": "<FILMCRAFT_CONTROL_TOKEN>"}}
{"id": 1, "ok": true, "result": {"authenticated": true}}
{"id": 2, "method": "engine.execute", "params": {"command": "sequence.addEdit", "params": {"seconds": 3}}}
{"id": 2, "ok": true, "result": {"cuts": 2}}
```

Methods (handlers in `crates/ui-egui/src/control.rs`):

| Method | Params | |
|---|---|---|
| `engine.execute` / `ui.menu.invoke` | `{command, params}` | any engine or UI command id |
| `engine.commands` / `ui.menu.list` | – | command registry / menu tree |
| `ui.inspect` | – | UI state (tool, workspace, dock, timeline view, playback, fps…); `frameNumber` and `passNumber` count the UI frames and passes drawn so far, so a client can tell whether the window has drawn since an action; `control` reports the control listener `{port, listening, error}` (`null` when neither `--control` nor a non-empty `FILMCRAFT_CONTROL_PORT` was given) |
| `ui.docking` | – | the panel layout (craft-ui `Layout`), the focused and maximized panel, and `hitRects`: each docking gesture source drawn last frame (`{hit, rect}`) |
| `ui.elements` | `{prefix?}` | every on-screen interactive element: id, `widgetId` (its widget ID as `ui.focus` and `ui.click` take it), label, value, rect (`status.text` carries the status bar's whole message or hint, even when the bar shows it shortened); `window` (the `n` of `panel.float.<n>`) marks an element drawn in a floating panel's own OS window, whose rect is in that window's coordinates |
| `ui.set` | `{tool, workspace, mode, theme, focused, playbackRes, cpuPreview, timeline:{pps,scroll,fit}, program:{…}, source:{…}, panels:{scopes, timecode, reference, events, progress}, mediaBrowser:{…}, export:{…}, keyframeSelection:[…], projectTranscriptQuery}` | `cpuPreview` (`adaptive`, `performance` or `accuracy`; a label or case also works) sets the Program monitor's CPU Preview mode, like `playbackRes` sets its playback resolution; `projectTranscriptQuery` sets the Text ▸ Search query (read back as `ui.inspect` → `ui.project_transcript_query`); `keyframeSelection` replaces the Effect Controls keyframe selection (`[{clip, effect, param, mask?, time}]`, `time` in media ticks; read back as `ui.inspect` → `ui.keyframe_selection`; a click on a lane keyframe selects just that one). `program` and `source` merge monitor view state (see [monitors.md](monitors.md)); `panels` merges into the panel settings (`ui.inspect` → `ui.panels`): Video Scopes `{shown: ["vectorscopeYuv"\|"vectorscopeHls"\|"histogram"\|"parade"\|"waveform"], waveformType, paradeType, colorSpace, brightness, scale, clamp, targets}`, Timecode `{rows: [{source, mode, display?}], showName}` (`display` is optional and is the Sequence Display when absent), Reference Monitor `{ganged, time, display: "composite"\|"scopes", scopes}`, Events `{level, selected}`, Progress `{showFinished}`. `export` merges Export mode state including `preset`, `settings`, `fileName`, `location`, `range`, `customStart`, `customEnd`, `openSections`, `quickOpen`, `quickPath` and `quickPreset`. `mediaBrowser` accepts `treeWidth`, `expanded`, and `hover`. Direct UI state keys are `showHeader`, `showStatusBar`, `showMenuBar`, `status`, `graphicsNotice`, and `failedLink`. `gfxEdit` edits graphics. `transcriptExport` merges the choices Transcript Export Settings offers next: `{format: "txt"\|"docx"\|"hwpx", timecodes, speakers}`. Capture holds include `meters`, `voiceover`, `ttsHold`, `colorPanel`, `projectName`, `prefsSetError`, `aboutCredits`, `audio`, `recoveryCandidates`, `updater`, `playback`, `sourceWaveform`, and `renderBar`. `log: {level, source, message, count?}` pushes an event 1–100000 times; `holdPerf: {fps, queued} \| null` holds performance values; `speechAvailable: bool \| null` overrides the speech check for `transcript.generate` enablement shared by the menu, control channel and Text panel. |
| `ui.dialog.set` | `{dialog, field, value}` | Set a dialog field; `presetManager` accepts `query`, `favoritesOnly`, `selected`, and `saveName`. |
| `ui.debug.job` | `{id, label?, status?, done?, total?, error?, etaSeconds?, kind?, queueItem?}` or `{id, clear: true}` | Holds a stand-in job. `kind` is `export`, `quickExport`, `queue`, `preview`, `audioPreview`, or `other` (default); unknown names return an error listing them. `queueItem` places the named queue item in Encoding; clearing returns its items to Ready. |
| `ui.fileDrag` | `{paths, at?, phase: hover\|drop\|cancel}` | Adapts file drag phases to held hover and release. |
| `ui.drop` / `ui.release` | `{paths, hover_only?, x?, y?, control?, coordinates?}` / `{button?, key?}` | `hover_only` holds the hover; a release without a button or key also releases files. |
| `ui.pick` | `{files: [path, ...]}`, `{folder: path}`, `{save: path}`, or `{cancel: true}` | Answers the next host file picker; returns `{"answered": "next"}`. |
| `ui.panel.show` / `ui.panel.close` | `{panel}` | |
| `ui.click` / `ui.move` | `{id}`, `{id, fx, fy}` or `{x,y}`, `button`, `count`, `hold`, `modifiers` | synthetic pointer input. `ui.move {id}` rests the pointer on the centre of the element's rect, `{id, fx, fy}` on that fraction of it (each 0–1, 0.5 by default). `ui.click {id}` (left or right button, nothing else) runs the element's own action; with `count` above 1, `hold`, modifiers, the middle button, `fx` or `fy` it is a pointer press at the element's place, centre by default, as a user's. `id` is the element's key from `ui.elements` or a widget id from `ui.inspect`; `label` names it by its accessible name instead. Click `count` is an integer 0–10 (default 1); `ui.move` takes none |
| `ui.drag` | `{from, to, steps, hold, modifiers}` | press–move–release; `steps` is an integer 0–1024 (default 12; 0 or 1 uses 2 steps); `hold: true` leaves the press down at `to` (mid-drag), for `ui.release` to end |
| `ui.scroll` | `{id|x,y, dx, dy, modifiers}` | wheel / trackpad |
| `ui.key` / `ui.type` | `{key}` (`Cmd+K`, `Space`…; off macOS `Ctrl+K` is the same key) / `{text}` | keyboard input through craft-automation |
| `ui.timeline.hit` / `ui.timeline.locate` | `{x,y,modifiers?}` / `{clip, edge?}` | timeline hit-testing. `hit` reports a clip's `edge` (`In`/`Out`) within 7 px of it (a third of a narrow clip); just left of a cut that is the left clip's Out, from the cut rightwards the right clip's In. `kind` is the trim a press of the current tool with `modifiers` starts there (`trim`, `ripple`, `roll`, `rateStretch`, `remix`), `volume` on an audio clip's Volume line (Selection and Pen tools), or null. On a transition's span it reports `transition` with its `track`, its `transition` id and the `edge` (`In`/`Out`) whose end zone a press resizes, null in the middle. On the ruler it reports `ruler`, or `workArea` with the bar's `edge` on the work area bar |
| `ui.playback` | `{action: play|stop|toggle, speed?}` | |
| `ui.screenshot` | `{path?, panel?}` | PNG of the window or one panel; fails after 10 s when no frame is presented (window hidden, display asleep) |
| `ui.resize`, `app.quit` | `{width,height}` / `{}` | resize or close the native window; `ui.resize` answers `{width,height}` once the window has presented a frame at that size, so the next request reads the new layout, and an error when the window has not reached it within 3 s; `app.quit` quits without the save prompt (unsaved changes stay in the recovery journal), while the command `app.quit` asks first |
| `ui.focus` | `{}` / `{id}` | empty parameters activate the native window; a widget ID requests egui focus without OS activation |
| `perf.stats` | – | performance counters (also the command `perf.stats`, so `engine.execute` and MCP `command_run` reach it; headless sessions return the engine part). `decode`: GOP-cache requests / hits / `cacheHitRate`, decoder seeks, samples decoded and skipped while catching up, `draftFrames` (decoded in draft mode), `h264Threads` (frame-threading workers per H.264 decoder), `liveDecoders` (sources holding a decoder now), `cacheMB` / `cacheBudgetMB` (decoded frames all sources hold, and the shared budget), `planePoolMB` / `planesReused` (idle buffers of the frame pool, the planes of evicted frames and the compositor's float images, which a standalone export frees when it ends; and buffers taken from it instead of allocated), decoder ms (total and per sample), `framesDecoded`, `hardware` (Settings ▸ Playback ▸ Hardware decoding: `enabled`, pictures from hardware decoders `frames` vs `softwareFrames`, `sessions`, `declined` streams, mid-stream `fallbacks`); `playback`: playing, shown / dropped frames and `dropRate` of the current or last play, resolution, `cpuPreview` (the Program monitor's CPU Preview mode), `shownScale` and `shownDraft` (the scale and draft flag of the picture the Program monitor drew last), `draftDecode` (Settings ▸ Playback ▸ Draft decoding), `audio` (desktop: sound is mixed 200 ms ahead of the device; device `callbacks`, `underruns` and `missingFrames` played as silence because the mixer fell behind, `minLeadMs` the least sound left buffered); `frames`: frame-worker jobs, cancelled (while running), `replaced` (dropped while waiting for a newer frame in their view), `requestHitRate`, `decodeMs` / `renderMs` (mean, p50, p95 of the last 256 jobs), queue, render-cost estimate, cache use; `monitor`: the `frame` and `revision` of the picture the Program monitor shows against `playheadFrame` and `projectRevision` (how far a drag or a scrub is ahead of the picture); `ui`: fps and frame ms; `process`: CPU seconds; `gpu`: `planeUploads` (planes uploaded), `reusedUploads` (uploads served by a texture already resident), `readbacks` and `readbackBytes` (GPU-to-CPU reads), alongside the upload, resident NV12 layer and transition counters; `media`, `jobs`. Counters are cumulative: diff two readings to measure an interval ([performance.md](performance.md)) |

For `ui.click` and `ui.drag`, omitted or null counts/steps use the defaults. Out-of-range or
non-integer values return `{"ok": false, "error": "…"}` before queuing any pointer input.
These limits also apply to the MCP bridge's `ui_click`, `ui_drag` and `ui_control` tools.

**Timeline thumbnails.** `ui.set {timeline: {thumbnails}}` sets the Timeline wrench menu's Show Video
Thumbnails: `off`, `head`, `headAndTail` or `continuous`.

**Selection or explicit targets.** A command that acts on the selection is "not available right now" when
nothing is selected. When `params` name the targets under a key the command documents (`clips` /
`clip`: timeline clips of the active sequence, `items` / `item`: project items), enablement is
checked against those instead and the selection is left as it is; the command's other conditions
still apply. `engine.commands` and the menus always show the selection's enablement.

**Focus.** Driving the app never steals the user's keyboard. Started with `--control`, the app opens
without activating itself. UI requests and screenshots that need a rendered frame bring the window
forward without making it key (macOS `orderFrontRegardless`), so the user's typing keeps going to
the app they are in. Only an explicit `ui.focus {}` activates FilmCraft. Injected keys work on
focused widgets even when the native window is in the background.

`ui.focus {id}` targets an enabled, visible widget registered with a real egui response. It rejects
unknown IDs, non-widget regions and hidden tool aliases. The reply acknowledges the request;
`ui.inspect.keyboardFocus` reports the actual widget ID, matching element IDs, label and active
focus. This is separate from `ui.focused`, which identifies the active panel. Tools, dock tabs,
tab menus and divider handles expose widget IDs through `ui.elements`. Tab/Shift-Tab move widget
focus; Space/Enter activate focused buttons and tabs, with visible focus outlines.

For unattended validation, start with `--control <port> --control-input-only`. This opt-in mode
accepts widget input through control requests and excludes native keyboard, pointer, file-drop
and menu commands. Window close/quit and screenshots remain available. Ordinary launches and
`--control` alone keep native input enabled. `ui.inspect.input` distinguishes `mode`, the observed
`nativeWindowFocused`, and egui's `effectiveWindowFocused`; effective focus does not activate the
OS window or prove physical-keyboard delivery.

Element ids are stable, e.g. `timeline.clip.<id>`, `timeline.track.V1.lock`, `tools.Razor`,
`project.item.<id>`, `effects.item.gaussian_blur`, `panel.tab.Timeline`, `program.transport.playback.toggle`.

Audio mixing: `mixer.*` commands (strips `"A1"`, `"S1"`, `"Mix"` or ids; lanes `volume`, `pan`,
`mute`, `send.<i>.level`, `fx.<slot>.<param>`): `mixer.inspect`, `mixer.setStrip` (volume, pan, mute,
solo, record arm, solo safe, mode Off/Read/Latch/Touch/Write, output, input map, channels),
`mixer.setValue`, `mixer.touch` / `mixer.release` (a fader gesture; recorded during an automation pass;
`release` with `cancel: true` takes the touch back, as Escape does: its samples in the pass and its live
override go, nothing is committed; `clipMixer.release` takes `cancel` too),
`mixer.recordStart` / `mixer.recordStop` (playback runs them), `mixer.addSubmix`, `mixer.deleteSubmix`,
`mixer.addInsert` / `removeInsert` / `setInsert`, `mixer.addSend` / `setSend` / `removeSend`,
`mixer.setKeyframe` / `deleteKeyframe` / `moveKeyframe` / `clearLane`, `mixer.writeAutomation`
(`setKeyframe` takes `keys: [[ticks, value]]` instead of `time` and `value` to write several keyframes in one
step; `moveKeyframe` moves the key at `time` to `newTime` and replies `{"time"}`, where the key landed;
both take a gesture's `merge` key and `begin`, so a drag is one undo step);
`clipMixer.set`; `clip.audioGain {clips?, mode: set|adjust|normalizeMax|normalizeAll, db}`, `clip.audioPeak`;
`effects.setDefaultTransition`. UI ids: `mixer.<A1|S1|Mix>.<fader|value|pan|panValue|mode|mute|solo|
record|soloSafe|output|input|fx.<n>|send.<n>|meter|name>` (popup entries below them, e.g.
`mixer.A1.mode.Touch`, `mixer.A1.fx.0.studio_reverb`), `mixer.showEffects`, `mixer.transport.<cmd>`,
`clipMixer.A1.<fader|pan|mute|solo|keyframe|value>`, `timeline.track.A1.keyframes[.<lane>|.clip]`,
`timeline.track.A1.lane[.kf.<n>]`, `audioGain.mode.<set|adjust|normalizeMax|normalizeAll>`, `audioGain.<ok|cancel|peak>`.

`captions.select {captions, add?, toggle?}`: `toggle` takes a selected caption out of the selection and puts
another in, leaving the other captions and the clip selection as they are. `graphics.template.set`,
`graphics.setRoll` and `graphics.setResponsiveTime` take a gesture's `merge` key (or `true`) and `begin`, as
the other value commands do. `ui.menu.invoke` of `clip.synchronize`, `clip.mergeClips` and
`clip.createMulticam` replies `{"dialog": "synchronize"|"merge"|"multicam"}`; of `mixer.showHideTracks`,
`{"dialog": "showHideTracks", "popover": "showHideTracks"}`.

The v16 visual panel supports author tabs and groups, conditional controls, dials, XY pads, curves, named segments, toggle buttons and parameter meters. Try Chromapath on a Grade or DipGuard on a clip with neighboring measurements approved. The host owns the dialog. Dialogue retains its v9 form. Try HostBed for separate camera voting and background Volume controls. Neither the panel nor the control protocol grants consent.

**Color Grade Plugin** lives under **Clip → Color Grade Plugin…** on desktop. Select a single enabled
video clip on an unlocked visible track and park the playhead over it in a standard Rec. 709 sequence.
Import the bundled Grade or choose a `.craftplugin` such as Harbor. Review the identity and target.
**Enable for this clip** starts a private program-frame preview. Adjust strength and any author controls,
then Preview again. Apply adds a native Color Grading effect and stores its 17³ table in the project
in the same undo step. Identical tables share a library entry. The audio and original effects stay
intact. Moving the playhead or editing the project requires a fresh review. Cancel drops the proposal.

Enable **Compare SDR sample** and preview again to see the package's baked table on a pair of
256 × 64 reference ramps. Desktop builds with the optional `gpu-grade-sample` feature try the
GPU for this comparison. The panel reports **GPU** on success and **CPU** when the GPU is
unavailable or cannot complete the comparison. The program-frame grade uses FilmCraft's native
float renderer, and Apply uses the native color table.

**Optical Stack** uses the same **Clip → Color Grade Plugin…** dialog. Select an enabled
clip backed by an online local movie or a still of at most 64 MiB, then park the playhead inside it. Import an
API 1.27 or newer Grade package with spatial optics. Review the permission to read neighboring
pixels on this clip and choose **Enable for this clip**. FilmCraft previews the selected clip
in isolation. Turn off existing effects that read other frames or tracks before reviewing.
The source must fit within 4096 × 2304 pixels total, with at most 16384 pixels on either side.

The v15 adapter accepts API 1.35 gradient contours. **TraceLight** follows luminance. **Cutline** follows alpha and adds a halo. **NeonWeave** combines smoothing, isolated edges and two diffusion passes. Set three colors and direction in Studio. After enabling in the editor, adjust gain, threshold and softness. Choose a clip with transparency for Cutline. An opaque movie has no internal alpha edge. Scrub a reviewed frame and adjust Strength before applying. The original alpha footprint stays fixed.

The v14 clip adapter accepts API 1.34 Lens and Grain. Try **Glasshouse** for a curved CRT or **Darkroom** for diffusion and fixed grain. The grain repeats across frames. Key Strength to mix the whole look with the source. The lens samples the selected clip, keeps the original alpha and leaves the track below untouched.

The v12 clip adapter accepts API 1.32 diffusion. Try **Aureole** for a perceptual threshold in the clip's working primaries or **Firelight** for two linear passes. Scrub the approved trim, set Strength keys and review before Apply. The effect stores its numeric passes with the keys.

The v10 clip adapter also accepts API 1.30 soft glow and line screens. Try **Twilight** for a
warm glow with cool edges or **Monitor** for a glow followed by a 72-line screen. The line count
tracks the height of the clip buffer. A reduced preview averages unresolved bands.

The stack renders before Motion and compositing, on premultiplied linear pixels in the sequence's
Rec. 709 or Rec. 2020 working primaries. HDR PQ and HLG previews use the Program monitor's SDR
display conversion. Color table and Pulse packages still require standard Rec. 709.

Use **Review sequence frame** to scrub within the clip trim. Release the slider or select a
keyframe's **Frame** button to render that frame privately. The editor playhead stays put.
Set a constant **Strength**, or choose **Add Strength keyframe here** at up to 64 distinct
frames. Edit or remove individual keys in the list. Strength is 0–100%, interpolates linearly
in native effect time, and holds the nearest key outside the keyed span. Removing every key
restores the constant Strength. Frames that map to the same effect time cannot hold separate
keys. This can happen with Hold Filters enabled.

After changing the package controls or keys, choose **Preview review frame**. Apply requires a
successful preview of the current frame and settings. Apply saves the bound passes and every
Strength key in one native Optical Stack effect and opens **Effect Controls → Optical Stack**.
The native keyframe lane supports further edits and interpolation changes. One Undo removes the
adoption, including its keys. The saved project renders the embedded stack after reopening.

Timeline interchange, including OTIO, omits the clip's optical passes and their Strength keys.
The export report warns when the sequence or a nested sequence uses them. Save a native project
for an editable round trip. Render the clip first to carry the resulting pixels into another editor.
An OTIO clip cannot grant a package permission. To recreate the effect, import the reviewed package again.

Review shows a reduced-resolution clip over black in SDR. The isolated view excludes other tracks
and transitions. Fine detail can vary at full resolution. Program frame and sequence exports
report optical rendering errors with the affected clip. During playback FilmCraft logs optical
errors. Relink offline media before reviewing or exporting a clip with an enabled Optical Stack.

If the selected clip, playhead, project or media changes during review, reopen the dialog and
review again. Cancel discards the private review and pending keys. To use the same package on
another clip, import and enable it for that clip.

**Pulse** shares **Clip → Color Grade Plugin…**. Select an online movie or image sequence
with 3–360 complete frames at the sequence rate. Use a plain single-camera clip with no
speed change, hold, additional effect or transition. Keep the source at or below 16,777,216
pixels per frame and 2,200,000,000 across the selection. The playhead must be inside the clip.
Choose **Import bundled Pulse** or the Lantern package and allow measurements of this clip before
enabling. Recipes that use color, tone and shot inputs or adjacent measurements require separate
choices. Metering reads the clip at up to 192 pixels on the long side from original media. An image
sequence also reads its first file to open the source. Later previews reuse the 8 × 6 measurements
for this grant when rendering the selected clip at the requested frame. FilmCraft checks source
file sizes and modification times again before showing a cached result and inside Apply. If the
media changes during review, reopen the package on the new media.

Click or drag across the Pulse strip, or use the **Review sequence frame** slider. The cursor reads
the proposed setting and measured brightness for that sequence frame. The upper line shows measured
brightness in EV. The lower bars show the selected correction relative to its neutral setting.
Vertical lines mark inferred cuts, and the shaded span follows the selected shot. Choose
**Preview review frame** to render that frame privately. If you allowed the private filmstrip before
enabling, it shows original and proposed grades in time order for the review frame and its
immediate neighbors. With adjacent measurements also approved, set **Filmstrip frames each way**
to include up to four frames on either side. The grid stops at the selected trim and any
inferred cut, with at most nine 144-pixel frames per row. The package sees measurements only. The editor playhead stays where it was.
Apply inserts one Color Grading effect with editable controls, leaving other clips and audio alone.
A proposal with every channel at neutral cannot be applied. Cancel discards all measurements. Shot detection can
mistake rapid motion or intentional flashes for cuts.

Choose **Preview previous shot** or **Preview next shot** to render the first frame of a neighboring
shot. The largest-change button previews the frame farthest from the selected channel's neutral
setting in this shot. It uses the displayed curve. Preview again after changing the range to refresh
that curve. Unchanged frames can reuse their private images when every grading channel still
matches at that frame. **Stop preview and keep settings** interrupts the current render and
discards its result. Preview again to enable Apply, or cancel the dialog to end access.

**Dialogue** is available in desktop FilmCraft. In a 48 kHz editing sequence, select one normal-speed
multi-camera video clip without transitions. Show two synchronized cameras including the current
angle, each with a continuous picture and an embedded mono or stereo microphone feed.
Open **Clip → Multi-Camera → Dialogue…** (`multicam.dialogueDialog`) and choose **Import bundled Dialogue**
or **Import .craftplugin…**. Review the package ID, digest, version, and permission while the plug-in is
off. Allow each named microphone before choosing **Enable for this clip**. Dialogue compares the
microphones over their common range
(0.5 seconds to 10 minutes, at least the requested shot length). A package like Interview
can weight the two microphone levels and inhibit cuts at particular times. Only normalized
levels and elapsed fraction are available to its field. The minimum shot length and the
confirmation period still apply.

Packages can show extra controls before **Enable for this clip**. Package-defined section headings and tooltips appear here and in **Adjust detection…**. Crosstalk uses an RMS gap to keep the current shot while both microphones are similarly loud. Change the starting microphone weight to adjust its influence. Once analysis completes, choose **Adjust detection…** to change those controls, the switch margin, minimum shot or confirmation period. A unit of 1 in the timing fields is 100 ms. Confirmation must fit the minimum shot. The minimum shot must fit the measured overlap. Each proposed cut uses the nearest eligible frame boundary around the measured switch. A switch is omitted if neither neighboring boundary preserves the minimum for both shots, including the last shot.

**Recalculate and reset cameras** replaces all manual camera choices with a fresh proposal from the two cached energy measurements per 100 ms. **Keep existing shots** returns to the previous camera choices and discards the pending settings. The measurements are local to the enabled clip and discarded with the review.

Review the timecodes and choose a camera for each proposed shot. **Apply Camera Cuts** joins adjacent choices of
the same camera and edits only the picture in one undo step. Cancel or Escape discards the review.
The picture outside the overlap and the master audio stay as they were. Reimporting a package
invalidates prior consent. A changed selection, project revision (including Undo and Redo), or media
generation requires a fresh review.

Dialogue V9 accepts package panel controls in review and **Adjust detection**. Try MicCheck on a two-microphone clip. Choose **Hold overlap** for a conditional percentage field, use Strict, Normal or Loose, then adjust with the step buttons. **Follow level** hides the percentage and bypasses that gate in the calculation. The Mic floor still filters quiet windows. Radio options replace inline choices in the native form. A panel action edits a value only. Choose the microphone inputs yourself, then Enable or Recalculate as appropriate. Volume edits require their own consent.

For timeline notes, choose **Review microphone regions…**, including when Dialogue proposes no
camera switches. This uses the same retained 100 ms measurements and estimates quiet, activity
on one microphone, or overlap from microphone levels. The rows show the start and exclusive end
of each estimated region and its peak measured level. Change the quiet threshold, overlap level
difference or minimum region length, then choose **Preview Regions** to review the new settings.
Only complete analysis windows are included. The scan reuses the measured levels.

Use **Filter regions** to show either microphone, overlap, or quiet. Use **Include region** and
**Remove region** to choose the ranges you want. The selection count includes picks on other
pages and under other filters. Editing detection settings for regions or scanning again clears
the picks, so review the new ranges before applying.

**Add Region Markers** writes the picked ranges to the active sequence in one undo step. Existing
markers are preserved. A Dialogue marker with the same time range and name is skipped, and an
all-duplicate proposal creates no undo step. Camera picks, audio and clip timing stay intact.
**Back to Camera Shots** returns to the picture proposal. Preview and adoption require direct
interaction with the desktop dialog.

To lower a separate background clip during microphone activity, select it alongside the multicamera
picture before opening Dialogue. Turn off linked selection if clicking the picture also selects its
original audio. With the control protocol use `timeline.select` with `linked: false` and the two clip
IDs. Select exactly one online, enabled, normal-speed audio clip on an
unlocked and unmuted track. Its native Volume level must be active and static, and the clip needs
overlap with the complete microphone analysis windows. Review the track, clip and overlapping time
range while Dialogue is Off. Choose **Allow Volume keyframes** to give FilmCraft permission to propose
that single edit. The package keeps its existing microphone inputs and receives no access to the
destination clip's audio.

During microphone analysis, **Stop analysis and turn off** discards the pending result and ends
access. Import again to start with the permission switches off.

After analysis, choose **Review audio ducking…**, set the threshold and reduction, and choose
**Preview Volume keyframes**. Single-output packages use sustained activity on either microphone
and 200 ms fades. With an API 1.26 package such as Underscore, open **Adjust detection** to
set the microphone balance, reduction depth and fade times. The threshold and maximum reduction
remain under your control. The package sees only microphone measurements. FilmCraft uses the
overlap of the approved clips, keeps the first and last samples at the original level and
refuses curves over 2,048 keys. Retuning discards the previous curve.
The table lists sequence times, absolute Volume levels and sample positions relative to the
authorized overlap. Enter a signed **Shift (samples)** and **Level change (dB)**, then choose
**Adjust key** on an interior row to reshape its adjacent fades. Each click adds the offsets
to the current proposal. At 48 kHz, −480 moves the key 10 ms earlier. Keys cannot cross, and
levels stay between the original Volume and the reviewed reduction limit, down to −96 dB.
The first and last keys are fixed. **Preview Volume keyframes** regenerates the proposal and
discards manual edits. FilmCraft checks file metadata for the microphones and destination
before edits and adoption. It does not decode the destination for ducking.

Each key shows the two microphone levels in the order listed on the permission screen. These
are unweighted RMS readings in dBFS from the 100 ms analysis window containing the key. Moving a
key across a window boundary updates both readings from memory. The meters describe the inputs,
before package weighting. They do not play or measure the resulting mix.

For an extra point in a fade, enter **New key sample from overlap start** and **New key reduction
(dB)**. Choose **Insert Volume key** to open its page. A reduction of zero restores the clip's
original level there. Leave at least one sample on each side and stay between the two fixed
endpoints. **Remove key** joins the adjacent keys. Keep at least one reduced key. Both operations
edit only the proposal until you apply it.

**Apply Audio Ducking** adds only these keys to the selected audio clip as one undo
step. Changing settings requires a new preview. Cancel or Escape discards the proposal. A change
to the import, selection, media or project requires new consent. Choose Camera Cuts, Region Markers
or Audio Ducking for each review.

Essential Sound: `essentialSound.inspect`, `essentialSound.setType {type: dialogue|music|sfx|ambience}`,
`essentialSound.clearType`, `essentialSound.set {key, value}` or `{values: {key: value}}` (keys such as
`repair.noise.on`, `repair.noise.amount` (0–10), `repair.humHz`, `clarity.eqPreset`, `clarity.enhanceTone`,
`creative.reverbPreset`, `ducking.against`, `ducking.reduceDb`, `ducking.fadeS`, `pan.value`,
`volume.levelDb`, `mute`, section switches `<section>.enabled`), `essentialSound.applyPreset {preset, type?}`,
`essentialSound.savePreset {name}`, `essentialSound.deletePreset {name}`, `essentialSound.autoMatch {target?}`,
`essentialSound.generateDucking` (replaces the clip's Volume level keyframes; each clip's result has
`triggers`, `regions`, the new `keyframes` `{time, seconds, levelDb}`, and `replacedKeyframes`, always
present: the `{mediaTime, levelDb}` keyframes the clip had before and lost, empty when it had none. With
nothing to duck under, the clip is left with no keyframes); all take `clips` (default: the selected audio clips). UI ids:
`essentialSound.tab.<Browse|Edit>`, `essentialSound.type.<Dialogue|Music|SFX|Ambience>`,
`essentialSound.clearType`, `essentialSound.preset[.save|.delete|.name|.ok]`,
`essentialSound.section.<Name>[.toggle]`, a row per setting key (`essentialSound.repair.noise.on`,
`essentialSound.repair.noise.amount`, `essentialSound.repair.humHz.<i>`), `essentialSound.autoMatch`,
`essentialSound.ducking.against.<Type>`, `essentialSound.generateDucking`, `essentialSound.volume.on`,
`essentialSound.volume.levelDb`, `essentialSound.mute`, `essentialSound.browse.<Type>.<preset>`.

Project files, auto-save, crash recovery and preferences commands (`file.recover`, `prefs.set`, …) and their
automation ids are listed in [project-files.md](project-files.md). That file also lists the media
management commands and dialog ids: offline media and relinking (`media.findMissing`,
`media.relink`, `media.autoRelink`, `media.search`, `media.makeOffline`, `media.status`, `linkMedia.*`),
proxies (`media.createProxies`, `media.attachProxies`, `media.toggleProxies`, `proxies.*`), ingest
(`project.ingestSettings`) and the Project Manager (`file.projectManager`, `pm.*`).

**Moving clips**: `timeline.move {moves: [{clip, track, time}], insert?, linked?, captions?}` → `{moved: [clip ids]}`.
`time` is ticks or a time object at the sequence rate (`{"seconds": 2}`, `{"frame": 48}`, `{"timecode": "00:00:02:00"}`),
and an entry without a `clip`, `track` or `time` is refused by its index. With Linked Selection on (the default; `linked` overrides the toggle for one call) the linked
partners of a listed clip that are not listed themselves move by the same time offset and stay on
their own tracks, so picture and sound stay in sync. Like a listed clip, a partner overwrites
what is at its destination (or inserts, with `insert`). A partner on a locked track stays where it
is, and so does one whose position would not change (the listed clip only changed track). `moved`
lists every clip that moved, partners included. No clip is moved before the sequence
start: if one would be, all clips of the call land later by the same amount (their spacing is
kept). A `time` beyond the representable range is an "invalid parameters" error. The timeline
panel's drag passes `linked: false`, because it already lists exactly the clips it moves. With
`copy: true` (Option-drag in the timeline) the clips stay where they are and copies land at the
destinations instead (linked partners are copied too, unless `linked: false`); the result lists
the new clips as `copied`, they are selected, and copies of linked clips are linked to each other.
`captions: [caption id]` moves those captions by the same offset as the first listed clip, in the same undo
step (Track Select Forward / Backward drags use it so subtitles stay with the dialogue). If they cannot go
as far as the clips (they would overlap captions that stay, or one is on a locked track) the call fails and
nothing moves; it cannot be combined with `copy`, and the result lists them as `captions`.

**Trim mode** (`crates/engine/src/trim.rs`): `trim.selectEditPoint` / `trim.selectNearest` enter trim
mode (the Program monitor becomes the Trim Monitor, ids `trimMonitor.*`); `trim.monitor` returns what
it shows. With Linked Selection on, selecting an edge includes its unlocked linked partners, even
on untargeted tracks; `add: true` (Shift-click) toggles the group. Regular/ripple trims select the
corresponding In/Out edges. Rolls include only matching linked cuts at the same time, leaving split
audio cuts separate. Each linked group moves once and shares its tightest trim limit; turning
Linked Selection off allows individual edges to be selected and edited.
Dynamic trimming takes an explicit clock (seconds) so it is deterministic: `trim.shuttle
{direction, slow?, clock}` (J/L), `trim.tick {clock}`, `trim.shuttleStop {clock?}` (K, one undo step),
`trim.cancelDynamic` (Esc), `trim.playAround {clock, loop?}` (Space / Shift+K).

**Slip Monitor** (`crates/engine/src/slip.rs`, `crates/ui-egui/src/panels/slip_monitor.rs`): while the
Slip tool (Y) drags a clip, the Program monitor shows the slipped clip's new first and last frames
large, side by side, with the previous clip's last frame and the next clip's first frame half size
above their outer corners (ids `slipMonitor.previous`, `.in`, `.out`, `.next`, their `…Timecode`
labels, `slipMonitor.offsetTimecode` (`+00:00:05:20`) and `slipMonitor.offset` (`Slip: +25 frames`)). `timeline.slipPreview
{clip, delta|deltaFrames}` returns what `timeline.slip` with the same params would do without
editing anything: `previous` / `in` / `out` / `next` (null where no clip touches it; each with
`mediaTime`, `mediaFrame`, `sourceTimecode`; the frame and timecode are the media's own, a subclip's
those of the media its chain of subclips ends in), `shown` (the linked picture when the dragged clip is
sound), `delta` (the slip after clamping at the media's ends), `offsetFrames`, `atLimit` and `clips`
(each slipped clip's new `sourceIn` / `sourceOut`). Linked partners are clamped together, as
`timeline.slip` does them.

**Replace With Clip**: `clip.replaceFromSource`, `clip.replaceFromSourceMatchFrame` and
`clip.replaceFromBin {clips?, item?, keepSourceIn?}` swap the media of the clips and return
`{clips: [ids], item, short: [{clip, shortByFrames}]}`. `short` lists the replaced clips that now
run past the end of their media (the renderer holds the last frame there) with the number of
sequence frames that have no media, at most the clip's length; it is empty when the new media
covers every clip. The edit is the same either way. From Bin starts each clip at the new item's In point; with
`keepSourceIn: true` each clip keeps its own source In instead. A subclip that restricts trims has
no media outside its range, so there a kept In is moved to the subclip's first or last frame, and
the result's `sourceInClamped: [ids]` (present with `keepSourceIn`) names the clips it was moved for.

**Colour** (`crates/engine/src/color.rs`): `sequence.colorSettings {workingSpace: rec709|rec2100-pq|
rec2100-hlg, wideGamut, autoToneMap, hlgSdr?: ootf|bt2446}`, `clip.interpretFootage {items?, colorSpace?: auto|<id>, pixelAspect?: [num, den]|file}`,
`color.spaces`, `media.colorInfo {item}`; LUTs: `lut.import {path, name?}`, `lut.list`,
`lut.remove {id}`, `lut.export {lut, path, format?}`, `lumetri.setInputLut` / `lumetri.setLook
{clip?, lut: lib:<id>|builtin:<id>|"", path?}`, `lumetri.setSection {clip?, section, on?}`,
`lumetri.applyMatch {clip?, referenceTime|referenceFrame|referenceTimecode, faceDetection?}`,
`lumetri.exportCube {clip?, path, size?=33}` (the clip's Color Grading grade, an Apply Match result too,
sampled on a 2..65 lattice in the sequence's output encoding and written as a 3D `.cube`; the
result's `leftOut` names what a LUT cannot hold: vignette, sharpen, HSL Secondary denoise and blur,
and the clip's other effects; Rec. 709 sequences without wide gamut only; the Color Grading panel menu
entry `panel.menu.LumetriColor.exportCube` asks for the path). Without
params the menu entries open dialogs (ids `colorDialog.space.<id>`, `colorDialog.working.<id>`,
`colorDialog.wideGamut`, `colorDialog.autoToneMap`, `colorDialog.hlgSdr.<id>`, `colorDialog.ok|cancel`). Color Grading panel ids:
`lumetri.input_lut`, `lumetri.look_lut`, `lumetri.switch.<section>`, `lumetri.section.<section>`,
`lumetri.match.*`; HDR scopes: `scopes.hdrWaveform`. `file.exportMedia {sdr: true}` exports an HDR
sequence as tone-mapped SDR.

**Keyboard shortcuts** (`crates/engine/src/shortcuts.rs`): `shortcuts.list {query?, panel?}`,
`shortcuts.get`, `shortcuts.set {command, keys, panel?, add?, keepConflicts?}`, `shortcuts.clear`,
`shortcuts.undo` / `shortcuts.redo`, `shortcuts.conflicts {platform?}`, `shortcuts.forKey {key}`,
`shortcuts.resolve {keys, panel?}`, `shortcuts.presets`, `shortcuts.loadPreset` / `savePreset` /
`deletePreset {name}`, `shortcuts.export` / `import {path}`, `shortcuts.audit`. Keys use `Cmd` (⌘ /
Ctrl), `Ctrl` (macOS ⌃), `Alt`, `Shift`. Off macOS `Cmd` and `Ctrl` are one key, so a built-in `Ctrl`
shortcut in a saved or imported set gives way to another command's `Cmd` one there: `shortcuts.import`
answers with those it took out, `dropped: [{set, command, keys, panel, runs}]`. The dialog (Edit ▸
Keyboard Shortcuts…, ⌥⌘K) uses ids
`shortcuts.*` engine commands remain available. Set the shortcuts dialog through `ui.dialog.set` fields `search`, `command`, `pressed`, and `assign`.

## Agents in the open window

While agents may use FilmCraft (Settings › AI Integrations › Let AI agents use this window,
`integrations.connectAgents`; with the suite's `AI-MCP` flag the ArtCraft Launcher's switch
instead), the app runs a second server for them (`craft_automation::agents::AgentLink`), separate
from `--control`: loopback only, on Settings › AI Integrations › Control Port (0 picks a free one), with the token in `agent-token`
in the data folder (created owner-only) and the connection in `agent-connection.json` beside it.
It speaks the same methods and the same JSON lines without a `token` field: a connection first
authenticates once with the challenge handshake (`auth.challenge {clientNonce}` answered with
`{serverNonce, serverProof}`, then `auth {proof}`; HMAC-SHA256 proofs keyed by the token, as in
`craft_automation::security`), or with `auth {token}`. `filmcraft-cli mcp` finds it by itself
([agents.md](agents.md#agents-in-the-open-window)); `ui.inspect` reports it under `agents`
(`port`, `launchFlags`, `error`, `mcpFlag`, `allowed`).

## MCP
`filmcraft-cli mcp` serves MCP on stdio; the MCP client starts it, registered by the CLI's absolute
path (setup for both routes: [agents.md § Setting up an MCP client](agents.md#setting-up-an-mcp-client)).
Plain `mcp` drives the open window while agents may use FilmCraft (above); while they may but
FilmCraft is closed, When FilmCraft Is Closed (`--when-closed`) opens it, works headless or answers
an error; while they may not, it works headless; `--headless` (or `--demo` / `--project p.fcproj`) always runs an in-process session, not
confined to folders yet. `--bridge 127.0.0.1:9886` to an app started with `--control` still works
for now; it is deprecated. Tools: `command_list`, `command_run`,
`command_batch`, `doc_inspect`, `render_preview`, `project_inspect`, `sequence_inspect`, `media_import`,
`render_frame`, `ui_inspect`, `ui_elements`, `ui_click`, `ui_drag`, `ui_key`, `ui_type`, `ui_screenshot`,
`ui_control`; resources `filmcraft://document` and `filmcraft://commands`. `.mcp.json` registers both.
Annotations, argument checking, errors and export progress / cancellation:
[agents.md § Conventions](agents.md#conventions).

Time is in ticks (254 016 000 000 per second); commands also accept `seconds`, `frame` or `timecode`.
A `timecode` that sets a media file's own start (`clip.modifyTimecode`, `file.newOfflineFile`) is read
in that file's count: drop-frame when the clip counts drop-frame, and for a new offline file when the
label uses `;` at 29.97 or 59.94 fps. A field that overflows carries into the next one first, so
`01;00;00;30` is `01;00;01;00`.

## Parameter dialogs

From a menu, a shortcut or `ui.menu.invoke`, a command sent without parameters opens the dialog
that asks for them (Sequence Settings…, Add Tracks…, Audio Gain…, Interpret Footage…, Remix
Properties…, New Project…, New Sequence…, Color Management…, Find…, Media Properties…, Simplify Sequence…, Link
Media…, Make Offline…, Create Proxies…, Project Manager… and the other dialog commands).
`engine.execute` never does (#1540): an agent can neither see nor close a dialog. The engine command runs with the parameters given (so `sequence.addTracks {}`
adds its default one video track, `clip.audioGain {}` answers "need `db`"), and
`sequence.settings {}` answers `{"settings"}`, the active sequence's settings as `sequence.inspect`
reports them, instead of showing them. The same goes for the Clip Mismatch Warning (the clip goes into
the sequence as it is), and for the export settings dialogs and file pickers of commands sent without a
`path`: the engine command runs as given, which is an error for most of them, while `file.save` saves a
project that already has a path to that path, and `file.newProject` starts an unsaved "Untitled".
Confirmations (`file.revert`, `file.recover`, Close Project and Quit with unsaved changes) still ask, except
New Project's and Demo Project's: the [copy they keep](project-files.md#auto-save) of the unsaved changes, or
their refusal when no copy can be kept, stands in for the question.

## Panel docking commands

`ui.menu.invoke` and `engine.execute` route these frontend commands:

| Command | Parameters | Result |
| --- | --- | --- |
| `window.floatPanel` | `{panel?, rect?: [x,y,width,height]}` | Move an existing panel into a floating group. Omitted panel uses the focused panel; without a rect it floats inside the dock area, 24 points from its top-left corner, at the size a drag floats it at. |
| `window.dockPanel` | `{panel?, anchor?, zone?: "center"\|"left"\|"right"\|"top"\|"bottom", before?}` | Move into the anchor's tab group or a side split; `before` names an existing destination tab for precise ordering. Floating destinations accept tabs only. Without `anchor`, a side `zone` docks the panel along that edge of the whole workspace, at a quarter of its width or height. |
| `window.closePanel` | `{panel?}` | Close a docked or floating panel without closing its project documents. |

Invalid source/target identities and non-finite or out-of-range geometry return an error with
the layout unchanged. `ui.inspect.ui.dock.floating` reports floating windows and their
logical-point rectangles. `panel.drag.<Panel>` locates the drag bar of each panel's group;
`panel.float.<index>.move`, `.resize` (bottom-right corner) and `.resize.<Edge>` locate floating
geometry handles; `dock.gutter.<path>`
locates a split divider (`a`/`b` per split level), `dock.corner.<outer path>.<inner path>` the
four-way handle where two dividers meet, `panel.float.<index>.gutter.<path>` and
`panel.float.<index>.corner.<outer path>.<inner path>` the same inside a floating window;
`ui.docking` lists every docking gesture source. Named workspace saves include floating windows.

The panels use craft-ui's shared docking with its split-tree settings. Its control commands
(`window.panel.move`, `.float`, `.dock`, `.activate`, `.close`, `.closeGroup`, `.closeOthers`,
`.minimize`, `.layout`; see craft-libs `docs/ui-docking.md`) route here too; the three
commands above are FilmCraft's names for `window.panel.float`, `.dock` and `.close`.

`window.dockAction` accepts `{action}` using the shared docking action's JSON form. It
covers tab moves and ordering, split and floating geometry, activation, and closing.
For example, `{"action":{"ResizeSplit":{"path":[],"size":{"Ratio":0.3}}}}`
resizes the root split; path entries use `false` for the first child and `true` for
the second. `{"action":{"MoveFloating":{"panel":"Info","rect":[45,65,420,320]}}}`
repositions and resizes the floating group containing Info. Invalid actions leave the
layout unchanged. Pointer gestures dispatch through this same catalog command.

### Stored metadata field identity

Project metadata keys are case-sensitive: `Scene` and `scene` retain independent values.
`metadata.get` returns each row's display `name` and command `id`. Pass the `id` back to
`metadata.set`; a row named `Name` in the Metadata section is distinct from the clip name.

An explicit selector `metadata:<exact key>` addresses only `ProjectItem.metadata`, in
`metadata.set`, project columns/sorting, and Find/search-bin queries. For example,
`{"field":"metadata:Name","value":"Original camera name"}` never renames the clip.
Only one prefix is removed: a literal key `metadata:Name` is addressed with
`metadata:metadata:Name`. Spaces, Unicode and case in the remaining key are retained.
Explicit setters preserve an empty string as a present value; legacy unqualified setters
still remove an ordinary metadata field when given an empty value. Internal layout keys
are not offered as metadata fields.

`project.columns.list` returns selector `name` and presentation `label` for each available
column. Colliding stored headings show their exact selector, such as `metadata:Name`, so a literal heading named `Name (metadata)` is also distinguishable. Built-in column names
and existing ordinary custom headings stay valid; built-in command aliases remain
case-insensitive, while metadata lookup never falls back to a different case variant.
The metadata map and project file format are unchanged. Older preferences that used the
new reserved `metadata:` prefix as a literal heading must select that field again using
its qualified selector; no original metadata value is rewritten.

### Pulse color tracks

Import **Daybreak.craftplugin** to move from cool to warm over an adjustable interval,
or **Footlights.craftplugin** for a correction driven by each frame’s brightness. Check the
permission for color and tone, then enable for this clip. Use the channel buttons to
inspect Exposure, Temperature, Tint, Saturation, Contrast, Highlights and Shadows.
The center line represents the neutral value, 100% for saturation and zero elsewhere.
Scrub the strip or use **Review sequence frame** to read the exact setting. Changing the displayed
track or review frame keeps the proposal. Changing a plugin control requires a new preview.
Apply stores varying tracks as native keys and constant tracks as single controls. One Undo removes
the effect.

In **Exposure range and smoothing**, scrub to a frame and choose **Start here** or **End here**.
Both endpoints are included. You can also set them with the frame sliders. Exposure returns to
zero outside the range. The other six tracks retain their package settings. Smoothing averages
exposure with triangular weights up to 12 frames either side, stopping at detected cuts and
range edges. Fades ramp from zero at both endpoints over up to 60 frames. Overlapping fades
reduce the peak. Set both sliders to zero for the unfiltered correction. Choose **Preview review
frame** again before applying. Cancel leaves the sequence unchanged.

To preserve an intentional flash, choose **Mark single frame** at the flash and turn on **Protect
marked frames from exposure correction**. Use **Mark current shot** to protect a whole shot instead.
Protection sets exposure correction to zero inside the marked interval. Fades run outward from
its edges and smoothing excludes the protected frames. Other grading channels still apply.
**Reset range and fades** restores normal correction over the full clip.

With **Allow a private before-and-after filmstrip**, each available adjacent thumbnail also shows
the absolute RGB difference between its proposed image and the proposed review frame, amplified
four times. Motion and exposure changes can both appear here. FilmCraft uses the same reduced frames inside one shot. The package never receives these images.

### Named plugin variations

With Panel enabled, use **Adjust detection… → Use** beside a variation. Check the new values before **Recalculate and reset cameras**. Recalculation replaces manual choices using the existing microphone measurements. **Keep existing shots** discards the proposed changes. In the grade dialog, Duet's **Variations** change the package controls as a group. Preview again before Apply.

### Color and shot measurements in Pulse

Select a normal-speed Rec.709 clip of 3–360 whole frames under the playhead. Open **Clip → Color Grade Plugin…** and choose **Cast**, **Rangefinder** or **Refrain**. Review the measurement permission and enable for this clip. Scrub the strip to inspect mean linear RGB, shares of dark and bright cells, tonal range and position within the shot. Changing the mix reuses the same readings for this grant. Check frames on both sides of a cut before applying. Cancel discards the proposal. Apply adds a single editable Color Grading effect in one undo step.

Packages that request previous and next frame signals also require **Allow previous and next frame
measurements** before **Enable for this clip**. The permission covers only this selected clip’s trimmed
range. Pulse uses adjacent readings within the same detected shot. The **Adjacent frame measurements**
section shows the available neighbors for the review frame and identifies unavailable neighbors at
cuts and trim edges.

Under **Exposure range and smoothing**, **Median radius** needs adjacent measurement
permission. At zero it leaves the proposed values alone. At 1–12 it takes the median of the
original exposure corrections up to that many frames on each side, averaging the center
pair for even windows. This runs before triangular smoothing and fades. It respects shot
and active range boundaries and leaves protected frames neutral. A single flash can vanish
from the curve, so inspect the graph before applying. Only the resulting native grading
keys persist after closing the review.
The kit computes the statistics during the same pass over the scaled picture and reuses the selected clip’s readings for neighbors. No audio, full frames or media handles enter the program.

### Authored microphone ranges

Minutes uses optional recipe API 1.23 Regions defaults. Its reviewed floor, overlap difference and minimum duration seed the first region scan. **Preview Regions** scans with the values currently in the form. The artist opens **Review microphone regions…**, picks ranges, and confirms **Add Region Markers**.

### Compare an optical proposal on the GPU

In a desktop build with `gpu-grade-sample`, enable the optical clip, turn on **Compare GPU with CPU on this preview** and preview the review frame. The comparison applies to the proposed pass chain inside the clip render. It reports bitwise agreement before Strength, or the number of different pixels and the peak linear error. CPU output wins on any difference. Reduced previews share the CPU’s filtered CRT grid. Work limits and an unavailable device also keep CPU. This diagnostic does not change Strength keys, playback or export.
