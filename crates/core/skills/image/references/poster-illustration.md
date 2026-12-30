# Poster & Illustration Patterns
Reusable prompt templates for posters, art prints, campaign collages, and graphic illustrations. Each pattern uses `{variables}` for customization.
## Lavender Smartphone Hero Ad
Use for tech product launch visuals — clean, color-dominant hero shots where a smartphone (or similar device) floats against a monochromatic gradient with soft 3D accent elements.
```
Scene: smooth gradient background from {color_light} to {color_dark}, no hard edges, studio void environment
Subject: {device_name} floating at slight {tilt_angle}-degree angle, screen facing camera showing {screen_content}, centered vertically but offset {horizontal_position} horizontally
Important Details: device renders with physically accurate {device_finish} — visible edge chamfer catching a thin highlight line, screen content crisp and legible at this scale, {accent_element_count} soft 3D shapes floating nearby (matte {accent_shape_color} {accent_shapes} — frosted glass or soft plastic appearance, each {accent_size}), shapes are out of focus at varying depths creating a layered composition, soft omnidirectional lighting with a subtle key from upper-left, gentle device shadow projected onto the gradient ({shadow_softness}), overall color palette stays within the {color_family} family — no complementary or clashing tones
Constraints: screen content must be sharp and readable, floating shapes must not obscure the device screen, no reflections of a studio environment on screen, gradient is smooth — no banding, device proportions must match a real smartphone (no stretched or squished body)
```
**Key levers:** `{device_name}`, `{color_light}` / `{color_dark}` (lavender #E6D5F5 to #7B4FA0, mint #D0F0E0 to #1B7A5A, coral #FFDDD2 to #C44536), `{device_finish}` (matte aluminum, polished titanium, frosted glass back), `{screen_content}` (a clean home screen with app icons, a camera app showing a landscape, a gradient wallpaper), `{accent_shapes}` (spheres, rounded pills, soft cubes, torus rings), `{accent_shape_color}` — same family as background but slightly lighter or more saturated, `{accent_size}` (golf-ball to grapefruit), `{color_family}` (lavender-purple, sage-green, warm terracotta), `{tilt_angle}` (5-15), `{horizontal_position}` (left third, center, right third)
## Torn-Paper Evidence Collage Poster
Use for launches, announcements, gig and exhibition posters, founder or team features — anything that should read as a physical artifact pinned to a board rather than a designed page. The paper layers are the structure, not a decorative frame.
```
Scene: layered torn-paper collage poster about {theme} — overlapping ripped sheets built up in physical layers: newsprint fragments, cream paper slabs with visible fiber at the tears, one torn black field, archive scraps relevant to {theme}, each layer casting a small hard drop shadow
Subject: {subject} as a cut-out breaking through the paper layers — the silhouette is scissor-cut, edges slightly ragged, the figure sits between sheets rather than inside a rectangular photo window
Important Details: {accent_color} tape strips holding layers down at crooked angles, date stamps and ID labels pressed into the paper, barcode strip, safety pin through one corner, halftone dots and photocopy grain across the printed fragments, ink splashes and scuffs, handwriting in the margins
Constraints: torn paper must dominate structurally — not a thin decorative border around clean cards, subject must not sit in a clean rectangular frame, no invented logos, no watermark, keep the overall poster mid-bright and tactile rather than dark and severe
```
**Key levers:** `{theme}` (product launch, exhibition opening, tour date, milestone, team portrait), `{subject}` (person, group, product, vehicle, landmark — or "no figure, object only"), `{accent_color}` (editorial red #D62828, electric lime #B6D900, cyan #00A7E1, hot pink #FF2E88 — pick one, plus black ink), `{use_case}` (campaign poster, cover art, collectible print)
## Style DNA + Reject Checklist
Reusable working method for any strong visual style.
Before generating, fix the **Style DNA** in four lines:
- **Core look** — the one sentence that says what the piece must feel like as an object ("collectible evidence pinned to a board", not "a modern collage poster").
- **Material language** — the specific physical ingredients, listed densely. Whatever carries the style: torn edges and tape, or risograph misregistration, or letterpress bite, or airbrush gradients.
- **Structural rule** — what the material is allowed to do. Usually the line between a real style and a costume version of it: "paper layers are the composition" vs "paper is a border effect".
- **Color direction** — a default plus one or two named alternatives, each tied to a mood the user might ask for.
After generating, run the **Reject Checklist**. Reject and re-prompt naming the specific failure — do not accept and patch. Generic entries that apply to almost any style:
- The style has been reduced to a decorative border around an otherwise clean layout.
- The result looks like a generic template for the format (event flyer, certificate, dashboard, presentation page).
- The subject sits in a clean rectangular frame when the style calls for it to be embedded.
- The hero text or key data is hidden in unreadable microtext.
- The model invented facts — logos, sponsor marks, dates, statistics, quotes, provenance — that the brief did not contain.
- A supplied person became a different person.
- The mood drifted from the brief (usually darker and more severe than requested, because contrast reads as quality to the model).
- The texture is applied as a flat overlay filter instead of belonging to the materials.
Write the style-specific entries alongside these — they are the ones that actually catch failures. One line per way this particular style is usually faked.
