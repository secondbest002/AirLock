export type GuardrailMode = "read_only" | "safe_edit" | "autonomous";
export type CommandExecutionPolicy = "guarded" | "allowlist" | "hitl";
export type WebMcpExecutionMode = "chat" | "task" | "efficiency" | "accuracy" | "hardcore";
export type McpToolSurface = "implement" | "audit" | "core";
export type AgentProvider = "antigravity" | "gemini" | "openai_compat" | "anthropic";
export type AgyEffort = "" | "low" | "medium" | "high" | "xhigh" | "max";
export type GeminiThinkingMode = "auto" | "off" | "low" | "medium" | "high";
export type ExecutionMode = "direct" | "plan_first";
export type PerfTier = "eco" | "standard";
export type ArtifactKind = "implementation_plan" | "task_list" | "walkthrough" | "review_note";
export type ArtifactStatus =
  | "draft"
  | "awaiting_approval"
  | "approved"
  | "changes_requested"
  | "completed";
export type AgentRunStatus =
  | "running"
  | "awaiting_approval"
  | "completed"
  | "cancelled"
  | "failed";

export interface ArtifactComment {
  id: string;
  line_anchor: number | null;
  quote: string | null;
  author: string;
  body: string;
  resolved: boolean;
  created_at: string;
}

export interface ArtifactDocument {
  id: string;
  session_id: string;
  workspace_alias: string;
  kind: ArtifactKind;
  title: string;
  content_md: string;
  status: ArtifactStatus;
  version: number;
  updated_at: string;
  comments: ArtifactComment[];
}

export interface ArtifactFeedbackResult {
  artifact: ArtifactDocument;
  feedback_prompt: string;
}

export interface AgentRunSummary {
  run_id: string;
  parent_run_id: string | null;
  session_id: string;
  workspace_alias: string;
  label: string;
  provider: string;
  model: string;
  execution_mode: string;
  status: AgentRunStatus;
  current_step: number;
  max_steps: number;
  last_activity_text: string;
  started_at: string;
  elapsed_secs: number;
}

export interface WorkflowSummary {
  name: string;
  slash: string;
  title: string;
  description: string;
  source: string;
  execution_mode: ExecutionMode | null;
  prompt_template: string;
}

export interface HookDefinition {
  id: string;
  event: string;
  file_glob: string | null;
  command: string;
  timeout_secs: number;
  max_output_lines: number;
  on_failure: string;
  enabled: boolean;
}

export interface HooksStatusSummary {
  workspace_alias: string;
  workspace_path: string;
  hooks_file_exists: boolean;
  current_sha256: string | null;
  trusted: boolean;
  hash_changed: boolean;
  hooks: HookDefinition[];
  parse_error: string | null;
}

export interface AgentChunkV2Payload {
  run_id: string;
  session_id: string;
  delta: string;
}

export interface AgentThoughtV2Payload {
  run_id: string;
  session_id: string;
  delta: string;
}

export interface AgentStepV2Payload {
  run_id: string;
  session_id: string;
  step: number;
  max_steps: number;
  text: string;
}

export interface WorkspaceSummary {
  id: string;
  alias: string;
  path: string;
  enabled: boolean;
  is_default: boolean;
  guardrail_override: GuardrailMode | null;
  effective_guardrail: GuardrailMode;
  allow_sensitive_override: boolean | null;
  pinned: boolean;
  exists: boolean;
}

export interface TurnCheckpointInfo {
  can_resume: boolean;
  reason: string;
  completed_steps: number;
  last_tool: string | null;
}

export interface AuditEntry {
  id: string;
  timestamp: string;
  source: string;
  tool_name: string;
  target_path: string | null;
  summary: string;
  diff_text: string | null;
  can_revert: boolean;
  reverted: boolean;
  tokens_saved: number;
  original_blob_hash?: string | null;
  post_edit_hash?: string | null;
  group_id?: string | null;
  move_from_path?: string | null;
  workspace_id?: string | null;
  workspace_alias?: string | null;
  workspace_root?: string | null;
  pack_id?: string | null;
}

export type AirPackRuntimeKind = "first_party_native" | "plugin_process";
export type AirPackUiKind = "native_shell_view" | "sandboxed_micro_ui";

