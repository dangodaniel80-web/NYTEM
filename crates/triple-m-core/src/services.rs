//! Models that must be chosen on purpose: a paid one, a trial one, and one on your own computer.
//!
//! They are never used by `auto` and never as a backup, so nothing here can cost money or receive
//! your code by surprise. A project's `.env` cannot choose them either; the CLI sees to that.

use std::time::Duration;

use serde_json::{json, Value};

use crate::error::CoreError;
use crate::model::{
    agent_with_limit, daily_tag, json_error_excerpt, openai_body, parse_non_empty_openai_reply,
    send_with_503_retry, ChatRequest, ModelClient,
};

/// The most one reply may hold, hidden thinking included. This is what bounds the cost of a call.
const STEP_REPLY_TOKENS: u32 = 16_000;
const LONG_REPLY_TOKENS: u32 = 32_000;
/// A model on your own computer reads and writes more slowly than a data centre.
const LOCAL_LIMIT: Duration = Duration::from_secs(900);
const CLOUD_LIMIT: Duration = Duration::from_secs(300);
/// Small enough for the 32,000 token window the README asks you to set.
const LOCAL_INPUT_BYTES: usize = 24_000;
/// The port Ollama listens on.
const LOCAL_PORT: u16 = 11434;

/// One service that speaks the common chat format.
#[derive(Debug, PartialEq, Eq)]
pub struct Service {
    /// The value of `TRIPLE_M_PROVIDER`.
    pub name: &'static str,
    pub label: &'static str,
    /// Up to the version, or empty for this computer.
    base: &'static str,
    /// The setting that holds the key. `None` when there is no key.
    pub key_setting: Option<&'static str>,
    /// Where to get the key, or the program.
    pub page: &'static str,
    pub model_setting: &'static str,
    pub default_model: &'static str,
    /// The name of the field that limits a reply, thinking included.
    limit_field: &'static str,
    /// What a person has to know before they choose it.
    pub notice: &'static str,
}

pub const SERVICES: &[Service] = &[
    Service {
        name: "qwen",
        label: "Qwen on Alibaba Cloud",
        base: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        key_setting: Some("QWEN_API_KEY"),
        page: "https://modelstudio.console.alibabacloud.com/ap-southeast-1",
        model_setting: "QWEN_MODEL",
        default_model: "qwen4-max",
        limit_field: "max_completion_tokens",
        notice: "Paid. Alibaba Cloud charges your account for what each job uses, and what Triple M reads is sent to Alibaba Cloud.",
    },
    Service {
        name: "nvidia",
        label: "NVIDIA",
        base: "https://integrate.api.nvidia.com/v1",
        key_setting: Some("NVIDIA_API_KEY"),
        page: "https://build.nvidia.com",
        model_setting: "NVIDIA_MODEL",
        default_model: "nvidia/nemotron-3-ultra-550b-a55b",
        limit_field: "max_tokens",
        notice: "Free trial, for testing only. NVIDIA may use what is sent to improve its products, so do not use it with private or work code.",
    },
    Service {
        name: "local",
        label: "Qwen on this computer",
        base: "",
        key_setting: None,
        page: "https://ollama.com/download",
        model_setting: "TRIPLE_M_LOCAL_MODEL",
        default_model: "qwen4:35b-a3b",
        limit_field: "max_tokens",
        notice: "Free, and what Triple M reads stays on this computer. It needs a strong computer, with about 25 GB of memory to spare.",
    },
];

/// The service behind a `TRIPLE_M_PROVIDER` value, or `None` for the free cloud ones.
pub fn service(provider: &str) -> Option<&'static Service> {
    let name = provider.trim().to_ascii_lowercase();
    let name = if name == "ollama" { "local" } else { &name };
    SERVICES.iter().find(|s| s.name == name)
}

/// A client for one of the services.
pub struct ServiceClient {
    service: &'static Service,
    base: String,
    api_key: Option<String>,
    model: String,
}

