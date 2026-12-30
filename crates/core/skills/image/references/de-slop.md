# De-Slop — killing the "AI look"
Load this whenever the brief is **a real photograph**: portrait, reportage, product-in-hand, UGC, casting shot, anything that must pass as an unretouched capture. Also load it when the user complains that a result "looks AI", "too glossy", "not like the reference".
Do NOT load it for illustration, 3D, poster graphics, stylized art — there the polish is the point.
The premise: model families carry a strong prior toward an idealized image. Left alone they beautify — skin loses pores, faces gain symmetry, clothes lose creases, backgrounds gain saturation. Anything in the reference that differs from that ideal is quietly discarded unless you escalate it.
## The default prior — where beautification starts
Check every axis before writing. If the brief or reference differs from the middle column, the deviation must be escalated.
| Axis | What the model reaches for | What a real reference usually has |
|---|---|---|
| Eyes | large, round, wide-open, symmetric | narrow, hooded, monolid, one eye smaller |
| Face | V-line jaw, doll proportions, mirror symmetry | long or flat midface, visible asymmetry |
| Skin | poreless, glowing, even tone | pores, peach fuzz, redness zones, uneven tone |
| Body | idealized silhouette | flat, square, heavy, or simply ordinary |
| Clothing | tighter, newer, more skin | the exact coverage and wear of the reference |
| Hair | volumized, glossy, every strand placed | flatter, clumped, flyaways, dull ends |
| Stance | model pose, chin up | the awkward real stance from the reference |
| Casting | idol / influencer look | an ordinary person |
| Background | saturated, tidy, gradient | muted, cluttered, one named hex |
| Extras | adds earrings, props, signage, text | explicitly absent |

Counter-steer toward the reference, not toward plainness. If the subject genuinely is glamorous, describe that faithfully.
## Escalate every deviation in two places
A deviation stated once, in passing, loses to the prior. State it twice:
- **In the descriptive slot**, geometrically and measurably — "narrow eyes with a low single lid crease, iris about 60% covered", not "unusual eyes".
- **In `Constraints`** — one imperative line per axis, labeled: `EYES:`, `SKIN:`, `BODY:`, `HAIR:`, `MEDIUM:`.
## Boosters banned
These words push the prior harder, they do not add fidelity: `4K`, `8K`, `ultra-detailed`, `hyper-detailed`, `ultra-realistic`, `photorealistic render`, `masterpiece`, `best quality`, `sharp focus`, `crisp`, `intricate detail`, `flawless`, `stunning`, `perfect`.
## A capture pipeline instead of adjectives
Do not ask for "realistic". Name the device and the path the file took — that is what carries the texture.
| Medium | What to state | Residue to ask for |
|---|---|---|
| Video frame grab | grabbed from handheld footage, not a photo | soft detail, mild compression blocking, slight motion smear |
| Film scan | 35mm colour negative, lab scan | visible grain, halation around highlights, soft blacks |
| Phone photo | phone camera, auto HDR off | smeared shadow noise, faint edge halo, slightly flat tone |
| Mirrorless / DSLR still | natural light, no flash, no retouch | fine sensor noise, natural falloff, unpolished skin |
State the medium as a fact of the image, never as a render style: "a real phone photo", not "photorealistic render in phone style".
## Imperfections, and where they sit
An imperfection without a location gets ignored or sprayed everywhere. Name the place:
- skin — "pores across the nose and cheeks, redness at the nostril wings, one mole below the left jaw"
- hair — "two flyaways above the crown, ends clumped on the right shoulder"
- fabric — "creases at the elbow bend, collar sitting slightly askew on the left"
- environment — "scuffed baseboard behind the subject, uneven paint on the wall"
- optics — "one blown highlight on the forehead, slight motion blur on the near hand"
Calibrate to the reference, but never set the count to zero.
## Sharpness and grading
- Ask for no added sharpening and low micro-contrast. Never write "sharp focus" or "crisp".
## Self-check before sending
- Every axis that deviates appears both in a descriptive slot and in `Constraints`.
- No booster word survives in any positive slot.
- A capture pipeline is named, and the medium is stated as fact, not as style.
- At least three located imperfections, each with a place.
- Sharpness and grading clauses present.
- Anything the model likes to add but the brief does not contain — glasses, earrings, a second person, signage, captions — is listed as absent.
## When the result still misses the reference
Treat every mismatch as a variable that was under-specified, not as a bad roll. Split the offending description into finer sub-facts, add or sharpen its `Constraints` line, and re-run the same prompt — one change per iteration. Re-rolling an unchanged prompt returns the prior.
