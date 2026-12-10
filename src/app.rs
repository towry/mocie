use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::base::SelectableText;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, Theme,
    TitleBar, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    form::{Field, Form},
    h_flex,
    input::{Input, InputContentType, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    spinner::Spinner,
    tag::Tag,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, Anchor, Animation, AnimationElement, AnimationExt as _, AppContext as _, Background,
    ClipboardItem, Context, Div, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Rems, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, SystemNotification, Task, Window, div,
    linear_color_stop, linear_gradient, pulsating_between, px, rgb, white,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;

use crate::jenkins::{self, PollState, PollUpdate};
use crate::model::{
    Config, DEFAULT_BRANCH, JenkinsUser, LastBuild, Project, Project as ProjectModel,
    ProjectParameter, USER_COLORS, format_duration, now_ms, relative_time, result_label,
};
use crate::store;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Action)]
#[action(namespace = mocie, no_json)]
pub struct ShowAboutAction;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Action)]
#[action(namespace = mocie, no_json)]
pub struct QuitAppAction;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Screen {
    Projects,
    ProjectForm,
    Settings,
    UserForm,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Action)]
#[action(namespace = mocie, no_json)]
struct EditProjectAction(SharedString);

#[derive(Clone, PartialEq, Eq, Deserialize, Action)]
#[action(namespace = mocie, no_json)]
struct DeleteProjectAction(SharedString);

#[derive(Clone, PartialEq, Eq, Deserialize, Action)]
#[action(namespace = mocie, no_json)]
struct SelectParameterAction {
    name: SharedString,
    value: SharedString,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Action)]
#[action(namespace = mocie, no_json)]
struct SelectProjectParameterAction {
    project_id: SharedString,
    name: SharedString,
    value: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeKind {
    Info,
    Success,
    Error,
}

#[derive(Clone, Debug)]
struct Notice {
    kind: NoticeKind,
    text: SharedString,
}

impl Notice {
    fn info(text: impl Into<SharedString>) -> Self {
        Self {
            kind: NoticeKind::Info,
            text: text.into(),
        }
    }

    fn success(text: impl Into<SharedString>) -> Self {
        Self {
            kind: NoticeKind::Success,
            text: text.into(),
        }
    }

