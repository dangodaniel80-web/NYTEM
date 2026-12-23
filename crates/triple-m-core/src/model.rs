//! Model clients: the language models that review code.
//!
//! Free cloud providers sit behind one trait: Groq's free tier and Google's Gemini free tier.
//! Services that must be chosen on purpose (paid, trial, or on this computer) are in `services`.
//! Keys are read from the environment only, and are never printed or logged.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::CoreError;

pub const GEMINI_URL: &str =
    "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions";
pub const GROQ_URL: &str = "https://api.groq.com/openai/v1/chat/completions";
/// The default Groq model. Listed by Groq's own model list when checked; it followed this
/// program's edit instructions correctly in testing.
pub const DEFAULT_GROQ_MODEL: &str = "qwen/qwen3.8-27b";
/// The lighter free Groq model: quicker, with its own separate daily limit.
pub const LIGHT_GROQ_MODEL: &str = "openai/gpt-oss-20b";
/// A second strong free Groq model. It has its own daily limit, so it is the backup when the
/// default one is rate-limited or unusable.
pub const BACKUP_GROQ_MODEL: &str = "openai/gpt-oss-120b";
/// Groq's free tier allows about 8,000 tokens per minute for this model, input and output
/// together. Code runs near 3 bytes a token, so this keeps one request well inside the limit
/// and leaves room for the reply.
pub const GROQ_MAX_INPUT_BYTES: usize = 12_000;
pub const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
pub const ANTHROPIC_MODEL: &str = "claude-opus-5-5";
pub const MAX_OUTPUT_TOKENS: u32 = 16_000;
/// The most model calls one run may make, as set in the technical design.
pub const MAX_MODEL_CALLS_PER_RUN: usize = 10;

/// One request to a model: instructions plus the material to review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRequest {
    pub system: String,
    pub user: String,
}

/// A language model that answers one request with text.
pub trait ModelClient: Send + Sync {
    /// Provider name for reports, such as `groq` or `gemini`.
    fn provider(&self) -> &str;
    /// Sends the request and returns the reply text.
    fn complete(&self, request: &ChatRequest) -> Result<String, CoreError>;
    /// The most bytes of material (diff, and rules) sent in one request. A provider with a
    /// small free-tier limit lowers this.
    fn max_input_bytes(&self) -> usize {
        crate::review::DIFF_LIMIT_BYTES
    }
    /// Like `complete`, for a reply that must be one JSON object. A provider that can force
    /// valid JSON does so here, which helps small local models.
    fn complete_json(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.complete(request)
    }
    /// The model name in use, for display. Empty when a client does not say.
    fn model_name(&self) -> &str {
        ""
    }
    /// The stronger model that makes the plan, when a quicker one does the steps. `None` means
    /// that one model does everything.
    fn planner(&self) -> Option<&str> {
        None
    }
    /// Asks the model that `planner` names.
    fn plan(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.complete(request)
    }
    /// Called when the model keeps giving unusable replies. A client that has a stronger model
    /// to fall back on switches to it and returns true.
    fn escalate(&self) -> bool {
        false
    }
}

pub fn anthropic_body(model: &str, request: &ChatRequest) -> Value {
    json!({
        "model": model,
        "max_tokens": MAX_OUTPUT_TOKENS,
        "system": request.system,
        "messages": [{"role": "user", "content": request.user}]
    })
}

/// The reply text from an Anthropic response: the text blocks in `content`, in order.
pub fn parse_anthropic_reply(body: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(body).map_err(|e| format!("reply is not JSON: {e}"))?;
    let blocks = value
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| "reply has no content list".to_string())?;
    let text: Vec<&str> = blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect();
    if text.is_empty() {
        return Err("reply has no text block".to_string());
    }
    Ok(text.join("\n"))
}

/// The JSON body for an OpenAI-style chat completions request (no streaming).
pub fn openai_body(model: &str, request: &ChatRequest) -> Value {
    json!({
        "model": model,
        "messages": [
            {"role": "system", "content": request.system},
            {"role": "user", "content": request.user}
        ]
    })
}

/// The reply text from an OpenAI-style response: `choices[0].message.content`.
pub fn parse_openai_reply(body: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(body).map_err(|e| format!("reply is not JSON: {e}"))?;
    value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "reply has no choices[0].message.content".to_string())
}

/// Groq's OpenAI-compatible chat endpoint. The key is sent only in the Authorization header.
pub struct GroqClient {
    api_key: String,
    pub model: String,
}

impl GroqClient {
    pub fn new(api_key: String, model: String) -> Self {
        Self { api_key, model }
    }
}

impl ModelClient for GroqClient {
    fn model_name(&self) -> &str {
        &self.model
    }

    fn provider(&self) -> &str {
        "groq"
    }

    fn max_input_bytes(&self) -> usize {
        GROQ_MAX_INPUT_BYTES
    }

    fn complete(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.chat(request, false)
    }

    /// Agent steps: Groq's JSON mode makes the model answer with one JSON object.
    fn complete_json(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.chat(request, true)
    }
}

/// The connection was cut in the middle. A long wait that ran out is not that, and is not sent again.
fn is_dropped_connection(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "connection reset",
        "connection closed",
        "connection aborted",
        "broken pipe",
        "peer disconnected",
        "unexpected end of file",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

/// Whether the service did not answer in time.
pub(crate) fn is_timeout(message: &str) -> bool {
    message.to_ascii_lowercase().contains("timeout: ")
}

thread_local! {
    /// Set while this thread works for a person who can press stop.
    static STOP: std::cell::RefCell<Option<Arc<AtomicBool>>> = const { std::cell::RefCell::new(None) };
    /// Set while this thread asks for something that is not worth a long wait.
    static DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// Asks a model for something the work can go on without. After `limit`, with every new try
/// included, it is no longer waited for, and the error says so.
pub(crate) fn in_time(
    limit: Duration,
    ask: impl FnOnce() -> Result<String, CoreError>,
) -> Result<String, CoreError> {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEADLINE.set(self.0);
        }
    }
    let _restore = Restore(DEADLINE.replace(Some(Instant::now() + limit)));
    ask().map_err(|e| match e {
        CoreError::Model { provider, .. } if is_late() => CoreError::Model {
            provider,
            message: format!("timeout: no answer in {} seconds", limit.as_secs()),
        },
        other => other,
    })
}

fn is_late() -> bool {
    DEADLINE.get().is_some_and(|end| Instant::now() >= end)
}

/// Runs `work`. While it runs, a wait for a model on this thread ends as soon as `stop` is set.
pub(crate) fn stoppable<T>(stop: Option<Arc<AtomicBool>>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<AtomicBool>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let before = self.0.take();
            STOP.with(|s| *s.borrow_mut() = before);
        }
    }
    let _restore = Restore(STOP.with(|s| s.replace(stop)));
    work()
}

/// Whether to wait no longer: the person pressed stop, or the time for it is over.
pub(crate) fn stop_asked() -> bool {
    is_late()
        || STOP.with(|s| {
            s.borrow()
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Relaxed))
        })
}

/// Sleeps, but not after a stop.
pub(crate) fn pause(time: Duration) {
    let until = Instant::now() + time;
    while !stop_asked() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(STOP_CHECK));
    }
}

/// How often a wait looks whether it should stop.
const STOP_CHECK: Duration = Duration::from_millis(50);

