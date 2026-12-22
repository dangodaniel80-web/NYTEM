//! Models that must be chosen on purpose: a paid one, a trial one, and one on your own computer.
//!
//! They are never used by `auto` and never as a backup, so nothing here can cost money or receive
//! your code by surprise. A project's `.env` cannot choose them either; the CLI sees to that.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::CoreError;
use crate::model::{
    agent_with_limit, daily_tag, is_timeout, json_error_excerpt, openai_body,
    parse_non_empty_openai_reply, send_with_busy_retry, stop_asked, unless_stopped, ChatRequest,
    ModelClient, STOPPED,
};

/// How long the first tiny question may take, when a model is chosen.
const CHECK_LIMIT: Duration = Duration::from_secs(60);
/// The most one reply may hold, hidden thinking included. This is what bounds the cost of a call.
const STEP_REPLY_TOKENS: u32 = 16_000;
const LONG_REPLY_TOKENS: u32 = 32_000;
/// A model on your own computer reads and writes more slowly than a data centre.
const LOCAL_LIMIT: Duration = Duration::from_secs(900);
const CLOUD_LIMIT: Duration = Duration::from_secs(300);
/// A quick model answers a step in seconds. After this long the request is stuck, and the big model
/// takes the step.
const QUICK_LIMIT: Duration = Duration::from_secs(60);
/// Small enough for the 32,000 token window the README asks you to set.
const LOCAL_INPUT_BYTES: usize = 24_000;
/// The most tokens a day that a paid service may use, unless you set another number.
pub const DAILY_TOKENS: &str = "TRIPLE_M_DAILY_TOKENS";
const DEFAULT_DAILY_TOKENS: u64 = 1_000_000;
/// The file where they are counted. The program sets this itself.
pub const USAGE_FILE: &str = "TRIPLE_M_USAGE_FILE";

/// The port Ollama listens on.
const LOCAL_PORT: u16 = 11434;

/// A quick model for the many small steps, next to a big one that plans.
#[derive(Debug, PartialEq, Eq)]
pub struct Quick {
    /// Names another quick model, or `off` to let the big one do everything.
    pub setting: &'static str,
    pub default_model: &'static str,
    /// How this service is told not to think first.
    no_thinking: NoThinking,
}

/// Every service has its own way to switch thinking off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoThinking {
    /// `enable_thinking`, among the settings of the model's template.
    Template,
    /// `enable_thinking`, at the top of the request.
    Flag,
    /// `thinking`, with a type.
    Type,
}

impl NoThinking {
    fn field(self) -> (&'static str, Value) {
        match self {
            Self::Template => ("chat_template_kwargs", json!({"enable_thinking": false})),
            Self::Flag => ("enable_thinking", json!(false)),
            Self::Type => ("thinking", json!({"type": "disabled"})),
        }
    }
}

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
    /// Set when a quicker model does the steps.
    pub quick: Option<Quick>,
    /// It costs money, so there is a limit for each day.
    pub paid: bool,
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
        quick: Some(Quick {
            setting: "QWEN_FAST_MODEL",
            default_model: "qwen4-35b-a3b",
            no_thinking: NoThinking::Flag,
        }),
        paid: true,
        notice: "Paid. Alibaba Cloud charges your account for what each job uses, and what Triple M reads is sent to Alibaba Cloud.",
    },
    Service {
        name: "deepseek",
        label: "DeepSeek",
        base: "https://api.deepseek.com",
        key_setting: Some("DEEPSEEK_API_KEY"),
        page: "https://platform.deepseek.com/api_keys",
        model_setting: "DEEPSEEK_MODEL",
        default_model: "deepseek-v4-pro",
        limit_field: "max_tokens",
        quick: Some(Quick {
            setting: "DEEPSEEK_FAST_MODEL",
            default_model: "deepseek-flash",
            no_thinking: NoThinking::Type,
        }),
        paid: true,
        notice: "Paid. DeepSeek takes what each job uses from the balance you put in. What Triple M reads is sent to DeepSeek, which keeps data in China and may train on it unless you opt out.",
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
        quick: Some(Quick {
            setting: "NVIDIA_FAST_MODEL",
            default_model: "nvidia/nemotron-3.5-lightning-30b-a3b",
            no_thinking: NoThinking::Template,
        }),
        paid: false,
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
        quick: None,
        paid: false,
        notice: "Free, and what Triple M reads stays on this computer. It needs a strong computer, with about 25 GB of memory to spare.",
    },
];