    fn error(text: impl Into<SharedString>) -> Self {
        Self {
            kind: NoticeKind::Error,
            text: text.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublishPhase {
    Triggering,
    Queued,
    Building,
    Success,
    Failure,
}

#[derive(Clone, Debug)]
struct PublishState {
    phase: PublishPhase,
    message: SharedString,
    build_number: Option<u64>,
    build_url: Option<String>,
    started_at: Instant,
    /// Console output accumulated from progressive log chunks, capped to
    /// the most recent chunk by [`append_log_text`].
    log: String,
}

struct FinishedBuild {
    number: u64,
    result: String,
    url: String,
    timestamp_ms: i64,
    duration_ms: Option<u64>,
    /// Console output drained after the build ended.
    log: String,
}

/// Upper bound for the in-memory console log shown in the publish panel;
/// older output is dropped from the front (the full log stays in Jenkins).
const POLL_INTERVAL: Duration = Duration::from_secs(10);
const MAX_POLL_DURATION: Duration = Duration::from_secs(30 * 60);

const MAX_LOG_BYTES: usize = 512 * 1024;

fn append_log_text(existing: &str, chunk: &str) -> String {
    let mut text = String::with_capacity(existing.len() + chunk.len());
    text.push_str(existing);
    text.push_str(chunk);
    if text.len() > MAX_LOG_BYTES {
        let mut cut = text.len() - MAX_LOG_BYTES;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        // Start at a line boundary when one is nearby so the view does
        // not open mid-line.
        if let Some(newline) = text[cut..].find('\n') {
            cut += newline + 1;
        }
        text.drain(..cut);
    }
    text
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DraftParameterKind {
    Text,
    Password,
    Choice,
}

#[derive(Clone)]
struct DraftParameter {
    name: String,
    kind: DraftParameterKind,
    value: String,
    choices: Vec<String>,
    is_branch: bool,
    input: Option<Entity<InputState>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParameterState {
    Idle,
    Loading,
    Ready,
    Error(SharedString),
}

pub struct MocieApp {
    config: Config,
    config_path: PathBuf,
    screen: Screen,
    active_user_id: Option<String>,
    selected_project_id: Option<String>,
    editing_project: Option<String>,
    selected_user_id: Option<String>,
    editing_user: Option<String>,
    notice: Option<Notice>,
    form_error: Option<SharedString>,
    user_form_error: Option<SharedString>,
    import_error: Option<SharedString>,
    param_edit_target: Option<(String, String)>,
    param_edit_error: Option<SharedString>,

    user_username_input: Entity<InputState>,
    user_nickname_input: Entity<InputState>,
    user_domain_input: Entity<InputState>,
    user_token_input: Entity<InputState>,
    job_url_input: Entity<InputState>,
    project_name_input: Entity<InputState>,
    branch_input: Entity<InputState>,
    import_input: Entity<TextareaState>,
    param_edit_input: Entity<InputState>,
    project_search_input: Entity<InputState>,
    user_color: String,

    auto_project_name: bool,
    no_parameters: bool,
    draft_parameters: Vec<DraftParameter>,
    draft_branch_parameter: Option<String>,
    parameter_state: ParameterState,
    parameter_task: Option<Task<()>>,
    publish_states: HashMap<String, PublishState>,
    publish_tasks: HashMap<String, Task<()>>,
    log_scroll_handle: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl MocieApp {
    pub fn new(
        mut config: Config,
        config_path: PathBuf,
        warning: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        config.normalize();
        let active_user_id = config
            .active_user_id
            .clone()
            .filter(|id| config.user(id).is_some())
            .or_else(|| config.users.first().map(|user| user.id.clone()));
        let selected_project_id = active_user_id.as_deref().and_then(|user_id| {
            config
                .sorted_projects_for_user(user_id)
                .first()
                .map(|project| project.id.clone())
        });
        let user_color = config.next_user_color();

        let user_username_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Jenkins 用户名"));
        let user_nickname_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("昵称（可选，列表显示用）"));
        let user_domain_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://jenkins.example.com"));
        let user_token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴 API Token")
                .masked(true)
        });
        let job_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴完整 Job 地址，或 /view/.../job/...、项目名")
        });
        let project_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("默认取 Job 名称"));
        let branch_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(DEFAULT_BRANCH)
                .default_value(DEFAULT_BRANCH)
        });
        let import_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(10)
                .placeholder("粘贴同事导出的配置 JSON（Token 为空）")
        });
        let param_edit_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入新的参数值"));
        let project_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("筛选项目（支持模糊搜索）"));

        let mut subscriptions = Vec::new();

        subscriptions.push(cx.subscribe_in(
            &job_url_input,
            window,
            |this, input, event, window, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                if this.auto_project_name {
                    let value = input.read(cx).value().to_string();
                    let domain = this
                        .selected_user_id
                        .as_deref()
                        .and_then(|id| this.config.user(id))
                        .map(|user| user.domain.clone())
                        .unwrap_or_default();
                    if !domain.is_empty()
                        && let Ok(parsed) = jenkins::parse_project_job(&value, &domain)
                    {
                        this.project_name_input.update(cx, |state, cx| {
                            state.set_value(parsed.name, window, cx);
                        });
                    }
                }
                this.draft_parameters.clear();
                this.draft_branch_parameter = None;
                this.parameter_state = ParameterState::Idle;
                this.parameter_task = None;
                cx.notify();
            },
        ));

        subscriptions.push(cx.subscribe_in(
            &project_name_input,
            window,
            |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.auto_project_name = false;
                    cx.notify();
                }
            },
        ));

        subscriptions.push(
            cx.subscribe_in(&user_username_input, window, |_, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );
        subscriptions.push(
            cx.subscribe_in(&user_domain_input, window, |_, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );
        subscriptions.push(
            cx.subscribe_in(&project_search_input, window, |_, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );

        Self {
            config,
            config_path,
            screen: Screen::Projects,
            active_user_id,
            selected_project_id,
            editing_project: None,
            selected_user_id: None,
            editing_user: None,
            notice: warning.map(Notice::error),
            form_error: None,
            user_form_error: None,
            import_error: None,
            param_edit_target: None,
            param_edit_error: None,
            user_username_input,
            user_nickname_input,
            user_domain_input,
            user_token_input,
            job_url_input,
            project_name_input,
            branch_input,
            import_input,
            param_edit_input,
            project_search_input,
            user_color,
            auto_project_name: true,
            no_parameters: false,
            draft_parameters: Vec::new(),
            draft_branch_parameter: None,
            parameter_state: ParameterState::Idle,
            parameter_task: None,
            publish_states: HashMap::new(),
            publish_tasks: HashMap::new(),
            log_scroll_handle: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    fn set_active_user(&mut self, user_id: Option<String>) {
        self.active_user_id = user_id.clone();
        self.config.active_user_id = user_id;
    }

    fn start_add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_project = None;
        self.selected_user_id = self
            .active_user_id
            .clone()
            .or_else(|| self.config.users.first().map(|user| user.id.clone()));
        self.auto_project_name = true;
        self.no_parameters = false;
        self.form_error = None;
        self.draft_parameters.clear();
        self.draft_branch_parameter = None;
        self.parameter_state = ParameterState::Idle;
        self.parameter_task = None;
        self.set_input(&self.job_url_input.clone(), "", window, cx);
        self.set_input(&self.project_name_input.clone(), "", window, cx);
        self.set_input(&self.branch_input.clone(), DEFAULT_BRANCH, window, cx);
        self.screen = Screen::ProjectForm;
        self.notice = None;
        cx.notify();
    }

    fn start_edit_project(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.config.project(&id).cloned() else {
            return;
        };
        self.editing_project = Some(id);
        self.selected_user_id = Some(project.user_id);
        self.no_parameters = project.no_parameters;
        self.auto_project_name = false;
        self.form_error = None;
        self.draft_parameters.clear();
        self.draft_branch_parameter = None;
        self.parameter_task = None;
        if project.parameters.is_empty() {
            self.parameter_state = ParameterState::Idle;
        } else {
            let mut drafts = Vec::new();
            for parameter in &project.parameters {
                let kind = if parameter.choices.is_empty() {
                    DraftParameterKind::Text
                } else {
                    DraftParameterKind::Choice
                };
                let input = match kind {
                    DraftParameterKind::Choice => None,
                    DraftParameterKind::Text | DraftParameterKind::Password => Some(cx.new(|cx| {
                        InputState::new(window, cx).default_value(parameter.value.clone())
                    })),
                };
                drafts.push(DraftParameter {
                    name: parameter.name.clone(),
                    kind,
                    value: parameter.value.clone(),
                    choices: parameter.choices.clone(),
                    is_branch: parameter.name == project.branch_parameter,
                    input,
                });
            }
            self.draft_parameters = drafts;
            self.draft_branch_parameter = Some(project.branch_parameter);
            self.parameter_state = ParameterState::Ready;
        }
        self.set_input(&self.job_url_input.clone(), project.job_path, window, cx);
        self.set_input(&self.project_name_input.clone(), project.name, window, cx);
        self.set_input(&self.branch_input.clone(), project.branch, window, cx);
        self.screen = Screen::ProjectForm;
        self.notice = None;
        cx.notify();
    }

    fn start_add_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_user = None;
        self.user_form_error = None;
        self.user_color = self.config.next_user_color();
        self.set_input(&self.user_username_input.clone(), "", window, cx);
        self.set_input(&self.user_nickname_input.clone(), "", window, cx);
        self.set_input(&self.user_domain_input.clone(), "", window, cx);
        self.set_input(&self.user_token_input.clone(), "", window, cx);
        self.screen = Screen::UserForm;
        self.notice = None;
        cx.notify();
    }

    fn start_edit_user(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(user) = self.config.user(&id).cloned() else {
            return;
        };
        self.editing_user = Some(id);
        self.user_form_error = None;
        self.user_color = user.color;
        self.set_input(&self.user_username_input.clone(), user.username, window, cx);
        self.set_input(&self.user_nickname_input.clone(), user.nickname, window, cx);
        self.set_input(&self.user_domain_input.clone(), user.domain, window, cx);
        self.set_input(&self.user_token_input.clone(), user.token, window, cx);
        self.screen = Screen::UserForm;
        self.notice = None;
        cx.notify();
    }

    fn on_edit_project_action(
        &mut self,
        action: &EditProjectAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_edit_project(action.0.to_string(), window, cx);
    }

    fn on_delete_project_action(
        &mut self,
        action: &DeleteProjectAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = action.0.to_string();
        let Some(project) = self.config.project(&id) else {
            return;
        };
        let name = project.name.clone();
        self.confirm_delete(id, name, window, cx);
    }

    fn on_select_project_parameter(
        &mut self,
        action: &SelectProjectParameterAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project_id = action.project_id.to_string();
        let name = action.name.to_string();
        let value = action.value.to_string();
        let Some(project) = self.config.project_mut(&project_id) else {
            return;
        };
        if let Some(parameter) = project
            .parameters
            .iter_mut()
            .find(|parameter| parameter.name == name)
        {
            parameter.value = value.clone();
        }
        project.last_used_at_ms = now_ms();
        if project.branch_parameter == name {
            project.branch = value;
        }
        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.notice = Some(Notice::error(format!("保存参数失败：{error}")));
        }
        cx.notify();
    }

    fn on_select_parameter(
        &mut self,
        action: &SelectParameterAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(parameter) = self
            .draft_parameters
            .iter_mut()
            .find(|parameter| parameter.name == action.name.as_ref())
        {
            parameter.value = action.value.to_string();
        }
        cx.notify();
    }

    fn fetch_parameters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(user_id) = self.selected_user_id.clone() else {
            self.parameter_state = ParameterState::Error("请先选择 Jenkins 用户".into());
            cx.notify();
            return;
        };
        let Some(user) = self.config.user(&user_id).cloned() else {
            self.parameter_state = ParameterState::Error("所选用户不存在".into());
            cx.notify();
            return;
        };
        if !user.is_ready() {
            self.parameter_state =
                ParameterState::Error("这个用户缺少 Jenkins 域名或 API Token".into());
            cx.notify();
            return;
        }
        let raw_url = self.job_url_input.read(cx).value().to_string();
        let parsed = match jenkins::parse_project_job(&raw_url, &user.domain) {
            Ok(parsed) => parsed,
            Err(error) => {
                self.parameter_state = ParameterState::Error(error.into());
                cx.notify();
                return;
            }
        };
        let job_url = format!("{}{}", user.domain, parsed.path);
        let username = user.username.clone();
        let token = user.token.clone();

        self.parameter_state = ParameterState::Loading;
        self.draft_parameters.clear();
        self.draft_branch_parameter = None;
        cx.notify();

        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    jenkins::fetch_job_parameters(&job_url, &username, &token)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.apply_fetched_parameters(result, window, cx);
            });
        });
        self.parameter_task = Some(task);
    }

    fn apply_fetched_parameters(
        &mut self,
        result: jenkins::ApiResult<jenkins::JobParameters>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                self.parameter_state = ParameterState::Error(error.to_string().into());
                cx.notify();
                return;
            }
        };

        let branch_parameter = result.branch_parameter.clone();
        let mut drafts = Vec::new();
        for parameter in result.parameters {
            let mut value = parameter.default_value;
            if !parameter.choices.is_empty() && !parameter.choices.contains(&value) {
                value = parameter.choices.first().cloned().unwrap_or_default();
            }
            let is_branch = branch_parameter
                .as_deref()
                .is_some_and(|name| name == parameter.name);
            let kind = if !parameter.choices.is_empty() {
                DraftParameterKind::Choice
            } else if parameter.parameter_type.contains("Password") {
                DraftParameterKind::Password
            } else {
                DraftParameterKind::Text
            };
            let input = match kind {
                DraftParameterKind::Choice => None,
                DraftParameterKind::Text | DraftParameterKind::Password => Some(cx.new(|cx| {
                    let input = InputState::new(window, cx).default_value(value.clone());
                    if kind == DraftParameterKind::Password {
                        input.masked(true)
                    } else {
                        input
                    }
                })),
            };
            drafts.push(DraftParameter {
                name: parameter.name,
                kind,
                value,
                choices: parameter.choices,
                is_branch,
                input,
            });
        }
        drafts.sort_by_key(|parameter| !parameter.is_branch);
        if let Some(branch) = drafts.iter().find(|parameter| parameter.is_branch) {
            self.set_input(&self.branch_input.clone(), branch.value.clone(), window, cx);
        }
        self.draft_parameters = drafts;
        self.draft_branch_parameter = branch_parameter;
        self.parameter_state = ParameterState::Ready;
        cx.notify();
    }

    fn set_input(
        &self,
        input: &Entity<InputState>,
        value: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value: SharedString = value.into();
        input.update(cx, |state, cx| state.set_value(value, window, cx));
    }

    fn save_project(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(user_id) = self.selected_user_id.clone() else {
            self.form_error = Some("请选择这个项目所属的 Jenkins 用户".into());
            cx.notify();
            return;
        };
        let Some(user) = self.config.user(&user_id).cloned() else {
            self.form_error = Some("所选用户不存在".into());
            cx.notify();
            return;
        };
        if user.domain.is_empty() {
            self.form_error = Some("所选用户还没有配置 Jenkins 域名".into());
            cx.notify();
            return;
        }

        let raw_url = self.job_url_input.read(cx).value().to_string();
        let parsed = match jenkins::parse_project_job(&raw_url, &user.domain) {
            Ok(parsed) => parsed,
            Err(error) => {
                self.form_error = Some(error.into());
                cx.notify();
                return;
            }
        };

        let raw_name = self.project_name_input.read(cx).value().trim().to_string();
        let name = if raw_name.is_empty() {
            parsed.name.clone()
        } else {
            raw_name
        };

        let (branch, parameters, branch_parameter) = if self.no_parameters {
            (String::new(), Vec::new(), "RELEASE_ENV".to_string())
        } else if self.draft_parameters.is_empty() {
            let branch = self.branch_input.read(cx).value().trim().to_string();
            if branch.is_empty() {
                self.form_error = Some("默认发布分支不能为空".into());
                cx.notify();
                return;
            }
            (branch, Vec::new(), "RELEASE_ENV".to_string())
        } else {
            let mut parameters = Vec::new();
            for draft in &self.draft_parameters {
                let value = draft
                    .input
                    .as_ref()
                    .map(|input| input.read(cx).value().trim().to_string())
                    .unwrap_or_else(|| draft.value.clone());
                parameters.push(ProjectParameter {
                    name: draft.name.clone(),
                    value,
                    choices: draft.choices.clone(),
                });
            }
            let branch_parameter = self
                .draft_branch_parameter
                .clone()
                .unwrap_or_else(|| "RELEASE_ENV".to_string());
            let branch = parameters
                .iter()
                .find(|parameter| parameter.name == branch_parameter)
                .map(|parameter| parameter.value.clone())
                .or_else(|| parameters.first().map(|parameter| parameter.value.clone()))
                .unwrap_or_default();
            if branch.is_empty() {
                self.form_error = Some("请选择或填写发布分支".into());
                cx.notify();
                return;
            }
            (branch, parameters, branch_parameter)
        };

        let duplicate = self.config.projects.iter().any(|project| {
            project.user_id == user_id
                && project.job_path == parsed.path
                && self
                    .editing_project
                    .as_deref()
                    .is_none_or(|editing| editing != project.id)
        });
        if duplicate {
            self.form_error = Some("这个用户下已经添加过这个 Jenkins Job".into());
            cx.notify();
            return;
        }

        self.set_active_user(Some(user_id.clone()));
        let saved_label;
        if let Some(id) = self.editing_project.clone() {
            if let Some(project) = self.config.project_mut(&id) {
                project.user_id = user_id;
                project.job_path = parsed.path;
                project.name = name.clone();
                project.branch = branch;
                project.branch_parameter = branch_parameter;
                project.parameters = parameters;
                project.no_parameters = self.no_parameters;
                project.last_used_at_ms = now_ms();
                saved_label = format!("已更新项目「{name}」");
                self.selected_project_id = Some(id.clone());
            } else {
                self.form_error = Some("要编辑的项目不存在".into());
                cx.notify();
                return;
            }
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            self.config.projects.push(Project {
                id: id.clone(),
                user_id,
                job_path: parsed.path,
                name: name.clone(),
                branch,
                branch_parameter,
                parameters,
                created_at_ms: now_ms(),
                last_used_at_ms: now_ms(),
                no_parameters: self.no_parameters,
                last_build: None,
                legacy_job_url: None,
            });
            self.selected_project_id = Some(id);
            saved_label = format!("已添加项目「{name}」");
        }

        self.form_error = None;
        self.screen = Screen::Projects;
        self.notice = Some(Notice::success(saved_label));
        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.notice = Some(Notice::error(format!(
                "项目已保存到内存，但写入配置失败：{error}"
            )));
        }
        cx.notify();
    }

    fn save_user(&mut self, cx: &mut Context<Self>) {
        let username = self.user_username_input.read(cx).value().trim().to_string();
        let nickname = self.user_nickname_input.read(cx).value().trim().to_string();
        let raw_domain = self.user_domain_input.read(cx).value().trim().to_string();
        let token = self.user_token_input.read(cx).value().trim().to_string();
        let color = self.user_color.clone();
        let display_name = if nickname.is_empty() {
            username.clone()
        } else {
            nickname.clone()
        };

        if username.is_empty() {
            self.user_form_error = Some("请输入 Jenkins 用户名".into());
            cx.notify();
            return;
        }
        let domain = match jenkins::normalize_domain(&raw_domain) {
            Ok(domain) => domain,
            Err(error) => {
                self.user_form_error = Some(error.into());
                cx.notify();
                return;
            }
        };
        if token.is_empty() {
            self.user_form_error = Some("请输入 API Token".into());
            cx.notify();
            return;
        }

        let duplicate = self.config.users.iter().any(|user| {
            user.domain == domain
                && user.username == username
                && self
                    .editing_user
                    .as_deref()
                    .is_none_or(|editing| editing != user.id)
        });
        if duplicate {
            self.user_form_error = Some("这个 Jenkins 域名下已经有同名用户".into());
            cx.notify();
            return;
        }

        let saved_user_id;
        let notice = if let Some(id) = self.editing_user.clone() {
            if let Some(user) = self.config.user_mut(&id) {
                user.username = username.clone();
                user.nickname = nickname;
                user.domain = domain.clone();
                user.token = token;
                user.color = color;
                saved_user_id = id;
                format!("已更新用户「{display_name}」")
            } else {
                self.user_form_error = Some("要编辑的用户不存在".into());
                cx.notify();
                return;
            }
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            self.config.users.push(JenkinsUser {
                id: id.clone(),
                nickname,
                username: username.clone(),
                token,
                domain,
                color,
            });
            saved_user_id = id;
            format!("已添加用户「{display_name}」")
        };

        self.set_active_user(Some(saved_user_id.clone()));
        self.selected_project_id = self
            .config
            .sorted_projects_for_user(&saved_user_id)
            .first()
            .map(|project| project.id.clone());
        self.user_form_error = None;
        self.screen = Screen::Settings;
        self.notice = Some(Notice::success(notice));
        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.notice = Some(Notice::error(format!(
                "用户已更新到内存，但写入配置失败：{error}"
            )));
        }
        cx.notify();
    }

    fn delete_user(&mut self, id: &str, cx: &mut Context<Self>) {
        let name = self
            .config
            .user(id)
            .map(|user| user.display_name())
            .unwrap_or_else(|| "用户".to_string());
        self.config.users.retain(|user| user.id != id);
        if self.active_user_id.as_deref() == Some(id) {
            let next_user_id = self.config.users.first().map(|user| user.id.clone());
            self.set_active_user(next_user_id);
            self.selected_project_id = self.active_user_id.as_deref().and_then(|user_id| {
                self.config
                    .sorted_projects_for_user(user_id)
                    .first()
                    .map(|project| project.id.clone())
            });
        }
        self.notice = Some(Notice::success(format!("已删除用户「{name}」")));
        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.notice = Some(Notice::error(format!(
                "用户已删除，但写入配置失败：{error}"
            )));
        }
        cx.notify();
    }

    fn confirm_delete_user(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project_count = self.config.user_project_count(&id);
        if project_count > 0 {
            self.notice = Some(Notice::error(format!(
                "用户「{name}」下还有 {project_count} 个项目，请先删除或改绑这些项目"
            )));
            cx.notify();
            return;
        }

        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let app = app.clone();
            let id = id.clone();
            let name = name.clone();
            dialog
                .title("删除用户")
                .child(format!(
                    "确定要删除 Jenkins 用户「{name}」吗？该用户保存的 API Token 也会一起移除。"
                ))
                .footer({
                    let app = app.clone();
                    let id = id.clone();
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            button("cancel-delete-user")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("confirm-delete-user")
                                .danger()
                                .label("删除")
                                .on_click(move |_, window, cx| {
                                    app.update(cx, |this, cx| this.delete_user(&id, cx));
                                    window.close_dialog(cx);
                                }),
                        )
                })
        });
    }

    fn delete_project(&mut self, id: &str, cx: &mut Context<Self>) {
        let name = self
            .config
            .project(id)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "项目".to_string());
        self.config.projects.retain(|project| project.id != id);
        self.publish_states.remove(id);
        self.publish_tasks.remove(id);
        if self.selected_project_id.as_deref() == Some(id) {
            self.selected_project_id = self
                .config
                .projects
                .iter()
                .find(|project| {
                    self.active_user_id
                        .as_deref()
                        .is_none_or(|user| project.user_id == user)
                })
                .map(|project| project.id.clone());
        }
        self.notice = Some(Notice::success(format!("已删除项目「{name}」")));
        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.notice = Some(Notice::error(format!(
                "项目已从列表删除，但写入配置失败：{error}"
            )));
        }
        cx.notify();
    }

    fn confirm_delete(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let app = app.clone();
            let id = id.clone();
            let name = name.clone();
            dialog
                .title("删除项目")
                .child(format!(
                    "确定要删除「{name}」吗？这只会移除本机配置，不会影响 Jenkins。"
                ))
                .footer({
                    let app = app.clone();
                    let id = id.clone();
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            button("cancel-delete-project")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("confirm-delete-project")
                                .danger()
                                .label("删除")
                                .on_click(move |_, window, cx| {
                                    app.update(cx, |this, cx| this.delete_project(&id, cx));
                                    window.close_dialog(cx);
                                }),
                        )
                })
        });
    }

    fn is_publishing(&self, id: &str) -> bool {
        self.publish_states
            .get(id)
            .map(|state| {
                matches!(
                    state.phase,
                    PublishPhase::Triggering | PublishPhase::Queued | PublishPhase::Building
                )
            })
            .unwrap_or(false)
    }

    fn publish(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_publishing(&id) {
            return;
        }
        let Some(project) = self.config.project(&id).cloned() else {
            return;
        };
        let Some(user) = self.config.user(&project.user_id).cloned() else {
            self.notice = Some(Notice::error(
                "这个项目所属的 Jenkins 用户不存在，请编辑项目重新选择用户",
            ));
            cx.notify();
            return;
        };
        if !user.is_ready() {
            self.notice = Some(Notice::error(format!(
                "用户「{}」缺少 Jenkins 域名或 API Token，请先到设置里补全",
                user.display_name()
            )));
            cx.notify();
            return;
        }
        let Some(job_url) = self.config.project_job_url(&project) else {
            self.notice = Some(Notice::error("这个项目还没有有效的 Job 地址，请编辑项目"));
            cx.notify();
            return;
        };

        let username = user.username.clone();
        let token = user.token.clone();
        let task_id = id.clone();
        let mut run_parameters = if project.no_parameters {
            Vec::new()
        } else {
            let mut run_parameters = project
                .parameters
                .iter()
                .map(|parameter| (parameter.name.clone(), parameter.value.clone()))
                .collect::<Vec<_>>();
            if run_parameters.is_empty() {
                run_parameters.push(("RELEASE_ENV".to_string(), project.branch.clone()));
            } else if !project.branch_parameter.is_empty() {
                if let Some(parameter) = run_parameters
                    .iter_mut()
                    .find(|(name, _)| name == &project.branch_parameter)
                {
                    parameter.1 = project.branch.clone();
                } else {
                    run_parameters.push((project.branch_parameter.clone(), project.branch.clone()));
                }
            }
            run_parameters
        };
        let saved_branch_parameter = project.branch_parameter.clone();
        let saved_branch = project.branch.clone();
        let no_parameters = project.no_parameters;
        self.publish_states.insert(
            id.clone(),
            PublishState {
                phase: PublishPhase::Triggering,
                message: "正在提交发布请求…".into(),
                build_number: None,
                build_url: None,
                started_at: Instant::now(),
                log: String::new(),
            },
        );
        self.notice = None;
        if let Some(project) = self.config.project_mut(&id) {
            project.last_used_at_ms = now_ms();
        }
        cx.notify();

        let task = cx.spawn_in(window, async move |this, cx| {
            // Refresh definitions from Jenkins first so the submitted
            // parameters match what the web UI would send. A saved
            // value Jenkins no longer offers aborts here with a clear
            // message instead of failing the trigger with an opaque
            // server 500; a failed refresh falls back to saved values.
            if !no_parameters {
                let _ = this.update(cx, |this, cx| {
                    this.set_publish_message(&task_id, "正在读取 Jenkins 参数…".to_string(), cx);
                });
                let fetch_job_url = job_url.clone();
                let fetch_user = username.clone();
                let fetch_token = token.clone();
                let fetched = cx
                    .background_spawn(async move {
                        jenkins::fetch_job_parameters(&fetch_job_url, &fetch_user, &fetch_token)
                    })
                    .await;
                if let Ok(fetched) = fetched {
                    match jenkins::resolve_publish_parameters(
                        &run_parameters,
                        &saved_branch_parameter,
                        &saved_branch,
                        &fetched,
                    ) {
                        Ok(resolved) => {
                            run_parameters = resolved;
                            let _ = this.update(cx, |this, cx| {
                                this.apply_refreshed_parameters(&task_id, fetched, cx);
                            });
                        }
                        Err(problem) => {
                            let _ = this.update(cx, |this, cx| {
                                this.finish_publish(
                                    &task_id,
                                    PublishPhase::Failure,
                                    problem,
                                    None,
                                    cx,
                                );
                            });
                            return;
                        }
                    }
                }
            }

            let trigger_job_url = job_url.clone();
            let trigger_parameters = run_parameters.clone();
            let trigger_user = username.clone();
            let trigger_token = token.clone();
            let trigger_result = cx
                .background_spawn(async move {
                    let pairs = trigger_parameters
                        .iter()
                        .map(|(name, value)| (name.as_str(), value.as_str()))
                        .collect::<Vec<_>>();
                    jenkins::trigger(&trigger_job_url, &pairs, &trigger_user, &trigger_token)
                })
                .await;

            let queue_url = match trigger_result {
                Ok(queue_url) => queue_url,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.finish_publish(
                            &task_id,
                            PublishPhase::Failure,
                            format!("触发失败：{error}"),
                            None,
                            cx,
                        );
                    });
                    return;
                }
            };

            let _ = this.update(cx, |this, cx| {
                this.set_publish_running(
                    &task_id,
                    PublishPhase::Queued,
                    "已提交到 Jenkins，等待分配执行器",
                    None,
                    None,
                    cx,
                );
            });

            let mut state = PollState::new(queue_url);
            let mut consecutive_errors = 0_u32;
            let poll_started_at = Instant::now();

            loop {
                if poll_started_at.elapsed() >= MAX_POLL_DURATION {
                    let _ = this.update(cx, |this, cx| {
                        this.finish_publish(
                            &task_id,
                            PublishPhase::Failure,
                            "已超过 30 分钟最大轮询时间，停止自动跟踪；请打开 Jenkins 页面查看后续状态".to_string(),
                            None,
                            cx,
                        );
                    });
                    break;
                }

                let mut call_state = state.clone();
                let call_user = username.clone();
                let call_token = token.clone();
                let result = cx
                    .background_spawn(async move {
                        let update = jenkins::poll_once(&mut call_state, &call_user, &call_token);
                        (call_state, update)
                    })
                    .await;
                state = result.0;

                match result.1 {
                    Ok(PollUpdate::Queued { reason }) => {
                        consecutive_errors = 0;
                        let _ = this.update(cx, |this, cx| {
                            this.set_publish_running(
                                &task_id,
                                PublishPhase::Queued,
                                reason,
                                None,
                                None,
                                cx,
                            );
                        });
                    }
                    Ok(PollUpdate::Building { number, url, log }) => {
                        consecutive_errors = 0;
                        let _ = this.update(cx, |this, cx| {
                            this.set_publish_running(
                                &task_id,
                                PublishPhase::Building,
                                "Jenkins 正在执行构建",
                                Some(number),
                                Some(url),
                                cx,
                            );
                            this.append_publish_log(&task_id, &log, cx);
                        });
                    }
                    Ok(PollUpdate::Finished {
                        number,
                        result,
                        url,
                        timestamp_ms,
                        duration_ms,
                        log,
                    }) => {
                        let phase = if result == "SUCCESS" {
                            PublishPhase::Success
                        } else {
                            PublishPhase::Failure
                        };
                        let duration_text = duration_ms
                            .map(format_duration)
                            .unwrap_or_else(|| "未知".to_string());
                        let message = format!(
                            "Jenkins 结果：{}，耗时 {}",
                            result_label(&result),
                            duration_text
                        );
                        let _ = this.update(cx, |this, cx| {
                            this.finish_publish(
                                &task_id,
                                phase,
                                message,
                                Some(FinishedBuild {
                                    number,
                                    result,
                                    url,
                                    timestamp_ms,
                                    duration_ms,
                                    log,
                                }),
                                cx,
                            );
                        });
                        break;
                    }
                    Err(error) => {
                        consecutive_errors += 1;
                        if consecutive_errors >= 5 {
                            let _ = this.update(cx, |this, cx| {
                                this.finish_publish(
                                    &task_id,
                                    PublishPhase::Failure,
                                    format!("连续查询状态失败：{error}"),
                                    None,
                                    cx,
                                );
                            });
                            break;
                        }
                        let _ = this.update(cx, |this, cx| {
                            this.set_publish_message(
                                &task_id,
                                format!(
                                    "状态查询失败，准备重试（{consecutive_errors}/5）：{error}"
                                ),
                                cx,
                            );
                        });
                    }
                }

                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        });

        self.publish_tasks.insert(id, task);
    }

    fn set_publish_running(
        &mut self,
        id: &str,
        phase: PublishPhase,
        message: impl Into<SharedString>,
        build_number: Option<u64>,
        build_url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.publish_states.get_mut(id) {
            state.phase = phase;
            state.message = message.into();
            if build_number.is_some() {
                state.build_number = build_number;
            }
            if build_url.is_some() {
                state.build_url = build_url;
            }
        }
        cx.notify();
    }

    fn set_publish_message(
        &mut self,
        id: &str,
        message: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.publish_states.get_mut(id) {
            state.message = message.into();
        }
        cx.notify();
    }

    fn append_publish_log(&mut self, id: &str, chunk: &str, cx: &mut Context<Self>) {
        if chunk.is_empty() {
            return;
        }
        // Follow the tail only while the user is already at (or near) the
        // bottom; scrolling up to read earlier output pauses following.
        let at_bottom =
            self.log_scroll_handle.offset().y >= -self.log_scroll_handle.max_offset().y - px(32.);
        if let Some(state) = self.publish_states.get_mut(id) {
            state.log = append_log_text(&state.log, chunk);
        }
        if at_bottom {
            self.log_scroll_handle.scroll_to_bottom();
        }
        cx.notify();
    }

    fn set_publish_log(&mut self, id: &str, text: String, cx: &mut Context<Self>) {
        if let Some(state) = self.publish_states.get_mut(id) {
            state.log = append_log_text("", &text);
        }
        self.log_scroll_handle.scroll_to_bottom();
        cx.notify();
    }

    /// Edit a no-choices parameter value in place from the detail page.
    /// Choice parameters already switch inline via their dropdown; text
    /// parameters (e.g. a Git branch parameter whose plugin version
    /// exposes no value list) were previously read-only here and could
    /// only be changed by entering the project form.
    fn open_edit_parameter(
        &mut self,
        project_id: String,
        param_name: String,
        current_value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.param_edit_target = Some((project_id, param_name.clone()));
        self.param_edit_error = None;
        self.param_edit_input
            .update(cx, |state, cx| state.set_value(current_value, window, cx));

        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let input = app.read(cx).param_edit_input.clone();
            let error = app.read(cx).param_edit_error.clone();
            let theme = cx.theme().clone();
            let param_name = param_name.clone();
            dialog
                .title("编辑参数值")
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(format!(
                                    "参数 {param_name} 的新值，保存后立即用于下一次发布。"
                                )),
                        )
                        .child(Input::new(&input))
                        .when_some(error, |this, error| {
                            this.child(div().text_sm().text_color(theme.danger).child(error))
                        }),
                )
                .footer({
                    let app = app.clone();
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            button("cancel-param-edit")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("confirm-param-edit")
                                .primary()
                                .label("保存")
                                .on_click(move |_, window, cx| {
                                    let saved =
                                        app.update(cx, |this, cx| this.save_edited_parameter(cx));
                                    if saved {
                                        window.close_dialog(cx);
                                    }
                                }),
                        )
                })
        });
    }

    fn save_edited_parameter(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((project_id, param_name)) = self.param_edit_target.clone() else {
            return false;
        };
        let value = self.param_edit_input.read(cx).value().trim().to_string();
        if value.is_empty() {
            self.param_edit_error = Some("参数值不能为空。".into());
            cx.notify();
            return false;
        }

        let mut saved = false;
        if let Some(project) = self.config.project_mut(&project_id) {
            if let Some(parameter) = project
                .parameters
                .iter_mut()
                .find(|parameter| parameter.name == param_name)
            {
                parameter.value = value.clone();
                saved = true;
            }
            if saved {
                project.last_used_at_ms = now_ms();
            }
            if saved && project.branch_parameter == param_name {
                project.branch = value.clone();
            }
        }
        if !saved {
            self.param_edit_error = Some("这个参数已不存在，请关闭后重试。".into());
            cx.notify();
            return false;
        }
        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.param_edit_error = Some(format!("保存失败：{error}").into());
            cx.notify();
            return false;
        }

        self.param_edit_target = None;
        self.param_edit_error = None;
        self.notice = Some(Notice::success(format!(
            "参数「{param_name}」已更新为「{value}」"
        )));
        cx.notify();
        true
    }

    /// Persist freshly fetched definitions after a publish-time refresh:
    /// choices and defaults come from Jenkins, previously saved values
    /// are kept where present. The next `finish_publish` save writes
    /// this to disk along with the build result.
    fn apply_refreshed_parameters(
        &mut self,
        id: &str,
        fetched: jenkins::JobParameters,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.config.project_mut(id) {
            let saved: HashMap<String, String> = project
                .parameters
                .iter()
                .map(|parameter| (parameter.name.clone(), parameter.value.clone()))
                .collect();
            project.parameters = fetched
                .parameters
                .iter()
                .map(|definition| ProjectParameter {
                    name: definition.name.clone(),
                    value: saved
                        .get(&definition.name)
                        .filter(|value| !value.is_empty())
                        .cloned()
                        .unwrap_or_else(|| definition.default_value.clone()),
                    choices: definition.choices.clone(),
                })
                .collect();
            if let Some(branch_parameter) = &fetched.branch_parameter {
                project.branch_parameter = branch_parameter.clone();
            }
            if let Some(branch) = project
                .parameters
                .iter()
                .find(|parameter| parameter.name == project.branch_parameter)
                .map(|parameter| parameter.value.clone())
                .filter(|value| !value.is_empty())
            {
                project.branch = branch;
            }
        }
        cx.notify();
    }

    /// Load the last build's complete console log into the publish panel
    /// (used after an app restart, when no live publish state exists).
    fn view_last_build_log(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.config.project(&id).cloned() else {
            return;
        };
        let Some(last_build) = project.last_build.clone() else {
            return;
        };
        if last_build.url.is_empty() {
            self.notice = Some(Notice::error("上次构建没有可用的日志地址"));
            cx.notify();
            return;
        }
        let Some(user) = self.config.user(&project.user_id).cloned() else {
            self.notice = Some(Notice::error(
                "这个项目所属的 Jenkins 用户不存在，请编辑项目重新选择用户",
            ));
            cx.notify();
            return;
        };
        if !user.is_ready() {
            self.notice = Some(Notice::error(format!(
                "用户「{}」缺少 Jenkins 域名或 API Token，补全后才能查看日志",
                user.display_name()
            )));
            cx.notify();
            return;
        }

        let phase = if last_build.result == "SUCCESS" {
            PublishPhase::Success
        } else {
            PublishPhase::Failure
        };
        self.publish_states.insert(
            id.clone(),
            PublishState {
                phase,
                message: format!("上次构建 #{} 的日志", last_build.number).into(),
                build_number: Some(last_build.number),
                build_url: Some(last_build.url.clone()),
                started_at: Instant::now(),
                log: "正在从 Jenkins 拉取日志…".into(),
            },
        );
        cx.notify();

        let username = user.username.clone();
        let token = user.token.clone();
        let url = last_build.url.clone();
        let task_id = id.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { jenkins::fetch_complete_log(&url, &username, &token) },
                )
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(text) => this.set_publish_log(&task_id, text, cx),
                Err(error) => {
                    this.set_publish_message(&task_id, format!("日志拉取失败：{error}"), cx);
                    if let Some(state) = this.publish_states.get_mut(&task_id) {
                        state.log.clear();
                    }
                    cx.notify();
                }
            });
        });
        self.publish_tasks.insert(id, task);
    }

    fn finish_publish(
        &mut self,
        id: &str,
        phase: PublishPhase,
        message: String,
        finished: Option<FinishedBuild>,
        cx: &mut Context<Self>,
    ) {
        let project_name = self
            .config
            .project(id)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "项目".to_string());
        let previous = self.publish_states.get(id).cloned();
        let started_at = previous
            .as_ref()
            .map(|state| state.started_at)
            .unwrap_or_else(Instant::now);

        let mut build_number = previous.as_ref().and_then(|state| state.build_number);
        let mut build_url = previous.as_ref().and_then(|state| state.build_url.clone());
        let mut log = previous
            .as_ref()
            .map(|state| state.log.clone())
            .unwrap_or_default();

        if let Some(finished) = &finished {
            log = append_log_text(&log, &finished.log);
            build_number = Some(finished.number);
            build_url = Some(finished.url.clone());
            let timestamp_ms = if finished.timestamp_ms > 0 {
                finished.timestamp_ms
            } else {
                now_ms()
            };
            if let Some(project) = self.config.project_mut(id) {
                project.last_build = Some(LastBuild {
                    number: finished.number,
                    result: finished.result.clone(),
                    url: finished.url.clone(),
                    timestamp_ms,
                    duration_ms: finished.duration_ms,
                });
            }
        }

        self.publish_states.insert(
            id.to_string(),
            PublishState {
                phase,
                message: message.clone().into(),
                build_number,
                build_url,
                started_at,
                log,
            },
        );

        if phase == PublishPhase::Success {
            self.notice = Some(Notice::success(format!(
                "「{project_name}」构建 #{} 成功",
                build_number.unwrap_or_default()
            )));
        } else {
            self.notice = Some(Notice::error(format!(
                "「{project_name}」发布失败：{message}"
            )));
        }

        // Also post to the OS notification center: builds finish while
        // the user is typically in another app, where the in-app notice
        // above is not visible. Platforms without delivery (or denied
        // authorization) silently no-op inside GPUI.
        let (notification_title, notification_body) = if phase == PublishPhase::Success {
            (
                "构建成功",
                format!(
                    "「{project_name}」构建 #{} 成功",
                    build_number.unwrap_or_default()
                ),
            )
        } else {
            ("构建失败", format!("「{project_name}」发布失败：{message}"))
        };
        cx.show_system_notification(SystemNotification {
            tag: SharedString::from(format!("mocie-build-{id}")),
            title: notification_title.into(),
            body: notification_body.into(),
            actions: Vec::new(),
        });

        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.notice = Some(Notice::error(format!(
                "构建状态已更新，但写入本地配置失败：{error}"
            )));
        }
        cx.notify();
    }

    pub(crate) fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.open_dialog(cx, |dialog, _, cx| {
            let theme = cx.theme().clone();
            dialog
                .title("关于 Mocie")
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .size_10()
                                        .rounded_md()
                                        .bg(theme.primary)
                                        .text_color(theme.primary_foreground)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(Icon::new(IconName::SquareTerminal)),
                                )
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(div().text_lg().font_semibold().child("Mocie"))
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(theme.muted_foreground)
                                                .child(format!(
                                                    "版本 {}",
                                                    env!("CARGO_PKG_VERSION")
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            div().text_sm().child(
                                "Jenkins 发布助手：在桌面上触发构建，实时查看状态与控制台日志。",
                            ),
                        )
                        .child(
                            div().text_sm().text_color(theme.muted_foreground).child(
                                "更新：前往 GitHub Releases 下载最新版本，解压后把 Mocie.app 拖到「应用程序」即可。",
                            ),
                        )
                        .child(
                            button("about-open-releases")
                                .link()
                                .icon(IconName::ExternalLink)
                                .label("在浏览器打开下载页面")
                                .on_click(|_, _, cx| {
                                    cx.open_url("https://github.com/towry/mocie/releases");
                                }),
                        )
                        .child(
                            div().text_sm().text_color(theme.muted_foreground).child(
                                "选择版本：Apple Silicon 芯片（M1/M2/M3/M4 等）下载 arm64（aarch64）包；Intel 芯片下载 x86_64 包。不确定时打开「关于本机」看芯片一栏：显示 Apple M… 是 arm64，显示 Intel 就是 x86_64。",
                            ),
                        ),
                )
                .footer(
                    h_flex().w_full().justify_end().gap_2().child(
                        button("close-about")
                            .primary()
                            .label("好")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
                )
        });
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Settings;
        self.notice = None;
        cx.notify();
    }

    fn export_config(&mut self, cx: &mut Context<Self>) {
        let json = self.config.export_json();
        let default_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&default_dir, Some("mocie-config.json"));
        cx.spawn(async move |this, cx| {
            let Ok(result) = receiver.await else {
                return;
            };
            let notice = match result {
                Ok(Some(path)) => match std::fs::write(&path, json) {
                    Ok(()) => Some(Notice::success(format!(
                        "已导出不含 Token 的配置到 {}，发给同事后提醒对方导入并补上自己的 Token",
                        path.display()
                    ))),
                    Err(error) => Some(Notice::error(format!("导出配置失败：{error}"))),
                },
                Ok(None) => None,
                Err(error) => Some(Notice::error(format!("打开保存对话框失败：{error}"))),
            };
            if let Some(notice) = notice {
                let _ = this.update(cx, |this, cx| {
                    this.notice = Some(notice);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn send_test_notification(&mut self, cx: &mut Context<Self>) {
        cx.show_system_notification(SystemNotification {
            tag: SharedString::from("mocie-test"),
            title: "Mocie 通知测试".into(),
            body: "看到这条横幅说明系统通知已正常开启".into(),
            actions: Vec::new(),
        });
        self.notice = Some(Notice::info(
            "已发送测试通知；如果右上角没有弹出横幅，请点击「打开系统通知设置」确认 Mocie 已允许通知",
        ));
        cx.notify();
    }

    fn open_notification_settings(&self, cx: &mut Context<Self>) {
        cx.open_url(
            "x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=app.mocie.Mocie",
        );
    }

    fn pick_import_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 Mocie 配置文件".into()),
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let Ok(result) = receiver.await else {
                return;
            };
            let content = match result {
                Ok(Some(paths)) => {
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    std::fs::read_to_string(&path).map_err(|error| format!("读取文件失败：{error}"))
                }
                Ok(None) => return,
                Err(error) => Err(format!("打开文件选择器失败：{error}")),
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    match content {
                        Ok(text) => {
                            this.import_error = None;
                            this.import_input.update(cx, |state, cx| {
                                state.set_value(text, window, cx);
                            });
                        }
                        Err(error) => {
                            this.import_error = Some(error.into());
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_error = None;
        self.import_input
            .update(cx, |state, cx| state.set_value("", window, cx));

        let app = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let import_input = app.read(cx).import_input.clone();
            let import_error = app.read(cx).import_error.clone();
            let theme = cx.theme().clone();
            let pick_app = app.clone();
            dialog
                .title("导入配置")
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(
                                    "选择同事导出的配置文件，或直接粘贴配置 JSON 后导入。已存在的用户和项目不会重复添加；导入用户的 Token 为空，补全自己的 Token 后即可发布。",
                                ),
                        )
                        .child(
                            h_flex().child(
                                button("pick-import-file")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Folder)
                                    .label("选择配置文件...")
                                    .on_click(move |_, window, cx| {
                                        pick_app.update(cx, |this, cx| {
                                            this.pick_import_file(window, cx);
                                        });
                                    }),
                            ),
                        )
                        .child(Textarea::new(&import_input))
                        .when_some(import_error, |this, error| {
                            this.child(div().text_sm().text_color(theme.danger).child(error))
                        }),
                )
                .footer({
                    let app = app.clone();
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            button("cancel-import")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("confirm-import")
                                .primary()
                                .label("导入")
                                .on_click(move |_, window, cx| {
                                    let imported =
                                        app.update(cx, |this, cx| this.import_config(cx));
                                    if imported {
                                        window.close_dialog(cx);
                                    }
                                }),
                        )
                })
        });
    }

    fn import_config(&mut self, cx: &mut Context<Self>) -> bool {
        let raw = self.import_input.read(cx).value().to_string();
        if raw.trim().is_empty() {
            self.import_error = Some("还没有粘贴任何内容。".into());
            cx.notify();
            return false;
        }
        let imported: Config = match serde_json::from_str(&raw) {
            Ok(config) => config,
            Err(error) => {
                self.import_error = Some(format!("JSON 解析失败：{error}").into());
                cx.notify();
                return false;
            }
        };
        if imported.users.is_empty() && imported.projects.is_empty() {
            self.import_error = Some("这份配置里没有用户或项目。".into());
            cx.notify();
            return false;
        }

        let summary = self.config.import_merge(imported);

        let has_active_user = self
            .active_user_id
            .as_ref()
            .is_some_and(|id| self.config.user(id).is_some());
        if !has_active_user {
            let next_user_id = self.config.users.first().map(|user| user.id.clone());
            self.set_active_user(next_user_id);
            self.selected_project_id = self.active_user_id.as_deref().and_then(|user_id| {
                self.config
                    .sorted_projects_for_user(user_id)
                    .first()
                    .map(|project| project.id.clone())
            });
        }

        if let Err(error) = store::save(&self.config_path, &self.config) {
            self.import_error = Some(format!("导入已完成，但写入配置失败：{error}").into());
            cx.notify();
            return false;
        }

        self.import_error = None;
        let skipped = summary.users_reused + summary.projects_skipped;
        let skipped_note = if skipped > 0 {
            format!("（跳过 {skipped} 个已存在的用户/项目）")
        } else {
            String::new()
        };
        self.notice = Some(Notice::success(format!(
            "导入完成：新增 {} 个用户、{} 个项目{skipped_note}。新用户的 Token 为空，请在设置里补全。",
            summary.users_added, summary.projects_added,
        )));
        cx.notify();
        true
    }

    fn render_title_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        TitleBar::new().child(
            h_flex()
                .items_center()
                .gap_2()
                .pl_1()
                .child(
                    div()
                        .size_6()
                        .rounded_md()
                        .bg(theme.primary)
                        .text_color(theme.primary_foreground)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(IconName::SquareTerminal).small()),
                )
                .child(div().font_semibold().child("Mocie"))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Jenkins 发布助手"),
                ),
        )
    }

    fn render_notice(
        &self,
        notice: &Notice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (background, foreground, icon) = match notice.kind {
            NoticeKind::Info => (theme.info.opacity(0.12), theme.info, IconName::Info),
            NoticeKind::Success => (
                theme.success.opacity(0.12),
                theme.success,
                IconName::CircleCheck,
            ),
            NoticeKind::Error => (theme.danger.opacity(0.12), theme.danger, IconName::CircleX),
        };

        fade_rise_in(
            h_flex()
                .w_full()
                .items_start()
                .gap_2()
                .px_5()
                .py_3()
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(background, 0.),
                    linear_color_stop(background.opacity(0.35), 1.),
                ))
                .text_color(foreground)
                .border_b_1()
                .border_color(foreground.opacity(0.25))
                .child(Icon::new(icon).small().mt_0p5())
                .child(div().flex_1().text_sm().child(notice.text.clone()))
                .child(
                    button("dismiss-notice")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                ),
            SharedString::from(format!("notice-enter-{:?}-{}", notice.kind, notice.text)),
            &theme,
            window,
            theme.motion_tokens().duration_fast,
            theme.motion_tokens().distance_short,
        )
    }

    fn selected_project(&self) -> Option<&ProjectModel> {
        self.selected_project_id
            .as_deref()
            .and_then(|id| self.config.project(id))
    }

    fn render_mailbox_list(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let width = window.viewport_size().width;
        let pane_width = if width < px(880.) { px(280.) } else { px(340.) };
        let active_user = self
            .active_user_id
            .as_deref()
            .and_then(|id| self.config.user(id))
            .cloned();

        let mut root = v_flex()
            .w(pane_width)
            .h_full()
            .flex_shrink_0()
            .gap_3()
            .p_3()
            .bg(linear_gradient(
                180.,
                linear_color_stop(theme.sidebar, 0.),
                linear_color_stop(theme.muted.opacity(0.55), 1.),
            ))
            .border_r_1()
            .border_color(theme.sidebar_border)
            .text_color(theme.sidebar_foreground);

        root = root.child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(div().text_xl().font_semibold().child("项目"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("按用户筛选、发布"),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            button("mailbox-settings")
                                .ghost()
                                .small()
                                .icon(IconName::Settings)
                                .tooltip("设置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_settings(cx);
                                })),
                        )
                        .child(
                            button("mailbox-add-project")
                                .primary()
                                .small()
                                .icon(IconName::Plus)
                                .tooltip("添加项目")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_add_project(window, cx);
                                })),
                        ),
                ),
        );

        if self.config.users.is_empty() {
            root = root
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("还没有 Jenkins 用户，先添加用户才能创建项目。"),
                )
                .child(
                    button("mailbox-add-first-user")
                        .primary()
                        .w_full()
                        .icon(IconName::Plus)
                        .label("添加 Jenkins 用户")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_add_user(window, cx);
                        })),
                );
            return root;
        }

        let mut filters = h_flex().flex_wrap().gap_1();
        for user in &self.config.users {
            let selected = self.active_user_id.as_deref() == Some(user.id.as_str());
            let color = user_color(&user.color);
            let user_id = user.id.clone();
            let chip_background: Background = if selected {
                linear_gradient(
                    135.,
                    linear_color_stop(color.opacity(0.24), 0.),
                    linear_color_stop(color.opacity(0.06), 1.),
                )
            } else {
                theme.sidebar.into()
            };
            filters = filters.child(fade_rise_in(
                div()
                    .id(SharedString::from(format!("mailbox-user-{}", user.id)))
                    .rounded_full()
                    .border_1()
                    .border_color(if selected {
                        color
                    } else {
                        theme.sidebar_border
                    })
                    .bg(chip_background)
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .hover(|this| {
                        this.border_color(if selected { color } else { color.opacity(0.55) })
                    })
                    .active(|this| this.opacity(0.85))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_active_user(Some(user_id.clone()));
                        this.selected_project_id = this
                            .config
                            .sorted_projects_for_user(&user_id)
                            .first()
                            .map(|project| project.id.clone());
                        this.screen = Screen::Projects;
                        let _ = store::save(&this.config_path, &this.config);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(div().size_2().rounded_full().bg(color))
                            .child(div().text_xs().font_medium().child(user.display_name())),
                    ),
                SharedString::from(format!("mailbox-user-enter-{}", user.id)),
                &theme,
                window,
                theme.motion_tokens().duration_fast,
                theme.motion_tokens().distance_short,
            ));
        }
        root = root.child(filters);

        let Some(active_user) = active_user else {
            return root;
        };

        let search_query = self
            .project_search_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let has_any_projects = self.config.user_project_count(&active_user.id) > 0;
        if has_any_projects || !search_query.is_empty() {
            root = root.child(
                Input::new(&self.project_search_input)
                    .cleanable(true)
                    .small(),
            );
        }

        let mut list = v_flex()
            .id("mailbox-project-list")
            .flex_1()
            .min_h_0()
            .gap_2()
            .overflow_y_scroll();
        let projects = self
            .config
            .filter_projects_for_user(&active_user.id, &search_query);

        if projects.is_empty() && !search_query.is_empty() {
            list = list.child(
                v_flex()
                    .gap_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.sidebar_border)
                    .p_4()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!("没有匹配「{search_query}」的项目。")),
                    )
                    .child(
                        button("mailbox-clear-search")
                            .ghost()
                            .small()
                            .icon(IconName::Close)
                            .label("清除筛选")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.project_search_input.update(cx, |state, cx| {
                                    state.set_value("", window, cx);
                                });
                                cx.notify();
                            })),
                    ),
            );
        } else if projects.is_empty() {
            list = list.child(
                v_flex()
                    .gap_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.sidebar_border)
                    .p_4()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("这个用户下还没有项目。"),
                    )
                    .child(
                        button("mailbox-empty-add-project")
                            .small()
                            .icon(IconName::Plus)
                            .label("添加项目")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_add_project(window, cx);
                            })),
                    ),
            );
        } else {
            for project in projects {
                let selected = self.selected_project_id.as_deref() == Some(project.id.as_str());
                let color = user_color(&active_user.color);
                let id = project.id.clone();
                let state = self.publish_states.get(&project.id);
                let running = state.is_some_and(|state| {
                    matches!(
                        state.phase,
                        PublishPhase::Triggering | PublishPhase::Queued | PublishPhase::Building
                    )
                });
                let status_color = if let Some(state) = state {
                    match state.phase {
                        PublishPhase::Triggering | PublishPhase::Queued => theme.info,
                        PublishPhase::Building => theme.warning,
                        PublishPhase::Success => theme.success,
                        PublishPhase::Failure => theme.danger,
                    }
                } else if let Some(build) = &project.last_build {
                    match build.result.as_str() {
                        "SUCCESS" => theme.success,
                        "UNSTABLE" => theme.warning,
                        _ => theme.danger,
                    }
                } else {
                    theme.muted_foreground.opacity(0.5)
                };
                let status_icon = match state {
                    Some(state) => match state.phase {
                        PublishPhase::Success => Some(IconName::CircleCheck),
                        PublishPhase::Failure => Some(IconName::CircleX),
                        _ => None,
                    },
                    None => project
                        .last_build
                        .as_ref()
                        .map(|build| match build.result.as_str() {
                            "SUCCESS" => IconName::CircleCheck,
                            "UNSTABLE" => IconName::TriangleAlert,
                            _ => IconName::CircleX,
                        }),
                };
                let indicator = div()
                    .size_5()
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(status_color.opacity(0.18))
                    .text_color(status_color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if running {
                        Spinner::new()
                            .small()
                            .color(status_color)
                            .into_any_element()
                    } else if let Some(icon) = status_icon {
                        Icon::new(icon).small().into_any_element()
                    } else {
                        div()
                            .size_1()
                            .rounded_full()
                            .bg(status_color)
                            .into_any_element()
                    });
                // A running build pulses its badge so it reads at a
                // glance in the sidebar, unlike a bare small spinner.
                let indicator = if running {
                    indicator
                        .with_animation(
                            SharedString::from(format!("mailbox-status-pulse-{}", project.id)),
                            Animation::new(Duration::from_millis(1400))
                                .repeat()
                                .with_easing(pulsating_between(0.45, 1.0)),
                            |element, delta| element.opacity(delta),
                        )
                        .into_any_element()
                } else {
                    indicator.into_any_element()
                };
                let row_background: Background = if selected {
                    linear_gradient(
                        135.,
                        linear_color_stop(color.opacity(0.18), 0.),
                        linear_color_stop(color.opacity(0.03), 1.),
                    )
                } else {
                    theme.sidebar.into()
                };

                list = list.child(fade_rise_in(
                    div()
                        .id(SharedString::from(format!(
                            "mailbox-project-{}",
                            project.id
                        )))
                        .w_full()
                        .rounded_lg()
                        .border_1()
                        .border_color(if selected {
                            color
                        } else {
                            theme.sidebar_border
                        })
                        .bg(row_background)
                        .px_3()
                        .py_2()
                        .cursor_pointer()
                        .hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
                        .active(|this| this.opacity(0.85))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_project_id = Some(id.clone());
                            this.screen = Screen::Projects;
                            cx.notify();
                        }))
                        .child(
                            h_flex().items_center().gap_2().child(indicator).child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_medium()
                                            .text_ellipsis()
                                            .child(project.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .text_ellipsis()
                                            .child(project.branch.clone()),
                                    ),
                            ),
                        ),
                    SharedString::from(format!("mailbox-project-enter-{}", project.id)),
                    &theme,
                    window,
                    theme.motion_tokens().duration_fast,
                    theme.motion_tokens().distance_short,
                ));
            }
        }

        root.child(list)
    }

    fn render_no_selection(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        v_flex()
            .w_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_8()
            .child(
                Icon::new(IconName::Inbox)
                    .text_color(theme.muted_foreground)
                    .size_7(),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("从左侧选择一个项目，或添加新项目。"),
            )
            .child(
                button("no-selection-add")
                    .primary()
                    .small()
                    .icon(IconName::Plus)
                    .label("添加项目")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_add_project(window, cx);
                    })),
            )
    }

    fn render_content(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let mut outer = v_flex().flex_1().h_full().min_w_0().min_h_0();

        if let Some(notice) = &self.notice {
            outer = outer.child(self.render_notice(notice, window, cx));
        }

        let inner = match self.screen {
            Screen::Projects => {
                if let Some(project) = self.selected_project().cloned() {
                    self.render_project_detail(&project, window, cx)
                } else {
                    self.render_no_selection(cx)
                }
            }
            Screen::ProjectForm => self.render_project_form(cx),
            Screen::Settings => self.render_settings(cx),
            Screen::UserForm => self.render_user_form(cx),
        };

        let width = window.viewport_size().width;
        let padding = if width < px(700.) { px(16.) } else { px(28.) };
        let screen_key = match self.screen {
            Screen::Projects => "projects",
            Screen::ProjectForm => "project-form",
            Screen::Settings => "settings",
            Screen::UserForm => "user-form",
        };
        let scroll_id = format!(
            "content-scroll-{screen_key}-{}",
            self.selected_project_id.as_deref().unwrap_or("none")
        );

        let enter_id = SharedString::from(format!("enter-{scroll_id}"));
        outer.child(fade_rise_in(
            div()
                .id(SharedString::from(scroll_id))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(padding)
                .child(div().w_full().max_w(px(1180.)).mx_auto().child(inner)),
            enter_id,
            &theme,
            window,
            theme.motion_tokens().duration_normal,
            theme.motion_tokens().distance_medium,
        ))
    }

    #[allow(dead_code)]
    fn render_project_list(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let width = window.viewport_size().width;
        let compact = width < px(760.);
        let active_user = self
            .active_user_id
            .as_deref()
            .and_then(|id| self.config.user(id))
            .cloned();

        let mut root = v_flex().w_full().gap_4().child(
            h_flex()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_xl().font_semibold().child("项目"))
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("按用户筛选项目，一键触发发布并查看实时状态。"),
                        ),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .child(
                            button("projects-settings")
                                .ghost()
                                .icon(IconName::Settings)
                                .label(if compact { "" } else { "设置" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_settings(cx);
                                })),
                        )
                        .child(
                            button("projects-add")
                                .primary()
                                .icon(IconName::Plus)
                                .label("添加项目")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_add_project(window, cx);
                                })),
                        ),
                ),
        );

        if self.config.users.is_empty() {
            root = root.child(
                v_flex()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .p_8()
                    .child(
                        div()
                            .size(px(56.))
                            .rounded_full()
                            .bg(theme.muted.opacity(0.5))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::CircleUser)
                                    .text_color(theme.muted_foreground)
                                    .size_6(),
                            ),
                    )
                    .child(div().text_lg().font_semibold().child("还没有 Jenkins 用户"))
                    .child(
                        div()
                            .max_w(px(420.))
                            .text_center()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(
                                "先添加一个用户并填写 Jenkins 域名和 Token，项目必须绑定到用户。",
                            ),
                    )
                    .child(
                        button("empty-add-user")
                            .primary()
                            .icon(IconName::Plus)
                            .label("添加 Jenkins 用户")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_add_user(window, cx);
                            })),
                    ),
            );
            return root;
        }

        let mut filters = h_flex().flex_wrap().gap_2();
        for user in &self.config.users {
            let selected = self.active_user_id.as_deref() == Some(user.id.as_str());
            let color = user_color(&user.color);
            let user_id = user.id.clone();
            let project_count = self.config.user_project_count(&user.id);
            filters = filters.child(
                div()
                    .id(SharedString::from(format!("user-filter-{}", user.id)))
                    .cursor_pointer()
                    .rounded_full()
                    .border_1()
                    .border_color(if selected { color } else { theme.border })
                    .bg(if selected {
                        color.opacity(0.12)
                    } else {
                        theme.background
                    })
                    .px_3()
                    .py_1()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_active_user(Some(user_id.clone()));
                        let _ = store::save(&this.config_path, &this.config);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().size_2().rounded_full().bg(color))
                            .child(div().text_sm().font_medium().child(user.display_name()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(project_count.to_string()),
                            ),
                    ),
            );
        }
        root = root.child(
            h_flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.muted_foreground)
                        .child("用户筛选"),
                )
                .child(filters),
        );

        let Some(active_user) = active_user else {
            return root;
        };

        let search_query = self
            .project_search_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let mut list = v_flex().w_full().gap_3();
        let mut count = 0;
        for project in self
            .config
            .filter_projects_for_user(&active_user.id, &search_query)
        {
            count += 1;
            list = list.child(self.render_project_row(project, &active_user, compact, cx));
        }

        if count == 0 {
            root = root.child(
                v_flex()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .p_8()
                    .child(
                        Icon::new(IconName::Folder)
                            .text_color(theme.muted_foreground)
                            .size_6(),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .child(format!("「{}」下还没有项目", active_user.display_name())),
                    )
                    .child(
                        button("empty-list-add-project")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("添加项目")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_add_project(window, cx);
                            })),
                    ),
            );
        } else {
            root = root.child(list);
        }

        root
    }

    #[allow(dead_code)]
    fn render_project_row(
        &self,
        project: &ProjectModel,
        user: &JenkinsUser,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let id = project.id.clone();
        let state = self.publish_states.get(&id);
        let publishing = self.is_publishing(&id);
        let job_url = self.config.project_job_url(project);
        let credentials_ready = user.is_ready() && job_url.is_some();
        let is_running = state.is_some_and(|state| {
            matches!(
                state.phase,
                PublishPhase::Triggering | PublishPhase::Queued | PublishPhase::Building
            )
        });

        let (title, detail, color, icon) = if let Some(state) = state {
            let title = match state.phase {
                PublishPhase::Triggering => "正在触发发布".to_string(),
                PublishPhase::Queued => "排队中".to_string(),
                PublishPhase::Building => {
                    format!("构建 #{} 进行中", state.build_number.unwrap_or_default())
                }
                PublishPhase::Success => {
                    format!("构建 #{} 成功", state.build_number.unwrap_or_default())
                }
                PublishPhase::Failure => state
                    .build_number
                    .map(|number| format!("构建 #{number} 失败"))
                    .unwrap_or_else(|| "发布失败".to_string()),
            };
            let detail = if is_running {
                format!(
                    "{} · 已等待 {}",
                    state.message,
                    format_duration(state.started_at.elapsed().as_millis() as u64)
                )
            } else {
                state.message.to_string()
            };
            let color = match state.phase {
                PublishPhase::Triggering | PublishPhase::Queued => theme.info,
                PublishPhase::Building => theme.warning,
                PublishPhase::Success => theme.success,
                PublishPhase::Failure => theme.danger,
            };
            let icon = match state.phase {
                PublishPhase::Success => Some(IconName::CircleCheck),
                PublishPhase::Failure => Some(IconName::CircleX),
                _ => None,
            };
            (title, detail, color, icon)
        } else if let Some(build) = &project.last_build {
            let color = match build.result.as_str() {
                "SUCCESS" => theme.success,
                "UNSTABLE" => theme.warning,
                _ => theme.danger,
            };
            let icon = match build.result.as_str() {
                "SUCCESS" => IconName::CircleCheck,
                "UNSTABLE" => IconName::TriangleAlert,
                _ => IconName::CircleX,
            };
            (
                format!(
                    "上次构建 #{} · {}",
                    build.number,
                    result_label(&build.result)
                ),
                format!(
                    "{}{}",
                    relative_time(build.timestamp_ms),
                    build
                        .duration_ms
                        .map(|duration| format!(" · 耗时 {}", format_duration(duration)))
                        .unwrap_or_default()
                ),
                color,
                Some(icon),
            )
        } else {
            (
                "尚未发布".to_string(),
                "第一次发布后，状态会显示在这里".to_string(),
                theme.muted_foreground,
                None,
            )
        };

        let status_color = color;
        let status = v_flex()
            .min_w(px(190.))
            .max_w(px(340.))
            .gap_1()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .rounded_full()
                    .bg(status_color.opacity(0.1))
                    .px_3()
                    .py_1()
                    .child(
                        div()
                            .size_5()
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(status_color.opacity(0.15))
                            .text_color(status_color)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if let Some(icon) = icon {
                                Icon::new(icon).small().into_any_element()
                            } else if is_running || publishing {
                                Spinner::new().small().into_any_element()
                            } else {
                                Icon::new(IconName::Play).small().into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .text_color(status_color)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .text_ellipsis()
                    .child(detail),
            );

        let mut publish_button = button(SharedString::from(format!("publish-{id}")))
            .primary()
            .label(if publishing { "发布中…" } else { "发布" })
            .disabled(!credentials_ready || publishing)
            .when(!credentials_ready || publishing, |this| {
                this.cursor_default()
            });
        publish_button = if publishing {
            publish_button.loading(true)
        } else {
            publish_button.icon(IconName::Play)
        };
        publish_button = publish_button.on_click(cx.listener({
            let id = id.clone();
            move |this, _, window, cx| {
                this.publish(id.clone(), window, cx);
            }
        }));

        let mut actions = h_flex().items_center().gap_2().child(publish_button);
        if let Some(job_url) = job_url.clone() {
            actions = actions.child(
                button(SharedString::from(format!("open-{id}")))
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .tooltip("在 Jenkins 打开")
                    .on_click(move |_, _, cx| cx.open_url(&job_url)),
            );
        }
        actions = actions.child(
            button(SharedString::from(format!("more-{id}")))
                .ghost()
                .small()
                .icon(IconName::Ellipsis)
                .tooltip("更多操作")
                .dropdown_menu({
                    let edit_id = SharedString::from(id.clone());
                    let delete_id = SharedString::from(id.clone());
                    move |menu, _, _| {
                        menu.item(
                            PopupMenuItem::new("编辑项目")
                                .icon(IconName::Settings)
                                .action(Box::new(EditProjectAction(edit_id.clone()))),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new("删除项目")
                                .icon(IconName::Delete)
                                .danger()
                                .action(Box::new(DeleteProjectAction(delete_id.clone()))),
                        )
                    }
                }),
        );

        let mut row = h_flex()
            .id(SharedString::from(format!("project-row-{id}")))
            .w_full()
            .flex_wrap()
            .items_center()
            .gap_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .px_4()
            .py_4()
            .hover(|this| this.bg(theme.secondary.opacity(0.45)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(220.))
                    .gap_1()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_ellipsis()
                                    .child(project.name.clone()),
                            )
                            .child(Tag::secondary().small().child(project.branch.clone())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .text_ellipsis()
                            .child(if compact {
                                project.job_path.clone()
                            } else {
                                job_url
                                    .as_deref()
                                    .map(str::to_string)
                                    .unwrap_or_else(|| project.job_path.clone())
                            }),
                    )
                    .when(!credentials_ready, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .child("用户缺少域名或 Token，补全后才能发布"),
                        )
                    }),
            )
            .child(status)
            .child(actions);

        if compact {
            row = row.gap_3();
        }

        row
    }

    fn render_project_detail(
        &self,
        project: &ProjectModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme().clone();
        let id = project.id.clone();
        let name = project.name.clone();
        let branch = project.branch.clone();
        let job_url = self.config.project_job_url(project);
        let job_url_text = job_url
            .clone()
            .unwrap_or_else(|| "还没有有效的 Job 地址".to_string());
        let user = self.config.user(&project.user_id).cloned();
        let credentials_ready =
            user.as_ref().is_some_and(JenkinsUser::is_ready) && job_url.is_some();
        let publishing = self.is_publishing(&id);
        let publish_state = self.publish_states.get(&id).cloned();
        let header_background: Background = if let Some(user) = &user {
            let color = user_color(&user.color);
            linear_gradient(
                90.,
                linear_color_stop(color.opacity(0.14), 0.),
                linear_color_stop(color.opacity(0.0), 1.),
            )
        } else {
            theme.background.into()
        };

        let mut root = v_flex().w_full().gap_4();

        root = root.child(
            h_flex()
                .rounded_lg()
                .bg(header_background)
                .p_3()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(div().text_xl().font_semibold().child(name.clone()))
                                .child(
                                    div()
                                        .max_w(px(260.))
                                        .rounded_full()
                                        .bg(theme.secondary)
                                        .px_2()
                                        .py_0p5()
                                        .text_xs()
                                        .font_semibold()
                                        .text_ellipsis()
                                        .child(branch.clone()),
                                )
                                .when_some(user.as_ref(), |this, user| {
                                    this.child(user_chip(user, &theme))
                                }),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("发布构建、跟踪状态，全部在这台电脑上完成。"),
                        ),
                )
                .child(
                    button(SharedString::from(format!("detail-more-{id}")))
                        .ghost()
                        .icon(IconName::Ellipsis)
                        .tooltip("更多操作")
                        .dropdown_menu_with_anchor(Anchor::TopRight, {
                            let edit_id = SharedString::from(id.clone());
                            let delete_id = SharedString::from(id.clone());
                            move |menu, _, _| {
                                menu.item(
                                    PopupMenuItem::new("编辑项目")
                                        .icon(IconName::Settings)
                                        .action(Box::new(EditProjectAction(edit_id.clone()))),
                                )
                                .separator()
                                .item(
                                    PopupMenuItem::new("删除项目")
                                        .icon(IconName::Delete)
                                        .danger()
                                        .action(Box::new(DeleteProjectAction(delete_id.clone()))),
                                )
                            }
                        }),
                ),
        );

        let mut job_card = card(&theme)
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child("JENKINS JOB"),
            )
            .child(
                div()
                    .text_sm()
                    .font_family(theme.mono_font_family.clone())
                    .text_ellipsis()
                    .child(job_url_text),
            );

        if let Some(job_url) = job_url.clone() {
            job_card = job_card.child(
                h_flex()
                    .gap_2()
                    .child(
                        button("open-job")
                            .outline()
                            .small()
                            .icon(IconName::ExternalLink)
                            .label("在 Jenkins 打开")
                            .on_click({
                                let job_url = job_url.clone();
                                move |_, _, cx| cx.open_url(&job_url)
                            }),
                    )
                    .child(
                        button("copy-job")
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .label("复制地址")
                            .on_click(cx.listener({
                                let job_url = job_url.clone();
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        job_url.clone(),
                                    ));
                                    this.notice = Some(Notice::info("Job 地址已复制"));
                                    cx.notify();
                                }
                            })),
                    ),
            );
        } else {
            job_card = job_card.child(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child("请编辑项目，选择一个已配置域名和 Token 的用户。"),
            );
        }

        if project.no_parameters {
            root = root.child(
                card(&theme)
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("发布参数"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("无参数发布：点击发布后不带任何参数，由 Jenkins 使用默认值。"),
                    )
                    .child(
                        button("setup-parameters")
                            .outline()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("修改发布方式")
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, window, cx| {
                                    this.start_edit_project(id.clone(), window, cx);
                                }
                            })),
                    ),
            );
        } else if !project.parameters.is_empty() {
            let mut parameter_card = card(&theme).gap_3().child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("发布参数"),
                    )
                    .child(
                        button(SharedString::from(format!("edit-params-{id}")))
                            .ghost()
                            .small()
                            .label("编辑参数")
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, window, cx| {
                                    this.start_edit_project(id.clone(), window, cx);
                                }
                            })),
                    ),
            );
            for parameter in &project.parameters {
                parameter_card = parameter_card.child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(150.))
                                .flex_shrink_0()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .text_ellipsis()
                                .child(parameter.name.clone()),
                        )
                        .child(if parameter.choices.is_empty() {
                            let project_id = project.id.clone();
                            let parameter_name = parameter.name.clone();
                            let current_value = parameter.value.clone();
                            h_flex()
                                .id(SharedString::from(format!(
                                    "detail-param-text-{}-{}",
                                    project.id, parameter.name
                                )))
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .rounded_md()
                                .px_1()
                                .cursor_pointer()
                                .hover(|this| this.bg(theme.secondary.opacity(0.6)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_edit_parameter(
                                        project_id.clone(),
                                        parameter_name.clone(),
                                        current_value.clone(),
                                        window,
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .font_semibold()
                                        .text_ellipsis()
                                        .child(parameter.value.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("点击修改"),
                                )
                                .into_any_element()
                        } else {
                            let choices = parameter.choices.clone();
                            let project_id = SharedString::from(project.id.clone());
                            let parameter_name = SharedString::from(parameter.name.clone());
                            button(SharedString::from(format!(
                                "detail-param-{}-{}",
                                project.id, parameter.name
                            )))
                            .flex_1()
                            .min_w_0()
                            .outline()
                            .small()
                            // Bold value (via a child, since Button labels
                            // have no weight control) so the chosen
                            // branch/env is hard to misread before publishing.
                            .accessibility_label(parameter.value.clone())
                            .child(div().font_semibold().child(parameter.value.clone()))
                            .dropdown_caret(true)
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu;
                                for value in &choices {
                                    menu = menu.item(PopupMenuItem::new(value.clone()).action(
                                        Box::new(SelectProjectParameterAction {
                                            project_id: project_id.clone(),
                                            name: parameter_name.clone(),
                                            value: SharedString::from(value.clone()),
                                        }),
                                    ));
                                }
                                menu
                            })
                            .into_any_element()
                        })
                        .when(parameter.name == project.branch_parameter, |this| {
                            this.child(Tag::info().small().child("分支"))
                        }),
                );
            }
            root = root.child(parameter_card);
        } else {
            // No saved parameters: without this card the detail page
            // shows no place to choose anything, and Publish goes
            // straight to buildWithParameters with only RELEASE_ENV.
            root = root.child(
                card(&theme)
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("发布参数"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "还没有保存的 Jenkins 参数，发布时会只带默认分支 RELEASE_ENV={branch}。读取参数后可在这里选择分支和环境。"
                            )),
                    )
                    .child(
                        button("setup-parameters")
                            .outline()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("读取并设置参数")
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, window, cx| {
                                    this.start_edit_project(id.clone(), window, cx);
                                }
                            })),
                    ),
            );
        }

        let parameter_count = project.parameters.len();
        let parameter_tag = if project.no_parameters {
            "无参数".to_string()
        } else if parameter_count > 0 {
            format!("{parameter_count} 个参数")
        } else {
            branch.clone()
        };
        let publish_hint = if project.no_parameters {
            "点击发布后不带任何参数请求 Jenkins 构建，全部参数使用 Jenkins 默认值。".to_string()
        } else if parameter_count > 0 {
            format!(
                "点击发布后，Mocie 会请求 Jenkins 的 buildWithParameters，并提交这个项目保存的 {parameter_count} 个参数；当前分支 {branch}。"
            )
        } else {
            format!(
                "点击发布后，Mocie 会请求 Jenkins 的 buildWithParameters，并传入 RELEASE_ENV={branch}。"
            )
        };

        let mut publish_button = button(SharedString::from(format!("publish-{id}")))
            .primary()
            .label(if publishing { "发布中…" } else { "发布" })
            .disabled(!credentials_ready || publishing)
            .when(!credentials_ready || publishing, |this| {
                this.cursor_default()
            });
        publish_button = if publishing {
            publish_button.loading(true)
        } else {
            publish_button.icon(IconName::Play)
        };
        publish_button = publish_button.on_click(cx.listener({
            let id = id.clone();
            move |this, _, window, cx| {
                this.publish(id.clone(), window, cx);
            }
        }));

        let publish_panel = card(&theme)
            .gap_4()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_lg().font_semibold().child("发布"))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div().text_xs().text_color(theme.muted_foreground).child(
                                            if parameter_count > 0 {
                                                "参数"
                                            } else {
                                                "RELEASE_ENV"
                                            },
                                        ),
                                    )
                                    .child(Tag::info().small().child(parameter_tag)),
                            )
                            .child(publish_button),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(publish_hint),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("使用用户"),
                    )
                    .when_some(user.as_ref(), |this, user| {
                        this.child(user_chip(user, &theme))
                    }),
            );

        let mut publish_panel = if let Some(state) = &publish_state {
            publish_panel.child(self.render_publish_state(state, window, cx))
        } else if let Some(last_build) = &project.last_build {
            publish_panel.child(self.render_last_build(last_build, &id, credentials_ready, cx))
        } else {
            publish_panel.child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .rounded_md()
                    .bg(theme.muted.opacity(0.35))
                    .p_3()
                    .child(
                        Icon::new(IconName::Play)
                            .text_color(theme.muted_foreground)
                            .size_5(),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("还没有发布记录。第一次发布后，结果会保存在这里。"),
                    ),
            )
        };

        if !credentials_ready {
            publish_panel = publish_panel.child(
                button("go-settings")
                    .link()
                    .label("补全用户的域名和 Token")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_settings(cx);
                    })),
            );
        }

        publish_panel = publish_panel.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Token 只保存在本机；构建状态每 2 秒轮询一次。"),
        );

        // The Job address is reference info, so its card goes last, after
        // the publish panel.
        root.child(publish_panel).child(job_card)
    }

    fn render_publish_state(
        &self,
        state: &PublishState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (icon, color, title) = match state.phase {
            PublishPhase::Triggering => (None, theme.info, "正在触发构建".to_string()),
            PublishPhase::Queued => (None, theme.info, "已进入 Jenkins 队列".to_string()),
            PublishPhase::Building => (
                None,
                theme.warning,
                format!("构建 #{} 进行中", state.build_number.unwrap_or_default()),
            ),
            PublishPhase::Success => (
                Some(IconName::CircleCheck),
                theme.success,
                format!("构建 #{} 成功", state.build_number.unwrap_or_default()),
            ),
            PublishPhase::Failure => (
                Some(IconName::CircleX),
                theme.danger,
                state
                    .build_number
                    .map(|number| format!("构建 #{number} 失败"))
                    .unwrap_or_else(|| "发布失败".to_string()),
            ),
        };

        let is_running = matches!(
            state.phase,
            PublishPhase::Triggering | PublishPhase::Queued | PublishPhase::Building
        );
        let elapsed = format_duration(state.started_at.elapsed().as_millis() as u64);

        let mut content = h_flex()
            .items_start()
            .gap_3()
            .rounded_md()
            .bg(color.opacity(0.09))
            .border_1()
            .border_color(color.opacity(0.25))
            .p_4()
            .child(
                div()
                    .size_8()
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(color.opacity(0.15))
                    .text_color(color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if let Some(icon) = icon {
                        Icon::new(icon).small().into_any_element()
                    } else {
                        Spinner::new().small().into_any_element()
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(color)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(state.message.clone()),
                    )
                    .when(is_running, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("已等待 {elapsed}")),
                        )
                    }),
            );

        if let Some(url) = &state.build_url {
            let url = url.clone();
            content = content.child(
                button("open-running-build")
                    .outline()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label("打开构建")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }

        let mut root = v_flex().gap_3().child(content);
        if !state.log.is_empty() {
            root = root.child(self.render_build_log(&state.log, cx));
        }

        fade_rise_in(
            root,
            SharedString::from(format!(
                "publish-enter-{:?}-{}",
                state.phase,
                state.build_number.unwrap_or_default()
            )),
            &theme,
            window,
            theme.motion_tokens().duration_fast,
            theme.motion_tokens().distance_short,
        )
    }

    fn render_build_log(&self, log: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let log_text = log.to_string();
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("控制台日志"),
                    )
                    .child(
                        button("copy-build-log")
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .label("复制日志")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(log_text.clone()));
                                this.notice = Some(Notice::success("日志已复制"));
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("build-log")
                    .track_scroll(&self.log_scroll_handle)
                    .w_full()
                    .max_h(px(340.))
                    .overflow_y_scroll()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.4))
                    .p_3()
                    .child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .child(SelectableText::new("build-log-text", log.to_string())),
                    ),
            )
    }

    fn render_last_build(
        &self,
        build: &LastBuild,
        project_id: &str,
        can_view_log: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (icon, color) = match build.result.as_str() {
            "SUCCESS" => (IconName::CircleCheck, theme.success),
            "UNSTABLE" => (IconName::TriangleAlert, theme.warning),
            "ABORTED" => (IconName::CircleX, theme.warning),
            _ => (IconName::CircleX, theme.danger),
        };
        let mut row = h_flex()
            .items_start()
            .gap_3()
            .rounded_md()
            .bg(theme.muted.opacity(0.3))
            .border_1()
            .border_color(theme.border)
            .p_4()
            .child(
                div()
                    .size_8()
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(color.opacity(0.15))
                    .text_color(color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icon).small()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_sm().font_semibold().child(format!(
                        "上次构建 #{} · {}",
                        build.number,
                        result_label(&build.result)
                    )))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{}{}",
                                relative_time(build.timestamp_ms),
                                build
                                    .duration_ms
                                    .map(|duration| format!(
                                        " · 耗时 {}",
                                        format_duration(duration)
                                    ))
                                    .unwrap_or_default()
                            )),
                    ),
            );

        if can_view_log {
            let project_id = project_id.to_string();
            row = row.child(
                button("view-last-build-log")
                    .outline()
                    .small()
                    .icon(IconName::FileText)
                    .label("查看日志")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.view_last_build_log(project_id.clone(), window, cx);
                    })),
            );
        }

        if !build.url.is_empty() {
            let url = build.url.clone();
            row = row.child(
                button("open-last-build")
                    .outline()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label("打开构建")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        row
    }

    fn render_project_form(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let editing = self.editing_project.is_some();
        let title = if editing {
            "编辑项目"
        } else {
            "添加项目"
        };
        let raw_job = self.job_url_input.read(cx).value().to_string();
        let selected_user = self
            .selected_user_id
            .as_deref()
            .and_then(|id| self.config.user(id))
            .cloned();
        let parsed = selected_user
            .as_ref()
            .filter(|user| !user.domain.is_empty())
            .and_then(|user| jenkins::parse_project_job(&raw_job, &user.domain).ok());

        let mut user_row = h_flex().flex_wrap().gap_2();
        if self.config.users.is_empty() {
            user_row = user_row.child(
                v_flex()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted.opacity(0.25))
                    .p_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("还没有 Jenkins 用户。项目必须绑定一个用户才能发布。"),
                    )
                    .child(
                        button("add-user-from-project-form")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("添加 Jenkins 用户")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_add_user(window, cx);
                            })),
                    ),
            );
        } else {
            for user in &self.config.users {
                let selected = self.selected_user_id.as_deref() == Some(user.id.as_str());
                let color = user_color(&user.color);
                let user_id = user.id.clone();
                user_row = user_row.child(
                    div()
                        .id(SharedString::from(format!("project-user-{}", user.id)))
                        .min_w(px(210.))
                        .rounded_md()
                        .border_1()
                        .border_color(if selected { color } else { theme.border })
                        .bg(if selected {
                            color.opacity(0.1)
                        } else {
                            theme.background
                        })
                        .px_3()
                        .py_2()
                        .cursor_pointer()
                        .hover(|this| this.border_color(color))
                        .active(|this| this.opacity(0.85))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.selected_user_id = Some(user_id.clone());
                            if this.auto_project_name {
                                let raw = this.job_url_input.read(cx).value().to_string();
                                let domain = this
                                    .selected_user_id
                                    .as_deref()
                                    .and_then(|id| this.config.user(id))
                                    .map(|user| user.domain.clone())
                                    .unwrap_or_default();
                                if !domain.is_empty()
                                    && let Ok(parsed) = jenkins::parse_project_job(&raw, &domain)
                                {
                                    this.project_name_input.update(cx, |state, cx| {
                                        state.set_value(parsed.name, window, cx);
                                    });
                                }
                            }
                            cx.notify();
                        }))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .size_6()
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(color)
                                        .text_color(white())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .font_semibold()
                                        .child(initial(&user.username)),
                                )
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .child(user.display_name()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(user.host_label()),
                                        ),
                                ),
                        ),
                );
            }
        }

        let parameter_state = if self.no_parameters {
            (
                "无参数发布已开启：保存后直接按 Jenkins 默认值构建".to_string(),
                theme.info,
            )
        } else {
            match &self.parameter_state {
                ParameterState::Idle => (
                    "还没有读取 Jenkins 参数".to_string(),
                    theme.muted_foreground,
                ),
                ParameterState::Loading => ("正在从 Jenkins 读取参数…".to_string(), theme.info),
                ParameterState::Ready if self.draft_parameters.is_empty() => (
                    "这个 Job 没有参数，发布时会使用下面填写的默认分支".to_string(),
                    theme.muted_foreground,
                ),
                ParameterState::Ready => (
                    format!(
                        "已读取 {} 个参数，发布时会一起提交",
                        self.draft_parameters.len()
                    ),
                    theme.success,
                ),
                ParameterState::Error(error) => (error.to_string(), theme.danger),
            }
        };
        let mut fetch_button = button("fetch-parameters")
            .outline()
            .icon(IconName::RefreshCw)
            .label(if matches!(self.parameter_state, ParameterState::Ready) {
                "重新读取参数"
            } else {
                "读取 Jenkins 参数"
            })
            .disabled(self.no_parameters || matches!(self.parameter_state, ParameterState::Loading))
            .when(
                self.no_parameters || matches!(self.parameter_state, ParameterState::Loading),
                |this| this.cursor_default(),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.fetch_parameters(window, cx);
            }));
        if matches!(self.parameter_state, ParameterState::Loading) {
            fetch_button = fetch_button.loading(true);
        }

        let parameter_block = v_flex()
            .gap_2()
            .child(
                Checkbox::new("no-parameters-toggle")
                    .label("无参数发布（不带任何参数，使用 Jenkins 默认值）")
                    .checked(self.no_parameters)
                    .on_click(cx.listener(|this, checked, _, cx| {
                        this.no_parameters = *checked;
                        if this.no_parameters {
                            this.form_error = None;
                        }
                        cx.notify();
                    })),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(fetch_button)
                    .child(
                        div()
                            .text_sm()
                            .text_color(parameter_state.1)
                            .child(parameter_state.0),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("读取后会按这个 Job 的实际参数生成分支/环境选择。"),
            );

        let mut form = Form::new()
            .child(
                Field::new()
                    .label("Jenkins 用户")
                    .required(true)
                    .description("项目必须属于一个用户，发布时使用该用户的域名和 Token。")
                    .child(user_row),
            )
            .child(
                Field::new()
                    .label("Job 连接")
                    .required(true)
                    .description(
                        "可粘贴完整浏览器地址，或只填 /view/.../job/...；域名由所选用户决定。",
                    )
                    .child(Input::new(&self.job_url_input).cleanable(true)),
            )
            .child(
                Field::new()
                    .label("项目名称")
                    .description("留空时默认使用 Job 名称。")
                    .child(Input::new(&self.project_name_input)),
            )
            .child(
                Field::new()
                    .label("Jenkins 参数")
                    .description("每个项目的参数可能不同；先读取再选择分支。")
                    .child(parameter_block),
            );

        if self.no_parameters {
            // No branch/parameter fields: Jenkins defaults apply.
        } else if self.draft_parameters.is_empty() {
            form = form.child(
                Field::new()
                    .label("默认发布分支")
                    .description("这个 Job 没有读取到参数时，发布时发送 RELEASE_ENV。")
                    .child(Input::new(&self.branch_input)),
            );
        } else {
            for parameter in &self.draft_parameters {
                let label = if parameter.is_branch {
                    format!("{} · 分支", parameter.name)
                } else {
                    parameter.name.clone()
                };
                let field = match parameter.kind {
                    DraftParameterKind::Choice => {
                        let choices = parameter.choices.clone();
                        let action_name = SharedString::from(parameter.name.clone());
                        Field::new().label(label).child(
                            button(SharedString::from(format!("parameter-{}", parameter.name)))
                                .w_full()
                                .outline()
                                .label(parameter.value.clone())
                                .dropdown_caret(true)
                                .dropdown_menu(move |menu, _, _| {
                                    let mut menu = menu;
                                    for value in &choices {
                                        menu = menu.item(PopupMenuItem::new(value.clone()).action(
                                            Box::new(SelectParameterAction {
                                                name: action_name.clone(),
                                                value: SharedString::from(value.clone()),
                                            }),
                                        ));
                                    }
                                    menu
                                }),
                        )
                    }
                    DraftParameterKind::Text | DraftParameterKind::Password => {
                        let input = parameter.input.as_ref();
                        let control = if let Some(input) = input {
                            Input::new(input).cleanable(true).into_any_element()
                        } else {
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(parameter.value.clone())
                                .into_any_element()
                        };
                        Field::new().label(label).child(control)
                    }
                };
                form = form.child(field);
            }
        }

        if let Some(error) = &self.form_error {
            form = form.child(
                Field::new().label_indent(false).child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(error.clone()),
                ),
            );
        }

        form = form.footer(
            h_flex()
                .w_full()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    button("cancel-project-form")
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.screen = Screen::Projects;
                            this.form_error = None;
                            cx.notify();
                        })),
                )
                .child(
                    button("save-project")
                        .primary()
                        .label(if editing {
                            "保存修改"
                        } else {
                            "添加项目"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_project(window, cx);
                        })),
                ),
        );

        let mut root =
            v_flex().w_full().gap_4().child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_xl().font_semibold().child(title))
                            .child(div().text_sm().text_color(theme.muted_foreground).child(
                                "Mocie 只保存 Job 的必要地址，不会复制或改写 Jenkins 配置。",
                            )),
                    )
                    .child(
                        button("back-from-form")
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .label("返回")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.screen = Screen::Projects;
                                this.form_error = None;
                                cx.notify();
                            })),
                    ),
            );

        root = root.child(card(&theme).child(form));

        if let (Some(user), Some(parsed)) = (&selected_user, parsed) {
            root = root.child(
                card(&theme)
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("将保存的 Job 地址"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_family(theme.mono_font_family.clone())
                            .child(format!("{}{}", user.domain, parsed.path)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "用户：{} · 域名：{} · 项目名称：{}",
                                user.display_name(),
                                user.domain,
                                parsed.name
                            )),
                    ),
            );
        }

        root
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let config_path = self.config_path.display().to_string();

        let mut users_card = card(&theme).gap_4();
        if self.config.users.is_empty() {
            users_card = users_card
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("还没有 Jenkins 用户。每个项目都必须绑定一个用户。"),
                )
                .child(
                    button("settings-add-first-user")
                        .primary()
                        .icon(IconName::Plus)
                        .label("添加 Jenkins 用户")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_add_user(window, cx);
                        })),
                );
        } else {
            for (index, user) in self.config.users.iter().enumerate() {
                if index > 0 {
                    users_card = users_card.child(div().h_px().bg(theme.border));
                }
                let color = user_color(&user.color);
                let project_count = self.config.user_project_count(&user.id);
                let user_id = user.id.clone();
                let user_name = user.display_name();
                let token_state = if user.token.is_empty() {
                    ("未配置 Token", theme.danger)
                } else {
                    ("Token 已保存", theme.success)
                };
                let domain_label = if user.domain.is_empty() {
                    "未配置域名".to_string()
                } else {
                    user.host_label()
                };
                let domain_color = if user.domain.is_empty() {
                    theme.danger
                } else {
                    theme.muted_foreground
                };

                users_card = users_card.child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .size_9()
                                .flex_shrink_0()
                                .rounded_md()
                                .bg(color)
                                .text_color(white())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .font_semibold()
                                .child(initial(&user.username)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_semibold()
                                                .child(user_name.clone()),
                                        )
                                        .child(
                                            Tag::secondary()
                                                .small()
                                                .child(format!("{project_count} 个项目")),
                                        ),
                                )
                                .child(div().text_xs().text_color(domain_color).child(domain_label))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(token_state.1)
                                        .child(token_state.0),
                                ),
                        )
                        .child(
                            button(SharedString::from(format!("edit-user-{user_id}")))
                                .ghost()
                                .small()
                                .label("编辑")
                                .on_click(cx.listener({
                                    let user_id = user_id.clone();
                                    move |this, _, window, cx| {
                                        this.start_edit_user(user_id.clone(), window, cx);
                                    }
                                })),
                        )
                        .child(
                            button(SharedString::from(format!("delete-user-{user_id}")))
                                .ghost()
                                .danger()
                                .small()
                                .icon(IconName::Delete)
                                .label("删除")
                                .on_click(cx.listener({
                                    let user_id = user_id.clone();
                                    let user_name = user_name.clone();
                                    move |this, _, window, cx| {
                                        this.confirm_delete_user(
                                            user_id.clone(),
                                            user_name.clone(),
                                            window,
                                            cx,
                                        );
                                    }
                                })),
                        ),
                );
            }
        }

        v_flex()
            .w_full()
            .gap_4()
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_xl().font_semibold().child("设置"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("每个 Jenkins 用户有独立的域名、Token 和颜色。"),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                button("settings-back-to-projects")
                                    .ghost()
                                    .icon(IconName::ChevronLeft)
                                    .label("返回项目")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.screen = Screen::Projects;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("settings-add-user")
                                    .primary()
                                    .icon(IconName::Plus)
                                    .label("添加用户")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.start_add_user(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(users_card)
            .child(
                card(&theme)
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Info).small().text_color(theme.info))
                            .child(div().text_sm().font_semibold().child("系统通知")),
                    )
                    .child(
                        div().text_xs().text_color(theme.muted_foreground).child(
                            "发布成功或失败时会弹出系统通知。如果收不到通知横幅，可先发送测试通知，或在系统设置中确认已开启 Mocie 的通知权限。",
                        ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                button("test-notification")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Play)
                                    .label("发送测试通知")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.send_test_notification(cx);
                                    })),
                            )
                            .when(cfg!(target_os = "macos"), |this| {
                                this.child(
                                    button("open-notification-settings")
                                        .ghost()
                                        .small()
                                        .icon(IconName::ExternalLink)
                                        .label("打开系统通知设置")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_notification_settings(cx);
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                card(&theme)
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Info).small().text_color(theme.info))
                            .child(div().text_sm().font_semibold().child("本地存储")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("配置保存在："),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_family(theme.mono_font_family.clone())
                            .child(config_path.clone()),
                    )
                    .child(
                        div().text_xs().text_color(theme.muted_foreground).child(
                            "Token 以明文保存在这个文件里，文件权限为 600（仅当前用户可读）。",
                        ),
                    )
                    .child(
                        div().text_xs().text_color(theme.muted_foreground).child(
                            "导出会保存一份不含 Token 的配置 JSON 文件；同事导入后补上各自的 Token 即可使用。",
                        ),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                button("copy-config-path")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Copy)
                                    .label("复制配置路径")
                                    .on_click(cx.listener({
                                        let config_path = config_path.clone();
                                        move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                config_path.clone(),
                                            ));
                                            this.notice =
                                                Some(Notice::info("配置路径已复制"));
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                button("export-config")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowDown)
                                    .label("导出配置（不含 Token）")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_config(cx);
                                    })),
                            )
                            .child(
                                button("import-config")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .label("导入配置")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_import(window, cx);
                                    })),
                            )
                            .child(
                                button("about-mocie")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Info)
                                    .label("关于")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_about(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_user_form(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let editing = self.editing_user.is_some();
        let title = if editing {
            "编辑用户"
        } else {
            "添加用户"
        };
        let username = self.user_username_input.read(cx).value().trim().to_string();
        let raw_domain = self.user_domain_input.read(cx).value().trim().to_string();
        let normalized_domain = jenkins::normalize_domain(&raw_domain).ok();
        let token_url = normalized_domain
            .as_ref()
            .map(|domain| token_config_url(domain, &username));

        let token_help = if let Some(url) = token_url {
            let open_url = url.clone();
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format!("获取 API Token：{url} → API Token")),
                )
                .child(
                    button("open-token-config-from-user-form")
                        .link()
                        .small()
                        .icon(IconName::ExternalLink)
                        .label("打开 Jenkins 的 Token 配置页")
                        .on_click(move |_, _, cx| cx.open_url(&open_url)),
                )
        } else {
            v_flex().child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("填写有效的 Jenkins 域名和用户名后，这里会显示 Token 获取地址。"),
            )
        };

        let mut palette = h_flex().gap_2();
        for hex in USER_COLORS {
            let hex = hex.to_string();
            let color = user_color(&hex);
            let selected = self.user_color == hex;
            let next = hex.clone();
            palette = palette.child(
                div()
                    .id(SharedString::from(format!("user-color-{hex}")))
                    .size_7()
                    .rounded_full()
                    .bg(color)
                    .border_2()
                    .border_color(if selected {
                        theme.foreground
                    } else {
                        theme.border
                    })
                    .cursor_pointer()
                    .hover(|this| {
                        this.border_color(if selected {
                            theme.foreground
                        } else {
                            theme.foreground.opacity(0.55)
                        })
                    })
                    .active(|this| this.opacity(0.85))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.user_color = next.clone();
                        cx.notify();
                    })),
            );
        }

        let mut form = Form::new()
            .child(
                Field::new()
                    .label("Jenkins 用户名")
                    .required(true)
                    .description("用于 Basic Auth，也会出现在 Token 获取地址里。")
                    .child(Input::new(&self.user_username_input).cleanable(true)),
            )
            .child(
                Field::new()
                    .label("昵称")
                    .description("列表显示用；留空时显示 Jenkins 用户名。")
                    .child(Input::new(&self.user_nickname_input).cleanable(true)),
            )
            .child(
                Field::new()
                    .label("Jenkins 域名")
                    .required(true)
                    .description("只填 https://host，不要带路径；Job 和 Token 都使用这个域名。")
                    .child(Input::new(&self.user_domain_input).cleanable(true)),
            )
            .child(
                Field::new()
                    .label("API Token")
                    .required(true)
                    .description("只保存在本机配置文件，不会上传到其他服务。")
                    .child(
                        Input::new(&self.user_token_input)
                            .content_type(InputContentType::Password)
                            .mask_toggle(),
                    ),
            )
            .child(
                Field::new()
                    .label("颜色")
                    .description("用于项目列表和用户标识。")
                    .child(
                        h_flex().items_center().gap_3().child(palette).child(
                            div()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.muted_foreground)
                                .child(self.user_color.clone()),
                        ),
                    ),
            )
            .child(Field::new().label_indent(false).child(token_help));

        if let Some(error) = &self.user_form_error {
            form = form.child(
                Field::new().label_indent(false).child(
                    div()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(error.clone()),
                ),
            );
        }

        form = form.footer(
            h_flex()
                .w_full()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    button("cancel-user-form")
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.screen = Screen::Settings;
                            this.user_form_error = None;
                            cx.notify();
                        })),
                )
                .child(
                    button("save-user")
                        .primary()
                        .label(if editing {
                            "保存修改"
                        } else {
                            "添加用户"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_user(cx);
                        })),
                ),
        );

        v_flex()
            .w_full()
            .gap_4()
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_xl().font_semibold().child(title))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("一个用户对应一个 Jenkins 域名和一组凭据。"),
                            ),
                    )
                    .child(
                        button("back-from-user-form")
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .label("返回")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.screen = Screen::Settings;
                                this.user_form_error = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(card(&theme).child(form))
    }
}

