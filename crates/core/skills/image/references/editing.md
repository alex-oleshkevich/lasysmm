# Image Editing
**one edit per iteration** — never try to change everything at once. When making multiple variants, branch **1–2 hops from your approved master** instead of chaining 7–8 sequential edits (long chains soften detail).
## Object Removal
```text
Remove [OBJECT] from this image.
Fill with [LOGICAL REPLACEMENT] matching surroundings.
Keep [PRESERVED ELEMENTS] exactly the same. Change nothing else.
```

Examples:
- `"Remove tourists, fill with cobblestones. Keep the facades, shadows, and lighting identical. Change nothing else."`
- `"Remove car, extend street naturally. Keep the buildings, trees, and afternoon light identical. Change nothing else."`
## Object Addition
```text
Add [OBJECT] to this image.
Position: [LOCATION]
Style: matching existing lighting and contact shadows
Scale: [RELATIVE SIZE]
Keep [PRESERVED ELEMENTS] unchanged. Change nothing else.
```

## Lighting Control
```text
Change lighting to [NEW LIGHTING].
Keep subject, geometry, and composition identical. Change nothing else.
```

Vocabulary:
- Golden hour / sunset / warm backlight
- Overcast / soft / diffused
- Night / dramatic / single practical source
- Rim lighting / silhouette

## Seasonal / Weather
```text
Turn scene into [SEASON/WEATHER].
Keep architecture and camera angle identical.
Adjust: [snow / leaves / reflections / wet pavement / sky].
Change nothing else.
```
## Colorization
**Photo:**
```text
Colorize this B&W photograph.
Era-appropriate colors for [DECADE].
Skin tones: natural, realistic, subtle film grain.
Preserve original composition, faces, and lighting contrast.
```
## Restoration
```text
Restore this damaged photograph.
Fix: [tears / scratches / fading / stains]
Enhance: sharpness, tonal contrast
Preserve: original likeness, clothing details, and natural film grain.
```
## Physics-Aware Material Edits
```text
Fill this glass with [LIQUID].
Add: realistic refraction, meniscus, and light condensation.
Match: existing lighting and reflections. Keep everything else unchanged.
```
```text
Add [MATERIAL] texture to [SURFACE].
Properties: [matte / glossy / satin], [rough / smooth].
Keep geometry, shadows, and surrounding scene identical.
```
## Conversational Refinement
After an initial edit, make single small nudges:
- `"Make the lighting slightly warmer. Change nothing else."`
- `"Increase contrast in the shadows only. Keep framing and colors unchanged."`
- `"Soften background bokeh slightly while keeping the subject razor-sharp."`
