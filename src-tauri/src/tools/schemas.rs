use crate::config::McpToolProfile;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const COMPACT_TOOLS: &[&str] = &[
    "list_workspaces",
    "discover_tools",
    "batch_inspect",
    "multi_surgical_edit",
    "write_file_jailed",
    "file_ops",
    "run_command",
    "git_ops",
    "lsp_query",
    "session_checkpoint",
];

pub const SKILL_TOOLS: &[&str] = &["list_skills", "load_skill", "read_skill_resource"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuiltinToolSummary {
    pub name: String,
    pub short_tag: String,
    pub description: String,
    pub owner_pack: String,
    pub category: String,
    pub in_compact: bool,
    pub is_skill_tool: bool,
    pub read_only: bool,
    pub legacy_of: Option<String>,
}

/// Shared tool metadata used by both MCP `tools/list` and Gemini `functionDeclarations`.
pub fn mcp_tools_list() -> Value {
    let mut items = match json!([
        {
            "name": "list_workspaces",
            "description": "Lists all mounted enabled workspaces with their @alias, path, default flag, and effective guardrail mode.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "core_handoff_propose",
            "description": "Proposes a Core-mediated Cross-Pack Handoff (read-only snapshot copy) from the active pack to another AirPack workspace. Always requires explicit user HITL approval.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_pack": { "type": "string", "description": "Destination AirPack ID (e.g. 'notebook' or 'code', must differ from caller pack)" },
                    "target_workspace": { "type": "string", "description": "Destination workspace alias, name, or ID (optional; defaults to active workspace for target_pack)" },
                    "source_workspace": { "type": "string", "description": "Source workspace alias, name, or ID (optional; defaults to active workspace for caller pack)" },
                    "payload_type": { "type": "string", "enum": ["artifact_file", "summary_note", "benchmark_data", "spec_markdown"], "description": "Type of handoff payload" },
                    "title": { "type": "string", "description": "Short artifact title or filename" },
                    "intent_note": { "type": "string", "description": "Concise intent note (max 200 chars)" },
                    "source_rel_path": { "type": "string", "description": "Optional relative path inside source workspace (jailed, sensitive files blocked)" },
                    "content": { "type": "string", "description": "Optional inline text/markdown/json content if not sending an existing file" }
                },
                "required": ["target_pack", "payload_type", "title"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        },
        {
            "name": "core_handoff_list",
            "description": "Lists incoming or outgoing Cross-Pack Handoff artifacts staged in .airlock/handoffs/ for the active pack.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "direction": { "type": "string", "enum": ["incoming", "outgoing", "all"], "description": "Filter direction (default: 'incoming')" },
                    "limit": { "type": "integer", "description": "Maximum number of handoffs to return (default 20, max 50)" }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "project_overview",
            "description": "Returns the jailed project directory tree (ignoring node_modules/.git/target) and short git status in 1 call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID (defaults to active default workspace)" },
                    "max_depth": { "type": "integer", "description": "Max folder depth (default 3, max 6)" }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "smart_search",
            "description": "Fast ripgrep-style text/regex search across project files returning file paths, line numbers, and 2 lines of context.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "query": { "type": "string", "description": "Search text or regex pattern" },
                    "path": { "type": "string", "description": "Optional relative subfolder or file" },
                    "case_insensitive": { "type": "boolean", "description": "Ignore case (default false)" },
                    "max_results": { "type": "integer", "description": "Max matches (default 30)" }
                },
                "required": ["query"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "read_file_range",
            "description": "Reads specific line ranges from one file or multiple files in batch_paths (even across mounted workspaces) with line numbers.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Relative file path" },
                    "start_line": { "type": "integer", "description": "1-based start line (default 1)" },
                    "end_line": { "type": "integer", "description": "1-based end line (default start_line + 120)" },
                    "batch_paths": {
                        "type": "array",
                        "description": "Optional array of { workspace?, path, start_line, end_line } to read multiple slices in 1 turn",
                        "items": {
                            "type": "object",
                            "properties": {
                                "workspace": { "type": "string", "description": "Optional workspace alias override for this item" },
                                "path": { "type": "string" },
                                "start_line": { "type": "integer" },
                                "end_line": { "type": "integer" }
                            },
                            "required": ["path"]
                        }
                    }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "batch_inspect",
            "description": "Compound read-only inspection: runs optional instructions/GEMINI.md rules, project_overview, up to 3 find_patterns, up to 8 code_outline calls, up to 4 smart_search queries, up to 6 read_slices, and up to 6 symbol_reads concurrently in 1 turn.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "include_instructions": { "type": "boolean", "description": "Include global and workspace GEMINI.md rules (default false; auto-injected once on first WebMCP batch_inspect per workspace)" },
                    "include_overview": { "type": "boolean", "description": "Include directory overview + git status (default false)" },
                    "include_memory": { "type": "boolean", "description": "Include top-K relevant procedural memories (<= 600 chars) with provenance tags (default true)" },
                    "overview_depth": { "type": "integer", "description": "Overview folder depth (default 2, max 4)" },
                    "find_patterns": {
                        "type": "array",
                        "description": "Up to 3 glob/substring filename find queries",
                        "items": {
                            "type": "object",
                            "properties": {
                                "pattern": { "type": "string" },
                                "path": { "type": "string" },
                                "max_results": { "type": "integer" }
                            },
                            "required": ["pattern"]
                        }
                    },
                    "outline_paths": {
                        "type": "array",
                        "description": "Up to 8 relative file paths for symbol outline extraction",
                        "items": { "type": "string" }
                    },
                    "searches": {
                        "type": "array",
                        "description": "Up to 4 smart_search queries",
                        "items": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string" },
                                "path": { "type": "string" },
                                "case_insensitive": { "type": "boolean" },
                                "max_results": { "type": "integer" }
                            },
                            "required": ["query"]
                        }
                    },
                    "read_slices": {
                        "type": "array",
                        "description": "Up to 6 { workspace?, path, start_line?, end_line?, hashline? } line-range file reads (default 120 lines, max 160 lines per slice on WebMCP; set hashline=true for LINE#HH anchors)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "workspace": { "type": "string" },
                                "path": { "type": "string" },
                                "start_line": { "type": "integer" },
                                "end_line": { "type": "integer" },
                                "hashline": { "type": "boolean" }
                            },
                            "required": ["path"]
                        }
                    },
                    "symbol_reads": {
                        "type": "array",
                        "description": "Up to 6 AST-bounded symbol body reads { path, query, include_docs?, max_lines? }",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string" },
                                "query": { "type": "string" },
                                "include_docs": { "type": "boolean" },
                                "max_lines": { "type": "integer" }
                            },
                            "required": ["path", "query"]
                        }
                    },
                    "ast_searches": {
                        "type": "array",
                        "description": "Up to 3 structural AST pattern searches using $VAR / $$$ metavariables (skips comments & string literals)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "pattern": { "type": "string", "description": "Structural code pattern e.g. 'old_fn($A, $$$ARGS)'" },
                                "path": { "type": "string", "description": "Optional relative file/folder scope" },
                                "ext": { "type": "string", "description": "Optional file extension filter e.g. 'rs', 'ts'" },
                                "max_results": { "type": "integer" }
                            },
                            "required": ["pattern"]
                        }
                    }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "surgical_edit",
            "description": "Replaces exact search blocks inside a file without rewriting the whole file. Saves 75-85% tokens and saves a snapshot for 1-click revert.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Target relative file path" },
                    "edits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "search": { "type": "string", "description": "Exact existing text block" },
                                "replace": { "type": "string", "description": "Replacement text block" },
                                "replace_all": { "type": "boolean", "description": "Replace all occurrences (default false)" }
                            },
                            "required": ["search", "replace"]
                        }
                    }
                },
                "required": ["path", "edits"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        },
        {
            "name": "multi_surgical_edit",
            "description": "Atomic multi-file surgical edit (1-8 files in one workspace): pre-flight validates EVERY search block and optional verify command before writing any file, records shared group revert snapshot, and optionally runs warm LSP check and verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "files": {
                        "type": "array",
                        "description": "List of 1 to 8 { path, edits } operations",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string" },
                                "edits": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "search": { "type": "string" },
                                            "replace": { "type": "string" },
                                            "replace_all": { "type": "boolean" },
                                            "anchor_start": { "type": "string", "description": "Optional Hashline start anchor 'LINE#HH' from batch_inspect(hashline=true)" },
                                            "anchor_end": { "type": "string", "description": "Optional Hashline end anchor 'LINE#HH' (defaults to anchor_start)" }
                                        },
                                        "required": ["replace"]
                                    }
                                }
                            },
                            "required": ["path", "edits"]
                        }
                    },
                    "ast_rewrites": {
                        "type": "array",
                        "description": "Up to 4 structural AST multi-file rewrites using $VAR / $$$ metavariables (set dry_run=true to preview unified diff without disk writes)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "pattern": { "type": "string" },
                                "replace": { "type": "string" },
                                "path": { "type": "string", "description": "Optional relative file/folder scope" },
                                "ext": { "type": "string", "description": "Optional extension filter e.g. 'rs', 'ts'" },
                                "dry_run": { "type": "boolean", "description": "Preview diff without writing to disk (default false)" }
                            },
                            "required": ["pattern", "replace"]
                        }
                    },
                    "post_check_lsp": {
                        "type": "boolean",
                        "description": "Run warm-only fast LSP diagnostic check on edited files (skips without cold-start if server is not already warm)"
                    },
                    "verify_command": {
                        "type": "string",
                        "description": "Optional verification command to execute right after editing (validated & HITL-checked before writing any file)"
                    },
                    "verify_commands": {
                        "type": "array",
                        "description": "Optional pipeline of 1 to 5 verification commands executed sequentially after editing",
                        "items": { "type": "string" }
                    },
                    "auto_promote_secs": {
                        "type": "integer",
                        "description": "Auto-promote verification to background job after N seconds (1-25; default 18 on WebMCP)"
                    }
                }
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        },
        {
            "name": "patch_and_verify",
            "description": "Macro tool: applies surgical_edit blocks (saving rollback snapshot first) AND runs a verification command (e.g., npm test / cargo check) with optional async job auto-promotion.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string" },
                    "edits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "search": { "type": "string" },
                                "replace": { "type": "string" },
                                "replace_all": { "type": "boolean" }
                            },
                            "required": ["search", "replace"]
                        }
                    },
                    "verify_command": { "type": "string", "description": "Verification shell command to run right after patching" },
                    "auto_promote_secs": { "type": "integer", "description": "Auto-promote verify command to async background job after N seconds (1-25; default 18 for WebMCP)" }
                },
                "required": ["path", "edits", "verify_command"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        },
        {
            "name": "run_command_compressed",
            "description": "Executes a shell command in workspace and compresses logs via Token Guard. On WebMCP (or when auto_promote_secs is set), long commands auto-promote to a background job instead of timing out.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "command": { "type": "string" },
                    "timeout_secs": { "type": "integer", "description": "Timeout in seconds (default 18; max 30 sync or 1800 if promoted)" },
                    "max_lines": { "type": "integer", "description": "Max compressed lines (default 60)" },
                    "auto_promote_secs": { "type": "integer", "description": "Auto-promote to async background job if still running after N seconds (1-25; default 18 for WebMCP)" }
                },
                "required": ["command"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        },
        {
            "name": "write_file_jailed",
            "description": "Creates or overwrites a file strictly inside workspace_root while saving a rollback snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "find_files",
            "description": "Fast glob-based file path discovery ignoring node_modules/.git/target/dist without reading file contents.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "pattern": { "type": "string", "description": "Wildcard glob pattern (e.g. *.rs, *auth*, src/*.ts)" },
                    "path": { "type": "string", "description": "Optional relative subfolder" },
                    "max_results": { "type": "integer", "description": "Max files returned (default 80, max 300)" }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "code_outline",
            "description": "Extracts symbol declarations (functions, structs, classes, interfaces, headings) with line numbers before reading slices.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Target relative file path" },
                    "max_symbols": { "type": "integer", "description": "Max symbols (default 120, max 400)" }
                },
                "required": ["path"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "read_symbol",
            "description": "Reads the exact AST definition (including doc comments/decorators) of a single symbol (e.g. 'AppState::snapshot' or 'Client.connect') from a source file without guessing line ranges.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Target relative file path" },
                    "symbol": { "type": "string", "description": "Symbol name or qualified name (e.g. 'MyStruct::method' or 'helper')" },
                    "include_docs": { "type": "boolean", "description": "Include leading doc comments/attributes/decorators (default true)" },
                    "max_lines": { "type": "integer", "description": "Max lines returned for the symbol body (default 200, max 500)" }
                },
                "required": ["path", "symbol"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }
    ]) {
        Value::Array(arr) => arr,
        _ => Vec::new(),
    };
    if let Value::Array(rest) = json!([
        {
            "name": "lsp_diagnostics",
            "description": "Queries active Language Server diagnostics (compiler/type errors & warnings) for a file or workspace on demand (zero background bloat).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Optional relative file path to analyze immediately" },
                    "severity": {
                        "type": "string",
                        "enum": ["error", "warning", "all"],
                        "description": "Filter severity (default 'all')"
                    }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "lsp_definition",
            "description": "Jumps to the semantic symbol definition at 1-based line and character via on-demand Language Server (returns jailed path & preview).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Target relative file path" },
                    "line": { "type": "integer", "description": "1-based line number" },
                    "character": { "type": "integer", "description": "1-based character/column offset" }
                },
                "required": ["path", "line", "character"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "lsp_references",
            "description": "Finds semantic cross-file references to the symbol at 1-based line and character via Language Server.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Target relative file path" },
                    "line": { "type": "integer", "description": "1-based line number" },
                    "character": { "type": "integer", "description": "1-based character/column offset" },
                    "max_results": { "type": "integer", "description": "Max references returned (default 30, max 100)" }
                },
                "required": ["path", "line", "character"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "lsp_hover",
            "description": "Retrieves resolved type signature and documentation on hover at 1-based line and character via Language Server.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "path": { "type": "string", "description": "Target relative file path" },
                    "line": { "type": "integer", "description": "1-based line number" },
                    "character": { "type": "integer", "description": "1-based character/column offset" }
                },
                "required": ["path", "line", "character"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "git_ops",
            "description": "Safe structured Git operations with compressed output: status, diff, diff_staged, log, branch, show, blame, stash_list, add, commit, worktree_list, worktree_create, worktree_remove, plus transactional shadow_checkpoint, shadow_list, shadow_diff, shadow_rollback.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "op": {
                        "type": "string",
                        "enum": ["status", "diff", "diff_staged", "log", "branch", "show", "blame", "stash_list", "add", "commit", "worktree_list", "worktree_create", "worktree_remove", "shadow_checkpoint", "shadow_list", "shadow_diff", "shadow_rollback"]
                    },
                    "path": { "type": "string", "description": "Optional relative file/folder path" },
                    "message": { "type": "string", "description": "Commit message (for op=commit) or checkpoint label (for op=shadow_checkpoint)" },
                    "target": { "type": "string", "description": "Commit/ref for op=show, worktree slug for worktree_create/worktree_remove, or shadow checkpoint SHA for shadow_diff/shadow_rollback" },
                    "branch": { "type": "string", "description": "Optional branch name for op=worktree_create (defaults to airlock/<target>)" },
                    "limit": { "type": "integer", "description": "Max commits for op=log (default 15, max 50)" }
                },
                "required": ["op"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        },
        {
            "name": "file_ops",
            "description": "Jailed file management (mkdir, move, delete) with snapshot backup for 1-click revert on delete/move.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "action": { "type": "string", "enum": ["mkdir", "move", "delete"] },
                    "path": { "type": "string", "description": "Target relative path" },
                    "destination": { "type": "string", "description": "Destination relative path (required for action=move)" }
                },
                "required": ["action", "path"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": false
            }
        },
        {
            "name": "start_command_job",
            "description": "Starts a long-running shell command asynchronously in non-interactive mode (CI=true, GIT_TERMINAL_PROMPT=0, PYTHONUNBUFFERED=1) and returns job_id immediately (<50ms). Follow with poll_command_job (which waits up to 22s per call automatically; never run sleep).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "command": { "type": "string", "description": "Shell command to run in background" },
                    "label": { "type": "string", "description": "Optional short label" },
                    "timeout_secs": { "type": "integer", "description": "Max runtime seconds (default 300, max 1800)" }
                },
                "required": ["command"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        },
        {
            "name": "poll_command_job",
            "description": "Polls status and compressed incremental output from a background job. Automatically long-polls up to wait_secs (default 22s for WebMCP) and wakes immediately when the job finishes, avoiding spin-polling or sleep commands.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" },
                    "from_line": { "type": "integer", "description": "0-based line offset (default 0)" },
                    "max_lines": { "type": "integer", "description": "Max compressed lines (default 80)" },
                    "wait_secs": { "type": "integer", "description": "Long-poll wait up to N seconds (0-26) for completion before returning (default 22 for WebMCP, 0 for local)" }
                },
                "required": ["job_id"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "stop_command_job",
            "description": "Stops a running background command job and terminates its process tree.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" }
                },
                "required": ["job_id"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "list_skills",
            "description": "Lists active Agent Skills (SKILL.md) discovered across workspace, enabled plugins, and global skills. Supports optional query, scope, and compact filtering.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Optional case-insensitive filter on skill name or description" },
                    "scope": { "type": "string", "enum": ["workspace", "plugin", "global"], "description": "Optional scope filter" },
                    "compact": { "type": "boolean", "description": "If true, emits single-line compact catalog entries so large catalogs fit within WebMCP output limits (auto-enabled on WebMCP when >15 skills)" },
                    "include_explicit": { "type": "boolean", "description": "If true, includes explicit-only skills in the unfiltered listing (default false when query is omitted)" }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "load_skill",
            "description": "Loads the full SKILL.md instructions and bundled resource file list for a specific skill by name (progressive disclosure).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Exact skill name from list_skills / system prompt catalog" }
                },
                "required": ["name"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "read_skill_resource",
            "description": "Reads a jailed text resource file (e.g. references/guide.md or scripts/helper.py) bundled inside an active skill directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Active skill name" },
                    "path": { "type": "string", "description": "Relative path inside the skill folder (e.g. references/checklist.md)" }
                },
                "required": ["name", "path"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "upsert_artifact",
            "description": "Creates or updates a structured session artifact (implementation_plan, task_list, walkthrough, or review_note) in Airlock's Artifacts panel without polluting git status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "kind": { "type": "string", "description": "Artifact type: implementation_plan | task_list | walkthrough | review_note" },
                    "title": { "type": "string", "description": "Concise human-readable title" },
                    "content_md": { "type": "string", "description": "Full Markdown document content (supports tables and task checkboxes)" }
                },
                "required": ["kind", "title", "content_md"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "request_plan_approval",
            "description": "Marks the current implementation_plan artifact as awaiting_approval and cleanly pauses execution so the user can review/comment/approve.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "artifact_id": { "type": "string", "description": "Optional specific artifact ID (defaults to session implementation_plan)" },
                    "summary": { "type": "string", "description": "Brief summary of what was planned for user review" }
                },
                "required": ["summary"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "run_command",
            "description": "Unified shell execution & job manager: action='run' (auto-promotes after 18s on WebMCP), 'start' (immediate background job), 'poll' (long-polls up to 22s automatically; NEVER use sleep), or 'stop'. Supports single 'command' or sequential 1-5 step 'commands' pipeline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "action": {
                        "type": "string",
                        "enum": ["run", "start", "poll", "stop"],
                        "description": "Execution mode (default 'run')"
                    },
                    "command": { "type": "string", "description": "Single shell command (for action='run' or 'start')" },
                    "commands": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Sequential pipeline of 1 to 5 commands (stops on first failure)"
                    },
                    "label": { "type": "string", "description": "Optional label for background job" },
                    "job_id": { "type": "string", "description": "Target background job ID (required for action='poll' or 'stop')" },
                    "from_line": { "type": "integer", "description": "1-based/0-based cursor returned as NEXT_FROM_LINE when polling" },
                    "max_lines": { "type": "integer", "description": "Max log lines returned (default 60 for run, 80 for poll)" },
                    "wait_secs": { "type": "integer", "description": "Long-poll wait duration (0-26s; default 22 on WebMCP)" },
                    "timeout_secs": { "type": "integer", "description": "Execution timeout in seconds" },
                    "auto_promote_secs": { "type": "integer", "description": "Auto-promote sync command to background job after N seconds (1-25; default 18 on WebMCP)" }
                }
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        },
        {
            "name": "lsp_query",
            "description": "Unified IDE intelligence powered by workspace LSP & AST: op='diagnostics' | 'definition' | 'references' | 'hover' | 'impact' | 'workspace_symbol' | 'implementation' | 'call_hierarchy' | 'rename' | 'code_action' | 'simulate_edit'.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "op": {
                        "type": "string",
                        "enum": ["diagnostics", "definition", "references", "hover", "impact", "workspace_symbol", "implementation", "call_hierarchy", "rename", "code_action", "simulate_edit"],
                        "description": "LSP/AST operation (default 'diagnostics')"
                    },
                    "path": { "type": "string", "description": "Relative file path (required for position/file ops, optional for workspace diagnostics)" },
                    "query": { "type": "string", "description": "Symbol search query for op='workspace_symbol'" },
                    "symbol": { "type": "string", "description": "Symbol name for op='impact' or op='workspace_symbol' (auto-locates declaration line/column via AST when line/character omitted)" },
                    "line": { "type": "integer", "description": "1-based line number" },
                    "character": { "type": "integer", "description": "1-based character column" },
                    "end_line": { "type": "integer", "description": "Optional 1-based end line for op='code_action'" },
                    "end_character": { "type": "integer", "description": "Optional 1-based end column for op='code_action'" },
                    "severity": { "type": "string", "enum": ["all", "error", "warning"], "description": "Severity filter for op='diagnostics'" },
                    "include_declaration": { "type": "boolean", "description": "Include declaration for op='references'" },
                    "direction": { "type": "string", "enum": ["incoming", "outgoing", "both"], "description": "Traversal direction for op='call_hierarchy' (default 'both')" },
                    "new_name": { "type": "string", "description": "Target symbol name for op='rename'" },
                    "kind": { "type": "string", "description": "Optional codeAction kind filter (e.g. 'quickfix', 'source.organizeImports')" },
                    "apply_index": { "type": "integer", "description": "Action index from op='code_action' listing to preview/apply" },
                    "dry_run": { "type": "boolean", "description": "Preview WorkspaceEdit diff without disk writes for op='rename'/'code_action' (default true)" },
                    "edits": {
                        "type": "array",
                        "description": "In-memory [{search, replace, replace_all?}] edits for zero-disk op='simulate_edit'",
                        "items": {
                            "type": "object",
                            "properties": {
                                "search": { "type": "string" },
                                "replace": { "type": "string" },
                                "replace_all": { "type": "boolean" }
                            },
                            "required": ["search", "replace"]
                        }
                    },
                    "simulated_content": { "type": "string", "description": "Optional full simulated file text for op='simulate_edit'" },
                    "max_results": { "type": "integer", "description": "Max locations/items returned" }
                }
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        },
        {
            "name": "discover_tools",
            "description": "On-demand keyword search across connected downstream MCP Aggregator tools and AirLock built-in tools (returns compact signatures without bloating tools/list).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search keywords (e.g. 'worktree', 'browser screenshot', 'sql')" },
                    "scope": { "type": "string", "enum": ["all", "downstream", "builtin"], "description": "Filter catalog scope (default 'all')" },
                    "max_results": { "type": "integer", "description": "Max tools returned (default 8, max 20)" }
                }
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "session_checkpoint",
            "description": "Saves, loads (with automatic git HEAD/dirty drift detection), or clears persistent per-workspace session state and emits a copy-pasteable ANTIGRAVITY_HANDOFF_PROMPT on save.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "op": {
                        "type": "string",
                        "enum": ["save", "load", "clear"],
                        "description": "Checkpoint operation (default 'load')"
                    },
                    "goal": { "type": "string", "description": "Current objective / task goal (for op='save')" },
                    "stage": {
                        "type": "string",
                        "enum": ["inspect", "blueprint", "implement"],
                        "description": "Workflow stage to tailor WEBMCP_NEXT_SESSION_PROMPT & ANTIGRAVITY_HANDOFF_PROMPT"
                    },
                    "blueprint_path": { "type": "string", "description": "Primary blueprint/plan file path for handoff prompts" },
                    "blueprint_paths": { "type": "array", "items": { "type": "string" }, "description": "Optional list of blueprint file paths (op='save')" },
                    "recommended_skills": { "type": "array", "items": { "type": "string" }, "description": "Optional skill names recommended for the next session" },
                    "status": { "type": "string", "description": "Status tag such as in_progress, blocked, or ready_to_verify (for op='save')" },
                    "decisions": { "type": "array", "items": { "type": "string" }, "description": "Key architectural/implementation decisions" },
                    "completed": { "type": "array", "items": { "type": "string" }, "description": "Completed milestones" },
                    "next_steps": { "type": "array", "items": { "type": "string" }, "description": "Remaining action items" },
                    "open_issues": { "type": "array", "items": { "type": "string" }, "description": "Blocking issues or risks" },
                    "touched_files": { "type": "array", "items": { "type": "string" }, "description": "Explicit modified files (auto-merged with recent Airlock audit edits)" },
                    "notes": { "type": "string", "description": "Concise freeform handoff notes" },
                    "strict_evidence_gate": { "type": "boolean", "description": "If true on op='save', block checkpoint save when verification ledger has stale or failed checks (default false)" }
                }
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "memory_ops",
            "description": "Unified procedural memory, verification ledger, and trace span operations: search, record, reinforce, deprecate, reflect (tool-less prompt or JSON ingest), ledger_status, and query_traces.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["search", "record", "reinforce", "deprecate", "reflect", "ledger_status", "query_traces"],
                        "description": "Memory, verification ledger, or trace operation to perform"
                    },
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" },
                    "query": { "type": "string", "description": "FTS5 search query for op='search'" },
                    "id": { "type": "string", "description": "Target memory ID for op='reinforce' or op='deprecate'" },
                    "trigger_pattern": { "type": "string", "description": "Error signature or recurring task trigger for op='record'" },
                    "steps": { "type": "string", "description": "Ordered minimal resolution steps for op='record'" },
                    "outcome": { "type": "string", "description": "Verified outcome observed for op='record'" },
                    "lesson": { "type": "string", "description": "Short reusable rule or pitfall to avoid for op='record'" },
                    "covered_paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Relative workspace file paths covered by this memory (op='record')"
                    },
                    "status": { "type": "string", "description": "Optional trace status filter ('ok' | 'error' | 'reverted' | 'blocked') for op='query_traces'" },
                    "limit": { "type": "integer", "description": "Max items/rows to return (default 5 for search, 20 for query_traces/reflect)" },
                    "max_chars": { "type": "integer", "description": "Max rendered character budget for op='search' (default 600, hard-capped at 600)" },
                    "reflection_json": { "type": "string", "description": "Optional JSON output from tool-less reflection pass to parse and persist as candidate memories (op='reflect')" }
                },
                "required": ["op"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        }
    ]) {
        items.extend(rest);
    }
    if let Value::Array(tier3) = json!([
        {
            "name": "code_exec",
            "description": "Tier 3 Code Mode (Rhai sandbox, opt-in feature 'code-mode'): runs a read-only script with jailed host APIs search(query, path), ast_search(pattern, path), read_slice(path, start, end), outline(path), lsp_refs(path, line, col), git_blame(path). Hard limits: 25 host calls, 10s timeout, 8 KB JSON output.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": { "type": "string", "description": "Rhai script to evaluate against the read-only workspace host API" },
                    "timeout_secs": { "type": "integer", "description": "Optional execution timeout in seconds (1-10, default 10)" },
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" }
                },
                "required": ["script"]
            },
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        },
        {
            "name": "dap_debug",
            "description": "Tier 3 Headless Debug Adapter Protocol (DAP, opt-in feature 'dap-bridge'): unified op='detect' | 'launch' | 'attach' | 'set_breakpoints' | 'continue' | 'step_over' | 'step_in' | 'stack_trace' | 'locals' | 'evaluate' | 'stop'. Auto-detects codelldb/lldb-dap/debugpy/js-debug/dlv, max 1 active session, 5m idle timeout, OS Job Object containment.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["detect", "launch", "attach", "set_breakpoints", "continue", "step_over", "step_in", "stack_trace", "locals", "evaluate", "stop"],
                        "description": "DAP debugging operation"
                    },
                    "adapter": { "type": "string", "description": "Optional adapter ID (codelldb | lldb-dap | debugpy | js-debug | dlv)" },
                    "adapter_command": { "type": "string", "description": "Optional custom DAP adapter executable" },
                    "adapter_args": { "type": "array", "items": { "type": "string" }, "description": "Optional args for custom DAP adapter" },
                    "program": { "type": "string", "description": "Target program path for op='launch'" },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Target program arguments for op='launch'" },
                    "pid": { "type": "integer", "description": "Target process ID for op='attach'" },
                    "config": { "type": "object", "description": "Optional raw DAP launch/attach configuration fields" },
                    "path": { "type": "string", "description": "Relative workspace file path for op='set_breakpoints'" },
                    "lines": { "type": "array", "items": { "type": "integer" }, "description": "1-based line numbers for op='set_breakpoints'" },
                    "thread_id": { "type": "integer", "description": "Target thread ID (default 1)" },
                    "frame_id": { "type": "integer", "description": "Target stack frame ID for op='locals' or op='evaluate'" },
                    "levels": { "type": "integer", "description": "Max stack frames for op='stack_trace' (default 20)" },
                    "expression": { "type": "string", "description": "Expression to evaluate for op='evaluate'" },
                    "context": { "type": "string", "description": "DAP evaluate context (default 'repl')" },
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" }
                },
                "required": ["op"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        },
        {
            "name": "pty_session",
            "description": "Tier 3 Stateful Interactive PTY (ConPTY/openpty, opt-in feature 'pty-session'): unified op='spawn' | 'send' | 'read' | 'wait_for' | 'resize' | 'close' | 'list'. Supports regex wait_for, 64 KB ring-buffer scrollback, max 2 concurrent sessions, 5m idle cleanup, and OS containment.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["spawn", "send", "read", "wait_for", "resize", "close", "list"],
                        "description": "Interactive PTY operation"
                    },
                    "session_id": { "type": "string", "description": "Target PTY session ID (required for send/read/wait_for/resize/close)" },
                    "command": { "type": "string", "description": "Executable or shell command for op='spawn'" },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Optional command arguments for op='spawn'" },
                    "cwd": { "type": "string", "description": "Optional relative workspace working directory for op='spawn'" },
                    "cols": { "type": "integer", "description": "Terminal width in columns (default 120)" },
                    "rows": { "type": "integer", "description": "Terminal height in rows (default 30)" },
                    "input": { "type": "string", "description": "Raw text or control sequence to send for op='send'" },
                    "append_newline": { "type": "boolean", "description": "Append newline after input for op='send' (default false)" },
                    "pattern": { "type": "string", "description": "Regex pattern to await for op='wait_for'" },
                    "timeout_secs": { "type": "integer", "description": "Wait timeout in seconds for op='wait_for' (1-30, default 10)" },
                    "from_offset": { "type": "integer", "description": "Byte offset cursor for incremental op='read' or op='wait_for'" },
                    "tail_bytes": { "type": "integer", "description": "Tail byte count when from_offset is omitted for op='read' (default 8192)" },
                    "strip_ansi": { "type": "boolean", "description": "Strip ANSI escape codes from returned output (default true)" },
                    "workspace": { "type": "string", "description": "Optional mounted workspace alias or ID" }
                },
                "required": ["op"]
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": true
            }
        }
    ]) {
        items.extend(tier3);
    }
    for item in &mut items {
        if let Some(obj) = item.as_object_mut() {
            if let Some(name) = obj.get("name").and_then(|v| v.as_str()).map(str::to_string) {
                if let Some(schema) = output_schema_for_tool(&name) {
                    obj.insert("outputSchema".to_string(), schema);
                }
            }
        }
    }
    Value::Array(items)
}

fn output_schema_for_tool(name: &str) -> Option<Value> {
    match name {
        "run_command" => Some(json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "action": { "type": "string" },
                "status": { "type": "string" },
                "exit_code": { "type": ["integer", "null"] },
                "job_id": { "type": ["string", "null"] },
                "command": { "type": ["string", "null"] },
                "test_report": {
                    "type": "object",
                    "properties": {
                        "runner": { "type": "string" },
                        "passed": { "type": "integer" },
                        "failed": { "type": "integer" },
                        "skipped": { "type": "integer" },
                        "duration_ms": { "type": "integer" },
                        "failures": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "test": { "type": "string" },
                                    "location": { "type": "string" },
                                    "summary": { "type": "string" }
                                },
                                "required": ["test", "summary"]
                            }
                        }
                    },
                    "required": ["runner", "passed", "failed", "skipped", "failures"]
                }
            },
            "required": ["ok", "action", "status"]
        })),
        "batch_inspect" => Some(json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "sections": { "type": "array", "items": { "type": "string" } },
                "char_count": { "type": "integer" }
            },
            "required": ["ok", "sections", "char_count"]
        })),
        "multi_surgical_edit" => Some(json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "dry_run": { "type": "boolean" },
                "group_id": { "type": ["string", "null"] },
                "files_requested": { "type": "integer" },
                "ast_rules_requested": { "type": "integer" }
            },
            "required": ["ok", "dry_run"]
        })),
        "lsp_query" => Some(json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "op": { "type": "string" },
                "path": { "type": ["string", "null"] },
                "dry_run": { "type": ["boolean", "null"] },
                "line_count": { "type": "integer" }
            },
            "required": ["ok", "op", "line_count"]
        })),
        "git_ops" => Some(json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "op": { "type": "string" },
                "line_count": { "type": "integer" }
            },
            "required": ["ok", "op", "line_count"]
        })),
        "session_checkpoint" => Some(json!({
            "type": "object",
            "properties": {
                "ok": { "type": "boolean" },
                "op": { "type": "string" },
                "stage": { "type": ["string", "null"] },
                "status": { "type": ["string", "null"] },
                "git_head": { "type": ["string", "null"] }
            },
            "required": ["ok", "op"]
        })),
        _ => None,
    }
}

/// Returns built-in tool schemas filtered/shaped for the active connection profile.
pub fn mcp_tools_list_for_profile(
    profile: McpToolProfile,
    enable_delegation: bool,
    expose_skills: bool,
    is_webmcp: bool,
) -> Value {
    let all = match mcp_tools_list() {
        Value::Array(arr) => arr,
        _ => Vec::new(),
    };

    let filtered: Vec<Value> = match profile {
        McpToolProfile::Full => all
            .into_iter()
            .filter(|t| {
                let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if is_webmcp && name == "spawn_subagent" {
                    return false;
                }
                if name == "delegate_local_agent" && !(is_webmcp && enable_delegation) {
                    return false;
                }
                true
            })
            .collect(),
        McpToolProfile::Compact => {
            all.into_iter()
                .filter(|t| {
                    let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    if is_webmcp && name == "spawn_subagent" {
                        return false;
                    }
                    if name == "delegate_local_agent" {
                        return is_webmcp && enable_delegation;
                    }
                    COMPACT_TOOLS.contains(&name) || (expose_skills && SKILL_TOOLS.contains(&name))
                })
                .collect()
        }
    };

    Value::Array(filtered)
}

pub(crate) fn is_known_builtin_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "list_workspaces"
            | "core_handoff_propose"
            | "core_handoff_list"
            | "discover_tools"
            | "project_overview"
            | "smart_search"
            | "read_file_range"
            | "batch_inspect"
            | "surgical_edit"
            | "multi_surgical_edit"
            | "patch_and_verify"
            | "run_command_compressed"
            | "run_command"
            | "write_file_jailed"
            | "find_files"
            | "code_outline"
            | "read_symbol"
            | "lsp_diagnostics"
            | "lsp_definition"
            | "lsp_references"
            | "lsp_hover"
            | "lsp_query"
            | "session_checkpoint"
            | "memory_ops"
            | "git_ops"
            | "file_ops"
            | "start_command_job"
            | "poll_command_job"
            | "stop_command_job"
            | "list_skills"
            | "load_skill"
            | "read_skill_resource"
            | "upsert_artifact"
            | "request_plan_approval"
            | "code_exec"
            | "dap_debug"
            | "pty_session"
    )
}

pub(crate) fn normalized_arg_str(args: &Value, key: &str, default: &str) -> String {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

pub fn is_tool_read_only(tool_name: &str, args: &Value) -> bool {
    match tool_name {
        "list_workspaces"
        | "core_handoff_list"
        | "discover_tools"
        | "project_overview"
        | "smart_search"
        | "read_file_range"
        | "batch_inspect"
        | "find_files"
        | "code_outline"
        | "read_symbol"
        | "lsp_diagnostics"
        | "lsp_definition"
        | "lsp_references"
        | "lsp_hover"
        | "poll_command_job"
        | "list_skills"
        | "load_skill"
        | "read_skill_resource"
        | "code_exec" => true,
        "dap_debug" => matches!(
            normalized_arg_str(args, "op", "detect").as_str(),
            "detect" | "stack_trace" | "locals" | "evaluate"
        ),
        "pty_session" => matches!(
            normalized_arg_str(args, "op", "list").as_str(),
            "list" | "read" | "wait_for"
        ),
        "lsp_query" => {
            let op = normalized_arg_str(args, "op", "diagnostics");
            let is_write_op = matches!(op.as_str(), "rename" | "code_action" | "code_actions" | "quickfix");
            if is_write_op {
                args.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true)
            } else {
                true
            }
        }
        "run_command" => normalized_arg_str(args, "action", "run") == "poll",
        "session_checkpoint" => normalized_arg_str(args, "op", "load") == "load",
        "memory_ops" => {
            let op = normalized_arg_str(args, "op", "search");
            matches!(op.as_str(), "search" | "ledger_status" | "query_traces")
                || (op == "reflect"
                    && args
                        .get("reflection_json")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().is_empty())
                        .unwrap_or(true))
        }
        "git_ops" => {
            let op = normalized_arg_str(args, "op", "");
            matches!(
                op.as_str(),
                "status"
                    | "diff"
                    | "diff_staged"
                    | "log"
                    | "branch"
                    | "show"
                    | "blame"
                    | "stash_list"
                    | "worktree_list"
                    | "shadow_list"
                    | "shadow_diff"
            )
        }
        _ => false,
    }
}

pub(crate) fn requires_hitl_in_safe_edit(tool_name: &str, args: &Value, is_read_only: bool) -> bool {
    if tool_name.contains("__") {
        return !is_read_only;
    }
    match tool_name {
        "run_command_compressed" | "patch_and_verify" | "start_command_job" => true,
        "run_command" => !matches!(
            normalized_arg_str(args, "action", "run").as_str(),
            "poll" | "stop"
        ),
        "file_ops" => normalized_arg_str(args, "action", "") == "delete",
        "git_ops" => matches!(
            normalized_arg_str(args, "op", "").as_str(),
            "commit" | "worktree_remove" | "shadow_rollback"
        ),
        "dap_debug" => matches!(
            normalized_arg_str(args, "op", "").as_str(),
            "launch" | "attach"
        ),
        "pty_session" => matches!(
            normalized_arg_str(args, "op", "").as_str(),
            "spawn" | "send"
        ),
        _ => false,
    }
}

fn builtin_tool_meta(name: &str) -> Option<(&'static str, &'static str, &'static str, Option<&'static str>)> {
    // Returns (short_tag, owner_pack, category, legacy_of)
    match name {
        // Core Platform tools (cross-pack)
        "list_workspaces" => Some(("Mounted repos", "core", "workspace", None)),
        "core_handoff_propose" => Some(("Cross-pack handoff", "core", "handoff", None)),
        "core_handoff_list" => Some(("Staged handoffs", "core", "handoff", None)),
        "discover_tools" => Some(("On-demand tool search", "core", "discovery", None)),
        "memory_ops" => Some(("Memory & traces", "core", "memory", None)),
        "session_checkpoint" => Some(("Session & handoff state", "core", "session", None)),
        "list_skills" => Some(("Discover SKILL.md", "core", "skills", None)),
        "load_skill" => Some(("Progressive load", "core", "skills", None)),
        "read_skill_resource" => Some(("Skill references", "core", "skills", None)),
        "spawn_subagent" => Some(("Local subagent", "core", "agent", None)),
        "delegate_local_agent" => Some(("WebMCP delegation", "core", "agent", None)),

        // CodeAir Pack tools (software engineering)
        "batch_inspect" => Some(("Parallel inspect", "code", "inspect", None)),
        "multi_surgical_edit" => Some(("Atomic multi-file", "code", "edit", None)),
        "write_file_jailed" => Some(("Snapshot rollback", "code", "edit", None)),
        "file_ops" => Some(("Mkdir / Move / Delete", "code", "fs", None)),
        "git_ops" => Some(("Structured Git ops", "code", "git", None)),
        "lsp_query" => Some(("Unified LSP & AST", "code", "lsp", None)),
        "run_command" => Some(("Unified shell & jobs", "code", "shell", None)),
        "upsert_artifact" => Some(("Plan / Tasks / Walkthrough", "code", "planning", None)),
        "request_plan_approval" => Some(("HITL plan review", "code", "planning", None)),
        "code_exec" => Some(("Rhai Code Mode sandbox", "code", "frontier", None)),
        "dap_debug" => Some(("Headless DAP debugger", "code", "frontier", None)),
        "pty_session" => Some(("Interactive PTY shell", "code", "frontier", None)),

        // CodeAir granular / legacy tools (Full profile)
        "project_overview" => Some(("Tree + Git status", "code", "inspect", Some("batch_inspect"))),
        "smart_search" => Some(("Ripgrep + 2-line ctx", "code", "inspect", Some("batch_inspect"))),
        "read_file_range" => Some(("Cross-repo slice", "code", "inspect", Some("batch_inspect"))),
        "find_files" => Some(("Glob & metadata", "code", "inspect", Some("batch_inspect"))),
        "code_outline" => Some(("AST symbol map", "code", "inspect", Some("batch_inspect"))),
        "read_symbol" => Some(("AST symbol body", "code", "inspect", Some("batch_inspect"))),
        "surgical_edit" => Some(("Block diff replace", "code", "edit", Some("multi_surgical_edit"))),
        "patch_and_verify" => Some(("Edit + async verify", "code", "edit", Some("multi_surgical_edit"))),
        "lsp_diagnostics" => Some(("LSP errors & warnings", "code", "lsp", Some("lsp_query"))),
        "lsp_definition" => Some(("Jump to definition", "code", "lsp", Some("lsp_query"))),
        "lsp_references" => Some(("Cross-file references", "code", "lsp", Some("lsp_query"))),
        "lsp_hover" => Some(("Type & docs hover", "code", "lsp", Some("lsp_query"))),
        "run_command_compressed" => Some(("Auto-promote log", "code", "shell", Some("run_command"))),
        "start_command_job" => Some(("Async background job", "code", "shell", Some("run_command"))),
        "poll_command_job" => Some(("Incremental job log", "code", "shell", Some("run_command"))),
        "stop_command_job" => Some(("Terminate background job", "code", "shell", Some("run_command"))),
        _ => None,
    }
}

/// Returns the structured UI catalog for every built-in MCP tool in `mcp_tools_list()`.
pub fn builtin_tools_catalog() -> Vec<BuiltinToolSummary> {
    let tools = match mcp_tools_list() {
        Value::Array(arr) => arr,
        _ => Vec::new(),
    };
    tools
        .into_iter()
        .filter_map(|tool| {
            let name = tool.get("name")?.as_str()?.to_string();
            let description = tool
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let read_only = tool
                .get("annotations")
                .and_then(|a| a.get("readOnlyHint"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let (short_tag, owner_pack, category, legacy_of) =
                builtin_tool_meta(&name).unwrap_or(("Built-in tool", "core", "general", None));
            let is_skill_tool = SKILL_TOOLS.contains(&name.as_str());
            let in_compact = COMPACT_TOOLS.contains(&name.as_str()) || is_skill_tool;
            Some(BuiltinToolSummary {
                name,
                short_tag: short_tag.to_string(),
                description,
                owner_pack: owner_pack.to_string(),
                category: category.to_string(),
                in_compact,
                is_skill_tool,
                read_only,
                legacy_of: legacy_of.map(str::to_string),
            })
        })
        .collect()
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn builtin_tools_catalog_matches_mcp_tools_list_without_drift() {
        let raw = mcp_tools_list();
        let raw_arr = raw.as_array().expect("mcp_tools_list must return array");
        let catalog = builtin_tools_catalog();
        assert_eq!(catalog.len(), raw_arr.len());

        let mut seen = std::collections::HashSet::new();
        for entry in &catalog {
            assert!(
                seen.insert(entry.name.as_str()),
                "duplicate tool in catalog: {}",
                entry.name
            );
            assert!(
                builtin_tool_meta(&entry.name).is_some(),
                "missing explicit builtin_tool_meta entry for {}",
                entry.name
            );
            assert!(
                matches!(entry.owner_pack.as_str(), "core" | "code"),
                "unexpected owner_pack '{}' for {}",
                entry.owner_pack,
                entry.name
            );
        }
        assert!(catalog.iter().any(|t| t.owner_pack == "core"));
        assert!(catalog.iter().any(|t| t.owner_pack == "code"));
    }
}
