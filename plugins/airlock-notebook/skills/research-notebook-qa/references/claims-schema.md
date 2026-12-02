# Anti-Hallucination `claims.yml` Schema

Use this schema when building an auditable claim ledger for literature synthesis, thesis verification, or multi-document research Q&A.

## Schema Specification

```yaml
notebook_query: "<original user research question>"
checked_at: "YYYY-MM-DD"
searched_documents:
  - filename: "Santoso_2023_LayananDigital.pdf"
    pages_read: [1, 2, 12, 13, 14]
claims:
  - claim_id: "C-001"
    statement: "Kualitas layanan mobile banking berpengaruh positif dan signifikan terhadap kepuasan nasabah (beta = 0.42, p < 0.01)."
    status: "verified"          # verified | partial | contradicted | gap
    confidence: "high"          # high | medium | low
    citations:
      - file: "Santoso_2023_LayananDigital.pdf"
        page: 14
        printed_page: "214"     # optional
    verbatim_quote: "Hasil uji regresi menunjukkan koefisien beta = 0,42 (p < 0,01)."
    notes: "Sampel N = 185 nasabah di Makassar."

  - claim_id: "C-002"
    statement: "Dampak jangka panjang (>5 tahun) terhadap retensi nasabah."
    status: "gap"
    confidence: "low"
    citations: []
    verbatim_quote: ""
    notes: "GAP: tidak ditemukan di 4 sumber terindeks; studi Santoso (2023) hanya cross-sectional."
```

## Status Definitions

| Status | Meaning | Required Action |
| :--- | :--- | :--- |
| `verified` | Directly supported by full-page text or visually inspected figure/table. | Include `[Filename, hal. N]` and exact quote/figure. |
| `partial` | Supported in direction, but scope, population, or metric differs from query. | State exact scope boundary explicitly. |
| `contradicted` | Source explicitly reports opposite finding or incompatible statistic. | Cite both conflicting sources side-by-side. |
| `gap` | No supporting passage found across searched notebook documents. | Mark `[GAP: ...]` and list which queries/docs were checked. |