export interface BuiltinToolSummary {
  name: string;
  short_tag: string;
  description: string;
  owner_pack: "core" | "code" | string;
  category: string;
  in_compact: boolean;
  is_skill_tool: boolean;
  read_only: boolean;
  legacy_of?: string | null;
}

export interface AirPackDescriptor {
  pack_id: string;
  display_name: string;
  version: string;
  runtime_kind: AirPackRuntimeKind;
  ui_kind: AirPackUiKind;
  nav_group: string;
  enabled: boolean;
  plugin_id: string | null;
  webmcp_query: string;
  capabilities: string[];
  accepts_handoff_types: string[];
  builtin_allowlist?: string[];
}

export interface UnifiedWorkspaceRecord {
  id: string;
  alias: string;
  display_name: string;
  root_path: string;
  pack_id: string;
  guardrail_mode: string | null;
  is_default_for_pack: boolean;
  enabled: boolean;
  exists: boolean;
}

export interface TokenMetrics {
  tokens_saved_total: number;
  turns_saved_total: number;
  tool_calls_total: number;
}

export interface HttpTrafficEntry {
  timestamp: string;
  method: string;
  path: string;
  rpc_method: string | null;
  status: number;
  duration_ms: number;
  note: string;
  request_preview?: string | null;
  response_preview?: string | null;
}

export interface ClientScopePolicy {
  allowed_workspaces: string[];
  force_read_only: boolean;
  tool_allowlist: string[];
  tool_denylist: string[];
}

export interface OAuthClientSummary {
  client_id: string;
  client_name: string | null;
  trusted: boolean;
  redirect_uris: string[];
  active_access_tokens: number;
  active_refresh_tokens: number;
  created_at_epoch: number;
  last_used_epoch: number | null;
  policy?: ClientScopePolicy;
}

export interface PendingOAuthInfo {
  request_id: string;
  client_id: string;
  client_name: string | null;
  redirect_uri: string;
  scope: string;
  created_at: string;
}

export interface PendingToolApproval {
  request_id: string;
  source: string;
  tool_name: string;
  summary: string;
  args_preview: string;
  created_at: string;
}

export type ElicitationAction = "accept" | "decline" | "cancel";

export interface PendingElicitation {
  request_id: string;
  server_id: string;
  server_name: string;
  message: string;
  requested_schema: Record<string, unknown> | null;
  created_at: string;
}

export type JobStatus = "running" | "completed" | "failed" | "killed" | "timed_out";

export interface JobSummary {
  job_id: string;
  command: string;
  label: string | null;
  workspace_alias?: string | null;
  mcp_task_id?: string | null;
  source?: string | null;
  status: JobStatus;
  exit_code: number | null;
  started_at: string;
  elapsed_secs: number;
  timeout_secs?: number;
  line_count: number;
  idle_secs?: number;
  last_line?: string | null;
  stall_hint?: string | null;
}

export interface JobLogsDelta {
  summary: JobSummary;
  lines: string[];
  from_line: number;
  next_from_line: number;
  truncated_earlier: boolean;
}

export interface LspServerSummary {
  key: string;
  lang_id: string;
  workspace_alias: string;
  workspace_path: string;
  command: string;
  status: string;
  idle_secs: number;
  open_docs_count: number;
  diagnostics_count: number;
}

export interface DownstreamMcpSummary {
  id: string;
  name: string;
  namespace: string;
  transport: string;
  url: string;
  has_bearer_token: boolean;
  command: string;
  args: string[];
  enabled: boolean;
  status: string;
  tools_count: number;
  last_error: string | null;
  plugin_id?: string | null;
}

export type SkillScope = "workspace" | "plugin" | "global";

export interface SkillSummary {
  name: string;
  description: string;
  scope: SkillScope;
  source_label: string;
  plugin_id: string | null;
  enabled: boolean;
  disable_model_invocation?: boolean;
  dir_path: string;
  resource_files: string[];
  allowed_tools: string[];
  catalog_tokens_est: number;
  body_tokens_est: number;
  parse_error: string | null;
}

export interface SkillDetail {
  summary: SkillSummary;
  body_md: string;
  raw_md: string;
}

