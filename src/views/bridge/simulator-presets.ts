export const SIM_DEFAULTS: Record<string, string> = {
  list_workspaces: JSON.stringify({}, null, 2),
  project_overview: JSON.stringify({}, null, 2),
  smart_search: JSON.stringify({ query: "fn main", max_results: 20 }, null, 2),
  read_file_range: JSON.stringify({ path: "package.json", start_line: 1, end_line: 40 }, null, 2),
  batch_inspect: JSON.stringify(
    {
      include_overview: true,
      overview_depth: 2,
      outline_paths: ["src/main.ts"],
      searches: [{ query: "renderSnapshot", max_results: 10 }],
    },
    null,
    2
  ),
  surgical_edit: JSON.stringify(
    {
      path: "README.md",
      edits: [{ search: "old text", replace: "new text" }],
    },
    null,
    2
  ),
  multi_surgical_edit: JSON.stringify(
    {
      files: [
        { path: "README.md", edits: [{ search: "old", replace: "new" }] },
        { path: "notes/a.txt", edits: [{ search: "v1", replace: "v2" }] },
      ],
    },
    null,
    2
  ),
  patch_and_verify: JSON.stringify(
    {
      path: "src/main.ts",
      edits: [{ search: "old text", replace: "new text" }],
      verify_command: "npm run build",
    },
    null,
    2
  ),
  run_command_compressed: JSON.stringify({ command: "git status -s" }, null, 2),
  write_file_jailed: JSON.stringify(
    {
      path: "notes/scratch.txt",
      content: "hello from simulator\n",
    },
    null,
    2
  ),
  find_files: JSON.stringify({ pattern: "*.rs", max_results: 40 }, null, 2),
  code_outline: JSON.stringify({ path: "src/main.ts", max_symbols: 80 }, null, 2),
  read_symbol: JSON.stringify({ path: "src/main.ts", symbol: "init", include_docs: true }, null, 2),
  lsp_diagnostics: JSON.stringify({ path: "src/main.ts", severity: "all" }, null, 2),
  lsp_definition: JSON.stringify({ path: "src/main.ts", line: 1, character: 1 }, null, 2),
  lsp_references: JSON.stringify({ path: "src/main.ts", line: 1, character: 1, max_results: 20 }, null, 2),
  lsp_hover: JSON.stringify({ path: "src/main.ts", line: 1, character: 1 }, null, 2),
  git_ops: JSON.stringify({ op: "status" }, null, 2),
  file_ops: JSON.stringify({ action: "mkdir", path: "notes/tmp" }, null, 2),
  start_command_job: JSON.stringify({ command: "npm run build", label: "Frontend Build" }, null, 2),
  poll_command_job: JSON.stringify({ job_id: "job-..." }, null, 2),
  stop_command_job: JSON.stringify({ job_id: "job-..." }, null, 2),
  list_skills: JSON.stringify({}, null, 2),
  load_skill: JSON.stringify({ name: "tauri-security-audit" }, null, 2),
  read_skill_resource: JSON.stringify(
    { name: "tauri-security-audit", path: "references/checklist.md" },
    null,
    2
  ),
  upsert_artifact: JSON.stringify(
    {
      kind: "implementation_plan",
      title: "Architecture Plan",
      content_md: "# Plan\n1. Inspect codebase\n2. Implement fix\n",
    },
    null,
    2
  ),
  request_plan_approval: JSON.stringify(
    { summary: "Ready for review and approval" },
    null,
    2
  ),
  spawn_subagent: JSON.stringify(
    { goal: "Inspect security boundaries and error handling", max_steps: 4 },
    null,
    2
  ),
  run_command: JSON.stringify(
    { action: "run", command: "git status -s" },
    null,
    2
  ),
  lsp_query: JSON.stringify(
    { op: "diagnostics", path: "src/main.ts", severity: "all" },
    null,
    2
  ),
  session_checkpoint: JSON.stringify(
    { op: "load" },
    null,
    2
  ),
  delegate_local_agent: JSON.stringify(
    { action: "start", goal: "Inspect repository architecture", mode: "read_only", max_steps: 6 },
    null,
    2
  ),
};