impl Render for MocieApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut root = v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(Self::on_edit_project_action))
            .on_action(cx.listener(Self::on_delete_project_action))
            .on_action(cx.listener(Self::on_select_parameter))
            .on_action(cx.listener(Self::on_select_project_parameter));

        // macOS and Windows hide the native title bar for a custom one. Linux
        // keeps server-side decorations, so rendering ours there would stack
        // two title bars.
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            root = root.child(self.render_title_bar(cx));
        }

        root.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .child(self.render_mailbox_list(window, cx))
                .child(self.render_content(window, cx)),
        )
    }
}

/// Every button in Mocie uses the pointing-hand cursor.
///
/// GPUI Kit's `Button` deliberately uses the default arrow except for
/// link/text variants, so route all buttons through here instead of
/// `Button::new` to keep the cursor (and future button defaults) consistent.
/// Disabled or loading buttons override this back to `cursor_default` at
/// their call site.
fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id).cursor_pointer()
}

/// One-shot entrance: fade in while rising `distance` into place.
///
/// Timing and easing come from the theme's motion tokens. The animation ID
/// is the caller's stable element identity, so re-renders do not restart it,
/// while a new ID (screen change, new notice, publish phase…) replays it.
/// GPUI renders the end state immediately when reduced motion is on.
fn fade_rise_in<E>(
    element: E,
    id: SharedString,
    theme: &Theme,
    window: &Window,
    duration: Duration,
    distance: Rems,
) -> AnimationElement<E>
where
    E: Styled + IntoElement + 'static,
{
    let motion = theme.motion_tokens();
    let easing = motion.easing_enter.clone();
    let rise = distance.to_pixels(window.rem_size());
    element.with_animation(
        id,
        Animation::new(duration).with_easing(move |delta| easing.sample(delta)),
        move |element, delta| element.opacity(delta).mt(rise * (1. - delta)),
    )
}