export interface PluginPackManifest {
  id: string;
  display_name?: string | null;
  builtin_allowlist?: string[];
}

export interface PluginRuntimeExtra {
  id: string;
  label: string;
  est_mb: number;
}

export interface BundledPluginCandidate {
  name: string;
  display_name: string;
  version: string;
  description: string;
  path: string;
  pack_id?: string | null;
  has_runtime: boolean;
  has_ui: boolean;
  already_installed: boolean;
}

export interface PluginRuntimeManifest {
  kind: string;
  project_dir: string;
  python?: string | null;
  cache_env_vars: string[];
  extras: PluginRuntimeExtra[];
}

export interface PluginUiManifest {
  entry: string;
  title?: string | null;
  icon?: string | null;
  nav_group?: string | null;
}

export interface PluginDiskUsage {
  runtime_bytes: number;
  cache_bytes: number;
  total_bytes: number;
}

export interface PluginRuntimeSyncResult {
  plugin_id: string;
  job: JobSummary;
  extras: string[];
  venv_path: string;
  cache_dir: string;
}

export interface PluginSummary {
  id: string;
  name: string;
  version: string;
  description: string;
  source: string;
  install_dir: string;
  enabled: boolean;
  trusted: boolean;
  manifest_sha256: string;
  mcp_servers_count: number;
  skills_count: number;
  required_secrets: string[];
  missing_secrets: string[];
  configured_secrets: string[];
  installed_at: string;
  source_kind?: string;
  last_scan_severity?: ScanSeverity | null;
  owned_files_count?: number;
  pack_id?: string | null;
  pack_display_name?: string | null;
  runtime_kind?: string | null;
  runtime_status?: string;
  runtime_extras?: PluginRuntimeExtra[];
  enabled_extras?: string[];
  runtime_bytes?: number;
  cache_bytes?: number;
  total_disk_bytes?: number;
  has_ui?: boolean;
  ui_title?: string | null;
  ui_icon?: string | null;
  ui_entry?: string | null;
  ui_nav_group?: string | null;
  source_subdir?: string | null;
  vault_id?: string | null;
  pinned_tag?: string | null;
  update_policy?: "auto" | "notify" | "manual" | string;
  dev_override_path?: string | null;
}

export interface PackToolCallResult {
  text: string;
  is_error: boolean;
  content: unknown[];
}

export interface PluginManifest {
  name: string;
  version: string;
  description: string;
  author?: string | null;
  homepage?: string | null;
  tags: string[];
  pack?: PluginPackManifest | null;
  runtime?: PluginRuntimeManifest | null;
  ui?: PluginUiManifest | null;
}

export interface PluginMcpPreviewItem {
  server_key: string;
  transport: string;
  command: string;
  args: string[];
  url: string;
  env_keys: string[];
  header_keys: string[];
  secret_placeholders: string[];
}

export interface PluginInstallPreview {
  staging_id: string;
  source_type: string;
  location: string;
  subdir: string | null;
  manifest: PluginManifest;
  manifest_sha256: string;
  mcp_servers: PluginMcpPreviewItem[];
  skills: SkillSummary[];
  required_secrets: string[];
  warnings: string[];
  security_scan?: SecurityScanReport | null;
  compatibility?: PluginCompatibilityStatus | null;
}

export interface PluginCompatibility {
  min_airlock_version?: string | null;
  pack_api_version?: number | null;
}

export interface PluginCompatibilityStatus {
  compatible: boolean;
  reasons: string[];
}

export interface SkillCollisionWarning {
  skill_name: string;
  shadowed_by_scope: string;
  shadowed_by_source: string;
}

export interface VaultSourceConfig {
  id: string;
  display_name: string;
  registry_url: string;
  enabled: boolean;
  last_etag?: string | null;
  last_checked_at?: string | null;
}

export interface VaultEntrySource {
  type: string;
  repo_url: string;
  subdir?: string | null;
  git_tag?: string | null;
  commit_sha?: string | null;
  archive_url?: string | null;
  archive_sha256?: string | null;
}