/// Sends a request. A request on its way cannot be called back, so it runs on a thread of its own:
/// after a stop its answer is no longer waited for, and `None` comes back.
pub(crate) fn unless_stopped<T: Send + 'static>(
    send: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    if DEADLINE.get().is_none() && STOP.with(|s| s.borrow().is_none()) {
        return Some(send());
    }
    if stop_asked() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _ = tx.send(send());
    });
    loop {
        match rx.recv_timeout(STOP_CHECK) {
            Ok(answer) => return Some(answer),
            Err(RecvTimeoutError::Timeout) if stop_asked() => return None,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => match thread.join() {
                Err(panic) => std::panic::resume_unwind(panic),
                Ok(()) => return None,
            },
        }
    }
}

pub(crate) const STOPPED: &str = "stopped by you";

/// Tries once more after a dropped connection.
/// Retries passing HTTP 502 (gateway fault), 503 (overload) and 504 (too slow) replies briefly.
pub(crate) fn send_with_busy_retry(
    payload: &Value,
    retry_delay: std::time::Duration,
    send: &mut impl FnMut(&Value) -> Result<(u16, String), CoreError>,
) -> Result<(u16, String), CoreError> {
    for attempt in 0..=2 {
        let (status, text) = match send(payload) {
            Err(e) if attempt == 0 && is_dropped_connection(&e.to_string()) => {
                pause(retry_delay);
                continue;
            }
            other => other?,
        };
        if matches!(status, 502..=504) && attempt < 2 {
            if !retry_delay.is_zero() {
                pause(retry_delay);
            }
            continue;
        }
        return Ok((status, text));
    }
    unreachable!()
}

/// GPT-OSS models sometimes write their whole answer at the end of the hidden reasoning and leave
/// the reply empty. This finds that answer: one JSON object with an "action", as the last thing
/// there. A plan that only mentions an action, with text after it, is not an answer.
fn action_in_reasoning(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let message = value.pointer("/choices/0/message")?;
    let content = message.get("content").and_then(Value::as_str).unwrap_or("");
    if !content.trim().is_empty() {
        return None;
    }
    let reasoning = message.get("reasoning")?.as_str()?.trim();
    reasoning.match_indices('{').find_map(|(at, _)| {
        let answer: Value = serde_json::from_str(&reasoning[at..]).ok()?;
        answer.get("action")?.as_str()?;
        Some(reasoning[at..].to_string())
    })
}

/// Parses an OpenAI-style reply and rejects empty/whitespace-only completions.
pub(crate) fn parse_non_empty_openai_reply(
    provider: &str,
    text: &str,
    empty_message: &str,
) -> Result<String, CoreError> {
    let reply = parse_openai_reply(text).map_err(|message| CoreError::Model {
        provider: provider.into(),
        message,
    })?;
    if reply.trim().is_empty() {
        return Err(CoreError::Model {
            provider: provider.into(),
            message: empty_message.into(),
        });
    }
    Ok(reply)
}

impl GroqClient {
    fn chat(&self, request: &ChatRequest, json_mode: bool) -> Result<String, CoreError> {
        let auth = format!("Bearer {}", self.api_key);
        let headers = [("Authorization", auth.as_str())];
        groq_chat_with(
            &self.model,
            request,
            json_mode,
            std::time::Duration::from_secs(2),
            |body| post("groq", GROQ_URL, &headers, body),
        )
    }
}

fn groq_chat_with(
    model: &str,
    request: &ChatRequest,
    json_mode: bool,
    retry_delay: std::time::Duration,
    mut send: impl FnMut(&Value) -> Result<(u16, String), CoreError>,
) -> Result<String, CoreError> {
    let mut body = openai_body(model, request);
    let gpt_oss = model.starts_with("openai/gpt-oss");
    if json_mode && gpt_oss {
        // Agent steps are short decisions: a long hidden "thinking" pass can use up the
        // whole answer and leave it empty. JSON mode is left out, because in real use it refused
        // most of these models' answers, and each refusal costs one of the day's free requests.
        body["reasoning_effort"] = json!("low");
    } else if json_mode {
        body["response_format"] = json!({"type": "json_object"});
    }
    let (mut status, mut text) = send_with_busy_retry(&body, retry_delay, &mut send)?;
    if json_mode && status == 400 && text.contains("json_validate_failed") {
        // JSON mode could not produce an answer: ask again in plain mode.
        if let Some(object) = body.as_object_mut() {
            object.remove("response_format");
        }
        (status, text) = send_with_busy_retry(&body, retry_delay, &mut send)?;
    }
    if status == 400 {
        if let Some(reply) = recover_function_call(&text) {
            return Ok(reply);
        }
    }
    if status != 200 {
        return Err(CoreError::Model {
            provider: "groq".into(),
            message: groq_error_message(status, &text),
        });
    }
    if json_mode {
        if let Some(action) = action_in_reasoning(&text) {
            return Ok(action);
        }
    }
    parse_non_empty_openai_reply(
        "groq",
        &text,
        "Groq returned an empty reply. Try again or switch GROQ_MODEL.",
    )
}

/// Google's Gemini API through its OpenAI-compatible chat endpoint. The key is sent only in the
/// Authorization header. There is no built-in default model, because Google renames them: set
/// `GEMINI_MODEL` to a model name from Google AI Studio.
pub struct GeminiClient {
    api_key: String,
    pub model: String,
}

impl GeminiClient {
    pub fn new(api_key: String, model: String) -> Self {
        Self { api_key, model }
    }

    fn chat(&self, request: &ChatRequest, json_mode: bool) -> Result<String, CoreError> {
        let auth = format!("Bearer {}", self.api_key);
        let headers = [("Authorization", auth.as_str())];
        gemini_chat_with(
            &self.model,
            request,
            json_mode,
            std::time::Duration::from_secs(2),
            |body| post("gemini", GEMINI_URL, &headers, body),
        )
    }
}

impl ModelClient for GeminiClient {
    fn provider(&self) -> &str {
        "gemini"
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn complete(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.chat(request, false)
    }

    /// Agent steps: ask Gemini for a JSON object and keep reasoning low so short decisions do not
    /// stall. Falls back cleanly on models that reject either setting.
    fn complete_json(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.chat(request, true)
    }
}

fn is_gemini_key_error(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("api key")
        || lower.contains("api_key_invalid")
        || lower.contains("permission_denied")
}

fn is_thinking_unsupported(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("thinking") || lower.contains("reasoning")
}

fn gemini_chat_with(
    model: &str,
    request: &ChatRequest,
    json_mode: bool,
    retry_delay: std::time::Duration,
    mut send: impl FnMut(&Value) -> Result<(u16, String), CoreError>,
) -> Result<String, CoreError> {
    let mut body = openai_body(model, request);
    if json_mode {
        body["response_format"] = json!({"type": "json_object"});
        body["reasoning_effort"] = json!("low");
    }
    let (mut status, mut text) = send_with_busy_retry(&body, retry_delay, &mut send)?;
    if json_mode && status == 400 && !is_gemini_key_error(&text) {
        if body.get("reasoning_effort").is_some() && is_thinking_unsupported(&text) {
            if let Some(object) = body.as_object_mut() {
                object.remove("reasoning_effort");
            }
            (status, text) = send_with_busy_retry(&body, retry_delay, &mut send)?;
        }
        if status == 400 && !is_gemini_key_error(&text) {
            if let Some(object) = body.as_object_mut() {
                object.remove("response_format");
                object.remove("reasoning_effort");
            }
            (status, text) = send_with_busy_retry(&body, retry_delay, &mut send)?;
        }
    }
    if status != 200 {
        return Err(CoreError::Model {
            provider: "gemini".into(),
            message: gemini_error_message(status, &text),
        });
    }
    parse_non_empty_openai_reply(
        "gemini",
        &text,
        "Gemini returned an empty reply. Try again or use another GEMINI_MODEL.",
    )
}

/// True when a provider error reports temporary high demand (HTTP 503).
pub fn is_temporary_overload(message: &str) -> bool {
    message.contains("temporarily busy")
}

/// True for the message a provider error gets when a free tier's limit was reached.
pub fn is_rate_limit(message: &str) -> bool {
    message.contains("limit was reached")
}

/// True when that limit is a daily one, which will not clear in a minute. The tag is added by the
/// error builders from the whole reply, before it is shortened.
pub fn is_daily_limit(message: &str) -> bool {
    message.contains(DAILY_TAG)
}

const DAILY_TAG: &str = "(daily limit)";

/// The tag for a 429 whose reply says the limit is per day.
pub(crate) fn daily_tag(body: &str) -> &'static str {
    let lower = body.to_ascii_lowercase();
    if ["per day", "(tpd)", "(rpd)", "daily"]
        .iter()
        .any(|w| lower.contains(w))
    {
        " (daily limit)"
    } else {
        ""
    }
}