fn user_color(hex: &str) -> Hsla {
    let value = u32::from_str_radix(hex.trim().trim_start_matches('#'), 16).unwrap_or(0x4F8EF7);
    rgb(value).into()
}

fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|character| character.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string())
}

fn user_chip(user: &JenkinsUser, theme: &Theme) -> Div {
    let color = user_color(&user.color);
    h_flex()
        .items_center()
        .gap_1()
        .rounded_full()
        .bg(color.opacity(0.12))
        .px_2()
        .py_1()
        .child(div().size_2().rounded_full().bg(color))
        .child(
            div()
                .text_xs()
                .font_medium()
                .text_color(theme.foreground)
                .child(user.display_name()),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(user.host_label()),
        )
}

fn card(theme: &Theme) -> Div {
    div()
        .w_full()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .p_4()
        .flex()
        .flex_col()
}

fn token_config_url(domain: &str, username: &str) -> String {
    let domain = domain.trim_end_matches('/');
    if username.trim().is_empty() {
        format!("{domain}/user/<user-name>/configure")
    } else {
        let encoded = utf8_percent_encode(username.trim(), NON_ALPHANUMERIC);
        format!("{domain}/user/{encoded}/configure")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_url_uses_live_username() {
        assert_eq!(
            token_config_url("https://jenkins.example.com", "alice"),
            "https://jenkins.example.com/user/alice/configure"
        );
        assert_eq!(
            token_config_url("https://jenkins.example.com/", ""),
            "https://jenkins.example.com/user/<user-name>/configure"
        );
    }
}
