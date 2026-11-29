use super::*;

fn user_text(s: &str) -> Value {
    json!({ "role": "user", "parts": [{ "text": s }] })
}

fn model_call(name: &str) -> Value {
    json!({ "role": "model", "parts": [{ "functionCall": { "name": name, "args": {} } }] })
}

fn user_resp(name: &str) -> Value {
    json!({ "role": "user", "parts": [{ "functionResponse": { "name": name, "response": {} } }] })
}

fn model_text(s: &str) -> Value {
    json!({ "role": "model", "parts": [{ "text": s }] })
}

#[test]
fn test_prune_history_preserves_function_call_pairs() {
    let mut hist = vec![
        user_text("turn 1"),
        model_call("a"),
        user_resp("a"),
        model_text("done 1"),
        user_text("turn 2"),
        model_call("b"),
        user_resp("b"),
        model_call("c"),
        user_resp("c"),
        model_text("done 2"),
    ];
    prune_gemini_history(&mut hist, 4);
    assert!(is_clean_user_turn(&hist[0]));
    assert_eq!(hist[0]["parts"][0]["text"], "turn 2");
    assert_eq!(hist.len(), 6);

    let mut hist2 = vec![
        user_text("t1"),
        model_call("x"),
        user_resp("x"),
        model_text("r1"),
        user_text("t2"),
        model_text("r2"),
        user_text("t3"),
        model_text("r3"),
    ];
    prune_gemini_history(&mut hist2, 5);
    assert!(is_clean_user_turn(&hist2[0]));
    assert_eq!(hist2[0]["parts"][0]["text"], "t2");
    assert_eq!(hist2.len(), 4);
}

#[test]
fn test_sse_accumulator_parses_thought_text_and_function_call() {
    let mut acc = StreamStepAccumulator::default();

    let chunk1 = r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"Analyzing "}]}}],"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":4,"totalTokenCount":124}}"#;
    let (t1, th1) = process_sse_data_line(&mut acc, chunk1).unwrap();
    assert_eq!(t1, "");
    assert_eq!(th1, "Analyzing ");

    let chunk2 = r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"workspace..."}]}}],"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":9,"totalTokenCount":129}}"#;
    let (t2, th2) = process_sse_data_line(&mut acc, chunk2).unwrap();
    assert_eq!(t2, "");
    assert_eq!(th2, "workspace...");

    let chunk3 = r#"{"candidates":[{"content":{"parts":[{"text":"Checking "}]}}]}"#;
    let (t3, th3) = process_sse_data_line(&mut acc, chunk3).unwrap();
    assert_eq!(t3, "Checking ");
    assert_eq!(th3, "");

    let chunk4 = r#"{"candidates":[{"content":{"parts":[{"text":"files."},{"functionCall":{"name":"project_overview","args":{}},"thoughtSignature":"sig_abc_123"}]}}],"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":25,"cachedContentTokenCount":80,"totalTokenCount":145}}"#;
    let (t4, th4) = process_sse_data_line(&mut acc, chunk4).unwrap();
    assert_eq!(t4, "files.");
    assert_eq!(th4, "");

    assert_eq!(acc.thought_buf, "Analyzing workspace...");
    assert_eq!(acc.text_buf, "Checking files.");
    assert_eq!(acc.function_calls.len(), 1);
    assert_eq!(acc.function_calls[0]["name"], "project_overview");
    assert_eq!(acc.usage.prompt_tokens, 120);
    assert_eq!(acc.usage.output_tokens, 25);
    assert_eq!(acc.usage.cached_tokens, 80);
    assert_eq!(acc.usage.total_tokens, 145);

    // Consecutive plain thought parts coalesce, consecutive plain text parts coalesce,
    // and the signed functionCall part keeps its thoughtSignature intact.
    assert_eq!(acc.parts.len(), 3);
    assert_eq!(acc.parts[0]["thought"], true);
    assert_eq!(acc.parts[0]["text"], "Analyzing workspace...");
    assert_eq!(acc.parts[1]["text"], "Checking files.");
    assert_eq!(acc.parts[2]["thoughtSignature"], "sig_abc_123");
}

