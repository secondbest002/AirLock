mod anthropic;
mod common;
mod openai;
#[cfg(test)]
mod tests;

pub use anthropic::{anthropic_known_models, run_anthropic_turn};
#[cfg(test)]
pub use anthropic::{process_anthropic_sse_data_line, AnthropicBlockAcc, AnthropicSseAccumulator};
pub use common::{
    all_mcp_tools, await_with_watchdog, build_attachment_text_context, classify_model_tier,
    emit_stream_chunk, emit_stream_step, emit_stream_thought, execute_tool_calls_hybrid,
    fetch_or_cached_active_provider_models, format_interrupted_reply, is_agent_tool_capable_model,
    is_local_url, is_vision_capable_model, load_combined_rules_snippet, load_watchdog_settings,
    sanitize_schema_for_gemini, select_best_model_for_task, select_best_model_for_task_with_vision,
    AgentAttachment, PendingToolCall, ProviderTurnOutcome, WatchdogInterrupt,
};
pub use openai::{fetch_openai_compat_models, run_openai_compat_turn};
#[cfg(test)]
pub use openai::{process_openai_sse_data_line, OpenAiSseAccumulator};
