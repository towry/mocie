use std::fmt;
use std::io::Read as _;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::Value;
use url::Url;

#[derive(Clone, Debug)]
pub struct ParsedJob {
    /// Jenkins origin without a trailing slash, e.g. `https://jenkins.example.com`.
    pub origin: String,
    /// The normalized job address, ending at the leaf `/job/<name>`.
    pub url: String,
    /// The path part of the address, beginning with `/`.
    pub path: String,
    /// The leaf job name, percent-decoded.
    pub name: String,
}

/// Accepts a browser address and keeps only the part Jenkins needs for API calls.
///
/// Examples that all normalize to `https://host/view/team/job/web`:
/// - `https://host/view/team/job/web/`
/// - `https://host/view/team/job/web/build?delay=0`
/// - `https://host/view/team/job/web/configure`
pub fn parse_job_url(raw: &str) -> Result<ParsedJob, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入 Job 连接".to_string());
    }

    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };

    let url = Url::parse(&candidate).map_err(|_| "Job 连接不是有效的网址".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Job 连接必须以 http:// 或 https:// 开头".to_string());
    }
    if url.host_str().is_none() {
        return Err("Job 连接缺少域名".to_string());
    }

    let segments: Vec<&str> = url
        .path_segments()
        .map(|segments| segments.collect())
        .unwrap_or_default();
    let job_index = segments
        .iter()
        .rposition(|segment| *segment == "job")
        .ok_or_else(|| "Job 连接里没有 /job/<project> 片段".to_string())?;

    let Some(leaf) = segments.get(job_index + 1) else {
        return Err("Job 连接缺少项目名称".to_string());
    };
    if leaf.is_empty() {
        return Err("Job 连接缺少项目名称".to_string());
    }

    let mut kept: Vec<&str> = segments[..=job_index + 1]
        .iter()
        .copied()
        .filter(|segment| !segment.is_empty())
        .collect();
    kept.retain(|segment| *segment != "." && *segment != "..");

    let origin = url.origin().ascii_serialization();
    let path = format!("/{}", kept.join("/"));
    let name = percent_decode_str(leaf)
        .decode_utf8_lossy()
        .trim()
        .to_string();

    Ok(ParsedJob {
        origin: origin.trim_end_matches('/').to_string(),
        url: format!("{origin}{path}"),
        path,
        name: if name.is_empty() {
            "未命名项目".to_string()
        } else {
            name
        },
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedProject {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedJobParameter {
    pub name: String,
    pub parameter_type: String,
    pub default_value: String,
    pub choices: Vec<String>,
    pub is_git: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobParameters {
    pub parameters: Vec<FetchedJobParameter>,
    /// The parameter that represents a branch/tag, when the job defines one.
    pub branch_parameter: Option<String>,
}

/// Normalize a Jenkins base address to an origin such as `https://jenkins.example.com`.
pub fn normalize_domain(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入 Jenkins 域名".to_string());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let url = Url::parse(&candidate).map_err(|_| "Jenkins 域名不是有效的网址".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Jenkins 域名必须以 http:// 或 https:// 开头".to_string());
    }
    if url.host_str().is_none() {
        return Err("Jenkins 域名缺少主机名".to_string());
    }
    if url.path() != "/" && !url.path().is_empty() {
        return Err("Jenkins 域名只需要填 https://host，不要带路径".to_string());
    }
    Ok(url
        .origin()
        .ascii_serialization()
        .trim_end_matches('/')
        .to_string())
}

/// Parse what a user pastes into the project form against the selected user's domain.
///
/// Accepts a full browser URL, a Jenkins path such as `/view/team/job/app`, or a
/// bare job name such as `app`.
pub fn parse_project_job(raw: &str, domain: &str) -> Result<ParsedProject, String> {
    let domain = normalize_domain(domain)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入 Job 连接".to_string());
    }

    let candidate = if trimmed.starts_with('/') {
        format!("{domain}{trimmed}")
    } else if trimmed.contains("://") {
        trimmed.to_string()
    } else if trimmed.starts_with("job/")
        || trimmed.starts_with("view/")
        || trimmed.contains("/job/")
    {
        format!("{domain}/{}", trimmed.trim_start_matches('/'))
    } else {
        let with_scheme = format!("https://{trimmed}");
        if let Ok(url) = Url::parse(&with_scheme)
            && url.host_str().is_some()
            && url.path().contains("/job/")
        {
            with_scheme
        } else {
            format!("{domain}/job/{trimmed}")
        }
    };

    let parsed = parse_job_url(&candidate)?;
    if parsed.origin != domain {
        return Err(format!(
            "这个 Job 的地址属于 {}，不是所选用户的域名 {}",
            parsed.origin, domain
        ));
    }
    Ok(ParsedProject {
        path: parsed.path,
        name: parsed.name,
    })
}

#[derive(Debug)]
pub struct ApiError {
    detail: String,
}

impl ApiError {
    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.detail)
    }
}

impl std::error::Error for ApiError {}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Clone, Debug, Default)]
pub struct PollState {
    queue_url: String,
    build_number: Option<u64>,
    build_url: Option<String>,
    /// Byte offset into the build's console log, as reported by
    /// `logText/progressiveText` in its `X-Text-Size` header.
    log_offset: u64,
    /// Set once Jenkins reports no more log data (`X-More-Data` absent).
    log_done: bool,
}

impl PollState {
    pub fn new(queue_url: impl Into<String>) -> Self {
        Self {
            queue_url: queue_url.into(),
            build_number: None,
            build_url: None,
            log_offset: 0,
            log_done: false,
        }
    }