/// One way to use a service: which model does the work.
#[derive(Debug, PartialEq, Eq)]
pub struct Choice {
    pub name: &'static str,
    pub note: &'static str,
    /// The model that does every step. `None` is the usual one, or the usual two.
    pub model: Option<&'static str>,
}

const fn usual(name: &'static str, note: &'static str) -> Choice {
    Choice {
        name,
        note,
        model: None,
    }
}

const fn alone(name: &'static str, model: &'static str, note: &'static str) -> Choice {
    Choice {
        name,
        note,
        model: Some(model),
    }
}

/// Not every model a service has: the ones for writing code. Any other can be typed in.
const NVIDIA_CHOICES: &[Choice] = &[
    usual(
        "Nemotron team",
        "Recommended. Ultra plans, Lightning does the steps",
    ),
    alone(
        "Nemotron 3 Ultra",
        "nvidia/nemotron-3-ultra-550b-a55b",
        "NVIDIA's biggest, for every step",
    ),
    alone(
        "Nemotron 3.5 Super",
        "nvidia/nemotron-3.5-super-vl-120b-a12b",
        "Middle size",
    ),
    alone(
        "Nemotron 3.5 Lightning",
        "nvidia/nemotron-3.5-lightning-30b-a3b",
        "Small. Better in the team than alone",
    ),
    alone(
        "Nemotron 3 Nano Omni",
        "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
        "Small. Needed many steps in testing",
    ),
    alone(
        "Qwen4 35B",
        "qwen/qwen4-35b-a3b",
        "Small and quick, made by Alibaba",
    ),
    alone(
        "Laguna XS 2.1",
        "poolside/laguna-xs-2.1",
        "Small, made for code by Poolside",
    ),
    alone(
        "Inkling 2 Small",
        "thinkingmachines/inkling-2-small",
        "Slow in testing",
    ),
    alone(
        "Step 5 Preview",
        "stepfun-ai/step-5-preview",
        "Did not answer in testing",
    ),
    alone(
        "Kimi K3.1 Pro",
        "moonshotai/kimi-k3.1-pro",
        "Did not answer in testing",
    ),
    alone(
        "MiniMax M3.1 Flash",
        "minimaxai/minimax-m3.1-flash",
        "Did not answer in testing",
    ),
    alone(
        "GLM 5.3 Flash",
        "z-ai/glm-5.3-flash",
        "Did not answer in testing",
    ),
];
const QWEN_CHOICES: &[Choice] = &[
    usual(
        "Qwen team",
        "Recommended. Qwen4-Max plans, Qwen4-35B does the steps",
    ),
    alone("Qwen4-Max", "qwen4-max", "For hard problems. Costs more"),
    alone("Qwen4-35B", "qwen4-35b-a3b", "The cheapest"),
    alone(
        "Qwen3.8-Max",
        "qwen3.8-max",
        "Heavy coding and maths. Costs the most",
    ),
    alone(
        "Qwen3.8-27B",
        "qwen3.8-27b",
        "Better on your own computer than here",
    ),
];
const DEEPSEEK_CHOICES: &[Choice] = &[
    usual(
        "DeepSeek team",
        "Recommended. V4 Pro plans, V4.1 Flash does the steps",
    ),
    alone(
        "DeepSeek V4 Pro",
        "deepseek-v4-pro",
        "For hard problems. Costs more",
    ),
    alone("DeepSeek V4.1 Flash", "deepseek-flash", "The cheapest"),
];
const LOCAL_CHOICES: &[Choice] = &[
    usual(
        "Qwen4 35B",
        "Recommended. Needs about 25 GB of memory to spare",
    ),
    alone(
        "Qwen3.8 27B",
        "qwen3.8:27b",
        "A smaller download, for one graphics card",
    ),
];
const GROQ_CHOICES: &[Choice] = &[
    usual(
        "Groq team",
        "Recommended. Qwen3.8 does the steps, GPT-OSS 120B plans and helps out",
    ),
    alone(
        "GPT-OSS 120B",
        crate::model::BACKUP_GROQ_MODEL,
        "The biggest, for every step",
    ),
    alone(
        "Qwen3.8 27B",
        crate::model::DEFAULT_GROQ_MODEL,
        "Alone, with nothing to take over",
    ),
    alone(
        "GPT-OSS 20B",
        crate::model::LIGHT_GROQ_MODEL,
        "The smallest and quickest",
    ),
];

