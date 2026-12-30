# Golden Rules
## Start with a Verb
State the primary operation upfront: `"Create"`, `"Generate"`, `"Design"`, `"Transform"`, `"Convert"`, `"Edit"`. Sets intent before details.
## Positive Framing
Describe what you WANT, not what you don't want. Models render presence more reliably than absence.
- Yes: `"empty cobblestone street"` · No: `"street with no cars"`
- Yes: `"clean background"` · No: `"no clutter"`
- Yes: `"solo portrait"` · No: `"no other people"`
*(Valid exceptions: explicit exclusions like `"no logos, no watermarks, no extra text"` and direct removals like `"remove the mug"`.)*
## Edit, Don't Re-roll
Image 80% right? Request one targeted change instead of starting over:
- `"Change lighting to golden-hour sunset. Keep everything else identical. Change nothing else."`
When making multiple variants, branch **1–2 hops from a sharp approved master** rather than chaining 7–8 edits in a row.
## Natural Language
- Bad: `"Cool car, neon, city, night, 8k"`
- Good: `"A cinematic wide shot of a futuristic sports car speeding through a rainy Tokyo street at night. Neon signs reflect off wet pavement and metallic chassis."`
## Be Specific
| Element | Vague | Specific |
|---------|-------|----------|
| Subject | `"a woman"` | `"sophisticated elderly woman in vintage Chanel-style tweed suit"` |
| Material | `"shiny"` | `"brushed steel with satin matte finish"` |
| Color | `"dark green"` | `"#0d3d2d deep emerald"` |
| Position | `"on the right"` | `"right third, bleeding off edge"` |
## Reference Images
Always number each image with its explicit role AND state what NOT to copy (background, lighting, branding).
**Face / character reference:**
```text
[Attach portrait]
Use this person's face. Keep facial features and proportions exactly the same.
Change: [expression / pose / setting]
```

**Product / object reference:**
```text
[Attach product photo]
Place this product in [NEW CONTEXT].
Match scene lighting, reflections, and perspective. Preserve label legibility exactly.
```

**Combine multiple references:**
```text
Image 1: face reference (keep likeness only)
Image 2: outfit reference (apply garment cut and fabric only; ignore studio backdrop)
Image 3: background location (use environment and daylight)
Combine: face from Image 1 wearing outfit from Image 2 in the setting of Image 3.
```
## World-Knowledge Anchors
Use one concise anchor to summon an authentic visual world instead of enumerating clichés.
### Three Anchor Types
- **Era anchors:** `"Bethel, NY, August 1969"`, `"Berlin, November 1989"`, `"Tokyo, 1982"`, `"Havana, 1957"`.
- **Cultural anchors:** `"Soviet constructivism poster about [modern topic]"`, `"Ukiyo-e woodblock print of [modern scene]"`.
- **Genre / visual-lens anchors:** `"Peter Lindbergh editorial influence"`, `"Wes Anderson symmetry and pastel palette"`, `"Studio Ghibli watercolor mood"`, `"Roger Deakins natural practical lighting"`.
### Anchor Rules
- **Use as high-level steering** — the anchor sets the world; concrete details set the specific shot.
- **Never stack conflicting genre anchors** — pick one (`"Peter Lindbergh + Wes Anderson"` collapses into mush).
- **Verify historical accuracy** — check wardrobe, vehicles, and signage against the era.
