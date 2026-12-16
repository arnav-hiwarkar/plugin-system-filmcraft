# FilmCraft export

The export pipeline renders sequence frames, encodes them and writes the selected container.
See [architecture](../../docs/architecture.md) for formats, settings, presets and queue behavior.

## MP4 upload compatibility (#3459)

MP4 video exports finalize with the existing ISO BMFF muxer's fast-start layout: `ftyp`, then
`moov` metadata before `mdat` media data. This lets progressive players and upload services read
the track metadata before downloading the media. The choice follows the container, so it applies
to H.264, HEVC and AV1 MP4 exports with software or hardware encoders. QuickTime MOV and
audio-only export layouts are unchanged.

The muxer shifts media in place with a bounded copy buffer and updates sample offsets; it does
not load the entire disk export into memory. Disk outputs therefore need read and write access.
Callers supplying `ExportSettings::output_file` for MP4 video must reserve a readable, writable
file. Buffered writes are flushed before reads through that same handle. In-memory download
sinks use their existing seekable byte buffer. Read, write and seek failures propagate as export
errors.

## Threads

`export` renders on the rayon pool it is called in, so the determinism tests can run it on pools
of any size and get the same file. Background jobs (exports, the export queue, Render Previews and
proxies) call it through `on_own_threads`, which runs them on the background pool: one thread per
core, shared by every background job, so an export and Render Previews at once split the cores
rather than each taking them all. A job capped below the cores (`max_threads`) gets a pool of
that many threads of its own. From a plain thread they would otherwise render on the global pool,
where the monitors render their frames, and those frames would queue behind the export's work
for as long as it ran.

## Animated GIF transparency