pub(crate) fn json_error_excerpt(body: &str) -> String {
    let extracted = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.pointer("/0/error/message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|s| !s.trim().is_empty());
    let source = extracted.as_deref().unwrap_or(body);
    let flat: String = source.split_whitespace().collect::<Vec<_>>().join(" ");
    short(&flat)
}

/// A plain sentence for a failed Gemini request, with the HTTP status and a short excerpt.
pub fn gemini_error_message(status: u16, body: &str) -> String {
    let lead = match status {
        400 if is_gemini_key_error(body) => {
            "Gemini did not accept the key. Check GEMINI_API_KEY in your .env file."
        }
        400 => "Gemini did not accept the request. Check GEMINI_MODEL: it must be a model name from Google AI Studio.",
        401 | 403 => "Gemini did not accept the key. Check GEMINI_API_KEY in your .env file.",
        404 => "Gemini does not know that model. Check GEMINI_MODEL against the model list in Google AI Studio.",
        429 => "Gemini's free tier limit was reached. Wait a minute and try again.",
        502..=504 => "Gemini is temporarily busy (high demand). Wait a moment and try again, or try another GEMINI_MODEL.",
        _ => "Gemini could not answer.",
    };
    let tag = if status == 429 {
        let base = daily_tag(body);
        if base.is_empty() && body.to_ascii_lowercase().contains("perday") {
            " (daily limit)"
        } else {
            base
        }
    } else {
        ""
    };
    format!("{lead}{tag} (HTTP {status}: {})", json_error_excerpt(body))
}

/// Anthropic's Messages API. The key is sent only in the `x-api-key` header.
pub struct AnthropicClient {
    api_key: String,
    pub model: String,
}

impl AnthropicClient {
    pub fn new(api_key: String, model: String) -> Self {
        Self { api_key, model }
    }
}

/// The HTTP agent for model calls. Uses the same TLS roots as the dependency check, so a
/// TLS-inspecting proxy works when `SSL_CERT_FILE` is set.
fn agent(_url: &str) -> Result<ureq::Agent, CoreError> {
    agent_with_limit(std::time::Duration::from_secs(150), false)
}

/// `direct` goes around any proxy, for an address on this computer.
pub(crate) fn agent_with_limit(
    limit: std::time::Duration,
    direct: bool,
) -> Result<ureq::Agent, CoreError> {
    let mut builder = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // Without limits a stalled service would leave the screen silent forever.
        .timeout_connect(Some(std::time::Duration::from_secs(20)))
        .timeout_global(Some(limit))
        .tls_config(crate::deps::tls_from_env()?);
    if direct {
        builder = builder.proxy(None);
    }
    Ok(ureq::Agent::new_with_config(builder.build()))
}

/// Sends a JSON POST and returns (status, body). Errors name the provider, never the key.
fn post(
    provider: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> Result<(u16, String), CoreError> {
    let fail = |message: String| CoreError::Model {
        provider: provider.to_string(),
        message,
    };
    let mut request = agent(url)?
        .post(url)
        .header("Content-Type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = body.to_string();
    unless_stopped(move || {
        let response = request.send(body).map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let text = response.into_body().read_to_string();
        Ok((status, text.map_err(|e| e.to_string())?))
    })
    .unwrap_or_else(|| Err(STOPPED.to_string()))
    .map_err(fail)
}

/// Checks a Groq key by asking Groq for its model list, which uses none of the free token
/// allowance. Returns a plain sentence on failure. The key is only sent to Groq.
pub fn check_groq_key(key: &str) -> Result<(), String> {
    check_groq(key, None)
}

/// The same, and whether Groq offers this model to the key.
pub fn check_groq(key: &str, model: Option<&str>) -> Result<(), String> {
    let url = "https://api.groq.com/openai/v1/models";
    let client = agent(url).map_err(|e| e.to_string())?;
    let response = client
        .get(url)
        .header("Authorization", &format!("Bearer {key}"))
        .call()
        .map_err(|e| format!("could not reach Groq: {e}"))?;
    match response.status().as_u16() {
        200 => {
            let Some(model) = model else { return Ok(()) };
            let list = response.into_body().read_to_string();
            let list = list.map_err(|e| format!("could not reach Groq: {e}"))?;
            if crate::services::lists_model(&list, model) {
                Ok(())
            } else {
                Err(format!("Groq does not offer a model called '{model}'."))
            }
        }
        401 | 403 => Err(
            "Groq did not accept this key. Copy it again from https://console.groq.com."
                .to_string(),
        ),
        other => Err(format!(
            "Groq answered with HTTP {other}, so the key could not be checked."
        )),
    }
}

/// Some Groq models answer in their own function-call format even when no functions were offered.
/// Groq then refuses the reply with a `tool_use_failed` error, but the error holds what the model
/// wrote. This reads that call back as a plain JSON reply: `{"name": "x", "arguments": {...}}`
/// becomes `{"action": "x", ...}`, keeping an `action` the model already gave. Any other error
/// returns `None`.
pub fn recover_function_call(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    if value.pointer("/error/code")?.as_str()? != "tool_use_failed" {
        return None;
    }
    let generated = value.pointer("/error/failed_generation")?.as_str()?;
    let call: Value = serde_json::from_str(generated).ok()?;
    let name = call.get("name")?.as_str()?;
    let mut arguments = call.get("arguments").cloned().unwrap_or_else(|| json!({}));
    arguments
        .as_object_mut()?
        .entry("action")
        .or_insert_with(|| json!(name));
    Some(arguments.to_string())
}

/// A plain sentence for a failed Groq request, with the HTTP status and a short excerpt.
pub fn groq_error_message(status: u16, body: &str) -> String {
    let what = match status {
        400 => "Groq did not accept the request. Check GROQ_MODEL.",
        401 | 403 => "Groq did not accept the key. Check GROQ_API_KEY in your .env file.",
        413 => "The request was too large for Groq's free tier. Review a smaller change.",
        429 => "Groq's free tier limit was reached. Wait a minute and try again, or review a smaller change.",
        502..=504 => "Groq is temporarily busy (high demand). Wait a moment and try again.",
        _ => "Groq could not answer.",
    };
    let tag = if status == 429 { daily_tag(body) } else { "" };
    format!("{what}{tag} (HTTP {status}: {})", json_error_excerpt(body))
}

/// The first 300 characters of a provider's reply, with credentials removed, for error messages.
fn short(text: &str) -> String {
    let cut: String = text.chars().take(300).collect();
    crate::secrets::redact(&cut).0
}

/// Whether the local-only switch is on: set `TRIPLE_M_LOCAL_ONLY` to 1, true, yes or on. When on,
/// no cloud model is used, no model address outside this computer is allowed, and package
/// registries are not asked about dependencies.
pub fn local_only() -> bool {
    std::env::var("TRIPLE_M_LOCAL_ONLY")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// A main model with an optional backup behind it. Calls go to the main one. If it fails, or the
/// caller says it is too weak (`escalate`), the backup takes over for the rest of the run.
pub struct FallbackClient {
    local: Box<dyn ModelClient>,
    cloud: Option<Box<dyn ModelClient>>,
    on_cloud: std::sync::atomic::AtomicBool,
    /// A stronger model that only makes the plan, while the main one does the steps.
    planner: Option<Box<dyn ModelClient>>,
}

impl FallbackClient {
    pub fn new(local: Box<dyn ModelClient>, cloud: Option<Box<dyn ModelClient>>) -> Self {
        Self {
            local,
            cloud,
            on_cloud: std::sync::atomic::AtomicBool::new(false),
            planner: None,
        }
    }

    pub fn with_planner(mut self, planner: Option<Box<dyn ModelClient>>) -> Self {
        self.planner = planner;
        self
    }

    fn current(&self) -> &dyn ModelClient {
        match (
            &self.cloud,
            self.on_cloud.load(std::sync::atomic::Ordering::SeqCst),
        ) {
            (Some(cloud), true) => cloud.as_ref(),
            _ => self.local.as_ref(),
        }
    }

    fn call(
        &self,
        run: impl Fn(&dyn ModelClient) -> Result<String, CoreError>,
    ) -> Result<String, CoreError> {
        use std::sync::atomic::Ordering;
        match run(self.current()) {
            Ok(reply) => Ok(reply),
            Err(err) => {
                if self.cloud.is_none() || stop_asked() {
                    return Err(err);
                }
                // A rate limit or temporary overload on one free model is not a reason to stay on
                // it: try the other one, which has its own limit. Each model is tried once per
                // call, and the one that answered stays current.
                let err_msg = err.to_string();
                let try_other = is_rate_limit(&err_msg) || is_temporary_overload(&err_msg);
                if try_other {
                    let first = self.on_cloud.load(Ordering::SeqCst);
                    self.on_cloud.store(!first, Ordering::SeqCst);
                    return match run(self.current()) {
                        Ok(reply) => Ok(reply),
                        Err(second) => {
                            let second_msg = second.to_string();
                            let second_transient =
                                is_rate_limit(&second_msg) || is_temporary_overload(&second_msg);
                            // Restore the primary model before returning so a broken backup (such
                            // as a bad key) does not hijack later turns, and so a dual limit
                            // returns to the first model.
                            self.on_cloud.store(first, Ordering::SeqCst);
                            if !second_transient {
                                // The other model failed for a different reason, such as a bad
                                // key: say so, rather than hiding it behind a rate limit.
                                return Err(second);
                            }
                            let daily = |e: &CoreError| is_daily_limit(&e.to_string());
                            Err(if daily(&err) && !daily(&second) {
                                second
                            } else {
                                err
                            })
                        }
                    };
                }
                if self.escalate() {
                    run(self.current())
                } else {
                    Err(err)
                }
            }
        }
    }
}

impl ModelClient for FallbackClient {
    fn model_name(&self) -> &str {
        self.current().model_name()
    }

    fn provider(&self) -> &str {
        self.current().provider()
    }

    fn max_input_bytes(&self) -> usize {
        self.current().max_input_bytes()
    }

    fn complete(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.call(|c| c.complete(request))
    }

    fn complete_json(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.call(|c| c.complete_json(request))
    }

    fn planner(&self) -> Option<&str> {
        let on_cloud = self.on_cloud.load(std::sync::atomic::Ordering::SeqCst);
        match &self.planner {
            Some(planner) if !on_cloud => Some(planner.model_name()),
            _ => self.current().planner(),
        }
    }

    fn plan(&self, request: &ChatRequest) -> Result<String, CoreError> {
        // Not worth changing models for: the work goes on without a plan.
        match &self.planner {
            Some(planner) => planner.complete(request),
            None => self.current().plan(request),
        }
    }

    fn escalate(&self) -> bool {
        use std::sync::atomic::Ordering;
        if self.cloud.is_some() && !self.on_cloud.swap(true, Ordering::SeqCst) {
            tracing::info!("switching to the backup model");
            return true;
        }
        false
    }
}

impl ModelClient for AnthropicClient {
    fn provider(&self) -> &str {
        "anthropic"
    }

    fn complete(&self, request: &ChatRequest) -> Result<String, CoreError> {
        let body = anthropic_body(&self.model, request);
        let headers = [
            ("x-api-key", self.api_key.as_str()),
            ("anthropic-version", ANTHROPIC_VERSION),
        ];
        let (status, text) = post("anthropic", ANTHROPIC_URL, &headers, &body)?;
        if status != 200 {
            return Err(CoreError::Model {
                provider: "anthropic".into(),
                message: format!("HTTP {status}: {}", short(&text)),
            });
        }
        parse_anthropic_reply(&text).map_err(|message| CoreError::Model {
            provider: "anthropic".into(),
            message,
        })
    }
}

fn make_groq(get: &dyn Fn(&str) -> Option<String>, model: &str) -> Result<GroqClient, CoreError> {
    let key = get("GROQ_API_KEY").ok_or_else(|| {
        CoreError::Setting(
            "GROQ_API_KEY is not set. Put it in .env or the environment. It is never printed. Get a free key at https://console.groq.com.".to_string(),
        )
    })?;
    Ok(GroqClient::new(
        key.trim().to_string(),
        model.trim().to_string(),
    ))
}

fn make_gemini(get: &dyn Fn(&str) -> Option<String>) -> Result<GeminiClient, CoreError> {
    let key = get("GEMINI_API_KEY").ok_or_else(|| {
        CoreError::Setting(
            "GEMINI_API_KEY is not set. Put it in .env or the environment. It is never printed."
                .to_string(),
        )
    })?;
    let model = get("GEMINI_MODEL").ok_or_else(|| {
        CoreError::Setting(
            "GEMINI_MODEL is not set. Copy a model name from Google AI Studio into .env."
                .to_string(),
        )
    })?;
    Ok(GeminiClient::new(
        key.trim().to_string(),
        model.trim().to_string(),
    ))
}

/// Picks the model. The default is a free cloud one: Groq's free tier or Gemini's. A paid, trial
/// or local one (see `services`) is used only when `TRIPLE_M_PROVIDER` names it. `auto` uses Groq first and a second free model when the first is
/// rate-limited or keeps giving unusable replies: Gemini if it is set up, otherwise a second
/// Groq model.
pub fn client_from_settings(
    raw: impl Fn(&str) -> Option<String>,
) -> Result<Box<dyn ModelClient>, CoreError> {
    // A blank setting, such as one copied unchanged from .env.example, counts as not set.
    let get = |key: &str| raw(key).filter(|v| !v.trim().is_empty());
    let local_only_on = get("TRIPLE_M_LOCAL_ONLY")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false);
    let provider = get("TRIPLE_M_PROVIDER")
        .unwrap_or_else(|| "auto".to_string())
        .trim()
        .to_ascii_lowercase();
    let chosen = crate::services::service(&provider);
    if local_only_on && chosen.is_none_or(|s| s.name != "local") {
        return Err(CoreError::Setting(
            "Local-only mode is on, so no cloud model is used and nothing is sent out. The offline checks (rules, snapshots, restore) still work. Use a model on this computer (TRIPLE_M_PROVIDER=local), or turn local-only off (TRIPLE_M_LOCAL_ONLY=0).".to_string(),
        ));
    }
    if let Some(service) = chosen {
        let client = crate::services::ServiceClient::from_settings(service, &get)?;
        return Ok(Box::new(client));
    }
    // The models run on the provider's computers, so this computer's size does not matter.
    // TRIPLE_M_POWER picks how strong: high (largest), balanced (default) or low (lightest).
    // It only matters for Groq, so a wrong value is only an error when Groq is used.
    let groq_model = || -> Result<String, CoreError> {
        let by_power = match get("TRIPLE_M_POWER")
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("high" | "strong") => BACKUP_GROQ_MODEL,
            Some("low" | "light") => LIGHT_GROQ_MODEL,
            Some("balanced" | "normal") | None => DEFAULT_GROQ_MODEL,
            Some(other) => {
                return Err(CoreError::Setting(format!(
                    "TRIPLE_M_POWER '{other}' is not known: use high, balanced or low"
                )))
            }
        };
        Ok(get("GROQ_MODEL")
            .map(|m| m.trim().to_string())
            .unwrap_or_else(|| by_power.to_string()))
    };
    // With no choice of your own, the biggest free Groq model plans and the default one works. Each
    // has its own daily limit. Someone who names a model or a power level gets just that.
    let normal =
        get("GROQ_MODEL").is_none() && groq_model().ok().as_deref() == Some(DEFAULT_GROQ_MODEL);
    let second = || {
        make_groq(&get, BACKUP_GROQ_MODEL)
            .ok()
            .filter(|_| normal)
            .map(|g| Box::new(g) as Box<dyn ModelClient>)
    };
    match provider.as_str() {
        "auto" => {
            let primary: Box<dyn ModelClient> = match groq_model().and_then(|m| make_groq(&get, &m)) {
                Ok(groq) => Box::new(groq),
                // No Groq key: Gemini alone, if it is set up. If a Gemini key is present without
                // GEMINI_MODEL, surface the Gemini error rather than asking for GROQ_API_KEY.
                Err(groq_err) => {
                    return match make_gemini(&get) {
                        Ok(gemini) => Ok(Box::new(gemini)),
                        Err(gemini_err)
                            if get("GROQ_API_KEY").is_none() && get("GEMINI_API_KEY").is_some() =>
                        {
                            Err(gemini_err)
                        }
                        Err(_) => Err(groq_err),
                    }
                }
            };
            let backup: Option<Box<dyn ModelClient>> = match make_gemini(&get) {
                Ok(gemini) => Some(Box::new(gemini)),
                Err(_) => {
                    // A different strong model, which has its own daily limit.
                    let other = if groq_model().ok().as_deref() == Some(BACKUP_GROQ_MODEL) {
                        DEFAULT_GROQ_MODEL
                    } else {
                        BACKUP_GROQ_MODEL
                    };
                    make_groq(&get, other)
                        .ok()
                        .map(|g| Box::new(g) as Box<dyn ModelClient>)
                }
            };
            Ok(Box::new(
                FallbackClient::new(primary, backup).with_planner(second()),
            ))
        }
        "groq" => {
            let main = Box::new(make_groq(&get, &groq_model()?)?);
            Ok(Box::new(
                FallbackClient::new(main, None).with_planner(second()),
            ))
        }
        "gemini" => Ok(Box::new(make_gemini(&get)?)),
        "anthropic" => Err(CoreError::Setting(
            "Anthropic is disabled in this build. Use TRIPLE_M_PROVIDER=auto, groq, gemini, qwen, deepseek, nvidia or local.".to_string(),
        )),
        other => Err(CoreError::Setting(format!(
            "TRIPLE_M_PROVIDER '{other}' is not known: use auto, groq, gemini, qwen, deepseek, nvidia or local"
        ))),
    }
}

/// Reads settings from a map. Used in tests; the CLI reads the real environment.
pub fn settings_from(map: HashMap<&'static str, &'static str>) -> impl Fn(&str) -> Option<String> {
    move |key: &str| map.get(key).map(|v| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> ChatRequest {
        ChatRequest {
            system: "Review the change.".into(),
            user: "diff text".into(),
        }
    }

    #[test]
    fn an_answer_that_is_not_needed_is_only_waited_for_so_long() {
        let started = Instant::now();
        let late = in_time(Duration::from_millis(80), || {
            let answer = unless_stopped(|| {
                std::thread::sleep(Duration::from_secs(5));
                "too late".to_string()
            });
            answer.ok_or_else(|| CoreError::Model {
                provider: "x".to_string(),
                message: STOPPED.to_string(),
            })
        });
        assert!(is_timeout(&late.unwrap_err().to_string()));
        assert!(started.elapsed() < Duration::from_secs(4));
        // The limit is gone after it, and an answer in time comes back as it is.
        assert!(!stop_asked());
        let quick = in_time(Duration::from_secs(60), || Ok("plan".to_string()));
        assert_eq!(quick.unwrap(), "plan");
    }

    #[test]
    fn anthropic_body_sets_the_output_limit_and_one_user_turn() {
        let body = anthropic_body(ANTHROPIC_MODEL, &request());
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["max_tokens"], MAX_OUTPUT_TOKENS);
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["system"], "Review the change.");
    }

    #[test]
    fn anthropic_reply_joins_text_blocks_and_skips_others() {
        let reply = r#"{"content":[{"type":"text","text":"First."},{"type":"thinking","thinking":"hidden"},{"type":"text","text":"Second."}],"stop_reason":"end_turn"}"#;
        assert_eq!(parse_anthropic_reply(reply).unwrap(), "First.\nSecond.");
        assert!(parse_anthropic_reply(r#"{"content":[]}"#).is_err());
    }

    #[test]
    fn a_rejected_function_call_is_read_back_as_a_reply() {
        // The shape Groq returned, with the model's own call inside.
        let body = r#"{"error":{"message":"Tool choice is none, but model called a tool","type":"invalid_request_error","code":"tool_use_failed","failed_generation":"{\"name\": \"read_diff\", \"arguments\": {\"input\":\"Cargo.toml\",\"reason\":\"Get added dependency\"}}"}}"#;
        let reply: Value = serde_json::from_str(&recover_function_call(body).unwrap()).unwrap();
        assert_eq!(reply["action"], "read_diff");
        assert_eq!(reply["input"], "Cargo.toml");
        // An action the model already wrote is kept.
        let with_action = r#"{"error":{"code":"tool_use_failed","failed_generation":"{\"name\": \"changed_files\", \"arguments\": {\"action\":\"changed_files\",\"input\":\"\"}}"}}"#;
        let reply: Value =
            serde_json::from_str(&recover_function_call(with_action).unwrap()).unwrap();
        assert_eq!(reply["action"], "changed_files");
        // Other errors are not recovered.
        assert!(recover_function_call(r#"{"error":{"code":"rate_limit_exceeded"}}"#).is_none());
        assert!(recover_function_call("not json").is_none());
    }

    #[test]
    fn gemini_needs_a_key_and_a_model_name() {
        let ok = client_from_settings(settings_from(HashMap::from([
            ("TRIPLE_M_PROVIDER", "gemini"),
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "some-model"),
        ])))
        .unwrap();
        assert_eq!(ok.provider(), "gemini");
        for missing in ["GEMINI_API_KEY", "GEMINI_MODEL"] {
            let mut map = HashMap::from([
                ("TRIPLE_M_PROVIDER", "gemini"),
                ("GEMINI_API_KEY", "k"),
                ("GEMINI_MODEL", "m"),
            ]);
            map.remove(missing);
            let err = client_from_settings(settings_from(map)).err().unwrap();
            assert!(err.to_string().contains(missing), "{err}");
        }
        assert!(gemini_error_message(429, "{}").contains("limit was reached"));
    }

    #[test]
    fn groq_errors_are_plain_sentences() {
        assert!(groq_error_message(429, "{}").contains("limit was reached"));
        assert!(groq_error_message(413, "{}").contains("too large"));
        assert!(groq_error_message(401, "{}").contains("GROQ_API_KEY"));
        assert!(groq_error_message(500, "{}").contains("HTTP 500"));
    }

    #[test]
    fn groq_is_chosen_with_a_key_and_needs_one() {
        let with_key = client_from_settings(settings_from(HashMap::from([
            ("TRIPLE_M_PROVIDER", "groq"),
            ("GROQ_API_KEY", "test-key"),
        ])))
        .unwrap();
        assert_eq!(with_key.provider(), "groq");
        let without = client_from_settings(settings_from(HashMap::from([(
            "TRIPLE_M_PROVIDER",
            "groq",
        )])));
        assert!(matches!(without, Err(CoreError::Setting(ref m)) if m.contains("GROQ_API_KEY")));
    }

    #[test]
    fn openai_reply_is_read_from_the_first_choice() {
        let reply = r#"{"choices":[{"message":{"role":"assistant","content":"Looks fine."}}]}"#;
        assert_eq!(parse_openai_reply(reply).unwrap(), "Looks fine.");
        assert!(parse_openai_reply(r#"{"choices":[]}"#).is_err());
    }

    #[test]
    fn openai_body_has_system_and_user_turns() {
        let body = openai_body("m", &request());
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "diff text");
    }

    #[test]
    fn anthropic_is_refused_even_with_a_key() {
        let refused = client_from_settings(settings_from(HashMap::from([
            ("TRIPLE_M_PROVIDER", "anthropic"),
            ("ANTHROPIC_API_KEY", "some-key"),
        ])));
        assert!(matches!(refused, Err(CoreError::Setting(ref m)) if m.contains("disabled")));
    }

    #[test]
    fn unknown_provider_is_refused() {
        let err = client_from_settings(settings_from(HashMap::from([(
            "TRIPLE_M_PROVIDER",
            "openai",
        )])));
        assert!(matches!(err, Err(CoreError::Setting(ref m)) if m.contains("not known")));
    }

    #[test]
    fn error_excerpts_have_credentials_removed() {
        let key = format!("gsk_{}", "a".repeat(30));
        let message = groq_error_message(401, &format!("bad key {key}"));
        assert!(!message.contains(&key));
    }

    fn env(pairs: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        settings_from(pairs.iter().copied().collect())
    }

    #[test]
    fn groq_with_the_default_model_is_the_default_choice() {
        let client = client_from_settings(env(&[("GROQ_API_KEY", "k")])).unwrap();
        assert_eq!(client.provider(), "groq");
    }

    #[test]
    fn blank_settings_count_as_unset() {
        let err = client_from_settings(env(&[("GROQ_API_KEY", ""), ("TRIPLE_M_PROVIDER", "")]))
            .err()
            .unwrap();
        assert!(err.to_string().contains("GROQ_API_KEY"), "{err}");
    }

    #[test]
    fn a_paid_trial_or_local_model_is_only_used_when_it_is_named() {
        let keys = [
            ("QWEN_API_KEY", "k"),
            ("DEEPSEEK_API_KEY", "k"),
            ("NVIDIA_API_KEY", "k"),
        ];
        // With only those keys set, `auto` asks for a free one instead.
        assert!(client_from_settings(env(&keys)).is_err());
        for name in ["qwen", "deepseek", "nvidia", "local"] {
            let mut settings = keys.to_vec();
            settings.push(("TRIPLE_M_PROVIDER", name));
            assert_eq!(
                client_from_settings(env(&settings)).unwrap().provider(),
                name
            );
        }
        // Offline mode allows the one on this computer, and nothing else.
        for (name, allowed) in [
            ("qwen", false),
            ("deepseek", false),
            ("nvidia", false),
            ("local", true),
        ] {
            let mut settings = keys.to_vec();
            settings.extend([("TRIPLE_M_PROVIDER", name), ("TRIPLE_M_LOCAL_ONLY", "1")]);
            assert_eq!(
                client_from_settings(env(&settings)).is_ok(),
                allowed,
                "{name}"
            );
        }
    }

    #[test]
    fn local_only_uses_no_model_at_all() {
        for provider in ["auto", "groq", "gemini"] {
            let err = client_from_settings(env(&[
                ("TRIPLE_M_LOCAL_ONLY", "1"),
                ("TRIPLE_M_PROVIDER", provider),
                ("GROQ_API_KEY", "k"),
            ]))
            .err()
            .unwrap();
            assert!(err.to_string().contains("Local-only"), "{provider}: {err}");
        }
    }

    #[test]
    fn auto_with_only_a_gemini_setup_uses_gemini() {
        let client =
            client_from_settings(env(&[("GEMINI_API_KEY", "k"), ("GEMINI_MODEL", "m")])).unwrap();
        assert_eq!(client.provider(), "gemini");
    }

    #[test]
    fn auto_moves_to_a_second_free_model_once() {
        let client = client_from_settings(env(&[("GROQ_API_KEY", "k")])).unwrap();
        assert_eq!(client.provider(), "groq");
        assert!(client.escalate(), "a backup model should be there");
        assert!(!client.escalate(), "and only once");
    }

    #[test]
    fn a_single_chosen_provider_has_nothing_to_escalate_to() {
        let client =
            client_from_settings(env(&[("TRIPLE_M_PROVIDER", "groq"), ("GROQ_API_KEY", "k")]))
                .unwrap();
        assert!(!client.escalate());
    }

    #[test]
    fn power_levels_pick_different_free_models() {
        let model_for = |power: &'static str| {
            let c = client_from_settings(env(&[
                ("GROQ_API_KEY", "k"),
                ("TRIPLE_M_PROVIDER", "groq"),
                ("TRIPLE_M_POWER", power),
            ]))
            .unwrap();
            c.model_name().to_string()
        };
        assert_eq!(model_for("high"), BACKUP_GROQ_MODEL);
        assert_eq!(model_for("low"), LIGHT_GROQ_MODEL);
        assert_eq!(model_for("balanced"), DEFAULT_GROQ_MODEL);
        let err = client_from_settings(env(&[("GROQ_API_KEY", "k"), ("TRIPLE_M_POWER", "huge")]))
            .err()
            .unwrap();
        assert!(err.to_string().contains("high, balanced or low"), "{err}");
    }

    struct Fixed(&'static str, Result<&'static str, &'static str>);

    impl ModelClient for Fixed {
        fn provider(&self) -> &str {
            self.0
        }
        fn complete(&self, _: &ChatRequest) -> Result<String, CoreError> {
            self.1.map(str::to_string).map_err(|m| CoreError::Model {
                provider: self.0.to_string(),
                message: m.to_string(),
            })
        }
    }

    fn ask() -> ChatRequest {
        ChatRequest {
            system: "s".into(),
            user: "u".into(),
        }
    }

    #[test]
    fn a_rate_limited_model_hands_over_to_the_other_free_model() {
        let both = FallbackClient::new(
            Box::new(Fixed("a", Err("Groq's free tier limit was reached."))),
            Some(Box::new(Fixed("b", Ok("fine")))),
        );
        assert_eq!(both.complete(&ask()).unwrap(), "fine");
        assert_eq!(both.provider(), "b");
        let neither = FallbackClient::new(
            Box::new(Fixed("a", Err("Groq's free tier limit was reached."))),
            Some(Box::new(Fixed(
                "b",
                Err("Groq's free tier limit was reached."),
            ))),
        );
        assert!(neither.complete(&ask()).is_err());
    }

    #[test]
    fn a_gemini_client_reports_its_model_name() {
        let c = client_from_settings(env(&[
            ("TRIPLE_M_PROVIDER", "gemini"),
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "some-model"),
        ]))
        .unwrap();
        assert_eq!(c.provider(), "gemini");
        assert_eq!(c.model_name(), "some-model");
    }

    #[test]
    fn a_service_that_never_answers_ends_in_an_error_not_a_hang() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let client = agent_with_limit(std::time::Duration::from_millis(700), false).unwrap();
        let started = std::time::Instant::now();
        let result = client.get(&url).call();
        assert!(result.is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        drop(listener);
    }

    const MINUTE: &str = "Groq's free tier limit was reached. (HTTP 429)";
    const DAILY: &str = "Groq's free tier limit was reached. (daily limit) (HTTP 429)";

    #[test]
    fn a_failure_on_the_second_model_is_not_hidden_by_a_rate_limit() {
        let c = FallbackClient::new(
            Box::new(Fixed("a", Err(MINUTE))),
            Some(Box::new(Fixed("b", Err("Groq did not accept the key.")))),
        );
        let err = c.complete(&ask()).unwrap_err().to_string();
        assert!(err.contains("did not accept the key"), "{err}");
    }

    #[test]
    fn both_limited_reports_the_one_that_clears_sooner_and_stays_on_the_first() {
        let c = FallbackClient::new(
            Box::new(Fixed("a", Err(DAILY))),
            Some(Box::new(Fixed("b", Err(MINUTE)))),
        );
        let err = c.complete(&ask()).unwrap_err().to_string();
        assert!(!is_daily_limit(&err), "{err}");
        assert_eq!(c.provider(), "a");
        let both_daily = FallbackClient::new(
            Box::new(Fixed("a", Err(DAILY))),
            Some(Box::new(Fixed("b", Err(DAILY)))),
        );
        assert!(is_daily_limit(
            &both_daily.complete(&ask()).unwrap_err().to_string()
        ));
        assert_eq!(both_daily.provider(), "a");
    }

    #[test]
    fn the_model_that_answered_stays_current() {
        let c = FallbackClient::new(
            Box::new(Fixed("a", Err(MINUTE))),
            Some(Box::new(Fixed("b", Ok("fine")))),
        );
        assert_eq!(c.complete(&ask()).unwrap(), "fine");
        assert_eq!(c.complete(&ask()).unwrap(), "fine");
        assert_eq!(c.provider(), "b");
    }

    #[test]
    fn a_daily_limit_is_tagged_even_when_the_wording_is_far_into_a_long_reply() {
        let long = format!("{} tokens per day (TPD): Limit 200000", "x".repeat(500));
        let msg = groq_error_message(429, &long);
        assert!(is_rate_limit(&msg) && is_daily_limit(&msg), "{msg}");
        assert!(!is_daily_limit(&groq_error_message(
            429,
            "tokens per minute (TPM)"
        )));
        assert!(is_daily_limit(&gemini_error_message(
            429,
            "Quota exceeded: requests per day"
        )));
    }

    #[test]
    fn a_wrong_power_level_does_not_break_gemini() {
        let c = client_from_settings(env(&[
            ("TRIPLE_M_PROVIDER", "gemini"),
            ("GEMINI_API_KEY", "k"),
            ("GEMINI_MODEL", "m"),
            ("TRIPLE_M_POWER", "huge"),
        ]));
        assert!(c.is_ok());
    }

    #[test]
    fn gemini_400_with_invalid_key_points_to_api_key_not_model() {
        let body = r#"[{
  "error": {
    "code": 400,
    "message": "Please pass a valid API key",
    "status": "INVALID_ARGUMENT"
  }
}]"#;
        let msg = gemini_error_message(400, body);
        assert!(msg.contains("GEMINI_API_KEY"), "{msg}");
        assert!(!msg.contains("Check GEMINI_MODEL"), "{msg}");
        assert!(msg.contains("Please pass a valid API key"), "{msg}");
        assert!(!msg.contains('\n'), "{msg}");
    }

    #[test]
    fn gemini_errors_extract_google_message_and_handle_503_and_perday() {
        let busy = r#"[{
  "error": {
    "code": 503,
    "message": "This model is currently experiencing high demand. Spikes in demand are usually temporary.",
    "status": "UNAVAILABLE"
  }
}]"#;
        let msg_503 = gemini_error_message(503, busy);
        assert!(msg_503.contains("high demand"), "{msg_503}");
        assert!(!msg_503.contains('\n'), "{msg_503}");

        let quota = r#"[{
  "error": {
    "code": 429,
    "message": "You exceeded your current quota.",
    "details": [{"violations": [{"quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]}]
  }
}]"#;
        let msg_429 = gemini_error_message(429, quota);
        assert!(
            is_rate_limit(&msg_429) && is_daily_limit(&msg_429),
            "{msg_429}"
        );
        assert!(
            msg_429.contains("You exceeded your current quota."),
            "{msg_429}"
        );

        let key = format!("AIza{}", "b".repeat(35));
        let msg_redacted = gemini_error_message(400, &format!("bad key {key}"));
        assert!(!msg_redacted.contains(&key), "{msg_redacted}");
    }

    #[test]
    fn gemini_json_mode_sets_response_format_and_falls_back_on_400() {
        let mut seen = Vec::new();
        let reply = gemini_chat_with(
            "gemma-4-31b-it",
            &request(),
            true,
            std::time::Duration::ZERO,
            |body| {
                seen.push(body.clone());
                if body.get("reasoning_effort").is_some() {
                    return Ok((
                        400,
                        r#"[{"error":{"code":400,"message":"Thinking level is not supported for this model."}}]"#
                            .into(),
                    ));
                }
                if body.get("response_format").is_some() {
                    return Ok((
                        400,
                        r#"[{"error":{"code":400,"message":"JSON mode is not enabled for this model."}}]"#
                            .into(),
                    ));
                }
                Ok((
                    200,
                    r#"{"choices":[{"message":{"role":"assistant","content":"{\"action\":\"finish\",\"report\":\"ok\"}"}}]}"#
                        .into(),
                ))
            },
        )
        .unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0]["response_format"]["type"], "json_object");
        assert_eq!(seen[0]["reasoning_effort"], "low");
        assert_eq!(seen[1]["response_format"]["type"], "json_object");
        assert!(seen[1].get("reasoning_effort").is_none());
        assert!(seen[2].get("response_format").is_none());
        assert!(reply.contains("\"finish\""));

        let mut key_calls = 0;
        let err = gemini_chat_with(
            "gemini-3.5-flash-lite",
            &request(),
            true,
            std::time::Duration::ZERO,
            |_| {
                key_calls += 1;
                Ok((
                    400,
                    r#"[{"error":{"code":400,"message":"Please pass a valid API key"}}]"#.into(),
                ))
            },
        )
        .unwrap_err()
        .to_string();
        assert_eq!(key_calls, 1, "bad API key should not retry");
        assert!(err.contains("GEMINI_API_KEY"), "{err}");
    }

    #[test]
    fn gemini_retries_transient_503_and_rejects_empty_reply() {
        let mut attempts = 0;
        let ok = gemini_chat_with(
            "gemini-3.5-flash-lite",
            &request(),
            false,
            std::time::Duration::ZERO,
            |_| {
                attempts += 1;
                if attempts == 1 {
                    Ok((
                        503,
                        r#"[{"error":{"code":503,"message":"This model is currently experiencing high demand."}}]"#
                            .into(),
                    ))
                } else {
                    Ok((
                        200,
                        r#"{"choices":[{"message":{"role":"assistant","content":"Looks fine."}}]}"#
                            .into(),
                    ))
                }
            },
        )
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(ok, "Looks fine.");

        let err = gemini_chat_with(
            "gemini-3.5-flash-lite",
            &request(),
            false,
            std::time::Duration::ZERO,
            |_| {
                Ok((
                    200,
                    r#"{"choices":[{"message":{"role":"assistant","content":"   "}}]}"#.into(),
                ))
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("empty reply"), "{err}");
    }

    #[test]
    fn gemini_trims_whitespace_in_settings() {
        let c = client_from_settings(env(&[
            ("TRIPLE_M_PROVIDER", "gemini"),
            ("GEMINI_API_KEY", "  k  "),
            ("GEMINI_MODEL", "  gemini-3.5-flash-lite  "),
        ]))
        .unwrap();
        assert_eq!(c.model_name(), "gemini-3.5-flash-lite");
    }

    #[test]
    fn groq_retries_transient_503_extracts_json_errors_and_rejects_empty_reply() {
        let msg_503 = groq_error_message(
            503,
            r#"{"error":{"message":"Service unavailable right now.\nTry again."}}"#,
        );
        assert!(msg_503.contains("temporarily busy"), "{msg_503}");
        assert!(
            msg_503.contains("Service unavailable right now."),
            "{msg_503}"
        );
        assert!(!msg_503.contains('\n'), "{msg_503}");

        let msg_400 = groq_error_message(400, r#"{"error":{"message":"model_not_found"}}"#);
        assert!(msg_400.contains("GROQ_MODEL"), "{msg_400}");

        let mut attempts = 0;
        let ok = groq_chat_with(
            DEFAULT_GROQ_MODEL,
            &request(),
            true,
            std::time::Duration::ZERO,
            |body| {
                attempts += 1;
                assert_eq!(body["response_format"]["type"], "json_object");
                if attempts == 1 {
                    Ok((503, r#"{"error":{"message":"busy"}}"#.into()))
                } else {
                    Ok((
                        200,
                        r#"{"choices":[{"message":{"role":"assistant","content":"{\"action\":\"finish\",\"report\":\"ok\"}"}}]}"#
                            .into(),
                    ))
                }
            },
        )
        .unwrap();
        assert_eq!(attempts, 2);
        assert!(ok.contains("\"finish\""));

        let empty_err = groq_chat_with(
            DEFAULT_GROQ_MODEL,
            &request(),
            false,
            std::time::Duration::ZERO,
            |_| {
                Ok((
                    200,
                    r#"{"choices":[{"message":{"role":"assistant","content":"   "}}]}"#.into(),
                ))
            },
        )
        .unwrap_err()
        .to_string();
        assert!(empty_err.contains("empty reply"), "{empty_err}");
    }

    #[test]
    fn groq_trims_whitespace_in_settings() {
        let c = client_from_settings(env(&[
            ("TRIPLE_M_PROVIDER", "groq"),
            ("GROQ_API_KEY", "  gsk_key  "),
            ("GROQ_MODEL", "  openai/gpt-oss-120b  "),
        ]))
        .unwrap();
        assert_eq!(c.model_name(), "openai/gpt-oss-120b");
    }

    #[test]
    fn auto_with_gemini_key_but_missing_model_reports_gemini_model_error() {
        let err = client_from_settings(env(&[("GEMINI_API_KEY", "k")]))
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("GEMINI_MODEL"), "{err}");
    }

    #[test]
    fn fallback_switches_on_503_and_stays_on_healthy_model_if_backup_is_broken() {
        let busy_to_ok = FallbackClient::new(
            Box::new(Fixed(
                "gemini",
                Err("Gemini is temporarily busy (high demand). (HTTP 503)"),
            )),
            Some(Box::new(Fixed("groq", Ok("ok")))),
        );
        assert_eq!(busy_to_ok.complete(&ask()).unwrap(), "ok");
        assert_eq!(busy_to_ok.provider(), "groq");

        let broken_backup = FallbackClient::new(
            Box::new(Fixed("a", Err(MINUTE))),
            Some(Box::new(Fixed("b", Err("Gemini did not accept the key.")))),
        );
        let err = broken_backup.complete(&ask()).unwrap_err().to_string();
        assert!(err.contains("did not accept the key"), "{err}");
        assert_eq!(broken_backup.provider(), "a");
    }

    #[test]
    fn an_answer_left_in_the_reasoning_is_found() {
        // The shape GPT-OSS 120B returned on Groq: an empty reply, and the answer in "reasoning".
        let reply = |content: &str, reasoning: &str| {
            json!({"choices": [{"message": {"content": content, "reasoning": reasoning}}]})
                .to_string()
        };
        let ask = |body: String| {
            groq_chat_with(
                BACKUP_GROQ_MODEL,
                &request(),
                true,
                std::time::Duration::ZERO,
                |sent| {
                    assert!(sent.get("response_format").is_none());
                    assert_eq!(sent["reasoning_effort"], "low");
                    Ok((200, body.clone()))
                },
            )
        };
        let action = r#"{"action":"read_file","input":"{a}.txt"}"#;
        let found = ask(reply("", &format!("We need {{x}} first.{action}")));
        assert_eq!(found.unwrap(), action);
        assert_eq!(ask(reply("answer", action)).unwrap(), "answer");
        for not_an_answer in [
            "Just thinking.",
            r#"Maybe {"action":"x"} or not."#,
            r#"{"a":1}"#,
        ] {
            assert!(ask(reply("", not_an_answer)).is_err(), "{not_an_answer}");
        }
    }

    #[test]
    fn the_biggest_free_groq_model_plans_unless_a_model_was_chosen() {
        let planner = |more: &[(&'static str, &'static str)]| {
            let mut all = vec![("GROQ_API_KEY", "k")];
            all.extend_from_slice(more);
            let client = client_from_settings(env(&all)).unwrap();
            client.planner().map(str::to_string)
        };
        let big = Some(BACKUP_GROQ_MODEL.to_string());
        assert_eq!(planner(&[]), big);
        assert_eq!(planner(&[("TRIPLE_M_PROVIDER", "groq")]), big);
        // A plan never goes to Google just because a Gemini key is there.
        let gemini = [("GEMINI_API_KEY", "g"), ("GEMINI_MODEL", "m")];
        assert_eq!(planner(&gemini), big);
        for chosen in [
            ("GROQ_MODEL", DEFAULT_GROQ_MODEL),
            ("TRIPLE_M_POWER", "high"),
            ("TRIPLE_M_POWER", "low"),
        ] {
            assert_eq!(planner(&[chosen]), None, "{chosen:?}");
            assert_eq!(planner(&[("TRIPLE_M_PROVIDER", "groq"), chosen]), None);
        }
    }

    #[test]
    fn a_dropped_connection_is_tried_once_more_and_a_timeout_is_not() {
        for (message, wanted) in [
            ("io: Connection reset by peer (os error 104)", 2),
            ("timeout: global", 1),
        ] {
            let mut sent = 0;
            let result = send_with_busy_retry(&json!({}), std::time::Duration::ZERO, &mut |_| {
                sent += 1;
                Err(CoreError::Model {
                    provider: "x".into(),
                    message: message.into(),
                })
            });
            assert!(result.is_err());
            assert_eq!(sent, wanted, "{message}");
        }
    }
}
