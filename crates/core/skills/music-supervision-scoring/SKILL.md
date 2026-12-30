# Music supervision and scoring direction

Treat music as a production decision, not decoration. A strong music plan explains what the audience should feel, where music should enter and leave, and how the final mix will protect speech.

## First pass: define the music job

- Narrative function: what music must do that picture, edit, voice, and sound design cannot do alone.
- Music identity: genre, tempo range, instrumentation, era, geography, performance texture, harmonic color, density, vocal/instrumental choice, and brand fit.

## Spotting: decide where music belongs

- Spot silence deliberately. If music starts at frame 1 by default, the film may lose contrast.
- Score subtext rather than literal action when the scene already says the surface emotion.
- Put music exits on story changes, not only on scene cuts.
- In explainers, use fewer harmonic surprises under dense narration; motion can come from rhythm, pulse, and arrangement.
- In trailers and game trailers, define escalation in acts: identity, threat/problem, acceleration, peak, button.

## Temp tracks without temp-love

Translate it into attributes:

- "Tempo around 92 BPM, dry close drums, pulsing eighth-note synth bass, restrained harmony."

Never ask an AI music generator or composer for a track "like" a named living artist, a specific copyrighted song, or a recognizable recording. Request musical attributes instead.

## AI music prompt anatomy

A good AI music prompt is a score brief with constraints. Include:

- deliverable: duration, instrumental, loop/sting/full cue;
- edit function: where it enters/exits and what it must hit;
- structure: sections with approximate timestamps;
- instrumentation: lead, rhythm, bass, texture, percussion, vocals/no vocals;
- performance: live, programmed, intimate, aggressive, restrained, imperfect, polished;
- tempo and meter when important;
- harmony/mode: bright, ambiguous, minor, modal, static, resolving, dissonant, consonant;
- mix: leave dialogue space, low-end restraint, no busy lead under VO, no harsh cymbals for mobile;
- negatives: no artist imitation, no recognizable melody, no lyrics, no sudden genre jump unless planned.

Example: 30-second SaaS launch ad underscore

Intent: confident product launch under narration, not a hype trailer.

Prompt:

"Create a 30-second instrumental underscore for a B2B SaaS launch video. Structure: 0:00-0:05 quiet tactile pulse and soft piano motif for the problem statement; 0:05-0:18 add warm analog bass, muted kick, and subtle arpeggiated synth for workflow momentum; 0:18-0:26 lift with restrained strings and brighter harmony as the product UI resolves; 0:26-0:30 clean logo button with a short two-note motif and natural tail. Tempo 104 BPM, 4/4, modern premium minimal, warm, precise, optimistic but not childish. Keep 1-4 kHz sparse for narration intelligibility, no vocals, no whistling, no celebrity/artist references, no recognizable song imitation."

Why it works: it maps the edit arc, leaves room for voice, requests a reusable motif, and avoids risky soundalike language.

Example: documentary transition cue

Intent: move from archival loss to cautious present-day hope without manipulating the audience.

Prompt:

"Compose a 52-second instrumental documentary cue. Emotional arc: unresolved grief at the start, patient curiosity in the middle, small humane lift at the end. Instrumentation: felt piano, low cello harmonics, faint room tone-like granular texture, no drums until a very soft pulse after 0:32. Structure: 0:00-0:14 sparse piano notes with long decays; 0:14-0:32 cello enters and harmony stays suspended; 0:32-0:46 introduce a quiet heartbeat-like pulse; 0:46-0:52 cadence upward without full resolution for transition. Avoid melodrama, trailer impacts, heroic brass, and sentimental pop progressions. Mix should sit below interview dialogue and permit audio description gaps."

Why it works: it scores the ethical stance, not just the sadness.

## Iteration and repair

When music is "wrong," diagnose before regenerating:

| Symptom | Likely cause | Repair |
|---|---|---|
| Feels cheesy | Over-explicit emotion, generic harmony, too many trailer devices | Reduce arrangement, change harmony, score subtext, use silence. |
| Fights VO | Busy lead, vocal layer, same frequency range as speech | Remove vocals/lead, lower density, duck around keywords, rewrite prompt for narration space. |
| Misses edit | No spotting map, wrong tempo, no sync points | Add timecoded hits and structure; request bar-aligned sections. |
| Sounds like a famous track | Temp-love or soundalike prompt | Translate to neutral attributes; change melody, instrumentation, rhythm, and references. |
| Loop clicks or drifts | Non-bar loop, reverb tail mismatch, tempo instability | Ask for loopable bed with clean bar boundary. |

## Music QA checklist

- The music plan matches the story arc and does not flatten emotional contrast.
- No prompt or cue asks for a living artist imitation, copyrighted melody, uncleared lyric, or famous recording soundalike.
- Dialogue/narration remains intelligible on phone speakers and headphones.