Animated GIF supports the existing `ExportSettings::alpha` option (#3396). In Export mode,
choose Animated GIF and enable Video ▸ Include Alpha Channel. Engine and MCP exports use
`file.exportMedia` with `"format": "gif", "alpha": true`; queue entries and presets use the
same settings. The default remains off, flattening the picture over black.

GIF has binary transparency, not partial alpha. After rendering and scaling, RGBA8 alpha
0–127 becomes transparent and 128–255 becomes opaque. Visible pixels retain their straight
RGB color before palette quantization; transparent pixels share a cleared color. This avoids
darkening partially transparent edges, but cannot preserve smooth translucent edges or shadows.
The UI displays the threshold alongside the checkbox.

The existing `image` GIF encoder writes the animation; no codec implementation is added.
Format reference: [GIF89a, 31 July 1990, §23 Graphic Control Extension](https://www.w3.org/Graphics/GIF/spec-gif89a.txt).

`settings_tests::gif_alpha_threshold_and_disposal_roundtrip` exports synthetic moving stripes
with alpha 0, 127, 128 and 255, followed by an empty frame. Decoding verifies transparency,
color, frame timing and removal of previous-frame pixels, with alpha both enabled and disabled.
When FFmpeg is installed, its independent decode must agree on every pixel's alpha and opaque color.
`settings_tests::gif_palette_quantization_preserves_isolated_transparency_and_dark_pixels`
checks two frames with more than 256 distinct post-conversion RGBA colors, forcing palette
reduction. A single transparent pixel moves between frames, surrounded by opaque black and
near-black pixels. Decoded alpha must match exactly; opaque RGB channels allow at most 16/255
quantization error. This test uses the Rust decoder and needs no FFmpeg installation.

Run the GIF export tests with `cargo test -p filmcraft-export --lib gif_ -- --nocapture`.
Run all export unit tests with `cargo test -p filmcraft-export --lib`.

`filmcraft-ui-egui`'s `export_ui::gif_export_exposes_binary_alpha_option` uses the control
channel to select GIF, toggle alpha and inspect the explanatory label. Set
`FILMCRAFT_UI_SNAPSHOT_DIR` to render its Export-mode screenshot.

## Which encoder wrote the file (#3952, #4339)

The export result says which encoder wrote the stream, and why a hardware encoder did not.
Two fields, both absent from the JSON when they are empty:

```json
"encoder":    "NVENC"            // the encoder that ran: "NVENC", "VideoToolbox", or "software"
"encoder_id": "nvenc"            // stable identifier
```

and when a hardware encoder declined and the software one ran instead:

```json
"encoder":    "software"
"encoder_id": "software"
"warnings":   ["hardware encoding declined (NVENC: two-pass VBR); the software H.264 encoder ran"]
```

`encoder` is for people: it is `VideoEncoder::hardware`'s name, or `software` when the encoder
reports none, and it may be reworded. `encoder_id` is for programs, and its vocabulary is
fixed: `software`, `nvenc`, `videotoolbox`, `media_foundation`. `VideoEncoder::id` supplies it and
defaults to `software`, so an encoder that overrides `hardware` must override `id` too, or its
hardware export would report the identifier of a software one. The Media Foundation encoder is not in
this tree; it lives on #2488's branch.

A hardware encoder that declines is not an error for a format the software encoder can also write:
the software encoder runs instead, and the reason is a warning. H.265 is the exception - there is no
software H.265 encoder - so an H.265 decline fails the export with the factory's own message. The
warnings belong to the export that produced them, and a later decline replaces an earlier one, so the
reason a report carries belongs to the hardware attempt that was most recently refused. No warning is
written when nothing was declined, including when Hardware encoding is **Off**, where nothing was
asked - but H.264 with Hardware encoding **Auto** on a machine with no hardware encoder does warn,
because something was asked for and not found.

An image sequence writes stills, and so does every report that is not an export (masks, narration,
previews, proxies, scene detection): they name no encoder and leave the encoder fields out.

`encoder_name_tests` covers the part main does not: that `VideoEncoder::id` defaults to `software`,
that an empty `Report` serialises without the fields, and that `note_hw_encode_declined_by` / `take_hw_encode_decline` belong to one export and
that a later decline replaces an earlier one.


## Optional software AV1 export

Install SvtAv1EncApp in a location supported by craft-encode and start FilmCraft
or its CLI with `CRAFT_SVT_AV1=1`. Without both, only platform AV1 encoders can
enable AV1 export. The export panel and CLI preset list share the same probe.
Platform encoders retain priority. The software encoder reports `svt_av1` in
`encoder_id`.

The default SVT preset is 9. Launch with `CRAFT_SVT_PRESET=8` to retain screen-content
tools for text or graphics. The default keyframe interval is two seconds.

Choose AV1 and MP4. For example, with an active sequence, use
`export out.mp4 --format av1 --settings '{"bitrateMode":"crf","crf":32}'`.
Software accepts one-pass VBR (target up to 100 Mbps, no maximum) or integer
CRF 1–63. MKV, CBR, constant QP and hardware rate controls require a capable
platform encoder. Two-pass AV1 is unsupported.

Software encodes progressive square-pixel 4:2:0 at 8 bits for SDR or 10 bits
for PQ and HLG. Choose SDR to tone-map HDR. Use even dimensions from 64×64
through 8192×4320, up to 240 fps and a keyframe distance of 1–10000 frames.

### Selecting an encoder

In Export → Video, select AV1 and choose Encoder. Auto keeps native hardware
first and may use enabled software if the driver declines. CRF goes directly
to software. Hardware and Software (MP4) require that encoder and never
substitute the other. The native AV1 factory currently targets Windows NVENC.
The optional software host currently supports macOS and Linux. These backends
do not currently overlap on a shipping platform.

The CLI option `--av1-encoder auto|hardware|software` selects AV1 even for
an .mp4 name that would otherwise imply H.264. The corresponding command and
preset key is `av1Encoder`. Explicit options override nested settings, which
override the preset. If a preset supplies a hardware bitrate ceiling, clear
it explicitly for software with `--settings '{"maxBitrateKbps":null}'`.
Use `--bitrate-kbps` for one-pass VBR or `--crf` for constant quality.
`--hardware-encoding auto|off` controls H.264. GPU compositing is independent.
With a bridge, set the opt-in on the desktop process. Neither settings nor
commands can supply an executable path.
Cancelling the job also stops SVT when it is blocked accepting a frame or
finishing the stream. Each write and the final flush have a 60-second limit.
Rendering time between writes is excluded.

### Verification from the FilmCraft root

Use a fresh output directory and an existing CLI build. These commands cover
native H.264, direct AV1, queued AV1 and a strict hardware request.

```sh
out=$(mktemp -d)
target/debug/filmcraft-cli --demo export "$out/native.mp4" --hardware-encoding auto --start 0 --end 1 --no-audio
CRAFT_SVT_AV1=1 target/debug/filmcraft-cli --demo export "$out/direct.mp4" --av1-encoder software --bitrate-kbps 8000 --start 0 --end 1 --no-audio
CRAFT_SVT_AV1=1 target/debug/filmcraft-cli --demo export "$out/queue.mp4" --av1-encoder auto --crf 32 --queue --start 0 --end 1 --no-audio
ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=codec_name,pix_fmt,nb_read_frames,color_transfer "$out/direct.mp4"
CRAFT_SVT_AV1=1 target/debug/filmcraft-cli --demo export "$out/hardware.mp4" --av1-encoder hardware --start 0 --end 1 --no-audio
```

Check both software reports for `encoder_id` equal to `svt_av1`, and compare
the decoded frame count with the reported count. The last command should
fail on a Mac even when software is available. Repeat the direct command with
`--project` and an HDR project in place of `--demo` to check 10-bit output
and the sequence's PQ or HLG transfer. The HDR conversion writes little-endian
samples directly to reusable planes.

```sh
cargo nextest run -p filmcraft-cli -p filmcraft-engine -p filmcraft-ui-egui -E 'test(av1_)'
cargo nextest run -p filmcraft-export -E 'test(av1_) | test(svt::) | test(hdr_tests::) | test(job::tests::)'
CRAFT_SVT_AV1=1 cargo nextest run -p filmcraft-export -E 'test(av1_is_an_mp4_format_that_needs_a_registered_encoder)'
```

### Mac hardware sessions

Choose H.264 with Hardware Encoding set to Auto, or choose HEVC. FilmCraft and EffectCraft use the same in-process VideoToolbox encoder for compatible 8-bit Rec. 709 pictures. FilmCraft tries RGB input first and falls back to planar conversion if the session cannot take the first RGB frame. H.264 can also fall back to the built-in software encoder. HEVC requires a compatible registered encoder. The app reports which encoder actually ran. GPU compositing is a separate choice, and an effect may still need the CPU.

For AV1 on this Mac use the separately enabled SVT-AV1 software path. VideoToolbox H.264 and HEVC require no helper or plugin permission. A plugin cannot launch an encoder.

### HDR hardware selection

On a Rec. 2100 PQ or HLG timeline, HEVC and AV1 exports require a 10-bit encoder.
Use **Tone-map to SDR (Rec. 709)**, CLI `--sdr` or `"sdr":true` to tone-map. On Apple silicon choose H.265 to request
VideoToolbox Main 10. On Windows, HEVC chooses the device using the requested
bit depth and can retry AMD after NVIDIA session setup fails. No switch is
allowed after the first frame. Experimental AMD AV1 accepts SDR only.