/// The models to choose from. No service means Groq.
pub fn choices(service: Option<&Service>) -> &'static [Choice] {
    match service.map(|s| s.name) {
        Some("nvidia") => NVIDIA_CHOICES,
        Some("qwen") => QWEN_CHOICES,
        Some("deepseek") => DEEPSEEK_CHOICES,
        Some("local") => LOCAL_CHOICES,
        _ => GROQ_CHOICES,
    }
}

/// The settings that make a service use `model`, or its usual ones for `None`. A setting with no
/// value has to be taken out: it would choose another model.
pub fn model_settings(
    service: Option<&'static Service>,
    model: Option<&str>,
) -> Vec<(&'static str, Option<String>)> {
    let mut settings = vec![
        (
            service.map_or("GROQ_MODEL", |s| s.model_setting),
            model.map(str::to_string),
        ),
        // It picks a model too, for every service.
        ("TRIPLE_M_POWER", None),
    ];
    if let Some(quick) = service.and_then(|s| s.quick.as_ref()) {
        settings.push((quick.setting, model.map(|_| "off".to_string())));
    }
    settings
}

/// The service behind a `TRIPLE_M_PROVIDER` value, or `None` for the free cloud ones.
pub fn service(provider: &str) -> Option<&'static Service> {
    let name = provider.trim().to_ascii_lowercase();
    let name = if name == "ollama" { "local" } else { &name };
    SERVICES.iter().find(|s| s.name == name)
}

/// The tokens used today, and how many a day may use. Days change at midnight UTC.
struct Meter {
    limit: u64,
    file: Option<PathBuf>,
    /// The day and its count, for when the file cannot be read or written.
    seen: Mutex<Usage>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Usage {
    day: String,
    tokens: u64,
}

fn read_usage(file: &Path) -> Option<Usage> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

impl Meter {
    fn from_settings(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, CoreError> {
        let limit = match get(DAILY_TOKENS) {
            Some(text) => text.trim().replace(['_', ','], "").parse().map_err(|_| {
                CoreError::Setting(format!("{DAILY_TOKENS} '{text}' is not a whole number"))
            })?,
            None => DEFAULT_DAILY_TOKENS,
        };
        Ok(Self {
            limit,
            file: get(USAGE_FILE).map(PathBuf::from),
            seen: Mutex::default(),
        })
    }

    /// The larger of the two counts, so a file that was lost or could not be written does not
    /// start the day again.
    fn used(&self, day: &str) -> u64 {
        let seen = self.seen.lock().map(|s| s.clone()).unwrap_or_default();
        let saved = self.file.as_deref().and_then(read_usage);
        [Some(seen), saved]
            .into_iter()
            .flatten()
            .filter(|u| u.day == day)
            .map(|u| u.tokens)
            .max()
            .unwrap_or(0)
    }

    fn add(&self, day: &str, tokens: u64) {
        let now = Usage {
            day: day.to_string(),
            tokens: self.used(day).saturating_add(tokens),
        };
        if let (Some(file), Ok(text)) = (&self.file, serde_json::to_string(&now)) {
            if let Some(folder) = file.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            let _ = std::fs::write(file, text);
        }
        if let Ok(mut seen) = self.seen.lock() {
            *seen = now;
        }
    }
}

/// What a reply says it cost, or a guess from the sizes when it does not say.
fn tokens_of(request: &Value, reply: &str) -> u64 {
    serde_json::from_str::<Value>(reply)
        .ok()
        .and_then(|v| v.pointer("/usage/total_tokens")?.as_u64())
        .unwrap_or_else(|| (request.to_string().len() + reply.len()) as u64 / 3)
}

/// One line about today's use of a paid service, or `None` when the service is not paid.
pub fn usage_today(service: &Service, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let meter = service.paid.then(|| Meter::from_settings(get).ok())??;
    let used = meter.used(&today());
    Some(format!(
        "{used} of {} tokens used today ({DAILY_TOKENS})",
        meter.limit
    ))
}

/// A client for one of the services.
pub struct ServiceClient {
    service: &'static Service,
    base: String,
    api_key: Option<String>,
    model: String,
    /// Does the steps, while `model` plans, reviews and explains.
    quick: Option<String>,
    /// Both names, for the screen.
    shown: String,
    /// Set when the quick model kept giving unusable replies: the big one then does the steps too.
    gave_up: AtomicBool,
    /// How long the quick model may take for one step.
    quick_limit: Duration,
    /// Only for a paid service.
    meter: Option<Meter>,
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
        // The highest power level lets the big model do every step, for hard jobs.
        let alone = get("TRIPLE_M_POWER")
            .is_some_and(|p| matches!(p.trim().to_ascii_lowercase().as_str(), "high" | "strong"));
        let quick = service.quick.as_ref().filter(|_| !alone).and_then(|quick| {
            let name = get(quick.setting).map(|m| m.trim().to_string());
            let name = name.unwrap_or_else(|| quick.default_model.to_string());
            (!name.eq_ignore_ascii_case("off") && name != model).then_some(name)
        });
        let shown = match &quick {
            Some(quick) => format!("{quick}, planned by {model}"),
            None => model.clone(),
        };
        Ok(Self {
            service,
            base,
            api_key,
            model,
            quick,
            shown,
            gave_up: AtomicBool::new(false),
            quick_limit: QUICK_LIMIT,
            meter: match service.paid {
                true => Some(Meter::from_settings(get)?),
                false => None,
            },
        })
    }

