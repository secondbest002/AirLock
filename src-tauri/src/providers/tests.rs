use super::*;
use serde_json::{json, Value};

#[test]
fn test_sanitize_schema_for_gemini() {
    let raw = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Demo",
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "query": {
                "type": ["string", "null"],
                "default": "abc",
                "description": "Query string"
            }
        }
    });
    let cleaned = sanitize_schema_for_gemini(&raw);
    assert!(cleaned.get("$schema").is_none());
    assert!(cleaned.get("additionalProperties").is_none());
    assert!(cleaned.get("title").is_none());
    assert_eq!(cleaned["properties"]["query"]["type"], "string");
    assert!(cleaned["properties"]["query"].get("default").is_none());
}

#[test]
fn test_sanitize_schema_preserves_keyword_named_properties_and_guards_required() {
    let raw = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "ArtifactInput",
        "type": "object",
        "properties": {
            "title": { "type": "string", "title": "MetaTitle", "default": "Untitled" },
            "default": { "type": "boolean" },
            "examples": { "type": "array", "items": { "type": "string" } },
            "definitions": { "type": "string" }
        },
        "required": ["title", "default", "non_existent_orphan"]
    });
    let cleaned = sanitize_schema_for_gemini(&raw);
    assert!(cleaned.get("title").is_none());
    let props = cleaned["properties"].as_object().unwrap();
    assert!(props.contains_key("title"));
    assert!(props.contains_key("default"));
    assert!(props.contains_key("examples"));
    assert!(props.contains_key("definitions"));
    assert!(props["title"].get("title").is_none());
    assert!(props["title"].get("default").is_none());
    assert_eq!(cleaned["required"], json!(["title", "default"]));
}

#[test]
fn test_all_builtin_mcp_tool_schemas_satisfy_gemini_invariants() {
    fn assert_schema_invariants(tool_name: &str, schema: &Value) {
        let Some(obj) = schema.as_object() else {
            return;
        };
        for forbidden in [
            "$schema",
            "additionalProperties",
            "$defs",
            "definitions",
            "default",
            "title",
            "$id",
            "examples",
            "const",
        ] {
            assert!(
                !obj.contains_key(forbidden),
                "tool '{tool_name}' leaked forbidden keyword '{forbidden}' at schema node"
            );
        }
        if let Some(req) = obj.get("required").and_then(|v| v.as_array()) {
            let props = obj
                .get("properties")
                .and_then(|v| v.as_object())
                .unwrap_or_else(|| {
                    panic!("tool '{tool_name}' has required without properties")
                });
            for item in req {
                let key = item.as_str().expect("required entries must be strings");
                assert!(
                    props.contains_key(key),
                    "tool '{tool_name}' required property '{key}' missing from properties"
                );
            }
        }
        if let Some(props) = obj.get("properties").and_then(|v| v.as_object()) {
            for sub in props.values() {
                assert_schema_invariants(tool_name, sub);
            }
        }
        if let Some(items) = obj.get("items") {
            assert_schema_invariants(tool_name, items);
        }
    }

    let tools = crate::tools::mcp_tools_list();
    let arr = tools.as_array().expect("mcp_tools_list must return array");
    assert!(!arr.is_empty());
    let mut saw_upsert_artifact = false;
    for tool in arr {
        let name = tool["name"].as_str().unwrap_or("unknown");
        let sanitized = sanitize_schema_for_gemini(&tool["inputSchema"]);
        assert_schema_invariants(name, &sanitized);
        if name == "upsert_artifact" {
            saw_upsert_artifact = true;
            assert!(sanitized["properties"].get("title").is_some());
            assert_eq!(sanitized["required"], json!(["kind", "title", "content_md"]));
        }
    }
    assert!(saw_upsert_artifact, "expected upsert_artifact in mcp_tools_list");
}