#[test]
fn test_thinking_config_builder_per_model_family() {
    // Gemini 2.5 Flash supports budget 0 on off
    let f_off = build_gemini_thinking_config("gemini-2.5-flash", "off").unwrap();
    assert_eq!(f_off["thinkingBudget"], 0);
    assert_eq!(f_off["includeThoughts"], false);

    // Gemini 2.5 Pro minimum thinking budget is 128 on off
    let p_off = build_gemini_thinking_config("gemini-2.5-pro", "off").unwrap();
    assert_eq!(p_off["thinkingBudget"], 128);
    assert_eq!(p_off["includeThoughts"], true);

    let p_high = build_gemini_thinking_config("gemini-2.5-pro", "high").unwrap();
    assert_eq!(p_high["thinkingBudget"], 12288);

    let f_auto = build_gemini_thinking_config("gemini-2.5-flash-preview", "auto").unwrap();
    assert_eq!(f_auto["thinkingBudget"], -1);

    // Gemini 3 family uses thinkingLevel
    let g3_low = build_gemini_thinking_config("gemini-3-flash-preview", "low").unwrap();
    assert_eq!(g3_low["thinkingLevel"], "low");

    let g3_off_flash = build_gemini_thinking_config("gemini-3-flash", "off").unwrap();
    assert_eq!(g3_off_flash["thinkingLevel"], "minimal");

    assert!(build_gemini_thinking_config("gemini-3-pro", "off").is_none());

    // Legacy models receive None
    assert!(build_gemini_thinking_config("gemini-2.0-flash", "high").is_none());
    assert!(build_gemini_thinking_config("gemini-1.5-pro", "auto").is_none());
}