export interface VaultRegistryEntry {
  id: string;
  kind: "pack" | "mcp-plugin" | "skill-pack" | string;
  maintainer_tier: "first-party" | "curated-upstream" | string;
  name: string;
  description: string;
  license?: string | null;
  tags: string[];
  source: VaultEntrySource;
  compatibility?: PluginCompatibility | null;
  update_policy_default: string;
  est_disk_mb?: number | null;
}

export interface VaultCatalogEntryView {
  vault_id: string;
  entry: VaultRegistryEntry;
  compatibility_status: PluginCompatibilityStatus;
  installed_plugin_id?: string | null;
  installed_version?: string | null;
  installed_ref?: string | null;
  update_available: boolean;
}

export interface VaultCatalogSnapshot {
  sources: VaultSourceConfig[];
  entries: VaultCatalogEntryView[];
  offline: boolean;
  host_version: string;
  host_pack_api_version: number;
}

export interface VaultUpdateCheckItem {
  plugin_id: string;
  plugin_name: string;
  vault_id: string;
  vault_entry_id: string;
  current_version: string;
  latest_tag?: string | null;
  current_sha?: string | null;
  latest_sha?: string | null;
  effective_policy: string;
  action: string;
  detail?: string | null;
}

export interface VaultUpdateCheckReport {
  checked_at: string;
  vaults_checked: number;
  items: VaultUpdateCheckItem[];
}

export interface PluginUpdateApplyResult {
  plugin_id: string;
  previous_version: string;
  next_version: string;
  runtime_synced: boolean;
  skill_collisions: SkillCollisionWarning[];
}

export interface DownstreamMcpConfigInput {
  id: string;
  name: string;
  namespace: string;
  transport: "http" | "stdio";
  url: string;
  bearer_token: string;
  command: string;
  args: string[];
  env: Record<string, string>;
  enabled: boolean;
  tools_include?: string[];
  tools_exclude?: string[];
  idle_timeout_secs?: number;
  lazy?: boolean;
}

export interface PlaygroundRunResult {
  tool_name: string;
  workspace: string | null;
  schema_profile: string;
  is_error: boolean;
  raw_bytes: number;
  guarded_bytes: number;
  tokens_saved_est: number;
  duration_ms: number;
  output: string;
}

export interface BenchmarkScenarioResult {
  id: string;
  name: string;
  passed: boolean;
  round_trips: number;
  duration_ms: number;
  notes: string;
}

export interface WebMcpBenchmarkReport {
  total_passed: number;
  total_failed: number;
  schema_tools_count: number;
  schema_bytes: number;
  total_round_trips: number;
  harness_nudges_observed: number;
  elapsed_ms: number;
  scenarios: BenchmarkScenarioResult[];
}

export interface WebMcpBenchmarkUiResponse {
  report: WebMcpBenchmarkReport;
  markdown: string;
}

export interface RestorePoint {
  id: string;
  name: string;
  workspace_id: string;
  workspace_alias: string;
  workspace_root: string;
  created_at: string;
  audit_watermark_id: string | null;
}

export interface RestorePointDiff {
  restore_point: RestorePoint;
  affected_files: string[];
  unified_diff: string;
}