#[test]
fn test_openai_sse_delta_accumulation() {
    let mut acc = OpenAiSseAccumulator::default();
    let c1 = r#"{"choices":[{"index":0,"delta":{"reasoning_content":"Check ","content":""}}]}"#;
    let (t1, th1) = process_openai_sse_data_line(&mut acc, c1).unwrap();
    assert_eq!(t1, "");
    assert_eq!(th1, "Check ");

    let c2 = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_99","function":{"name":"smart_","arguments":"{\"query\":"}}]}}]}"#;
    process_openai_sse_data_line(&mut acc, c2).unwrap();

    let c3 = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"name":"search","arguments":"\"main\"}"}}]}}],"usage":{"prompt_tokens":90,"completion_tokens":15,"total_tokens":105}}"#;
    process_openai_sse_data_line(&mut acc, c3).unwrap();

    assert_eq!(acc.thought_buf, "Check ");
    assert_eq!(acc.tool_calls.len(), 1);
    assert_eq!(acc.tool_calls[&0].id, "call_99");
    assert_eq!(acc.tool_calls[&0].name, "smart_search");
    assert_eq!(acc.tool_calls[&0].arguments, r#"{"query":"main"}"#);
    assert_eq!(acc.usage.total_tokens, 105);
}

#[test]
fn test_anthropic_sse_block_parsing() {
    let mut acc = AnthropicSseAccumulator::default();
    process_anthropic_sse_data_line(
        &mut acc,
        r#"{"type":"message_start","message":{"usage":{"input_tokens":140,"cache_read_input_tokens":40}}}"#,
    )
    .unwrap();
    process_anthropic_sse_data_line(
        &mut acc,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
    )
    .unwrap();
    let (_, th) = process_anthropic_sse_data_line(
        &mut acc,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Plan..."}}"#,
    )
    .unwrap();
    assert_eq!(th, "Plan...");

    process_anthropic_sse_data_line(
        &mut acc,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"read_file_range","input":{}}}"#,
    )
    .unwrap();
    process_anthropic_sse_data_line(
        &mut acc,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"src/main.rs\"}"}}"#,
    )
    .unwrap();
    process_anthropic_sse_data_line(
        &mut acc,
        r#"{"type":"message_delta","usage":{"output_tokens":32}}"#,
    )
    .unwrap();

    assert_eq!(acc.thought_buf, "Plan...");
    assert_eq!(acc.usage.prompt_tokens, 140);
    assert_eq!(acc.usage.cached_tokens, 40);
    assert_eq!(acc.usage.output_tokens, 32);
    assert_eq!(acc.usage.total_tokens, 172);
    match acc.blocks.get(&1).unwrap() {
        AnthropicBlockAcc::ToolUse {
            id,
            name,
            input_json,
        } => {
            assert_eq!(id, "toolu_1");
            assert_eq!(name, "read_file_range");
            assert_eq!(input_json, r#"{"path":"src/main.rs"}"#);
        }
        _ => panic!("Expected ToolUse block"),
    }
}

