# Multi-Angle Turnaround Sheet Guide

Before starting a multi-scene character or product series, assemble a **3-Angle Turnaround Sheet** (`FRONT`, `45_DEG`, `90_DEG`) plus 1–3 detail close-ups (4–6 references total):

1. **Slot 1 (`FRONT` — Canon Anchor):** Neutral expression, even soft studio light, 85mm lens, uncluttered neutral backdrop.
2. **Slot 2 (`45_DEG`):** Three-quarter view locking cheekbone, nose bridge, and hairstyle volume.
3. **Slot 3 (`90_DEG`):** Clean side profile locking jawline, ear/hairline, and collar/silhouette.
4. **Optional Slots 4–6:** Fabric/material close-up, key accessory, or full-body proportion reference.

Build the sheet via:
```json
{"op": "create_turnaround", "asset_ids": ["ast_front", "ast_45", "ast_90"], "title": "Character Turnaround"}
```
Then pin the resulting asset or individual angles in `image_bible(op="set_refs")`.