    /// The quick model, while it is in use.
    fn quick(&self) -> Option<&str> {
        self.quick
            .as_deref()
            .filter(|_| !self.gave_up.load(Ordering::SeqCst))
    }

    /// The setting that names `model`.
    fn setting_of(&self, model: &str) -> &'static str {
        match &self.service.quick {
            Some(quick) if self.quick.as_deref() == Some(model) => quick.setting,
            _ => self.service.model_setting,
        }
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

    /// How long an answer from the big model may take.
    fn limit(&self) -> Duration {
        if self.is_local() {
            LOCAL_LIMIT
        } else {
            CLOUD_LIMIT
        }
    }

    /// Sends one request, a GET when there is no body. Errors never hold the key.
    fn send(
        &self,
        path: &str,
        body: Option<&Value>,
        limit: Duration,
    ) -> Result<(u16, String), CoreError> {
        let url = format!("{}{path}", self.base);
        // No proxy for a local model: it could be on another computer.
        let agent = agent_with_limit(limit, self.is_local())?;
        let auth = self.api_key.as_ref().map(|key| format!("Bearer {key}"));
        let body = body.map(Value::to_string);
        let sent = unless_stopped(move || {
            let sent = match body {
                Some(body) => {
                    let mut request = agent.post(&url).header("Content-Type", "application/json");
                    if let Some(auth) = &auth {
                        request = request.header("Authorization", auth);
                    }
                    request.send(body)
                }
                None => {
                    let mut request = agent.get(&url);
                    if let Some(auth) = &auth {
                        request = request.header("Authorization", auth);
                    }
                    request.call()
                }
            };
            // Ok is a reply or why it could not be read, Err is no reply at all.
            sent.map(|response| {
                let status = response.status().as_u16();
                response
                    .into_body()
                    .read_to_string()
                    .map(|text| (status, text))
            })
        });
        let Some(sent) = sent else {
            return Err(self.fail(STOPPED.to_string()));
        };
        let read = sent.map_err(|e| {
            self.fail(if self.is_local() {
                format!("no model is running on this computer ({e}). Open Ollama, then try again.")
            } else {
                e.to_string()
            })
        })?;
        read.map_err(|e| self.fail(e.to_string()))
    }

    /// Says in plain words that the model did not answer in time, and what to do about it.
    fn in_time(&self, sent: Result<String, CoreError>) -> Result<String, CoreError> {
        sent.map_err(|e| {
            if !is_timeout(&e.to_string()) {
                return e;
            }
            self.fail(format!(
                "'{}' did not answer within {} minutes, so the job stopped. It may be too slow or too busy. If you chose this model yourself, take {} out of your settings file to go back to the usual one.",
                self.model,
                self.limit().as_secs() / 60,
                self.service.model_setting
            ))
        })
    }

