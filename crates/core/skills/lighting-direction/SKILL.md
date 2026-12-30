# Lighting direction for generated media
Use lighting as story structure, not decoration. State what the audience should understand from the light, then specify the visible lighting behavior that an image or video model can render: source motivation, direction, quality, color, contrast, exposure, falloff, catchlights, separation, practicals, and continuity.
## First decision: what should the light do?
Before writing a prompt, answer five questions:
- **Narrative motivation**: What real or implied source explains the light: window, sun, skylight, street sign, laptop, vanity mirror, car headlights, softbox, studio cyc, product light tent, neon practical?
- **Emotional contrast**: Should shadows feel open, friendly, premium, clinical, suspenseful, nocturnal, nostalgic, harsh, sweaty, or sculptural?
- **Subject hierarchy**: What must be brightest, sharpest, or separated from the background? What can fall into shadow?
- **Surface behavior**: Are the important surfaces skin, hair, glass, chrome, matte packaging, fabric, liquid, screen UI, jewelry, food, or architecture?
- **Continuity requirement**: Is this a one-off still, a multi-shot scene, a talking avatar, or a product/ad sequence that must preserve the same lighting geometry?
### Motivated and practical light
- Name the visible or implied source: "late afternoon window camera-left," "warm bedside lamp in frame," "overhead fluorescent office panels," "cool laptop glow under face."
- Make every non-obvious source plausible. If the face is lit by a lamp on the right, do not ask for a left-side shadow unless there is a second source.
- Use practicals as exposure anchors, not only props: "lamp shade glows but does not clip; warm practical motivates a soft key on the actor's near cheek."
### Key, fill, back/rim, background, and accents
Use role names only when they clarify visible behavior:
- **Key**: main modeling source; specify side, height, softness, and color.
- **Fill**: shadow control; specify whether it is soft, near-lens, bounced, negative fill, or absent.
- **Back/rim/kicker/hair**: edge separation; specify side and whether it should be subtle or graphic.
- **Background light**: controls depth behind the subject; specify gradient, pools, texture, silhouettes, or practical glows.
- **Catchlight/eye light**: small reflection in eyes; useful for portraits, avatars, beauty, and interviews.
Avoid asking for "three-point lighting" by itself. Instead describe the visible result: "soft key from camera-left at 45 degrees, weak fill near camera, narrow warm rim on hair, background two stops darker."
### Hard and soft light
Use these promptable cues:
- **Hard light**: sharp shadow edges, defined nose shadow, crisp venetian-blind stripes, sun slash, noir texture, strong speculars, visible cut pattern.
- **Soft light**: broad source, wraparound skin, gradual shadow transfer, cloudy-day softness, diffused window, book light, softbox, bounce, silk.
- **Controlled soft light**: add "flagged spill," "negative fill on shadow side," "egg-crate/grid-like control," or "background remains darker despite soft key."
If generated portraits look flat, do not merely ask for "cinematic." Add a directional key, reduced fill, negative fill, or a darker background plane.
For generative prompts, Kelvin numbers are useful but not sufficient. Pair numbers with perceived color and motivation:
- Warm tungsten/practical: "warm 3000-3200K lamp glow," "amber practicals," "candlelike warmth."
- Neutral studio/daylight: "clean 5000-5600K daylight-balanced key," "neutral white product light."
- Cool shade/moon/monitor: "cool blue skylight," "cyan phone glow," "cold office fluorescents."
- Mixed color: "warm practical key plus cool moonlit window rim" or "cool overhead office ambience with a warm desk lamp accent."
When asking for accurate product, food, makeup, or skin color, include "neutral white balance, high color fidelity, no colored cast on the product/skin unless specified." For mood pieces, allow color bias but protect brand-critical colors.
For AI generation, express ratios as stops or plain-language shadow density:
- Low contrast / high key: "1:1 to 2:1 key-fill feel, open shadows, bright background, cheerful commercial exposure."
- Moderate cinematic: "key side at normal exposure, fill side one to two stops under, background slightly darker."
- Dramatic low key: "fill side three stops under, deep blacks but readable eyes, small rim separates silhouette."
- Silhouette: "subject mostly black against bright window, minimal facial detail, clear outline."
Avoid "underexposed face" unless the story requires it. Prefer "face at key exposure with darker environment" or "skin one stop under with catchlights preserved."
## Common production setups
### Interview / expert talking head
Goal: trustworthy face, readable eyes, dimensional background, stable continuity.
- Key: soft three-quarter key, usually slightly above eye level.
- Fill: soft near-camera fill or bounce; reduce for drama.
- Separation: small hair/rim if background tone is close to hair/clothing.
- Background: practicals or soft pools, darker than face unless intentionally high-key.
- QA: skin not waxy, eyes not dead, background not brighter than speaker unless motivated, no shifting light direction across cuts.
Prompt cues:
```text
calm premium interview lighting, large soft key from camera-left slightly above eye level, gentle shadow on camera-right cheek, weak near-lens fill, subtle hair light separating dark blazer from charcoal background, warm defocused practical lamp behind subject, face at natural exposure, clean catchlights, no flat webcam lighting, no blown forehead.
```
### Beauty, skincare, cosmetics, avatar close-up
Goal: flattering shape without erasing facial structure or product truth.
- Key: large soft frontal or three-quarter source; clamshell/butterfly works for glamour.
- Fill: reflector or lower soft fill to keep shadows delicate.
- Rim/accent: controlled edge light on hair/jawline if needed.
- Color: neutral or gently warm; protect makeup and skin tone.
- QA: pores may be softened but not plastic; eyes need catchlights; avoid hard nose shadows unless editorial.
### Product / ecommerce
Goal: shape, material, color, and edge readability.
- Matte product: soft broad key plus subtle shadow to show form.
- Glossy product: control what the product reflects; specify white cards, black flags, long strip highlights, or gradient reflections.
- Transparent product: backlight or edge light to define contour; avoid muddy gray fill.
- Packaging: neutral white balance, controlled speculars, readable label, no color cast.
- Jewelry/liquid/metal: crisp intentional highlights, dark cards for edge definition, avoid chaotic reflections.
Prompt cues:
```text
studio product lighting on a white seamless set, large diffused softbox reflection across the left side of the glossy bottle, narrow black-card edge defining the right contour, clean white background with soft floor reflection, neutral daylight-balanced color, label evenly readable, controlled highlights, no random environment reflections, no blown logo.
```
### Day exterior / golden hour / overcast
Goal: believable time-of-day.
- Noon sun: high hard shadows, squint risk, strong contrast, short shadows.
- Golden hour: low warm directional sun, long shadows, warm rim, cooler sky fill.
- Overcast: large soft sky source, low contrast, saturated colors, weak cast shadows.
- Open shade: soft cool skylight, subject protected from direct sun, possible warm background.
### Night, neon, and screen-lit scenes
Goal: readable low light without arbitrary colored mush.
- Define at least one exposure anchor: practical lamp, sign, phone, car headlight, moon window, streetlight.
- Preserve a middle reference when possible: face, table surface, wardrobe, wall patch.
- Use colored light sparingly unless the genre calls for it.
- QA: blacks can be rich, but subject silhouette, eyes, or action should remain legible unless hiddenness is the point.
## Iteration and troubleshooting
Diagnose lighting failures by visible symptom:
- **Flat image**: add directional key, darker fill, negative fill, background separation, or a controlled rim.
- **Unmotivated neon/random color**: remove generic "cinematic," specify motivated sources, forbid extra colored lights.
- **Muddy face**: bring face to key exposure, add catchlight, lift fill one stop, or move practical behind subject instead of on face.
- **Blown highlights**: specify "retain detail in lamp shade/forehead/logo," lower practical intensity, use soft rolloff.
- **Plastic skin**: ask for natural skin texture, broad soft source, no beauty-retouch haze, no over-smoothed speculars.
- **Chaotic product reflections**: specify the reflected environment: white cards, black flags, strip softbox, clean studio, no room clutter.
- **Inconsistent shot sequence**: restate lighting bible and regenerate the outlier only.
- **Wrong time of day**: describe shadow length, sun height, color, and sky fill; do not rely on "morning" or "night" alone.
When iterating, change one lighting variable at a time unless the output is fundamentally wrong.