#[tokio::test]
async fn test_parallel_read_only_preserves_order_and_keeps_mutative_sequential() {
    use std::fs;
    let temp_dir = std::env::temp_dir().join("smart_mcp_hybrid_parallel_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    fs::write(temp_dir.join("a.txt"), "ALPHA_CONTENT\n").unwrap();
    fs::write(temp_dir.join("b.txt"), "BETA_CONTENT\n").unwrap();
    fs::write(temp_dir.join("c.txt"), "initial\n").unwrap();

    let state = Arc::new(AppState::new(temp_dir.clone()));
    let mut cancel_rx = state.reset_agent_cancel();
    let turn_start = Instant::now();

    let calls = vec![
        PendingToolCall {
            id: "call_0".to_string(),
            name: "read_file_range".to_string(),
            args: json!({ "path": "a.txt" }),
        },
        PendingToolCall {
            id: "call_1".to_string(),
            name: "read_file_range".to_string(),
            args: json!({ "path": "b.txt" }),
        },
        PendingToolCall {
            id: "call_2".to_string(),
            name: "surgical_edit".to_string(),
            args: json!({
                "path": "c.txt",
                "edits": [{ "search": "initial", "replace": "step_one" }]
            }),
        },
        PendingToolCall {
            id: "call_3".to_string(),
            name: "surgical_edit".to_string(),
            args: json!({
                "path": "c.txt",
                "edits": [{ "search": "step_one", "replace": "step_two" }]
            }),
        },
        PendingToolCall {
            id: "call_4".to_string(),
            name: "read_file_range".to_string(),
            args: json!({ "path": "c.txt" }),
        },
    ];

    let results = execute_tool_calls_hybrid(
        state.clone(),
        "Test",
        calls,
        &mut cancel_rx,
        turn_start,
        60,
        &None,
        None,
    )
    .await
    .unwrap();

    assert_eq!(results.len(), 5);
    assert_eq!(results[0].id, "call_0");
    assert!(results[0].output.text.contains("ALPHA_CONTENT"));
    assert_eq!(results[1].id, "call_1");
    assert!(results[1].output.text.contains("BETA_CONTENT"));
    assert_eq!(results[2].id, "call_2");
    assert!(!results[2].output.is_error);
    assert_eq!(results[3].id, "call_3");
    assert!(!results[3].output.is_error);
    assert_eq!(results[4].id, "call_4");
    assert!(results[4].output.text.contains("step_two"));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_cancel_saves_clean_checkpoint_without_dangling_function_call() {
    let mut hist = vec![
        user_text("Step 1"),
        json!({
            "role": "model",
            "parts": [{
                "functionCall": { "name": "read_file_range", "args": { "path": "a.rs" } },
                "thoughtSignature": "sig_complete_turn"
            }]
        }),
        user_resp("read_file_range"),
        // Imagine interruption occurred after pushing dangling model functionCall without functionResponse:
        json!({
            "role": "model",
            "parts": [{
                "functionCall": { "name": "smart_search", "args": { "query": "foo" } },
                "thoughtSignature": "sig_dangling_turn"
            }]
        }),
    ];

    ensure_clean_gemini_history(&mut hist);
    assert_eq!(hist.len(), 3, "Dangling model functionCall must be stripped");
    assert_eq!(
        hist[1]["parts"][0]["thoughtSignature"],
        "sig_complete_turn",
        "Completed turn thoughtSignature must remain intact"
    );
    assert!(hist[2]["parts"][0].get("functionResponse").is_some());
}

#[tokio::test]
async fn test_subagent_is_strictly_read_only_and_cannot_recurse() {
    let all_tools = crate::tools::mcp_tools_list()
        .as_array()
        .cloned()
        .unwrap_or_default();
    let filtered = filter_subagent_read_only_tools(all_tools);
    let names: Vec<&str> = filtered
        .iter()
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
        .collect();

    assert!(names.contains(&"read_file_range"));
    assert!(names.contains(&"smart_search"));
    assert!(names.contains(&"project_overview"));
    assert!(names.contains(&"find_files"));
    assert!(names.contains(&"code_outline"));
    assert!(names.contains(&"batch_inspect"));

    for banned in [
        "spawn_subagent",
        "delegate_local_agent",
        "surgical_edit",
        "multi_surgical_edit",
        "patch_and_verify",
        "write_file_jailed",
        "run_command_compressed",
        "start_command_job",
        "file_ops",
        "git_ops",
        "upsert_artifact",
        "request_plan_approval",
    ] {
        assert!(
            !names.contains(&banned),
            "Subagent must never expose mutative or recursive tool '{banned}'"
        );
    }

    let temp_dir = std::env::temp_dir().join("smart_mcp_subagent_recursion_test");
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).unwrap();
    let state = Arc::new(AppState::new(temp_dir.clone()));

    let nested_parent_ctx = RunContext {
        run_id: "run_child".to_string(),
        parent_run_id: Some("run_root".to_string()),
        session_id: "sess_1".to_string(),
        workspace_id: "ws-default".to_string(),
        workspace_alias: "repo".to_string(),
        workspace_clean_path: clean_path_string(&temp_dir),
        execution_mode: "read_only_subagent".to_string(),
        depth: 1,
        turn_group_id: "turn-1".to_string(),
        subagent_counter: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        acp_event_tx: None,
        model_override: None,
    };

    let recurse_err = run_subagent_turn(
        state,
        &nested_parent_ctx,
        &json!({
            "goal": "Try nested subagent",
            "max_steps": 3
        }),
    )
    .await
    .unwrap_err();
    assert!(recurse_err.contains("anti-rekursi"));

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn test_delegate_local_agent_enforces_write_opt_in_and_workspace_pin() {
    use crate::tools::execute_tool_with_run_context;
    use crate::workspace::{normalize_clean_path, WorkspaceProfile};

    let base = std::env::temp_dir().join("smart_mcp_delegate_local_agent_test");
    let _ = std::fs::remove_dir_all(&base);
    let alpha_dir = base.join("alpha");
    let beta_dir = base.join("beta");
    let gamma_dir = base.join("gamma");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();
    std::fs::create_dir_all(&gamma_dir).unwrap();

    let (_, clean_alpha) = normalize_clean_path(&alpha_dir).unwrap();
    let (_, clean_beta) = normalize_clean_path(&beta_dir).unwrap();
    let (_, clean_gamma) = normalize_clean_path(&gamma_dir).unwrap();

    let state = Arc::new(AppState::new(alpha_dir.clone()));
    {
        let mut cfg = state.config.write().await;
        cfg.agent_provider = "openai_compat".to_string();
        cfg.openai_base_url = "http://127.0.0.1:11434/v1".to_string();
        cfg.openai_model = "test-local-model".to_string();
        cfg.webmcp_allow_write_delegation = false;
        cfg.workspaces = vec![
            WorkspaceProfile {
                id: "ws-alpha".to_string(),
                alias: "alpha".to_string(),
                path: clean_alpha,
                enabled: true,
                guardrail_override: None,
                allow_sensitive_override: None,
                extra_sensitive_patterns: vec![],
                pinned: false,
            },
            WorkspaceProfile {
                id: "ws-beta".to_string(),
                alias: "beta".to_string(),
                path: clean_beta,
                enabled: true,
                guardrail_override: Some("read_only".to_string()),
                allow_sensitive_override: None,
                extra_sensitive_patterns: vec![],
                pinned: false,
            },
            WorkspaceProfile {
                id: "ws-gamma".to_string(),
                alias: "gamma".to_string(),
                path: clean_gamma,
                enabled: true,
                guardrail_override: None,
                allow_sensitive_override: None,
                extra_sensitive_patterns: vec![],
                pinned: false,
            },
        ];
        cfg.default_workspace_id = Some("ws-alpha".to_string());
    }
    state.sync_default_workspace_root().await;

    // 1. Local Agent tool declarations MUST never contain delegate_local_agent (anti-recursion)
    let agent_tools = providers::all_mcp_tools(&state).await;
    assert!(
        !agent_tools
            .iter()
            .any(|t| t["name"].as_str() == Some("delegate_local_agent")),
        "Local Agent must never receive delegate_local_agent declaration"
    );

    // 2. execute mode MUST be rejected when webmcp_allow_write_delegation == false
    let exec_blocked = execute_tool_with_run_context(
        Arc::clone(&state),
        "WebMCP",
        "delegate_local_agent",
        json!({ "action": "start", "goal": "Edit files", "mode": "execute" }),
        Some("alpha"),
        None,
    )
    .await;
    assert!(exec_blocked.is_error);
    assert!(
        exec_blocked.text.contains("Allow Local Agent Write Delegation"),
        "got: {}",
        exec_blocked.text
    );

    // 3. Even when write delegation is enabled, read_only workspace rejects mode=execute
    state.config.write().await.webmcp_allow_write_delegation = true;
    let ro_ws_blocked = execute_tool_with_run_context(
        Arc::clone(&state),
        "WebMCP",
        "delegate_local_agent",
        json!({ "action": "start", "goal": "Edit beta", "mode": "execute", "workspace": "beta" }),
        Some("beta"),
        None,
    )
    .await;
    assert!(ro_ws_blocked.is_error);
    assert!(
        ro_ws_blocked.text.contains("read_only")
            || ro_ws_blocked.text.to_ascii_lowercase().contains("read-only"),
        "got: {}",
        ro_ws_blocked.text
    );

    // 4. Seed a run belonging to @alpha and confirm cross-workspace pin poll & cancel from @gamma are rejected
    let (run_id, _rx, _) = state
        .agent_manager
        .start_run(
            None,
            "delegated_test".to_string(),
            "alpha".to_string(),
            "Alpha work".to_string(),
            "openai_compat".to_string(),
            "test-local-model".to_string(),
            "delegated_read_only".to_string(),
            6,
        )
        .await
        .unwrap();
    state
        .agent_manager
        .set_run_pinned_workspace(&run_id, Some("alpha".to_string()))
        .await;

    let wrong_pin_poll = execute_tool_with_run_context(
        Arc::clone(&state),
        "WebMCP",
        "delegate_local_agent",
        json!({ "action": "poll", "run_id": run_id, "wait_secs": 0 }),
        Some("gamma"),
        None,
    )
    .await;
    assert!(wrong_pin_poll.is_error);
    assert!(
        wrong_pin_poll.text.contains("di-pin ke workspace '@gamma'"),
        "got: {}",
        wrong_pin_poll.text
    );

    let wrong_pin_cancel = execute_tool_with_run_context(
        Arc::clone(&state),
        "WebMCP",
        "delegate_local_agent",
        json!({ "action": "cancel", "run_id": run_id }),
        Some("gamma"),
        None,
    )
    .await;
    assert!(wrong_pin_cancel.is_error);
    assert!(
        wrong_pin_cancel.text.contains("di-pin ke workspace '@gamma'"),
        "got: {}",
        wrong_pin_cancel.text
    );

    let _ = state.agent_manager.cancel_run(Some(&run_id)).await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn test_delegated_gemini_run_does_not_pollute_session_history_or_checkpoints() {
    let temp_dir = std::env::temp_dir().join("smart_mcp_delegated_gemini_isolation_test");
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).unwrap();

    let state = Arc::new(AppState::new(temp_dir.clone()));
    state.provider_secrets.write().await.gemini_api_key = "test-key".to_string();
    let existing_default_hist = vec![user_text("keep default history")];
    state.gemini_config.write().await.history = existing_default_hist.clone();

    let (cancel_tx, cancel_rx) = watch::channel(true);
    let ctx = RunContext {
        run_id: "run_del_iso".to_string(),
        parent_run_id: None,
        session_id: "delegated_ephemeral_1".to_string(),
        workspace_id: "ws-default".to_string(),
        workspace_alias: "repo".to_string(),
        workspace_clean_path: clean_path_string(&temp_dir),
        execution_mode: "delegated_execute".to_string(),
        depth: 0,
        turn_group_id: "del-iso-1".to_string(),
        subagent_counter: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        acp_event_tx: None,
        model_override: None,
    };

    let outcome = run_gemini_turn(
        Arc::clone(&state),
        "Delegated task".to_string(),
        Vec::new(),
        "sys".to_string(),
        Vec::new(),
        None,
        cancel_rx,
        false,
        ctx,
    )
    .await
    .unwrap();
    drop(cancel_tx);
    assert!(outcome.cancelled);
    assert!(
        state
            .agent_manager
            .get_history("gemini", "delegated_ephemeral_1")
            .await
            .is_empty(),
        "Delegated Gemini run must not write into AgentRunManager session history"
    );
    assert!(
        state
            .agent_manager
            .get_checkpoint("delegated_ephemeral_1")
            .await
            .is_none(),
        "Delegated Gemini run must not store TurnCheckpoint"
    );
    assert_eq!(state.gemini_config.read().await.history, existing_default_hist);

    let _ = std::fs::remove_dir_all(&temp_dir);
}