    fn chat(&self, request: &ChatRequest, step: bool) -> Result<String, CoreError> {
        let day = today();
        if let Some(meter) = &self.meter {
            if meter.used(&day) >= meter.limit {
                return Err(self.fail(format!(
                    "Triple M stopped before spending more: today's {} tokens for {} are used up. This is your own setting, {DAILY_TOKENS}. Raise it in your settings file, use another model, or go on tomorrow.",
                    meter.limit, self.service.label
                )));
            }
        }
        let ask = |model: &str, limit: Duration| {
            self.chat_with(model, request, step, Duration::from_secs(2), |body| {
                let sent = self.send("/chat/completions", Some(body), limit);
                if let Some(meter) = &self.meter {
                    match &sent {
                        Ok((200, reply)) => meter.add(&day, tokens_of(body, reply)),
                        // Not waited for to the end, but the service may still charge for it.
                        Err(e) if stop_asked() || is_timeout(&e.to_string()) => {
                            meter.add(&day, tokens_of(body, ""));
                        }
                        _ => {}
                    }
                }
                sent
            })
        };
        let quick = self.quick().filter(|_| step);
        let (model, text) = match quick {
            Some(quick) => match ask(quick, self.quick_limit) {
                Err(e) if is_timeout(&e.to_string()) && !stop_asked() => (
                    self.model.as_str(),
                    self.in_time(ask(&self.model, self.limit()))?,
                ),
                other => (quick, other?),
            },
            None => (
                self.model.as_str(),
                self.in_time(ask(&self.model, self.limit()))?,
            ),
        };
        parse_non_empty_openai_reply(
            self.service.name,
            &text,
            &format!(
                "{} returned an empty reply. Try again, or use another {}.",
                self.service.label,
                self.setting_of(model)
            ),
        )
    }

    fn chat_with(
        &self,
        model: &str,
        request: &ChatRequest,
        step: bool,
        delay: Duration,
        mut send: impl FnMut(&Value) -> Result<(u16, String), CoreError>,
    ) -> Result<String, CoreError> {
        let mut body = openai_body(model, request);
        body[self.service.limit_field] = json!(if step {
            STEP_REPLY_TOKENS
        } else {
            LONG_REPLY_TOKENS
        });
        if step {
            // Steps are short decisions. Less thinking is quicker, and cheaper where it is paid.
            let quick = self.service.quick.as_ref();
            match quick.filter(|_| self.quick() == Some(model)) {
                Some(quick) => {
                    let (name, value) = quick.no_thinking.field();
                    body[name] = value;
                }
                None => body["reasoning_effort"] = json!("low"),
            }
            body["response_format"] = json!({"type": "json_object"});
        }
        let (mut status, mut text) = send_with_busy_retry(&body, delay, &mut send)?;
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
            if ["reasoning", "thinking", "chat_template"]
                .iter()
                .any(|w| lower.contains(w))
            {
                fields.remove("reasoning_effort");
                if let Some(quick) = &self.service.quick {
                    fields.remove(quick.no_thinking.field().0);
                }
            } else if lower.contains("response_format") || lower.contains("json") {
                fields.remove("response_format");
            } else {
                fields.remove("reasoning_effort");
                if let Some(quick) = &self.service.quick {
                    fields.remove(quick.no_thinking.field().0);
                }
                fields.remove("response_format");
            }
            if fields.len() == before {
                break;
            }
            (status, text) = send_with_busy_retry(&body, delay, &mut send)?;
        }
        if status == 200 {
            Ok(text)
        } else {
            Err(self.fail(self.explain(model, status, &text)))
        }
    }