export interface DashboardSnapshot {
  workspace_root: string;
  default_workspace_id: string;
  workspaces: WorkspaceSummary[];
  builtin_tools_count: number;
  builtin_tools?: BuiltinToolSummary[];
  server_running: boolean;
  server_port: number;
  auth_token: string;
  tunnel_running: boolean;
  tunnel_url: string | null;
  tunnel_status: string;
  tunnel_provider: string;
  idle_timeout_mins: number;
  close_to_tray: boolean;
  allow_sensitive_reads: boolean;
  guardrail_mode: GuardrailMode;
  command_execution_policy: CommandExecutionPolicy;
  command_allowlist: string[];
  recent_workspaces: string[];
  pinned_workspaces: string[];
  git_branch: string | null;
  has_cloudflare_token: boolean;
  cloudflare_public_url: string;
  tunnel_logs: string[];
  agent_running: boolean;
  agent_provider: AgentProvider;
  openai_base_url: string;
  openai_model: string;
  anthropic_model: string;
  auto_inject_project_rules: boolean;
  gemini_model: string;
  gemini_thinking_mode: GeminiThinkingMode;
  agent_max_steps: number;
  agent_turn_timeout_secs: number;
  stream_idle_timeout_secs: number;
  pending_checkpoint: TurnCheckpointInfo | null;
  has_api_key: boolean;
  has_gemini_api_key: boolean;
  has_openai_api_key: boolean;
  has_anthropic_api_key: boolean;
  metrics: TokenMetrics;
  audit_logs: AuditEntry[];
  http_traffic: HttpTrafficEntry[];
  oauth_clients: OAuthClientSummary[];
  pending_oauth_requests: PendingOAuthInfo[];
  pending_tool_approvals: PendingToolApproval[];
  pending_elicitations?: PendingElicitation[];
  background_jobs: JobSummary[];
  downstream_mcps: DownstreamMcpSummary[];
  aggregated_tools_count: number;
  skills: SkillSummary[];
  external_skill_dirs?: string[];
  require_workspace_skill_trust?: boolean;
  plugins: PluginSummary[];
  airpacks?: AirPackDescriptor[];
  active_runs?: AgentRunSummary[];
  hooks_status?: HooksStatusSummary | null;
  active_lsp_servers?: LspServerSummary[];
  webmcp_default_profile: "compact" | "full";
  webmcp_execution_mode: WebMcpExecutionMode;
  webmcp_tool_surface?: McpToolSurface;
  webmcp_rpc_timeout_secs: number;
  webmcp_auto_promote_secs: number;
  webmcp_poll_wait_secs: number;
  webmcp_max_output_chars: number;
  webmcp_sse_keepalive: boolean;
  webmcp_allow_write_delegation: boolean;
  webmcp_expose_skills: boolean;
  webmcp_session_harness: boolean;
  webmcp_auto_verify_on_edit: boolean;
  webmcp_auto_handoff_dir: boolean;
  webmcp_allow_image_content: boolean;
  agy_binary_path?: string;
  agy_model?: string;
  agy_effort?: AgyEffort;
  agy_sandbox?: boolean;
  agy_installed?: boolean;
  automations_active_count?: number;
  perf_tier?: PerfTier;
}

export interface AgyStatusSummary {
  installed: boolean;
  binary_path: string | null;
  version: string | null;
  usage_text: string | null;
  airlock_mcp_registered: boolean;
  error: string | null;
}

export type AutomationTriggerKind = "cron" | "interval" | "manual" | "webhook";
export type AutomationActionKind =
  | "shell"
  | "mcp_tool"
  | "agent_agy"
  | "preflight_then_agent";

export interface AutomationSummary {
  id: string;
  name: string;
  description: string;
  enabled: boolean;
  workspace_alias: string;
  trigger_kind: AutomationTriggerKind;
  interval_mins: number;
  cron_expr: string;
  webhook_secret: string;
  action_kind: AutomationActionKind;
  shell_command: string;
  preflight_trigger: "on_nonzero" | "on_output" | "always";
  mcp_tool_name: string;
  mcp_tool_args_json: string;
  prompt: string;
  model_override: string;
  effort_override: string;
  guardrail_override: GuardrailMode | null;
  use_worktree: boolean;
  agy_sandbox: boolean;
  timeout_secs: number;
  overlap_policy: "skip_if_running" | "allow_parallel";
  catch_up_policy: "skip_missed" | "run_once_on_wake";
  notify_webhook_url: string;
  save_artifact: boolean;
  paused_reason: string | null;
  next_run_epoch: number | null;
  last_run_at: string | null;
  last_status: string | null;
  is_running: boolean;
  created_at: string;
  updated_at: string;
}

export interface AutomationInput {
  id?: string | null;
  name: string;
  description: string;
  enabled: boolean;
  workspace_alias: string;
  trigger_kind: AutomationTriggerKind;
  interval_mins: number;
  cron_expr: string;
  webhook_secret: string;
  action_kind: AutomationActionKind;
  shell_command: string;
  preflight_trigger: "on_nonzero" | "on_output" | "always";
  mcp_tool_name: string;
  mcp_tool_args_json: string;
  prompt: string;
  model_override: string;
  effort_override: string;
  guardrail_override: GuardrailMode | null;
  use_worktree: boolean;
  agy_sandbox: boolean;
  timeout_secs: number;
  overlap_policy: "skip_if_running" | "allow_parallel";
  catch_up_policy: "skip_missed" | "run_once_on_wake";
  notify_webhook_url: string;
  save_artifact: boolean;
}