    fn for_build(build_url: impl Into<String>) -> Self {
        Self {
            queue_url: String::new(),
            build_number: None,
            build_url: Some(build_url.into()),
            log_offset: 0,
            log_done: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollUpdate {
    Queued {
        reason: String,
    },
    Building {
        number: u64,
        url: String,
        /// Console output fetched since the previous poll (empty when the
        /// log fetch failed transiently or nothing new was written).
        log: String,
    },
    Finished {
        number: u64,
        result: String,
        url: String,
        timestamp_ms: i64,
        duration_ms: Option<u64>,
        /// Remaining console output drained after the build ended.
        log: String,
    },
}

/// Read the parameter definitions of a Jenkins job, including Git Parameter branches.
pub fn fetch_job_parameters(
    job_url: &str,
    username: &str,
    token: &str,
) -> ApiResult<JobParameters> {
    let parsed =
        parse_job_url(job_url).map_err(|error| ApiError::new(format!("Job 连接无效：{error}")))?;
    let endpoint = format!(
        "{}/api/json?tree=property%5BparameterDefinitions%5Bname,type,defaultParameterValue%5Bvalue%5D,choices,allValueItems%5Bvalues%5Bname,value%5D%5D%5D%5D",
        parsed.url.trim_end_matches('/')
    );
    let agent = build_agent();
    let auth = auth_header(username, token);
    let value = match get_json(&agent, &endpoint, &auth) {
        Ok(value) => value,
        Err(_) => {
            // The full tree asks Jenkins to compute GitParameter value
            // lists (git ls-remote) inline; where that computation
            // fails, the whole api/json call can 500 even though the
            // definitions themselves are fine. Retry with a safe tree
            // (no allValueItems) and let the fill-endpoint fallback
            // below source Git choices individually.
            let endpoint = format!(
                "{}/api/json?tree=property%5BparameterDefinitions%5Bname,type,defaultParameterValue%5Bvalue%5D,choices%5D%5D",
                parsed.url.trim_end_matches('/')
            );
            get_json(&agent, &endpoint, &auth)?
        }
    };

    let mut parameters = Vec::new();
    if let Some(definitions) =
        value
            .get("property")
            .and_then(Value::as_array)
            .and_then(|properties| {
                properties.iter().find_map(|property| {
                    property
                        .get("parameterDefinitions")
                        .and_then(Value::as_array)
                })
            })
    {
        for definition in definitions {
            let Some(name) = definition.get("name").and_then(Value::as_str) else {
                continue;
            };
            let parameter_type = definition
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("ParameterDefinition")
                .to_string();
            let class_name = definition
                .get("_class")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let is_git =
                parameter_type.contains("GitParameter") || class_name.contains("GitParameter");
            let default_value = definition
                .get("defaultParameterValue")
                .and_then(|value| value.get("value"))
                .and_then(value_as_string)
                .unwrap_or_default();
            let mut choices = if is_git {
                let mut choices = definition
                    .get("allValueItems")
                    .map(choice_values_from)
                    .unwrap_or_default();
                // A listing the plugin itself reported as failed only
                // carries the default value; treat it as no choices so
                // callers fall back to manual entry instead of trusting
                // a one-item list.
                let listing_failed = definition
                    .get("allValueItems")
                    .and_then(|items| items.get("errors"))
                    .and_then(Value::as_array)
                    .is_some_and(|errors| !errors.is_empty());
                if listing_failed {
                    choices.clear();
                }
                choices
            } else {
                definition
                    .get("choices")
                    .and_then(Value::as_array)
                    .map(|choices| {
                        choices
                            .iter()
                            .filter_map(value_as_string)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            };
            if is_git && choices.is_empty() {
                // Git Parameter versions before 0.9.19 do not export
                // allValueItems at all; their descriptor fill endpoint
                // (present in every version, and what the Jenkins UI
                // itself calls) is the only way to list values.
                choices = fetch_git_parameter_values(&agent, &auth, &parsed.url, name);
            }
            if parameter_type.contains("BooleanParameter") && choices.is_empty() {
                choices = vec!["true".to_string(), "false".to_string()];
            }
            parameters.push(FetchedJobParameter {
                name: name.to_string(),
                parameter_type,
                default_value,
                choices,
                is_git,
            });
        }
    }

    let branch_parameter = detect_branch_parameter(&parameters);
    Ok(JobParameters {
        parameters,
        branch_parameter,
    })
}

/// Merge saved parameter values over freshly fetched definitions for
/// one publish, so the submitted set matches what the Jenkins web UI
/// would send. Saved values win while Jenkins still offers them; a
/// saved or branch value that is no longer among the choices aborts
/// with an actionable message instead of letting Jenkins fail the
/// trigger with an opaque 500. Parameters the job no longer defines
/// are dropped. Falls back to RELEASE_ENV when the job defines no
/// parameters at all.
pub fn resolve_publish_parameters(
    saved: &[(String, String)],
    branch_parameter: &str,
    branch: &str,
    fetched: &JobParameters,
) -> Result<Vec<(String, String)>, String> {
    let mut resolved = Vec::new();
    for definition in &fetched.parameters {
        let saved_value = saved
            .iter()
            .find(|(name, _)| name == &definition.name)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty());
        let is_branch = (!branch_parameter.is_empty() && definition.name == branch_parameter)
            || fetched.branch_parameter.as_deref() == Some(definition.name.as_str());
        let branch_value = if is_branch && !branch.is_empty() {
            Some(branch)
        } else {
            None
        };

        let mut value = branch_value
            .or(saved_value)
            .unwrap_or(&definition.default_value)
            .to_string();
        let authoritative = branch_value.is_some() || saved_value.is_some();
        if value.is_empty()
            && let Some(first) = definition.choices.first()
        {
            value = first.clone();
        }
        if !definition.choices.is_empty()
            && !definition.choices.iter().any(|choice| choice == &value)
        {
            if authoritative {
                return Err(format!(
                    "参数「{}」的值「{value}」不在 Jenkins 当前可选范围内，请在详情页重新选择后再发布",
                    definition.name
                ));
            }
            value = definition.choices[0].clone();
        }
        if !value.is_empty() {
            resolved.push((definition.name.clone(), value));
        }
    }
    if resolved.is_empty() {
        resolved.push(("RELEASE_ENV".to_string(), branch.to_string()));
    }
    Ok(resolved)
}

fn detect_branch_parameter(parameters: &[FetchedJobParameter]) -> Option<String> {
    parameters
        .iter()
        .find(|parameter| parameter.is_git)
        .map(|parameter| parameter.name.clone())
        .or_else(|| {
            parameters
                .iter()
                .find(|parameter| {
                    matches!(
                        parameter.name.as_str(),
                        "RELEASE_ENV" | "BRANCH" | "GIT_BRANCH" | "TAG" | "VERSION"
                    )
                })
                .map(|parameter| parameter.name.clone())
        })
        .or_else(|| {
            parameters
                .iter()
                .find(|parameter| parameter.name.to_ascii_lowercase().contains("branch"))
                .map(|parameter| parameter.name.clone())
        })
}

fn value_as_string(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

/// Extract choice labels from any of the shapes Jenkins plugins have
/// used for value lists: a bare array, an object wrapping one under
/// "values" (ItemsErrorModel) or "data" (ListBoxModel fill responses).
/// Entries may be plain strings or {name, value} objects; the submitted
/// value wins, mirroring dropdown behavior in the Jenkins UI.
fn choice_values_from(value: &Value) -> Vec<String> {
    let entries: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => value
            .get("values")
            .or_else(|| value.get("data"))
            .and_then(Value::as_array)
            .map(|items| items.iter().collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    entries
        .into_iter()
        .filter_map(|entry| match entry {
            Value::String(text) => Some(text.clone()),
            Value::Object(_) => entry
                .get("value")
                .and_then(value_as_string)
                .or_else(|| entry.get("name").and_then(value_as_string)),
            _ => None,
        })
        .collect()
}

/// Ask a Git Parameter definition for its current values through the
/// descriptor fill endpoint the Jenkins UI itself uses. Returns no
/// choices when the endpoint is unreachable or reports listing errors
/// (the caller then falls back to manual entry).
fn fetch_git_parameter_values(
    agent: &ureq::Agent,
    auth: &str,
    job_url: &str,
    parameter_name: &str,
) -> Vec<String> {
    let encoded = utf8_percent_encode(parameter_name, NON_ALPHANUMERIC);
    let endpoint = format!(
        "{}/descriptor/net.uaznia.lukanus.hudson.plugins.gitparameter.GitParameterDefinition/fillValueItems?param={}",
        job_url.trim_end_matches('/'),
        encoded
    );
    let Ok(value) = get_json(agent, &endpoint, auth) else {
        return Vec::new();
    };
    let listing_failed = value
        .get("errors")
        .and_then(Value::as_array)
        .is_some_and(|errors| !errors.is_empty());
    if listing_failed {
        return Vec::new();
    }
    choice_values_from(&value)
}

pub fn trigger(
    job_url: &str,
    parameters: &[(&str, &str)],
    username: &str,
    token: &str,
) -> ApiResult<String> {
    let parsed =
        parse_job_url(job_url).map_err(|error| ApiError::new(format!("Job 连接无效：{error}")))?;
    let agent = build_agent();
    let auth = auth_header(username, token);

    let crumb = fetch_crumb(&agent, &parsed.origin, &auth);

    // An empty parameter set must go through /build, not
    // /buildWithParameters with an empty body: the latter runs
    // createValue(request) for every definition, and a required
    // GitParameter without a submitted value throws there (500),
    // while /build simply applies each definition's default value —
    // exactly what an empty POST to /build from curl does.
    let defaults_only = parameters.is_empty();
    let endpoint = if defaults_only {
        format!("{}/build", parsed.url.trim_end_matches('/'))
    } else {
        format!("{}/buildWithParameters", parsed.url.trim_end_matches('/'))
    };
    let mut request = agent
        .post(&endpoint)
        .set("Authorization", &auth)
        .set("Accept", "application/json");
    if let Some((field, value)) = &crumb {
        request = request.set(field, value);
    }

    let response = if defaults_only {
        request.send_bytes(&[])
    } else {
        request.send_form(parameters)
    }
    .map_err(trigger_error)?;

    let location = response
        .header("Location")
        .map(str::to_string)
        .ok_or_else(|| ApiError::new("Jenkins 接受了请求，但没有返回队列地址，无法跟踪构建状态"))?;

    Ok(rewrite_origin(
        &resolve_location(&parsed.origin, job_url, &location),
        &parsed.origin,
    ))
}

pub fn poll_once(state: &mut PollState, username: &str, token: &str) -> ApiResult<PollUpdate> {
    let agent = build_agent();
    let auth = auth_header(username, token);

    if state.build_url.is_none() {
        let queue_endpoint = format!(
            "{}/api/json?tree=executable%5Bnumber,url%5D,why,cancelled,blocked,stuck",
            state.queue_url.trim_end_matches('/')
        );
        let value = get_json(&agent, &queue_endpoint, &auth)?;

        if value
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(ApiError::new("构建在 Jenkins 队列中被取消"));
        }

        if let Some(executable) = value.get("executable").filter(|value| value.is_object()) {
            let number = executable
                .get("number")
                .and_then(Value::as_u64)
                .ok_or_else(|| ApiError::new("Jenkins 队列没有返回构建编号"))?;
            let url = executable
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::new("Jenkins 队列没有返回构建地址"))?;
            let rewritten = origin_of(&state.queue_url)
                .map(|origin| rewrite_origin(url, &origin))
                .unwrap_or_else(|| url.to_string());
            let build_url = format!("{}/", rewritten.trim_end_matches('/'));
            state.build_number = Some(number);
            state.build_url = Some(build_url.clone());
            let log = poll_log_best_effort(&agent, &auth, state);
            return Ok(PollUpdate::Building {
                number,
                url: build_url,
                log,
            });
        }

        let mut reason = value
            .get("why")
            .and_then(Value::as_str)
            .filter(|reason| !reason.trim().is_empty())
            .unwrap_or("等待 Jenkins 分配执行器")
            .to_string();
        if value
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            reason.push_str("（被上游任务阻塞）");
        }
        if value.get("stuck").and_then(Value::as_bool).unwrap_or(false) {
            reason.push_str("（队列可能卡住）");
        }
        return Ok(PollUpdate::Queued { reason });
    }

    let build_url = state.build_url.clone().expect("build_url is checked above");
    let build_endpoint = format!(
        "{}api/json?tree=number,building,result,url,timestamp,duration",
        build_url
    );
    let value = get_json(&agent, &build_endpoint, &auth)?;

    let number = value
        .get("number")
        .and_then(Value::as_u64)
        .or(state.build_number)
        .ok_or_else(|| ApiError::new("Jenkins 没有返回构建编号"))?;
    let building = value
        .get("building")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if building {
        let log = poll_log_best_effort(&agent, &auth, state);
        return Ok(PollUpdate::Building {
            number,
            url: build_url,
            log,
        });
    }

    let result = value
        .get("result")
        .and_then(Value::as_str)
        .filter(|result| !result.trim().is_empty())
        .ok_or_else(|| ApiError::new("Jenkins 构建已结束，但没有返回结果"))?
        .to_string();
    let url = value
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| build_url.clone());
    let url = origin_of(&build_url)
        .map(|origin| rewrite_origin(&url, &origin))
        .unwrap_or(url);
    let timestamp_ms = value.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
    let duration_ms = value.get("duration").and_then(Value::as_u64);

    let log = drain_log_remaining(&agent, &auth, state);
    Ok(PollUpdate::Finished {
        number,
        result,
        url,
        timestamp_ms,
        duration_ms,
        log,
    })
}

struct LogChunk {
    text: String,
    more_data: bool,
}

/// Fetch the next chunk of a build's console output via
/// `logText/progressiveText?start=<offset>`. Advances `state.log_offset`
/// from the `X-Text-Size` response header (raw log byte offset) and marks
/// the log done once Jenkins stops sending `X-More-Data: true`.
fn fetch_log_chunk(agent: &ureq::Agent, auth: &str, state: &mut PollState) -> ApiResult<LogChunk> {
    let build_url = state
        .build_url
        .clone()
        .ok_or_else(|| ApiError::new("还没有构建地址，无法读取日志"))?;
    let base = format!("{}/", build_url.trim_end_matches('/'));
    let endpoint = format!("{}logText/progressiveText?start={}", base, state.log_offset);

    let response = agent
        .get(&endpoint)
        .set("Authorization", auth)
        .set("Accept", "text/plain")
        .call()
        .map_err(log_error)?;
    let more_data = response
        .header("X-More-Data")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
    let text_size = response
        .header("X-Text-Size")
        .and_then(|value| value.trim().parse::<u64>().ok());

    let mut bytes = Vec::new();
    response
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|error| ApiError::new(format!("读取 Jenkins 日志失败：{error}")))?;

    state.log_offset = text_size
        .filter(|size| *size >= state.log_offset)
        .unwrap_or(state.log_offset + bytes.len() as u64);
    if !more_data {
        state.log_done = true;
    }
    Ok(LogChunk {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        more_data,
    })
}

/// One best-effort log fetch for a still-running build. A failed fetch
/// returns no text and leaves the offset untouched, so the next poll
/// retries the same chunk instead of failing the whole status poll.
fn poll_log_best_effort(agent: &ureq::Agent, auth: &str, state: &mut PollState) -> String {
    if state.log_done || state.build_url.is_none() {
        return String::new();
    }
    match fetch_log_chunk(agent, auth, state) {
        Ok(chunk) => chunk.text,
        Err(_) => String::new(),
    }
}

/// After a build ends, keep fetching until Jenkins reports no more data
/// so the tail of the log is not lost.
fn drain_log_remaining(agent: &ureq::Agent, auth: &str, state: &mut PollState) -> String {
    let mut text = String::new();
    for _ in 0..16 {
        if state.log_done {
            break;
        }
        match fetch_log_chunk(agent, auth, state) {
            Ok(chunk) => {
                let empty = chunk.text.is_empty();
                text.push_str(&chunk.text);
                if !chunk.more_data || empty {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    text
}

/// Fetch a finished build's complete console log from byte 0. Used to
/// show the last build's log after the app restarted.
pub fn fetch_complete_log(build_url: &str, username: &str, token: &str) -> ApiResult<String> {
    let agent = build_agent();
    let auth = auth_header(username, token);
    let mut state = PollState::for_build(build_url);
    let mut text = String::new();
    // A completed build normally arrives in one chunk; the iteration and
    // size caps only guard against a server that keeps claiming more
    // data without ever finishing.
    for _ in 0..512 {
        if state.log_done {
            break;
        }
        let chunk = fetch_log_chunk(&agent, &auth, &mut state)?;
        text.push_str(&chunk.text);
        if text.len() >= 16 * 1024 * 1024 {
            break;
        }
    }
    Ok(text)
}

fn log_error(error: ureq::Error) -> ApiError {
    match error {
        ureq::Error::Status(status, response) => {
            let context = error_context(response);
            let snippet = &context.snippet;
            let message = match status {
                401 => format!("Jenkins 认证失败（HTTP 401），请检查用户名和 API Token。{snippet}"),
                403 => status_forbidden(
                    "日志读取",
                    snippet,
                    context.authenticated_as.as_deref(),
                    context.required_permission.as_deref(),
                    "请检查用户名、API Token 和该用户的读取权限",
                ),
                404 => "Jenkins 找不到这次构建的日志，可能已被清理或构建地址不对。".to_string(),
                _ => format!("Jenkins 日志读取失败（HTTP {status}）。{snippet}"),
            };
            ApiError::new(message)
        }
        ureq::Error::Transport(transport) => {
            ApiError::new(format!("连接 Jenkins 失败：{transport}"))
        }
    }
}

fn build_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(30))
        .user_agent(concat!("Mocie/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn auth_header(username: &str, token: &str) -> String {
    format!(
        "Basic {}",
        BASE64.encode(format!("{}:{}", username.trim(), token.trim()))
    )
}

fn fetch_crumb(agent: &ureq::Agent, origin: &str, auth: &str) -> Option<(String, String)> {
    let endpoint = format!("{origin}/crumbIssuer/api/json");
    let response = agent
        .get(&endpoint)
        .set("Authorization", auth)
        .set("Accept", "application/json")
        .call()
        .ok()?;
    let value = response.into_json::<Value>().ok()?;
    let field = value.get("crumbRequestField")?.as_str()?.to_string();
    let crumb = value.get("crumb")?.as_str()?.to_string();
    if field.is_empty() || crumb.is_empty() {
        None
    } else {
        Some((field, crumb))
    }
}

fn get_json(agent: &ureq::Agent, endpoint: &str, auth: &str) -> ApiResult<Value> {
    let response = agent
        .get(endpoint)
        .set("Authorization", auth)
        .set("Accept", "application/json")
        .call()
        .map_err(request_error)?;
    response
        .into_json::<Value>()
        .map_err(|error| ApiError::new(format!("Jenkins 返回的数据无法解析：{error}")))
}

fn trigger_error(error: ureq::Error) -> ApiError {
    match error {
        ureq::Error::Status(status, response) => {
            let context = error_context(response);
            let snippet = &context.snippet;
            let message = match status {
                401 => "Jenkins 认证失败（HTTP 401），请检查用户名和 API Token。".to_string(),
                403 => status_forbidden(
                    "构建请求",
                    snippet,
                    context.authenticated_as.as_deref(),
                    context.required_permission.as_deref(),
                    "请确认该用户有构建权限、Token 有效且 CSRF 配置允许 API 调用",
                ),
                404 => "找不到这个 Jenkins Job（HTTP 404），请检查 Job 连接。".to_string(),
                500 => format!(
                    "Jenkins 在处理构建请求时出错（HTTP 500）。常见原因是参数值校验不过（如分支不存在，或格式与 Jenkins 参数列表不一致），也可能是 Jenkins 连不上 Git 仓库；请把详情里的 Logging ID 发给 Jenkins 管理员，在服务日志里按这个 ID 查具体原因。{snippet}"
                ),
                _ => format!("Jenkins 返回 HTTP {status}。{snippet}"),
            };
            ApiError::new(message)
        }
        ureq::Error::Transport(transport) => ApiError::new(format!(
            "连接 Jenkins 失败：{transport}。请检查网络、域名和证书。"
        )),
    }
}

fn request_error(error: ureq::Error) -> ApiError {
    match error {
        ureq::Error::Status(status, response) => {
            let context = error_context(response);
            let snippet = &context.snippet;
            let message = match status {
                401 => format!("Jenkins 认证失败（HTTP 401），请检查用户名和 API Token。{snippet}"),
                403 => status_forbidden(
                    "状态查询",
                    snippet,
                    context.authenticated_as.as_deref(),
                    context.required_permission.as_deref(),
                    "请检查用户名、API Token 和该用户的读取权限",
                ),
                404 => "Jenkins 找不到队列或构建信息，可能已被清理；请到 Jenkins 查看结果。"
                    .to_string(),
                _ => format!("Jenkins 状态查询失败（HTTP {status}）。{snippet}"),
            };
            ApiError::new(message)
        }
        ureq::Error::Transport(transport) => {
            ApiError::new(format!("连接 Jenkins 失败：{transport}"))
        }
    }
}

/// Actionable guidance for the two 403 bodies Jenkins commonly returns to
/// API clients, recognized from the (already length-capped) response
/// snippet. Returns None for any other forbidden reason.
fn forbidden_hint(
    snippet: &str,
    authenticated_as: Option<&str>,
    required_permission: Option<&str>,
) -> Option<String> {
    if authenticated_as == Some("anonymous") {
        return Some(
            "Jenkins 认为这个请求没有带有效凭证（以匿名身份到达）。请确认用户名和 API Token 填对了，并检查 Jenkins 地址是否会跳转到别的域名（跳转时 Authorization 头可能被去掉）"
                .to_string(),
        );
    }
    if required_permission == Some("hudson.model.Hudson.Read")
        || snippet.contains("Overall/Read")
        || snippet.contains("Hudson.Read")
    {
        return Some(
            "当前 Token 用户缺少 Overall/Read 权限。请管理员直接给该用户授予 Overall/Read（只授予「Authenticated Users」组时，API Token 调用可能拿不到该组权限），并确认它对这个 Job 有读取权限"
                .to_string(),
        );
    }
    if let Some(required) = required_permission
        && required.ends_with(".Read")
    {
        return Some(format!(
            "当前 Token 用户缺少 {required} 权限，请管理员给该用户授予这个权限（Overall/Read 不要只授予用户组）"
        ));
    }
    if snippet.contains("No valid crumb") {
        return Some(
            "Jenkins 要求请求携带有效的 CSRF crumb。请确认配置里填的是 API Token 而不是登录密码（API Token 调用在现代 Jenkins 上免 crumb）"
                .to_string(),
        );
    }
    None
}

fn status_forbidden(
    action: &str,
    snippet: &str,
    authenticated_as: Option<&str>,
    required_permission: Option<&str>,
    fallback: &str,
) -> String {
    let mut message = match forbidden_hint(snippet, authenticated_as, required_permission) {
        Some(hint) => format!("Jenkins 拒绝了{action}（HTTP 403）：{hint}"),
        None => format!("Jenkins 拒绝了{action}（HTTP 403），{fallback}"),
    };
    if let Some(identity) = authenticated_as {
        message.push_str(&format!("（Jenkins 认出的身份：{identity}）"));
    }
    if let Some(required) = required_permission {
        message.push_str(&format!("（要求的权限：{required}）"));
    }
    message.push_str(&format!("。{snippet}"));
    message
}

/// Jenkins' 403 pages carry the decisive detail in an HTML comment
/// (which permission was needed), so comment text is kept alongside the
/// visible text instead of being stripped with the tags.
fn html_comments(input: &str) -> String {
    let mut comments = String::new();
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        let after = &rest[start + 4..];
        let Some(end) = after.find("-->") else {
            break;
        };
        comments.push(' ');
        comments.push_str(&after[..end]);
        rest = &after[end + 3..];
    }
    comments
}

/// What Jenkins told us about a failed request: the body snippet plus the
/// identity/permission headers its error responses carry.
struct ErrorContext {
    snippet: String,
    authenticated_as: Option<String>,
    required_permission: Option<String>,
}

fn error_context(response: ureq::Response) -> ErrorContext {
    let authenticated_as = response
        .header("X-You-Are-Authenticated-As")
        .map(str::to_string);
    let required_permission = response.header("X-Required-Permission").map(str::to_string);
    let snippet = response_snippet(response);
    ErrorContext {
        snippet,
        authenticated_as,
        required_permission,
    }
}

fn response_snippet(response: ureq::Response) -> String {
    let body = response.into_string().unwrap_or_default();
    let text = format!("{} {}", strip_html(&body), html_comments(&body));
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let snippet: String = collapsed.chars().take(400).collect();
    if snippet.is_empty() {
        String::new()
    } else {
        format!("详情：{snippet}")
    }
}

fn strip_html(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut inside_tag = false;
    for character in input.chars() {
        match character {
            '<' => {
                inside_tag = true;
                output.push(' ');
            }
            '>' => {
                inside_tag = false;
                output.push(' ');
            }
            _ if !inside_tag => output.push(character),
            _ => {}
        }
    }
    output
}

fn origin_of(url: &str) -> Option<String> {
    Url::parse(url)
        .ok()
        .map(|parsed| parsed.origin().ascii_serialization())
}

/// Point a Jenkins-returned URL back at the origin the user configured.
///
/// Behind a reverse proxy, the queue `Location` and the `executable.url`
/// in API responses often carry Jenkins' internal scheme/host (its
/// configured root URL), which differs from the address the user
/// configured and successfully triggered the build through. Following
/// those links as-is can drop the Authorization header (cross-host
/// redirect) or land on a virtual host that treats the request as
/// anonymous, surfacing as a bare 403 "Authentication required" on
/// status polls while triggering worked. The configured origin is the
/// one that demonstrably works, so keep only the returned path.
fn rewrite_origin(url: &str, origin: &str) -> String {
    let (Ok(mut parsed), Ok(origin_parsed)) = (Url::parse(url), Url::parse(origin)) else {
        return url.to_string();
    };
    let Some(host) = origin_parsed.host_str() else {
        return url.to_string();
    };
    if parsed.set_scheme(origin_parsed.scheme()).is_err() || parsed.set_host(Some(host)).is_err() {
        return url.to_string();
    }
    let _ = parsed.set_port(origin_parsed.port());
    parsed.to_string()
}

fn resolve_location(origin: &str, job_url: &str, location: &str) -> String {
    if location.starts_with("http://") || location.starts_with("https://") {
        location.to_string()
    } else if location.starts_with('/') {
        format!("{}{}", origin.trim_end_matches('/'), location)
    } else {
        format!(
            "{}/{}",
            job_url.trim_end_matches('/'),
            location.trim_start_matches('/')
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    #[test]
    fn normalizes_view_build_and_bare_urls() {
        let parsed =
            parse_job_url("https://jenkins.example.com/view/team%20one/job/my-app/").unwrap();
        assert_eq!(
            parsed.url,
            "https://jenkins.example.com/view/team%20one/job/my-app"
        );
        assert_eq!(parsed.name, "my-app");
        assert_eq!(parsed.path, "/view/team%20one/job/my-app");
        assert_eq!(parsed.origin, "https://jenkins.example.com");

        let parsed =
            parse_job_url("https://jenkins.example.com/view/team/job/web/build?delay=0").unwrap();
        assert_eq!(parsed.url, "https://jenkins.example.com/view/team/job/web");

        let parsed = parse_job_url("jenkins.example.com/job/folder/job/api").unwrap();
        assert_eq!(parsed.url, "https://jenkins.example.com/job/folder/job/api");
        assert_eq!(parsed.name, "api");

        let parsed = parse_job_url("http://localhost:8080/job/demo/#/configure").unwrap();
        assert_eq!(parsed.url, "http://localhost:8080/job/demo");
    }

    #[test]
    fn parses_project_jobs_against_a_user_domain() {
        let domain = "https://jenkins.example.com";
        let full = parse_project_job(
            "https://jenkins.example.com/view/team/job/web/build?delay=0",
            domain,
        )
        .unwrap();
        assert_eq!(full.path, "/view/team/job/web");
        assert_eq!(full.name, "web");

        let path = parse_project_job("/job/api", domain).unwrap();
        assert_eq!(path.path, "/job/api");
        assert_eq!(path.name, "api");

        let bare = parse_project_job("worker", domain).unwrap();
        assert_eq!(bare.path, "/job/worker");

        assert!(parse_project_job("https://other.example.com/job/web", domain).is_err());
        assert!(parse_project_job("/job/web", "").is_err());
    }

    #[test]
    fn normalizes_jenkins_domains() {
        assert_eq!(
            normalize_domain("jenkins.example.com").unwrap(),
            "https://jenkins.example.com"
        );
        assert_eq!(
            normalize_domain("http://localhost:8080/").unwrap(),
            "http://localhost:8080"
        );
        assert!(normalize_domain("https://jenkins.example.com/jenkins").is_err());
        assert!(normalize_domain("").is_err());
    }

    #[test]
    fn rejects_invalid_urls() {
        assert!(parse_job_url("").is_err());
        assert!(parse_job_url("https://jenkins.example.com/view/team").is_err());
        assert!(parse_job_url("https://jenkins.example.com/job").is_err());
        assert!(parse_job_url("ftp://jenkins.example.com/job/demo").is_err());
    }

    #[test]
    fn fetches_git_branch_and_choice_parameters() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let job_url = format!("{base}/view/team/job/demo");
        let body = r#"{
            "property": [
                {"_class": "jenkins.model.BuildDiscarderProperty"},
                {
                    "_class": "hudson.model.ParametersDefinitionProperty",
                    "parameterDefinitions": [
                        {
                            "_class": "net.uaznia.lukanus.hudson.plugins.gitparameter.GitParameterDefinition",
                            "name": "repo_git_tag",
                            "type": "GitParameterDefinition",
                            "defaultParameterValue": {"value": "origin/master"},
                            "allValueItems": {"values": [
                                {"name": "origin/master", "value": "origin/master"},
                                {"name": "origin/dev", "value": "origin/dev"}
                            ]}
                        },
                        {
                            "_class": "hudson.model.ChoiceParameterDefinition",
                            "name": "target_env",
                            "type": "ChoiceParameterDefinition",
                            "defaultParameterValue": {"value": "dev1"},
                            "choices": ["dev1", "dev2"]
                        }
                    ]
                }
            ]
        }"#;
        let server = MockServer::spawn(listener, vec![MockResponse::json(200, body)]);

        let parameters = fetch_job_parameters(&job_url, "alice", "token-123").unwrap();

        assert_eq!(parameters.branch_parameter.as_deref(), Some("repo_git_tag"));
        assert_eq!(parameters.parameters.len(), 2);
        assert!(parameters.parameters[0].is_git);
        assert_eq!(
            parameters.parameters[0].choices,
            vec!["origin/master", "origin/dev"]
        );
        assert_eq!(parameters.parameters[0].default_value, "origin/master");
        assert_eq!(parameters.parameters[1].choices, vec!["dev1", "dev2"]);
        assert_eq!(parameters.parameters[1].default_value, "dev1");

        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].path.starts_with("/view/team/job/demo/api/json"));
    }

    #[test]
    fn triggers_queues_and_finishes_against_mock_jenkins() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let job_url = format!("{base}/view/team/job/demo");
        let build_url = format!("{base}/view/team/job/demo/7/");

        let crumb_body = r#"{"crumbRequestField":"Jenkins-Crumb","crumb":"abc123"}"#;
        let queue_body = format!(
            r#"{{"executable":{{"number":7,"url":"{build_url}"}},"why":null,"cancelled":false}}"#
        );
        let build_body = format!(
            r#"{{"number":7,"building":false,"result":"SUCCESS","url":"{build_url}","timestamp":1700000000000,"duration":45000}}"#
        );

        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::json(200, crumb_body),
                MockResponse::empty(201).header("Location", format!("{base}/queue/item/42/")),
                MockResponse::json(200, queue_body),
                MockResponse::text(200, "line1\n")
                    .header("X-Text-Size", "6")
                    .header("X-More-Data", "true"),
                MockResponse::json(200, build_body),
                MockResponse::text(200, "line2\n").header("X-Text-Size", "12"),
            ],
        );