    /// A plain sentence for a failed request, with a short excerpt of the reply.
    fn explain(&self, model: &str, status: u16, body: &str) -> String {
        let label = self.service.label;
        let key = self.service.key_setting.unwrap_or("the settings");
        let lower = body.to_ascii_lowercase();
        let what = if lower.contains("freetieronly") || lower.contains("free quota") {
            format!("{label}: the free amount is used up, and your account is set not to pay.")
        } else if status == 402 || lower.contains("arrearage") || lower.contains("balance") {
            format!("{label}: your account has no credit left, or a bill is open.")
        } else {
            match status {
                401 | 403 => format!("{label} did not accept the key, or your account may not use '{model}'. Check {key}."),
                404 if self.is_local() => format!("'{model}' is not on this computer yet. Run: ollama pull {model}"),
                404 | 410 => format!("{label} does not offer the model '{model}' to your key. It may be retired. Check {}.", self.setting_of(model)),
                // These words are what the agent looks for to wait and try again.
                429 => format!("{label}: the limit was reached. Wait a minute and try again."),
                // 202 is NVIDIA's "not ready in time": it holds no answer.
                202 | 502..=504 => format!("{label} is temporarily busy. Wait a moment and try again."),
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
            let (status, text) = self.send("/models", None, self.limit())?;
            if status != 200 {
                return Err(self.fail(self.explain(&self.model, status, &text)));
            }
            return if lists_model(&text, &self.model) {
                Ok(())
            } else {
                Err(self.fail(self.explain(&self.model, 404, &text)))
            };
        }
        for model in std::iter::once(&self.model).chain(&self.quick) {
            let mut body = openai_body(
                model,
                &ChatRequest {
                    system: "Answer with one word.".into(),
                    user: "Say ok.".into(),
                },
            );
            body[self.service.limit_field] = json!(16);
            let sent = self.send("/chat/completions", Some(&body), CHECK_LIMIT);
            let (status, text) = sent.map_err(|e| {
                if is_timeout(&e.to_string()) {
                    self.fail(format!(
                        "'{model}' did not answer a small question within a minute, so it is too slow or too busy now. Choose another model."
                    ))
                } else {
                    e
                }
            })?;
            if status != 200 {
                return Err(self.fail(self.explain(model, status, &text)));
            }
        }
        Ok(())
    }
}

/// Whether a model list names `model`. Ollama adds `:latest` to a name without a tag.
pub(crate) fn lists_model(body: &str, model: &str) -> bool {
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
        match self.quick() {
            Some(_) => &self.shown,
            None => &self.model,
        }
    }

    fn planner(&self) -> Option<&str> {
        self.quick().map(|_| self.model.as_str())
    }

