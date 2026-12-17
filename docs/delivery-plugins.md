# Review MP4 delivery settings

On desktop, open a sequence and choose **File → Export → Delivery Settings…**.
Use **Choose delivery package…** for one local `.craftplugin` or **Browse local plug-ins…**
for a folder. Check the package identity, digest and request before choosing
**Allow once and preview**. FilmCraft opens the native video encoder for the
requested dimensions, source frame rate and signal, then releases it without
rendering frames or opening an output. Cancel leaves Export unchanged.

The preview reports the actual encoder policy and the zero-based frame interval.
The final frame number shown is excluded. **Apply settings** checks the plan
again and replaces the current Media File settings and range with a Custom
configuration. Both trim and work area become fixed custom boundaries.
The package label never becomes a filename. The file name and location fields
stay unchanged. Check the destination and MP4 extension in Export before
choosing **Send to Queue** or **Export**. Adoption creates no job or queue
entry and cannot write or overwrite a file.

To reverse the latest adoption in this window, reopen **Delivery Settings…**,
choose **Review previous settings…** and then **Apply settings**. This single
restore is available while the project, sequence, selection and applied settings
still match. It leaves subsequent destination choices alone. It does not change
project history or any previously queued copy.

## Supported plans

- MP4 at source rate with FilmCraft defaults, including progressive square pixels,
  scale to fit, one-pass VBR at 20,000 kb/s and AAC audio. Export effects, caption
  burning and sidecars are off. Review other options again after applying.
- Rec. 709 H.264 uses software or Auto. Prefer hardware resolves to software
  when the probe falls back. Auto may also fall back at render time, so a
  hardware requirement is refused for H.264.
- HEVC needs hardware. Rec. 2100 PQ and HLG require matching native HDR output
  and hardware HEVC Main 10. The package cannot force tone mapping. Encoder
  availability is checked at preview and application, never reserved.
- Use even dimensions from 64 through 4096, at most 4096 × 2160 pixels in
  total. Choose 1 through 108,000 complete frames inside the sequence and
  within the Export panel’s first 24 hours. Missing or fractional work areas,
  partial final frames and boundaries that fail to round-trip through Custom
  seconds are refused. FilmCraft does not clamp the request.