        let queue_url = trigger(
            &job_url,
            &[("RELEASE_ENV", "sandbox")],
            "alice",
            "token-123",
        )
        .unwrap();
        assert_eq!(queue_url, format!("{base}/queue/item/42/"));

        let mut state = PollState::new(queue_url);
        let first = poll_once(&mut state, "alice", "token-123").unwrap();
        assert_eq!(
            first,
            PollUpdate::Building {
                number: 7,
                url: build_url.clone(),
                log: "line1\n".to_string(),
            }
        );

        let finished = poll_once(&mut state, "alice", "token-123").unwrap();
        match finished {
            PollUpdate::Finished {
                number,
                result,
                url,
                timestamp_ms,
                duration_ms,
                log,
            } => {
                assert_eq!(number, 7);
                assert_eq!(result, "SUCCESS");
                assert_eq!(url, build_url);
                assert_eq!(timestamp_ms, 1_700_000_000_000);
                assert_eq!(duration_ms, Some(45_000));
                assert_eq!(log, "line2\n");
            }
            other => panic!("expected finished, got {other:?}"),
        }

        let requests = server.finish();
        assert_eq!(requests.len(), 6);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/crumbIssuer/api/json");

        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].path, "/view/team/job/demo/buildWithParameters");
        let expected_auth = format!("Basic {}", BASE64.encode("alice:token-123"));
        assert_eq!(
            requests[1].headers.get("authorization"),
            Some(&expected_auth)
        );
        assert_eq!(
            requests[1].headers.get("jenkins-crumb").map(String::as_str),
            Some("abc123")
        );
        assert_eq!(requests[1].body, "RELEASE_ENV=sandbox");

        assert_eq!(
            requests[2].path,
            "/queue/item/42/api/json?tree=executable%5Bnumber,url%5D,why,cancelled,blocked,stuck"
        );
        assert_eq!(
            requests[3].path,
            "/view/team/job/demo/7/logText/progressiveText?start=0"
        );
        assert_eq!(
            requests[3].headers.get("authorization"),
            Some(&expected_auth)
        );
        assert_eq!(
            requests[4].path,
            "/view/team/job/demo/7/api/json?tree=number,building,result,url,timestamp,duration"
        );
        assert_eq!(
            requests[5].path,
            "/view/team/job/demo/7/logText/progressiveText?start=6"
        );
    }

    #[test]
    fn fetches_complete_log_in_progressive_chunks() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let build_url = format!("{base}/job/demo/9/");

        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::text(200, "aaaa")
                    .header("X-Text-Size", "4")
                    .header("X-More-Data", "true"),
                MockResponse::text(200, "bbbb").header("X-Text-Size", "8"),
            ],
        );

        let log = fetch_complete_log(&build_url, "alice", "token-123").unwrap();
        assert_eq!(log, "aaaabbbb");

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].path,
            "/job/demo/9/logText/progressiveText?start=0"
        );
        assert_eq!(
            requests[1].path,
            "/job/demo/9/logText/progressiveText?start=4"
        );
    }

    #[test]
    fn log_fetch_failure_does_not_fail_build_poll() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let build_url = format!("{base}/job/demo/3/");
        let queue_body = format!(
            r#"{{"executable":{{"number":3,"url":"{build_url}"}},"why":null,"cancelled":false}}"#
        );

        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::json(200, queue_body),
                MockResponse::empty(500),
            ],
        );

        let mut state = PollState::new(format!("{base}/queue/item/1/"));
        let update = poll_once(&mut state, "alice", "token-123").unwrap();
        assert_eq!(
            update,
            PollUpdate::Building {
                number: 3,
                url: build_url,
                log: String::new(),
            }
        );

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].path,
            "/job/demo/3/logText/progressiveText?start=0"
        );
    }

    #[test]
    fn forbidden_hint_recognizes_jenkins_error_bodies() {
        let overall = forbidden_hint(
            "详情：alice is missing the Overall/Read permission",
            None,
            None,
        )
        .expect("overall/read hint");
        assert!(overall.contains("Overall/Read"));

        let crumb = forbidden_hint("No valid crumb was included in the request", None, None)
            .expect("crumb hint");
        assert!(crumb.contains("crumb"));

        assert_eq!(
            forbidden_hint("some other forbidden page", None, None),
            None
        );
        assert_eq!(forbidden_hint("", None, None), None);
    }

    #[test]
    fn forbidden_hint_reads_identity_and_required_permission_headers() {
        // Authenticated but not authorized: Jenkins names the missing
        // permission in a header even when the visible body only says
        // "Authentication required".
        let overall = forbidden_hint(
            "详情：Authentication required",
            Some("alice"),
            Some("hudson.model.Hudson.Read"),
        )
        .expect("header-derived overall/read hint");
        assert!(overall.contains("Overall/Read"));

        // Credentials never arrived.
        let anonymous = forbidden_hint(
            "详情：Authentication required",
            Some("anonymous"),
            Some("hudson.model.Hudson.Read"),
        )
        .expect("anonymous hint");
        assert!(anonymous.contains("匿名"));

        let item_read =
            forbidden_hint("", Some("alice"), Some("hudson.model.Item.Read")).expect("item hint");
        assert!(item_read.contains("hudson.model.Item.Read"));
    }

    #[test]
    fn html_comments_keep_the_permission_jenkins_only_writes_in_a_comment() {
        let body = "<html><title>Authentication required</title>\
            <!-- Permission you need to have (but didn't): hudson.model.Hudson.Read --></html>";
        let comments = html_comments(body);
        assert!(comments.contains("Hudson.Read"), "{comments}");
        assert!(forbidden_hint(&comments, None, None).is_some());
    }

    #[test]
    fn status_poll_403_names_missing_permission_from_response_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());

        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::empty(403)
                    .header("X-You-Are-Authenticated-As", "alice")
                    .header("X-Required-Permission", "hudson.model.Hudson.Read"),
            ],
        );

        let mut state = PollState::new(format!("{base}/queue/item/1/"));
        let error = poll_once(&mut state, "alice", "token-123").unwrap_err();
        let message = error.to_string();
        assert!(message.contains("Overall/Read"), "{message}");
        assert!(message.contains("alice"), "{message}");

        server.finish();
    }

    #[test]
    fn rewrite_origin_replaces_scheme_host_and_port() {
        assert_eq!(
            rewrite_origin(
                "http://10.0.0.5:8080/queue/item/42/",
                "https://ci.example.com"
            ),
            "https://ci.example.com/queue/item/42/"
        );
        assert_eq!(
            rewrite_origin(
                "https://ci.example.com:8443/job/x/7/",
                "https://ci.example.com"
            ),
            "https://ci.example.com/job/x/7/"
        );
        assert_eq!(
            rewrite_origin("http://10.0.0.5/job/x/", "https://ci.example.com:8443"),
            "https://ci.example.com:8443/job/x/"
        );
        assert_eq!(
            rewrite_origin("https://ci.example.com/job/x/", "https://ci.example.com"),
            "https://ci.example.com/job/x/"
        );
        assert_eq!(
            rewrite_origin("not a url", "https://ci.example.com"),
            "not a url"
        );
    }

    #[test]
    fn trigger_rewrites_internal_queue_location_to_configured_origin() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let job_url = format!("{base}/view/team/job/demo");

        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::json(
                    200,
                    r#"{"crumbRequestField":"Jenkins-Crumb","crumb":"abc123"}"#,
                ),
                MockResponse::empty(201).header("Location", "http://10.9.9.9:8080/queue/item/5/"),
            ],
        );

        let queue_url = trigger(&job_url, &[], "alice", "token-123").unwrap();
        assert_eq!(queue_url, format!("{base}/queue/item/5/"));

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn poll_rewrites_executable_url_to_queue_origin() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let queue_body = r#"{"executable":{"number":7,"url":"http://10.9.9.9:8080/job/demo/7/"},"why":null,"cancelled":false}"#;

        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::json(200, queue_body),
                MockResponse::text(200, "hi\n").header("X-Text-Size", "3"),
            ],
        );

        let mut state = PollState::new(format!("{base}/queue/item/3/"));
        let update = poll_once(&mut state, "alice", "token-123").unwrap();
        assert_eq!(
            update,
            PollUpdate::Building {
                number: 7,
                url: format!("{base}/job/demo/7/"),
                log: "hi\n".to_string(),
            }
        );

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].path,
            "/job/demo/7/logText/progressiveText?start=0"
        );
    }

    #[test]
    fn choice_values_accept_every_plugin_shape() {
        let wrapped = serde_json::json!({
            "values": [
                {"name": "shown-a", "value": "origin/a"},
                {"name": "origin/b"},
                "origin/c",
                42
            ],
            "errors": []
        });
        assert_eq!(
            choice_values_from(&wrapped),
            vec!["origin/a", "origin/b", "origin/c"]
        );

        let bare_array = serde_json::json!([{"value": "x"}, "y"]);
        assert_eq!(choice_values_from(&bare_array), vec!["x", "y"]);

        let data_wrapped = serde_json::json!({"data": [{"name": "n1", "value": "v1"}]});
        assert_eq!(choice_values_from(&data_wrapped), vec!["v1"]);

        assert!(choice_values_from(&serde_json::json!(null)).is_empty());
        assert!(choice_values_from(&serde_json::json!({"values": []})).is_empty());
    }

    #[test]
    fn fetches_git_choices_via_fill_endpoint_when_plugin_exports_none() {
        // Git Parameter < 0.9.19 (as on old Jenkins versions) exports no
        // allValueItems; the descriptor fill endpoint is the only source.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let job_url = format!("{base}/view/team/job/demo");
        let body = r#"{
            "property": [{
                "_class": "hudson.model.ParametersDefinitionProperty",
                "parameterDefinitions": [
                    {
                        "_class": "net.uaznia.lukanus.hudson.plugins.gitparameter.GitParameterDefinition",
                        "name": "branch",
                        "type": "PT_BRANCH",
                        "defaultParameterValue": {"value": "origin/main"}
                    },
                    {
                        "_class": "hudson.model.ChoiceParameterDefinition",
                        "name": "target_env",
                        "type": "ChoiceParameterDefinition",
                        "defaultParameterValue": {"value": "prod"},
                        "choices": ["prod", "staging"]
                    }
                ]
            }]
        }"#;
        let fill_body = r#"{
            "values": [
                {"name": "origin/dev", "value": "origin/dev"},
                {"name": "origin/main", "value": "origin/main"}
            ],
            "errors": []
        }"#;
        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::json(200, body),
                MockResponse::json(200, fill_body),
            ],
        );

        let parameters = fetch_job_parameters(&job_url, "alice", "token-123").unwrap();

        assert_eq!(parameters.branch_parameter.as_deref(), Some("branch"));
        assert_eq!(parameters.parameters.len(), 2);
        assert!(parameters.parameters[0].is_git);
        assert_eq!(
            parameters.parameters[0].choices,
            vec!["origin/dev", "origin/main"]
        );
        assert_eq!(parameters.parameters[1].choices, vec!["prod", "staging"]);

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].path.starts_with("/view/team/job/demo/api/json"));
        assert_eq!(
            requests[1].path,
            "/view/team/job/demo/descriptor/net.uaznia.lukanus.hudson.plugins.gitparameter.GitParameterDefinition/fillValueItems?param=branch"
        );
    }

    #[test]
    fn git_choices_stay_empty_when_fill_endpoint_reports_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let job_url = format!("{base}/job/demo");
        let body = r#"{
            "property": [{
                "_class": "hudson.model.ParametersDefinitionProperty",
                "parameterDefinitions": [{
                    "_class": "net.uaznia.lukanus.hudson.plugins.gitparameter.GitParameterDefinition",
                    "name": "branch",
                    "type": "PT_BRANCH",
                    "defaultParameterValue": {"value": "origin/main"}
                }]
            }]
        }"#;
        let fill_body = r#"{
            "values": [{"name": "origin/main", "value": "origin/main"}],
            "errors": ["No Git repository configured"]
        }"#;
        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::json(200, body),
                MockResponse::json(200, fill_body),
            ],
        );

        let parameters = fetch_job_parameters(&job_url, "alice", "token-123").unwrap();
        assert!(parameters.parameters[0].choices.is_empty());

        server.finish();
    }

    fn fetched_param(
        name: &str,
        default_value: &str,
        choices: &[&str],
        is_git: bool,
    ) -> FetchedJobParameter {
        FetchedJobParameter {
            name: name.to_string(),
            parameter_type: if is_git {
                "GitParameterDefinition".to_string()
            } else {
                "ChoiceParameterDefinition".to_string()
            },
            default_value: default_value.to_string(),
            choices: choices.iter().map(|choice| choice.to_string()).collect(),
            is_git,
        }
    }

    #[test]
    fn resolve_publish_parameters_merges_saved_over_fresh_definitions() {
        let fetched = JobParameters {
            branch_parameter: Some("branch".to_string()),
            parameters: vec![
                fetched_param("branch", "origin/dev", &["origin/dev", "origin/main"], true),
                fetched_param("target_env", "prod", &["prod", "staging"], false),
                fetched_param("note", "", &[], false),
            ],
        };
        let saved = vec![
            ("branch".to_string(), "origin/main".to_string()),
            ("target_env".to_string(), "staging".to_string()),
            ("removed_param".to_string(), "x".to_string()),
        ];

        let resolved =
            resolve_publish_parameters(&saved, "branch", "origin/main", &fetched).unwrap();
        assert_eq!(
            resolved,
            vec![
                ("branch".to_string(), "origin/main".to_string()),
                ("target_env".to_string(), "staging".to_string()),
            ]
        );
    }

    #[test]
    fn resolve_publish_parameters_rejects_values_no_longer_offered() {
        let fetched = JobParameters {
            branch_parameter: Some("branch".to_string()),
            parameters: vec![fetched_param(
                "branch",
                "origin/dev",
                &["origin/dev", "origin/main"],
                true,
            )],
        };
        let saved = vec![("branch".to_string(), "origin/gone".to_string())];

        let error =
            resolve_publish_parameters(&saved, "branch", "origin/gone", &fetched).unwrap_err();
        assert!(error.contains("branch"), "{error}");
        assert!(error.contains("origin/gone"), "{error}");
    }

    #[test]
    fn resolve_publish_parameters_defaults_and_release_env_fallback() {
        let fetched = JobParameters {
            branch_parameter: Some("branch".to_string()),
            parameters: vec![
                fetched_param("branch", "", &["origin/dev", "origin/main"], true),
                fetched_param("target_env", "prod", &["prod", "staging"], false),
            ],
        };

        // Nothing saved: branch falls back to first choice, default applies.
        let resolved = resolve_publish_parameters(&[], "branch", "", &fetched).unwrap();
        assert_eq!(
            resolved,
            vec![
                ("branch".to_string(), "origin/dev".to_string()),
                ("target_env".to_string(), "prod".to_string()),
            ]
        );

        // Job without any parameters at all: RELEASE_ENV fallback.
        let fetched = JobParameters {
            branch_parameter: None,
            parameters: Vec::new(),
        };
        let resolved =
            resolve_publish_parameters(&[], "RELEASE_ENV", "origin/main", &fetched).unwrap();
        assert_eq!(
            resolved,
            vec![("RELEASE_ENV".to_string(), "origin/main".to_string())]
        );
    }

    #[test]
    fn trigger_without_parameters_uses_build_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let job_url = format!("{base}/view/team/job/demo");

        let server = MockServer::spawn(
            listener,
            vec![
                MockResponse::json(
                    200,
                    r#"{"crumbRequestField":"Jenkins-Crumb","crumb":"abc123"}"#,
                ),
                MockResponse::empty(201).header("Location", format!("{base}/queue/item/9/")),
            ],
        );

        let queue_url = trigger(&job_url, &[], "alice", "token-123").unwrap();
        assert_eq!(queue_url, format!("{base}/queue/item/9/"));

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].path, "/view/team/job/demo/build");
        assert_eq!(requests[1].body, "");
    }

    struct MockServer {
        requests: Arc<Mutex<Vec<MockRequest>>>,
        handle: Option<JoinHandle<()>>,
    }

    impl MockServer {
        fn spawn(listener: TcpListener, responses: Vec<MockResponse>) -> Self {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = requests.clone();
            let handle = std::thread::spawn(move || {
                for response in responses {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    let request = read_request(&mut stream);
                    recorded.lock().unwrap().push(request);
                    let _ = write_response(&mut stream, response);
                }
            });
            Self {
                requests,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<MockRequest> {
            if let Some(handle) = self.handle.take() {
                handle.join().unwrap();
            }
            Arc::try_unwrap(self.requests)
                .expect("server thread released requests")
                .into_inner()
                .unwrap()
        }
    }

    #[derive(Debug, Clone)]
    struct MockRequest {
        method: String,
        path: String,
        headers: HashMap<String, String>,
        body: String,
    }

    struct MockResponse {
        status: u16,
        reason: &'static str,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl MockResponse {
        fn empty(status: u16) -> Self {
            Self {
                status,
                reason: "Created",
                headers: Vec::new(),
                body: Vec::new(),
            }
        }

        fn json(status: u16, body: impl Into<String>) -> Self {
            Self {
                status,
                reason: "OK",
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: body.into().into_bytes(),
            }
        }

        fn text(status: u16, body: impl Into<String>) -> Self {
            Self {
                status,
                reason: "OK",
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: body.into().into_bytes(),
            }
        }

        fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
            self.headers.push((name.into(), value.into()));
            self
        }
    }

    fn read_request(stream: &mut TcpStream) -> MockRequest {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request_line = String::new();
        reader.read_line(&mut request_line).unwrap();
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let path = parts.next().unwrap_or_default().to_string();

        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }

        let content_length = headers
            .get("content-length")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).unwrap();

        MockRequest {
            method,
            path,
            headers,
            body: String::from_utf8_lossy(&body).to_string(),
        }
    }

    fn write_response(stream: &mut TcpStream, response: MockResponse) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
            response.status,
            response.reason,
            response.body.len()
        );
        for (name, value) in response.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        stream.write_all(&response.body)?;
        stream.flush()
    }
}