export interface AutomationRunRecord {
  id: string;
  automation_id: string;
  automation_name: string;
  trigger_source: string;
  status: string;
  started_at: string;
  finished_at: string | null;
  duration_ms: number;
  exit_code: number | null;
  summary: string;
  output_text: string;
  worktree_branch: string | null;
  artifact_id: string | null;
  error_text: string | null;
}

export interface ToolStepTrace {
  tool_name: string;
  summary: string;
  tokens_saved: number;
}

export interface TokenUsage {
  prompt_tokens: number;
  output_tokens: number;
  cached_tokens: number;
  total_tokens: number;
}

export interface GeminiModelInfo {
  id: string;
  display_name: string;
  description: string;
  input_token_limit: number;
}

export interface AgentTurnResponse {
  run_id?: string;
  reply: string;
  steps: ToolStepTrace[];
  usage: TokenUsage;
  cancelled: boolean;
  awaiting_approval?: boolean;
  checkpoint?: TurnCheckpointInfo | null;
  snapshot: DashboardSnapshot;
}

export interface AuditAddedPayload {
  entry: AuditEntry;
  metrics: TokenMetrics;
}

export interface DiagnosticReport {
  server_running: boolean;
  port: number;
  health_ok: boolean;
  mcp_initialize_ok: boolean;
  tools_count: number;
  latency_ms: number;
  tunnel_active: boolean;
  tunnel_url: string | null;
  oauth_clients_count: number;
  notes: string[];
}

export interface ChatMessage {
  role: "user" | "assistant";
  content: string;
  thought?: string;
  steps?: ToolStepTrace[];
  usage?: TokenUsage;
  cancelled?: boolean;
  timestamp: string;
}

export interface AgentAttachment {
  kind: "file" | "image";
  name: string;
  workspace?: string;
  path?: string;
  mime_type?: string;
  data_base64?: string;
}

export interface StoredChatStep {
  tool_name: string;
  summary: string;
  tokens_saved: number;
}

export interface StoredChatUsage {
  prompt_tokens: number;
  output_tokens: number;
  cached_tokens: number;
  total_tokens: number;
}

export interface StoredChatMessage {
  role: "user" | "assistant";
  content: string;
  thought: string | null;
  steps: StoredChatStep[];
  usage: StoredChatUsage | null;
  cancelled: boolean;
  timestamp: string;
}

export interface ChatSession {
  id: string;
  title: string;
  created_at: string;
  updated_at: string;
  messages: StoredChatMessage[];
}

export interface CommandPaletteAction {
  id: string;
  label: string;
  hint: string;
  run: () => void | Promise<void>;
}

/* ==========================================================================
   Blueprint 18 — Verification Ledger, Procedural Memory & Trace Spans
   ========================================================================== */

export type VerificationStatus = "Pass" | "Fail" | "Stale" | "Waived";

export interface VerificationEntry {
  id: string;
  workspace_id: string;
  claim: string;
  command: string;
  covered_paths: string[];
  covered_hashes: Record<string, string>;
  last_exit_code: number | null;
  last_output_excerpt: string;
  status: VerificationStatus;
  waiver_reason: string | null;
  verified_at: string;
  git_head: string | null;
}

export interface EvidenceSummary {
  passed_checks: string[];
  stale_checks: string[];
  failed_checks: string[];
  waived_checks: Array<[string, string]>;
}

export type MemoryTier = "recipe" | "playbook" | "profile";

export type MemoryProvenance = "user_rule" | "verified_run" | "agent_inferred";

export type MemoryTrustLevel = "trusted" | "candidate" | "quarantined";

export interface MemoryRecord {
  id: string;
  workspace_id: string | null;
  tier: MemoryTier;
  trigger_pattern: string;
  steps: string;
  outcome: string;
  lesson: string;
  covered_paths: string[];
  code_hash: string | null;
  strength: number;
  reuse_count: number;
  provenance: MemoryProvenance;
  trust_level: MemoryTrustLevel;
  valid_from: string;
  valid_until: string | null;
  supersedes_id: string | null;
  last_used_at: string;
  created_at: string;
}