    fn escalate(&self) -> bool {
        self.quick.is_some() && !self.gave_up.swap(true, Ordering::SeqCst)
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
    fn a_paid_model_stops_at_the_daily_limit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new/tokens.json");
        let path = file.to_string_lossy().to_string();
        let get = |name: &str| match name {
            "QWEN_API_KEY" => Some("k".to_string()),
            DAILY_TOKENS => Some("1_000".to_string()),
            USAGE_FILE => Some(path.clone()),
            _ => None,
        };
        let client = ServiceClient::from_settings(service("qwen").unwrap(), &get).unwrap();
        let meter = client.meter.as_ref().unwrap();
        meter.add("2020-01-01", 5_000);
        assert_eq!(meter.used(&today()), 0, "another day does not count");
        meter.add(&today(), 600);
        meter.add(&today(), 600);
        // Another start of the program reads the same count.
        let again = ServiceClient::from_settings(service("qwen").unwrap(), &get).unwrap();
        assert_eq!(again.meter.as_ref().unwrap().used(&today()), 1_200);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            meter.used(&today()),
            1_200,
            "a lost file does not start again"
        );
        let request = ChatRequest {
            system: "s".into(),
            user: "u".into(),
        };
        // Refused before anything is sent.
        let error = client.complete(&request).unwrap_err().to_string();
        assert!(error.contains(DAILY_TOKENS), "{error}");
        assert!(
            !crate::model::is_rate_limit(&error),
            "it must not wait and retry"
        );
        assert!(usage_today(service("local").unwrap(), &get).is_none());
        let bad = |name: &str| match name {
            DAILY_TOKENS => Some("lots".to_string()),
            _ => get(name),
        };
        assert!(ServiceClient::from_settings(service("qwen").unwrap(), &bad).is_err());
    }

    #[test]
    fn a_stuck_quick_model_hands_the_step_to_the_big_one() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut sent = Vec::new();
                let mut part = [0u8; 4096];
                while !String::from_utf8_lossy(&sent).contains("\"model\"") {
                    let n = stream.read(&mut part).unwrap();
                    assert!(n > 0, "the request ended early");
                    sent.extend_from_slice(&part[..n]);
                }
                if String::from_utf8_lossy(&sent).contains("deepseek-flash") {
                    held.push(stream); // never answered
                    continue;
                }
                let body = r#"{"choices":[{"message":{"content":"from the big one"}}]}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let mut c = client("deepseek", &[("DEEPSEEK_API_KEY", "k")]).unwrap();
        c.base = format!("http://{address}");
        c.quick_limit = Duration::from_millis(400);
        assert_eq!(c.complete_json(&request()).unwrap(), "from the big one");
    }

    #[test]
    fn a_model_that_never_answers_is_named_with_the_way_out() {
        let c = client(
            "nvidia",
            &[("NVIDIA_API_KEY", "k"), ("NVIDIA_MODEL", "a/slow")],
        )
        .unwrap();
        let late = c.in_time(Err(c.fail("timeout: global".into())));
        let said = late.unwrap_err().to_string();
        assert!(
            said.contains("'a/slow' did not answer within 5 minutes"),
            "{said}"
        );
        assert!(said.contains("NVIDIA_MODEL"), "{said}");
        let other = c.in_time(Err(c.fail("no route".into())));
        assert!(other.unwrap_err().to_string().contains("no route"));
    }

    #[test]
    fn every_choice_gives_exactly_the_model_it_names() {
        let names = SERVICES.iter().map(Some).chain([None]);
        for service in names {
            let list = choices(service);
            assert!(list[0].model.is_none(), "the usual one comes first");
            assert_eq!(list.iter().filter(|c| c.model.is_none()).count(), 1);
            let Some(service) = service else { continue };
            for choice in list {
                let mut settings = vec![("TRIPLE_M_POWER", "high"), (service.model_setting, "old")];
                settings.extend(service.key_setting.map(|name| (name, "k")));
                let chosen = model_settings(Some(service), choice.model);
                settings.retain(|(name, _)| !chosen.iter().any(|(n, _)| n == name));
                let new = chosen.iter().filter_map(|(n, v)| Some((*n, v.as_deref()?)));
                settings.extend(new);
                let c = client(service.name, &settings).unwrap();
                assert_eq!(c.model, choice.model.unwrap_or(service.default_model));
                let team = choice.model.is_none() && service.quick.is_some();
                assert_eq!(c.planner().is_some(), team, "{}", choice.name);
            }
        }
        assert_eq!(
            model_settings(None, Some("m")),
            [
                ("GROQ_MODEL", Some("m".to_string())),
                ("TRIPLE_M_POWER", None)
            ]
        );
    }

    #[test]
    fn high_power_lets_the_big_model_do_every_step() {
        for (power, name) in [
            ("high", "deepseek-v4-pro"),
            ("balanced", "deepseek-flash, planned by deepseek-v4-pro"),
        ] {
            let settings = [("DEEPSEEK_API_KEY", "k"), ("TRIPLE_M_POWER", power)];
            let c = client("deepseek", &settings).unwrap();
            assert_eq!(c.model_name(), name);
            assert_eq!(c.planner().is_none(), power == "high");
        }
    }

    #[test]
    fn tokens_come_from_the_reply_or_are_guessed() {
        let request = json!({"a": "b"});
        assert_eq!(tokens_of(&request, r#"{"usage":{"total_tokens":42}}"#), 42);
        assert!(tokens_of(&request, &"x".repeat(300)) >= 100);
    }

    #[test]
    fn a_reply_is_always_limited_and_refused_extras_are_left_out() {
        let c = client("qwen", &[("QWEN_API_KEY", "k")]).unwrap();
        assert_eq!(c.model_name(), "qwen4-35b-a3b, planned by qwen4-max");
        let mut seen = Vec::new();
        let reply = c.chat_with(&c.model, &request(), true, Duration::ZERO, |body| {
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
                .chat_with(&c.model, &request(), false, Duration::ZERO, |_| {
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

    #[test]
    fn nvidia_plans_with_a_big_model_and_works_with_a_quick_one() {
        let key = ("NVIDIA_API_KEY", "k");
        let c = client("nvidia", &[key]).unwrap();
        let quick = c.quick().unwrap().to_string();
        assert!(quick.contains("lightning"));
        assert!(c.planner().unwrap().contains("ultra"));
        assert!(c.model_name().contains("planned by"));
        let sent = |model: &str| {
            let mut seen = Value::Null;
            c.chat_with(model, &request(), true, Duration::ZERO, |body| {
                seen = body.clone();
                Ok((200, String::new()))
            })
            .unwrap();
            seen
        };
        let body = sent(&quick);
        assert_eq!(body["model"], quick.as_str());
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert!(body["reasoning_effort"].is_null());
        // A wrong name is blamed on the setting that holds it.
        assert!(c.explain(&quick, 404, "").contains("NVIDIA_FAST_MODEL"));
        assert!(c.explain(&c.model, 404, "").contains("NVIDIA_MODEL"));

        // After bad replies the big one does it all, and only once.
        assert!(c.escalate());
        assert!(!c.escalate());
        assert!(c.quick().is_none() && c.planner().is_none());
        assert_eq!(c.model_name(), c.model);

        let one = client("nvidia", &[key, ("NVIDIA_FAST_MODEL", "off")]).unwrap();
        assert!(one.planner().is_none() && !one.escalate());
        assert!(client("local", &[]).unwrap().planner().is_none());
    }

    #[test]
    fn qwen_plans_with_max_and_works_with_the_cheap_one() {
        let c = client("qwen", &[("QWEN_API_KEY", "k")]).unwrap();
        assert_eq!(c.planner(), Some("qwen4-max"));
        let mut tried = Vec::new();
        let reply = c.chat_with("qwen4-35b-a3b", &request(), true, Duration::ZERO, |body| {
            tried.push(body.clone());
            Ok(match tried.len() {
                1 => (400, "enable_thinking is not supported".into()),
                _ => (200, "fine".into()),
            })
        });
        assert_eq!(reply.unwrap(), "fine");
        assert_eq!(tried[0]["enable_thinking"], false);
        assert!(tried[0]["reasoning_effort"].is_null());
        assert!(tried[1]["enable_thinking"].is_null());
        // The same model twice is one model.
        let same = [("QWEN_API_KEY", "k"), ("QWEN_MODEL", "qwen4-35b-a3b")];
        assert!(client("qwen", &same).unwrap().planner().is_none());
    }

    #[test]
    fn deepseek_plans_with_pro_and_works_with_flash() {
        let c = client("deepseek", &[("DEEPSEEK_API_KEY", "k")]).unwrap();
        assert_eq!(c.model_name(), "deepseek-flash, planned by deepseek-v4-pro");
        assert!(c.meter.is_some(), "it costs money, so it is counted");
        let mut tried = Vec::new();
        let reply = c.chat_with("deepseek-flash", &request(), true, Duration::ZERO, |body| {
            tried.push(body.clone());
            Ok(match tried.len() {
                1 => (422, "thinking: unknown field".into()),
                _ => (200, "fine".into()),
            })
        });
        assert_eq!(reply.unwrap(), "fine");
        assert_eq!(tried[0]["thinking"]["type"], "disabled");
        assert!(tried[0]["reasoning_effort"].is_null() && tried[1]["thinking"].is_null());
        let empty = c.explain("deepseek-flash", 402, "Insufficient Balance");
        assert!(empty.contains("no credit left"), "{empty}");
    }

    #[test]
    fn a_passing_gateway_fault_is_tried_again() {
        // Seen in real use with NVIDIA: one 502, then normal answers.
        let c = client("nvidia", &[("NVIDIA_API_KEY", "k")]).unwrap();
        let mut calls = 0;
        let reply = c.chat_with("m", &request(), true, Duration::ZERO, |_| {
            calls += 1;
            Ok(match calls {
                1 => (502, r#"{"title":"Bad Gateway"}"#.into()),
                _ => (200, "fine".into()),
            })
        });
        assert_eq!((reply.unwrap().as_str(), calls), ("fine", 2));
        for status in [202, 502, 503, 504] {
            let message = c.explain("m", status, "");
            assert!(crate::model::is_temporary_overload(&message), "{message}");
        }
        assert!(c.explain("m", 410, "").contains("retired"));
    }
}
