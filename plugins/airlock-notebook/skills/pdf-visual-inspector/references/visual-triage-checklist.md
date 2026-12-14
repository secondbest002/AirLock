# Visual Triage Checklist

## 1. DPI Selection Matrix

| Content Type | Recommended DPI & Crop | Rationale |
| :--- | :---: | :--- |
| Full-page orientation / figure discovery | `72`–`120` | Fast triage render with compact WebP payload. |
| Standard bar/line chart, SEM path diagram, flowchart | `150` | Crisp axis labels and arrows at max safe DPI. |
| Multi-column statistical table (SPSS/SmartPLS/R output) | `150` + `crop_norm` | Preserves decimal separators, `***` significance stars, and negative signs without exceeding 150 DPI cap. |
| Dense equations, subscripts/superscripts, footnotes, old scans | `150` + tight `crop_norm` | Zooms into exact region so `l` vs `1`, `0.05` vs `0.005`, and Greek symbols stay legible. |

## 2. Transcription Verification Gates

Before accepting any visually extracted value:

1. **Row/Column Totals**: Check that percentage columns sum to ~100% and frequency columns sum to reported `N`.
2. **Sign & Decimal Discipline**: Verify minus signs (`-0.24`), Indonesian comma decimals (`0,05`), and leading zeros (`0.001` vs `.001`).
3. **Significance Markers**: Preserve footnotes (`* p < 0.05; ** p < 0.01; *** p < 0.001`) verbatim.
4. **Equation Fidelity**: Transcribe equations in clean LaTeX (`$...$` / `$$...$$`) and cross-check every variable symbol against the paper's notation list.
5. **Unreadable Fallback**: Never interpolate obscured or clipped digits—flag `[UNREADABLE: kolom X baris Y, sudah dirender 150 DPI + crop]`.

## 3. Standalone Workspace Images (`.jpg` / `.png`)

- Open or inspect workspace-relative image paths directly with a vision-capable client or subagent (keep `include_base64=False` for agent tool calls when inspecting from disk).
- Always state the exact filename in the citation: `[output_smartpls_bootstrapping.png (visual)]`.