export type TraceSpanStatus = "ok" | "error" | "reverted" | "blocked";

export interface TraceSpanRecord {
  id: string;
  session_id: string;
  workspace_id: string;
  parent_span_id: string | null;
  tool_name: string;
  status: TraceSpanStatus;
  duration_ms: number;
  tokens_est: number;
  input_summary: string;
  output_summary: string;
  created_at: string;
}

/* ==========================================================================
   Blueprint 19 — Plugin & Skill Security Scanner + Manifest-Driven Manager
   ========================================================================== */

export type ScanSeverity = "info" | "low" | "medium" | "high" | "critical";

export interface SecurityFinding {
  rule_id: string;
  severity: ScanSeverity;
  rel_path: string;
  line: number | null;
  summary: string;
  snippet: string;
}

export interface SecurityScanReport {
  target_id: string;
  scanned_files: number;
  max_severity: ScanSeverity;
  findings: SecurityFinding[];
  content_hash: string;
  scanned_at: string;
}

export interface SkillDraftRecord {
  id: string;
  workspace_id: string;
  slug: string;
  title: string;
  source_memory_ids: string[];
  verification_ids: string[];
  content_hash: string;
  scan_severity: string;
  scan_report_json: string | null;
  status: string;
  created_at: string;
  updated_at: string;
}

export type PluginDoctorCategory =
  | "file_drift"
  | "missing_binary"
  | "missing_secret"
  | "name_collision"
  | "security_scan"
  | "security_rescan"
  | (string & {});

export interface PluginDoctorIssue {
  plugin_id: string | null;
  category: PluginDoctorCategory;
  severity: ScanSeverity;
  path?: string | null;
  message: string;
  repairable?: boolean;
  recommended_action?: "repair" | "update" | "rescan" | "configure_secret" | null;
}

export interface PluginDoctorReport {
  checked_plugins: number;
  healthy_plugins?: number;
  checked_skills?: number;
  healthy?: boolean;
  max_severity?: ScanSeverity;
  issues: PluginDoctorIssue[];
  rescanned_reports?: SecurityScanReport[];
  security_reports?: SecurityScanReport[];
  checked_at: string;
}

export interface PluginUpdatePreview {
  plugin_id: string;
  staging_id?: string;
  current_version: string;
  next_version: string;
  current_ref: string | null;
  next_ref: string | null;
  added_files: string[];
  modified_files: string[];
  removed_files: string[];
  security_scan: SecurityScanReport | null;
  warnings?: string[];
  has_updates?: boolean;
}

export type HandoffPayloadType =
  | "artifact_file"
  | "summary_note"
  | "benchmark_data"
  | "spec_markdown";

export type HandoffStatus =
  | "pending_approval"
  | "delivered"
  | "rejected"
  | "reverted";

export interface HandoffEnvelope {
  id: string;
  created_at: string;
  delivered_at: string | null;
  source_pack_id: string;
  source_workspace_id: string;
  source_workspace_alias: string;
  target_pack_id: string;
  target_workspace_id: string;
  target_workspace_alias: string;
  payload_type: HandoffPayloadType;
  title: string;
  intent_note: string;
  source_rel_path: string | null;
  staged_rel_path: string | null;
  sha256: string;
  size_bytes: number;
  initiated_by: string;
  status: HandoffStatus;
  audit_entry_id: string | null;
}

export interface HandoffTargetGroup {
  pack_id: string;
  display_name: string;
  workspaces: UnifiedWorkspaceRecord[];
}

export interface HandoffPreview {
  file_name: string;
  size_bytes: number;
  preview_lines: string[];
  sensitive_ok: boolean;
  sensitive_reason: string | null;
  sanitized_invisible_unicode: boolean;
}

export interface CreateHandoffRequest {
  source_pack_id: string;
  source_workspace_id: string;
  target_pack_id: string;
  target_workspace_id: string;
  payload_type: HandoffPayloadType;
  title: string;
  intent_note: string;
  source_rel_path?: string | null;
  inline_content?: string | null;
  initiated_by?: string | null;
}