#[test]
fn test_model_router_filters_non_agent_models_and_selects_by_task() {
    use crate::local_agent::GeminiModelInfo;

    assert!(!is_agent_tool_capable_model("gemini", "gemma-3-27b-it"));
    assert!(!is_agent_tool_capable_model(
        "gemini",
        "gemini-2.0-flash-exp-image-generation"
    ));
    assert!(!is_agent_tool_capable_model(
        "gemini",
        "gemini-2.5-flash-preview-tts"
    ));
    assert!(is_agent_tool_capable_model("gemini", "gemini-2.5-flash"));
    assert!(is_agent_tool_capable_model("gemini", "gemini-2.5-pro"));

    let catalog = vec![
        GeminiModelInfo {
            id: "gemma-3-27b-it".to_string(),
            display_name: "Gemma 3".to_string(),
            description: String::new(),
            input_token_limit: 128_000,
        },
        GeminiModelInfo {
            id: "gemini-2.5-flash-preview-tts".to_string(),
            display_name: "TTS".to_string(),
            description: String::new(),
            input_token_limit: 32_000,
        },
        GeminiModelInfo {
            id: "gemini-2.5-flash-lite".to_string(),
            display_name: "Flash Lite".to_string(),
            description: String::new(),
            input_token_limit: 1_000_000,
        },
        GeminiModelInfo {
            id: "gemini-2.5-flash".to_string(),
            display_name: "Flash".to_string(),
            description: String::new(),
            input_token_limit: 1_000_000,
        },
        GeminiModelInfo {
            id: "gemini-2.5-pro".to_string(),
            display_name: "Pro".to_string(),
            description: String::new(),
            input_token_limit: 1_000_000,
        },
    ];

    // 1. Simple read_only sweep -> balanced (gemini-2.5-flash)
    let (m_ro, r_ro) = select_best_model_for_task(
        "gemini",
        &catalog,
        None,
        None,
        "read_only",
        "List routes in src/main.rs",
        "gemini-2.0-flash",
    );
    assert_eq!(m_ro, "gemini-2.5-flash");
    assert_eq!(r_ro, "auto-balanced");

    // 2. Execute / complex refactor -> reasoning (gemini-2.5-pro)
    let (m_ex, r_ex) = select_best_model_for_task(
        "gemini",
        &catalog,
        None,
        None,
        "execute",
        "Refactor schema sanitizer",
        "gemini-2.5-flash",
    );
    assert_eq!(m_ex, "gemini-2.5-pro");
    assert_eq!(r_ex, "auto-reasoning");

    // 3. Explicit fast tier -> gemini-2.5-flash-lite
    let (m_fast, r_fast) = select_best_model_for_task(
        "gemini",
        &catalog,
        None,
        Some("fast"),
        "read_only",
        "Quick grep",
        "gemini-2.5-flash",
    );
    assert_eq!(m_fast, "gemini-2.5-flash-lite");
    assert_eq!(r_fast, "auto-fast");

    // 4. Explicit model override always wins
    let (m_exp, r_exp) = select_best_model_for_task(
        "gemini",
        &catalog,
        Some("gemini-2.5-flash"),
        Some("reasoning"),
        "execute",
        "Complex refactor",
        "gemini-2.5-pro",
    );
    assert_eq!(m_exp, "gemini-2.5-flash");
    assert_eq!(r_exp, "explicit");

    // 5. Empty/failed catalog gracefully falls back to configured default
    let (m_fb, r_fb) = select_best_model_for_task(
        "gemini",
        &[],
        None,
        None,
        "execute",
        "Refactor",
        "gemini-2.5-flash",
    );
    assert_eq!(m_fb, "gemini-2.5-flash");
    assert_eq!(r_fb, "config-fallback");
}

#[test]
fn test_vision_capable_model_and_selection_with_vision() {
    assert!(is_vision_capable_model("gemini", "gemini-2.5-flash"));
    assert!(is_vision_capable_model("gemini", "gemini-2.5-pro"));
    assert!(!is_vision_capable_model("gemini", "text-embedding-004"));
    assert!(!is_vision_capable_model("gemini", "gemini-1.0-pro"));

    assert!(is_vision_capable_model("anthropic", "claude-sonnet-4-20250514"));
    assert!(is_vision_capable_model("anthropic", "claude-3-5-sonnet-20241022"));
    assert!(!is_vision_capable_model("anthropic", "claude-2.1"));

    assert!(is_vision_capable_model("openai_compat", "gpt-4o"));
    assert!(is_vision_capable_model("openai_compat", "qwen2.5-vl-72b"));
    assert!(!is_vision_capable_model("openai_compat", "deepseek-reasoner"));
    assert!(!is_vision_capable_model("openai_compat", "o1-mini"));

    let openai_catalog = vec![
        crate::local_agent::GeminiModelInfo {
            id: "deepseek-reasoner".to_string(),
            display_name: "DeepSeek R1".to_string(),
            description: String::new(),
            input_token_limit: 128_000,
        },
        crate::local_agent::GeminiModelInfo {
            id: "gpt-4o".to_string(),
            display_name: "GPT-4o".to_string(),
            description: String::new(),
            input_token_limit: 128_000,
        },
    ];

    // Without vision requirement, reasoning task picks deepseek-reasoner
    let (m_text, _) = select_best_model_for_task_with_vision(
        "openai_compat",
        &openai_catalog,
        None,
        Some("reasoning"),
        "read_only",
        "Deep audit",
        "gpt-4o",
        false,
    );
    assert_eq!(m_text, "deepseek-reasoner");

    // With vision requirement, text-only deepseek-reasoner is filtered out in favor of gpt-4o
    let (m_vis, r_vis) = select_best_model_for_task_with_vision(
        "openai_compat",
        &openai_catalog,
        None,
        Some("reasoning"),
        "read_only",
        "Inspect UI screenshot",
        "deepseek-reasoner",
        true,
    );
    assert_eq!(m_vis, "gpt-4o");
    assert_eq!(r_vis, "auto-reasoning-vision");
}
