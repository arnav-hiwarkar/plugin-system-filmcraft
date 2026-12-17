# Fill a template on the desktop

1. Place **Callout – Tag** from the graphics templates, or use an existing independent template graphic. Select just that clip and park the playhead inside it on an unlocked, visible video track.
2. Open **Clip → Fill Template…** and choose a local `.craftplugin` card. Check its ID, version, digest and destination clip. For Guest Card, map Guest name to **Text** (`text`, layer 2) and Show badge to **Show Dot** (`show_dot`, layer 3). A different card can use the same two roles with its own labels and limits.
3. Choose **Enable for this graphic**. Start with the clip’s current values or choose **Use package defaults**. Enter a single line within the displayed UTF-8 byte limit. **Preview graphic** renders a private copy at the playhead with native pins, wrapping and responsive timing, before clip effects and compositing. Inspect placement and clipping. Preview again after any change.
4. **Apply** records one native edit. Undo restores both properties. Save and reopen without the package. Cancel or choose another package to discard the review.

The template must publish unanimated text on a visible text layer without character overrides and an enabled checkbox on another layer. Shared source graphics, ambiguous bindings, missing fonts or glyphs and overflowing paragraph boxes are refused. After changing the project, selection or frame, reopen the review. The card receives no project data. No template installation, font installation, automatic refresh or headless consent is involved.
