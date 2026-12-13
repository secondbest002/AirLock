# GPT Image 2.6 Prompt Reference (Late-2026)

## Labeled Section Template
```text
Image Type: Photorealistic real photograph. Editorial studio portrait.

Scene: Minimalist north-lit studio with matte charcoal backdrop.

Subject & Visible Details: [Locked face/hair tokens]. Subject wearing matte black structured jacket...

Change: Replace jacket color with deep olive (#3A4A38) wool texture.
Preserve: Keep exact facial identity, eye gaze, hair silhouette, studio lighting, and camera framing identical.

Reference Roles:
- [1: SUBJECT] Primary facial and hair identity
- [2: OUTFIT] Jacket silhouette and fabric reference

Exact Text: "AIRLOCK"

Exclusions: No CGI gloss, no plastic skin smoothing, no extra fingers, no watermark.
```

## Key Calibration Rules
- **Change + Preserve Pairs:** Mandatory on every `edit` job. List both the localized delta and every invariant element.
- **Real Photographs:** Explicitly write `photorealistic, real photograph` with natural lens cues (`85mm f/2.0`, subtle film grain, natural skin texture) for human portraits.
- **Role Assignment:** When attaching a Contact Sheet or multiple references, map each numbered slot explicitly (`[1: SUBJECT]`, `[2: OUTFIT]`, etc.) so the model never blends roles.
