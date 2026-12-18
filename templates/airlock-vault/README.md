# Airlock Vault Bootstrap Template

Starter layout for the decoupled public `airlock-vault` repository described in Blueprint 22 Phase 5.

## Before Publishing
1. Create clean public repos for `airlock-vault`, `airlock-notebook`, and `airlock-image` (fresh git history, no internal paths or private assets).
2. Replace `OWNER` and placeholder `commit_sha` values in `registry.json` with real immutable release tags and 40-char commit SHAs.
3. Run the validator before every push:
   ```bash
   python scripts/validate_registry.py
   ```
4. Add `LICENSE` (MIT/Apache-2.0) to each public repository.