impl ServiceClient {
    /// `get` returns a setting, or `None` when it is not set or blank.
    pub fn from_settings(
        service: &'static Service,
        get: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, CoreError> {
        let api_key = match service.key_setting {
            Some(name) => Some(get(name).map(|k| k.trim().to_string()).ok_or_else(|| {
                CoreError::Setting(format!(
                    "{name} is not set, so {} cannot be used. Put it in your own settings file (see the README). It is never printed.",
                    service.label
                ))
            })?),
            None => None,
        };
        let model = get(service.model_setting)
            .map(|m| m.trim().to_string())
            .unwrap_or_else(|| service.default_model.to_string());
        let mut base = service.base.to_string();
        if base.is_empty() {
            // Ollama passes models with these names on to its own cloud.
            if model.to_ascii_lowercase().ends_with("cloud") {
                return Err(CoreError::Setting(format!(
                    "The model '{model}' does not run on this computer: Ollama sends it to its cloud. Choose another TRIPLE_M_LOCAL_MODEL."
                )));
            }
            // Only the port can be set, so this can never be an address somewhere else.
            let port: u16 = match get("TRIPLE_M_LOCAL_PORT") {
                Some(text) => text.trim().parse().map_err(|_| {
                    CoreError::Setting(format!("TRIPLE_M_LOCAL_PORT '{text}' is not a port number"))
                })?,
                None => LOCAL_PORT,
            };
            base = format!("http://127.0.0.1:{port}/v1");
        }
        Ok(Self {
            service,
            base,
            api_key,
            model,
        })
    }

    fn is_local(&self) -> bool {
        self.service.base.is_empty()
    }

    fn fail(&self, message: String) -> CoreError {
        CoreError::Model {
            provider: self.service.name.to_string(),
            message,
        }
    }

    /// Sends one request, a GET when there is no body. Errors never hold the key.
    fn send(&self, path: &str, body: Option<&Value>) -> Result<(u16, String), CoreError> {
        let url = format!("{}{path}", self.base);
        let agent = if self.is_local() {
            // No proxy: it could be on another computer.
            agent_with_limit(LOCAL_LIMIT, true)?
        } else {
            agent_with_limit(CLOUD_LIMIT, false)?
        };
        let auth = self.api_key.as_ref().map(|key| format!("Bearer {key}"));
        let sent = match body {
            Some(body) => {
                let mut request = agent.post(&url).header("Content-Type", "application/json");
                if let Some(auth) = &auth {
                    request = request.header("Authorization", auth);
                }
                request.send(body.to_string())
            }
            None => {
                let mut request = agent.get(&url);
                if let Some(auth) = &auth {
                    request = request.header("Authorization", auth);
                }
                request.call()
            }
        };
        let response = sent.map_err(|e| {
            self.fail(if self.is_local() {
                format!("no model is running on this computer ({e}). Open Ollama, then try again.")
            } else {
                e.to_string()
            })
        })?;
        let status = response.status().as_u16();
        let text = response
            .into_body()
            .read_to_string()
            .map_err(|e| self.fail(e.to_string()))?;
        Ok((status, text))
    }

    fn chat(&self, request: &ChatRequest, step: bool) -> Result<String, CoreError> {
        let text = self.chat_with(request, step, Duration::from_secs(2), |body| {
            self.send("/chat/completions", Some(body))
        })?;
        parse_non_empty_openai_reply(
            self.service.name,
            &text,
            &format!(
                "{} returned an empty reply. Try again, or use another {}.",
                self.service.label, self.service.model_setting
            ),
        )
    }

    fn chat_with(
        &self,
        request: &ChatRequest,
        step: bool,
        delay: Duration,
        mut send: impl FnMut(&Value) -> Result<(u16, String), CoreError>,
    ) -> Result<String, CoreError> {
        let mut body = openai_body(&self.model, request);
        body[self.service.limit_field] = json!(if step {
            STEP_REPLY_TOKENS
        } else {
            LONG_REPLY_TOKENS
        });
        if step {
            // Steps are short decisions. Less thinking is quicker, and cheaper where it is paid.
            body["reasoning_effort"] = json!("low");
            body["response_format"] = json!({"type": "json_object"});
        }
        let (mut status, mut text) = send_with_503_retry(&body, delay, &mut send)?;
        // Not every model takes both extras. Leave out the one named, or else both.
        for _ in 0..2 {
            if !step || !matches!(status, 400 | 422) {
                break;
            }
            let lower = text.to_ascii_lowercase();
            let Some(fields) = body.as_object_mut() else {
                break;
            };
            let before = fields.len();
            if lower.contains("reasoning") || lower.contains("thinking") {
                fields.remove("reasoning_effort");
            } else if lower.contains("response_format") || lower.contains("json") {
                fields.remove("response_format");
            } else {
                fields.remove("reasoning_effort");
                fields.remove("response_format");
            }
            if fields.len() == before {
                break;
            }
            (status, text) = send_with_503_retry(&body, delay, &mut send)?;
        }
        if status == 200 {
            Ok(text)
        } else {
            Err(self.fail(self.explain(status, &text)))
        }
    }

    /// A plain sentence for a failed request, with a short excerpt of the reply.
    fn explain(&self, status: u16, body: &str) -> String {
        let label = self.service.label;
        let key = self.service.key_setting.unwrap_or("the settings");
        let model = &self.model;
        let lower = body.to_ascii_lowercase();
        let what = if lower.contains("freetieronly") || lower.contains("free quota") {
            format!("{label}: the free amount is used up, and your account is set not to pay.")
        } else if status == 402 || lower.contains("arrearage") || lower.contains("balance") {
            format!("{label}: your account has no credit left, or a bill is open.")
        } else {
            match status {
                401 | 403 => format!("{label} did not accept the key, or your account may not use '{model}'. Check {key}."),
                404 if self.is_local() => format!("'{model}' is not on this computer yet. Run: ollama pull {model}"),
                404 => format!("{label} does not know the model '{model}'. Check {}.", self.service.model_setting),
                // These words are what the agent looks for to wait and try again.
                429 => format!("{label}: the limit was reached. Wait a minute and try again."),
                503 => format!("{label} is temporarily busy. Wait a moment and try again."),
                _ => format!("{label} could not answer."),
            }
        };
        let tag = if status == 429 { daily_tag(body) } else { "" };
        format!("{what}{tag} (HTTP {status}: {})", json_error_excerpt(body))
    }

    /// Finds out whether it works, before the settings are saved. In the cloud it asks for one
    /// tiny reply, because that is the only answer that shows the key and the account are good.
    pub fn check(&self) -> Result<(), CoreError> {
        if self.is_local() {
            let (status, text) = self.send("/models", None)?;
            if status != 200 {
                return Err(self.fail(self.explain(status, &text)));
            }
            return if lists_model(&text, &self.model) {
                Ok(())
            } else {
                Err(self.fail(self.explain(404, &text)))
            };
        }
        let mut body = openai_body(
            &self.model,
            &ChatRequest {
                system: "Answer with one word.".into(),
                user: "Say ok.".into(),
            },
        );
        body[self.service.limit_field] = json!(16);
        let (status, text) = self.send("/chat/completions", Some(&body))?;
        if status == 200 {
            Ok(())
        } else {
            Err(self.fail(self.explain(status, &text)))
        }
    }
}

/// Whether a model list names `model`. Ollama adds `:latest` to a name without a tag.
fn lists_model(body: &str, model: &str) -> bool {
    let list: Value = serde_json::from_str(body).unwrap_or_default();
    list["data"].as_array().is_some_and(|models| {
        models
            .iter()
            .filter_map(|m| m["id"].as_str())
            .any(|id| id == model || id.strip_suffix(":latest") == Some(model))
    })
}

impl ModelClient for ServiceClient {
    fn provider(&self) -> &str {
        self.service.name
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn max_input_bytes(&self) -> usize {
        if self.is_local() {
            LOCAL_INPUT_BYTES
        } else {
            crate::review::DIFF_LIMIT_BYTES
        }
    }

    fn complete(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.chat(request, false)
    }

    fn complete_json(&self, request: &ChatRequest) -> Result<String, CoreError> {
        self.chat(request, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn client(name: &str, settings: &[(&str, &str)]) -> Result<ServiceClient, CoreError> {
        let settings: Vec<(String, String)> = settings
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        ServiceClient::from_settings(service(name).unwrap(), &move |key: &str| {
            let found = settings.iter().find(|(k, _)| k == key);
            found.map(|(_, v)| v.clone())
        })
    }

    fn request() -> ChatRequest {
        ChatRequest {
            system: "s".into(),
            user: "u".into(),
        }
    }

    #[test]
    fn a_reply_is_always_limited_and_refused_extras_are_left_out() {
        let c = client("qwen", &[("QWEN_API_KEY", "k")]).unwrap();
        assert_eq!(c.model_name(), "qwen4-max");
        let mut seen = Vec::new();
        let reply = c.chat_with(&request(), true, Duration::ZERO, |body| {
            seen.push(body.clone());
            Ok(if body.get("response_format").is_some() {
                (400, "'response_format' json_object is not supported".into())
            } else {
                (200, "fine".into())
            })
        });
        assert_eq!(reply.unwrap(), "fine");
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1]["reasoning_effort"], "low");
        assert!(seen
            .iter()
            .all(|b| b["max_completion_tokens"] == STEP_REPLY_TOKENS));
    }

    #[test]
    fn a_refusal_is_not_sent_again_and_is_explained() {
        let c = client("qwen", &[("QWEN_API_KEY", "k")]).unwrap();
        for (status, body, expected) in [
            (401, "{}", "QWEN_API_KEY"),
            (
                403,
                "AllocationQuota.FreeTierOnly",
                "free amount is used up",
            ),
            (400, "Arrearage", "no credit"),
            (429, "slow down", "limit was reached"),
        ] {
            let mut calls = 0;
            let err = c
                .chat_with(&request(), false, Duration::ZERO, |_| {
                    calls += 1;
                    Ok((status, body.to_string()))
                })
                .unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn a_local_model_can_only_be_on_this_computer() {
        let c = client("ollama", &[("TRIPLE_M_LOCAL_PORT", "1234")]).unwrap();
        assert_eq!(c.base, "http://127.0.0.1:1234/v1");
        for port in ["evil.example/", "1@evil.example", "99999"] {
            assert!(client("local", &[("TRIPLE_M_LOCAL_PORT", port)]).is_err());
        }
        // Ollama runs these in its own cloud.
        for model in ["gpt-oss:120b-cloud", "qwen4:cloud"] {
            assert!(client("local", &[("TRIPLE_M_LOCAL_MODEL", model)]).is_err());
        }
    }

    #[test]
    fn a_local_model_is_checked_and_answers_over_a_real_connection() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let server = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for reply in [
                r#"{"data":[{"id":"qwen4:35b-a3b"}]}"#,
                r#"{"choices":[{"message":{"content":"{\"action\":\"finish\"}"}}]}"#,
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut text = String::new();
                let mut buffer = [0; 4096];
                while !text.contains("\r\n\r\n")
                    || (text.starts_with("POST") && !text.ends_with('}'))
                {
                    let n = socket.read(&mut buffer).unwrap();
                    text.push_str(&String::from_utf8_lossy(&buffer[..n]));
                }
                asked.push(text);
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            asked
        });
        let c = client("local", &[("TRIPLE_M_LOCAL_PORT", port.as_str())]).unwrap();
        c.check().unwrap();
        assert_eq!(
            c.complete_json(&request()).unwrap(),
            r#"{"action":"finish"}"#
        );
        let asked = server.join().unwrap();
        assert!(asked[0].starts_with("GET /v1/models"));
        assert!(asked[1].starts_with("POST /v1/chat/completions"));
        // Nothing answers there any more.
        let err = c.check().unwrap_err().to_string();
        assert!(err.contains("Open Ollama"), "{err}");
    }

    #[test]
    fn a_missing_model_is_noticed() {
        let list = r#"{"data":[{"id":"mine:latest"},{"id":"qwen4:35b-a3b"}]}"#;
        assert!(lists_model(list, "mine"));
        assert!(lists_model(list, "qwen4:35b-a3b"));
        assert!(!lists_model(list, "qwen4"));
        assert!(!lists_model("not json", "qwen4"));
    }
}
