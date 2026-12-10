use std::collections::HashMap;

use serde::{Deserialize, Serialize};

pub const DEFAULT_BRANCH: &str = "sandbox";
pub const DEFAULT_USER_COLOR: &str = "#4F8EF7";

pub const USER_COLORS: &[&str] = &[
    "#4F8EF7", "#22A06B", "#E8823A", "#8B5CF6", "#E05C8A", "#0FA3A3", "#D9534F", "#C99A2E",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub users: Vec<JenkinsUser>,
    pub projects: Vec<Project>,
    /// Last selected user id, persisted so reopening the window restores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_user_id: Option<String>,
    /// Legacy single-user credentials from schema version 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jenkins: Option<JenkinsSettings>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct JenkinsSettings {
    pub username: String,
    pub token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct JenkinsUser {
    pub id: String,
    pub nickname: String,
    pub username: String,
    pub token: String,
    /// Jenkins origin, for example `https://jenkins.example.com`.
    pub domain: String,
    /// `#RRGGBB` from [`USER_COLORS`].
    pub color: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub user_id: String,
    /// Job path on the user's Jenkins, ending at `/job/<project>`.
    pub job_path: String,
    pub name: String,
    pub branch: String,
    /// Jenkins parameter that represents the release branch, if the job defines one.
    pub branch_parameter: String,
    /// Every parameter value used when triggering this project.
    pub parameters: Vec<ProjectParameter>,
    pub created_at_ms: i64,
    /// Last publish trigger or parameter change, for recency sorting.
    /// 0 in configs written before this was recorded.
    #[serde(default)]
    pub last_used_at_ms: i64,
    /// Publish without submitting any parameters; Jenkins applies the
    /// defaults of whatever parameters the job defines.
    #[serde(default)]
    pub no_parameters: bool,
    pub last_build: Option<LastBuild>,
    /// Legacy full URL from schema version 1.
    #[serde(rename = "job_url", default, skip_serializing_if = "Option::is_none")]
    pub legacy_job_url: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectParameter {
    pub name: String,
    pub value: String,
    /// Known selectable values, for parameters fetched from Jenkins.
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LastBuild {
    pub number: u64,
    pub result: String,
    pub url: String,
    pub timestamp_ms: i64,
    pub duration_ms: Option<u64>,
}

impl Default for JenkinsUser {
    fn default() -> Self {
        Self {
            id: String::new(),
            nickname: String::new(),
            username: String::new(),
            token: String::new(),
            domain: String::new(),
            color: DEFAULT_USER_COLOR.to_string(),
        }
    }
}

impl Default for Project {
    fn default() -> Self {
        Self {
            id: String::new(),
            user_id: String::new(),
            job_path: String::new(),
            name: String::new(),
            branch: DEFAULT_BRANCH.to_string(),
            branch_parameter: "RELEASE_ENV".to_string(),
            parameters: Vec::new(),
            created_at_ms: 0,
            last_used_at_ms: 0,
            no_parameters: false,
            last_build: None,
            legacy_job_url: None,
        }
    }
}

impl JenkinsUser {
    pub fn normalize(&mut self) {
        if self.id.trim().is_empty() {
            self.id = uuid::Uuid::new_v4().to_string();
        }
        self.username = self.username.trim().to_string();
        self.nickname = self.nickname.trim().to_string();
        self.token = self.token.trim().to_string();
        self.domain = if self.domain.trim().is_empty() {
            String::new()
        } else {
            crate::jenkins::normalize_domain(&self.domain)
                .unwrap_or_else(|_| self.domain.trim().trim_end_matches('/').to_string())
        };
        if !is_valid_hex_color(&self.color) {
            self.color = DEFAULT_USER_COLOR.to_string();
        }
    }

    pub fn is_ready(&self) -> bool {
        !self.username.is_empty() && !self.token.is_empty() && !self.domain.is_empty()
    }

    pub fn display_name(&self) -> String {
        if !self.nickname.trim().is_empty() {
            self.nickname.trim().to_string()
        } else if self.username.is_empty() {
            "未命名用户".to_string()
        } else {
            self.username.clone()
        }
    }

    pub fn host_label(&self) -> String {
        if self.domain.is_empty() {
            "未配置域名".to_string()
        } else {
            self.domain
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .to_string()
        }
    }
}

impl Project {
    /// Most recent activity timestamp: last publish/parameter change,
    /// last build result, or creation time, whichever is newest.
    pub fn recency_ms(&self) -> i64 {
        self.last_used_at_ms
            .max(
                self.last_build
                    .as_ref()
                    .map_or(0, |build| build.timestamp_ms),
            )
            .max(self.created_at_ms)
    }
}

impl Config {
    pub fn normalize(&mut self) {
        self.schema_version = 2;

        for user in &mut self.users {
            user.normalize();
        }

        let legacy_settings = self.jenkins.take();
        let mut legacy_projects = Vec::new();
        for (index, project) in self.projects.iter_mut().enumerate() {
            if let Some(url) = project.legacy_job_url.take() {
                legacy_projects.push((index, url));
            }
        }

        // A schema v1 config might have projects on several Jenkins domains.
        // Give each domain its own user so nothing is silently mixed up.
        let mut migrated_domains: Vec<(String, String)> = Vec::new();
        for (_, raw_url) in &legacy_projects {
            let Ok(parsed) = crate::jenkins::parse_job_url(raw_url) else {
                continue;
            };
            if migrated_domains
                .iter()
                .any(|(origin, _)| origin == &parsed.origin)
            {
                continue;
            }
            let existing = self
                .users
                .iter()
                .find(|user| user.domain == parsed.origin)
                .map(|user| user.id.clone());
            let user_id = if let Some(user_id) = existing {
                user_id
            } else {
                let user = JenkinsUser {
                    id: uuid::Uuid::new_v4().to_string(),
                    nickname: String::new(),
                    username: legacy_settings
                        .as_ref()
                        .map(|settings| settings.username.clone())
                        .unwrap_or_default(),
                    token: legacy_settings
                        .as_ref()
                        .map(|settings| settings.token.clone())
                        .unwrap_or_default(),
                    domain: parsed.origin.clone(),
                    color: next_user_color(self.users.len()),
                };
                let user_id = user.id.clone();
                self.users.push(user);
                user_id
            };
            migrated_domains.push((parsed.origin, user_id));
        }

        for (index, raw_url) in legacy_projects {
            let Ok(parsed) = crate::jenkins::parse_job_url(&raw_url) else {
                continue;
            };
            let Some(user_id) = migrated_domains
                .iter()
                .find(|(origin, _)| origin == &parsed.origin)
                .map(|(_, user_id)| user_id.clone())
            else {
                continue;
            };
            let project = &mut self.projects[index];
            project.user_id = user_id;
            project.job_path = parsed.path;
            if project.name.trim().is_empty() {
                project.name = parsed.name;
            }
        }

        if self.users.is_empty()
            && let Some(settings) = legacy_settings
            && (!settings.username.trim().is_empty() || !settings.token.trim().is_empty())
        {
            self.users.push(JenkinsUser {
                id: uuid::Uuid::new_v4().to_string(),
                nickname: String::new(),
                username: settings.username,
                token: settings.token,
                domain: String::new(),
                color: DEFAULT_USER_COLOR.to_string(),
            });
        }

        for (index, user) in self.users.iter_mut().enumerate() {
            user.normalize();
            if !is_valid_hex_color(&user.color) {
                user.color = USER_COLORS[index % USER_COLORS.len()].to_string();
            }
        }

        for project in &mut self.projects {
            if project.id.trim().is_empty() {
                project.id = uuid::Uuid::new_v4().to_string();
            }
            if project.branch.trim().is_empty() {
                project.branch = DEFAULT_BRANCH.to_string();
            }
            if project.branch_parameter.trim().is_empty() {
                project.branch_parameter = "RELEASE_ENV".to_string();
            }
            for parameter in &mut project.parameters {
                parameter.name = parameter.name.trim().to_string();
                parameter.value = parameter.value.trim().to_string();
            }
            if let Some(branch_parameter) = project
                .parameters
                .iter()
                .find(|parameter| parameter.name == project.branch_parameter)
                .map(|parameter| parameter.value.clone())
                && !branch_parameter.is_empty()
            {
                project.branch = branch_parameter;
            }
            if project.created_at_ms == 0 {
                project.created_at_ms = now_ms();
            }
            project.job_path = project.job_path.trim().to_string();
            if !project.job_path.is_empty() && !project.job_path.starts_with('/') {
                project.job_path.insert(0, '/');
            }
            if project.name.trim().is_empty() {
                project.name = job_name_from_path(&project.job_path).unwrap_or_else(|| {
                    crate::jenkins::parse_job_url(&project.job_path)
                        .map(|parsed| parsed.name)
                        .unwrap_or_else(|_| "未命名项目".to_string())
                });
            }
            if project.user_id.trim().is_empty() && self.users.len() == 1 {
                project.user_id = self.users[0].id.clone();
            }
            if let Some(last_build) = &mut project.last_build {
                last_build.result = last_build.result.to_ascii_uppercase();
            }
        }

        if let Some(active_id) = &self.active_user_id
            && !self.users.iter().any(|user| user.id == *active_id)
        {
            self.active_user_id = None;
        }
    }

    pub fn user(&self, id: &str) -> Option<&JenkinsUser> {
        self.users.iter().find(|user| user.id == id)
    }

    pub fn user_mut(&mut self, id: &str) -> Option<&mut JenkinsUser> {
        self.users.iter_mut().find(|user| user.id == id)
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == id)
    }

    pub fn project_mut(&mut self, id: &str) -> Option<&mut Project> {
        self.projects.iter_mut().find(|project| project.id == id)
    }

    pub fn project_job_url(&self, project: &Project) -> Option<String> {
        let user = self.user(&project.user_id)?;
        if user.domain.is_empty() || project.job_path.is_empty() {
            return None;
        }
        Some(format!("{}{}", user.domain, project.job_path))
    }

    pub fn user_project_count(&self, user_id: &str) -> usize {
        self.projects
            .iter()
            .filter(|project| project.user_id == user_id)
            .count()
    }

    /// Projects of one user, most recently active first (see
    /// [`Project::recency_ms`]); ties break toward newer creation,
    /// then name, so ordering is stable across runs.
    pub fn sorted_projects_for_user(&self, user_id: &str) -> Vec<&Project> {
        let mut projects: Vec<&Project> = self
            .projects
            .iter()
            .filter(|project| project.user_id == user_id)
            .collect();
        projects.sort_by(|a, b| {
            b.recency_ms()
                .cmp(&a.recency_ms())
                .then_with(|| b.created_at_ms.cmp(&a.created_at_ms))
                .then_with(|| a.name.cmp(&b.name))
        });
        projects
    }

    /// Projects of one user filtered by a fuzzy search query (matching
    /// project name, job path, and branch). Empty query preserves the
    /// normal recency order; non-empty query ranks stronger matches first
    /// and breaks ties by recency.
    pub fn filter_projects_for_user(&self, user_id: &str, query: &str) -> Vec<&Project> {
        let sorted = self.sorted_projects_for_user(user_id);
        let query = query.trim();
        if query.is_empty() {
            return sorted;
        }
        let mut scored: Vec<(i32, usize, &Project)> = sorted
            .into_iter()
            .enumerate()
            .filter_map(|(index, project)| {
                project_fuzzy_score(project, query).map(|score| (score, index, project))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, project)| project).collect()
    }

    pub fn next_user_color(&self) -> String {
        next_user_color(self.users.len())
    }

    /// JSON snapshot that is safe to share with colleagues: every user's
    /// token is blanked, everything else (users, projects, parameters,
    /// last builds) is unchanged. Legacy single-user settings, which only
    /// exist before the first normalize, are dropped instead of exported.
    pub fn export_json(&self) -> String {
        let mut exported = self.clone();
        for user in &mut exported.users {
            user.token.clear();
        }
        exported.active_user_id = None;
        exported.jenkins = None;
        serde_json::to_string_pretty(&exported).expect("config always serializes")
    }

    /// Merge an imported config (typically an export with blank tokens)
    /// into this one without clobbering anything already here.
    ///
    /// Imported users and projects always receive fresh ids, so importing
    /// the same export twice — or into a machine that already has the
    /// original config — cannot create id collisions. A user whose domain
    /// and username already exist is reused as-is (its locally stored
    /// token is kept), and a project already present under the resolved
    /// user (same job path) is skipped. Projects pointing at a user the
    /// import does not contain are skipped.
    pub fn import_merge(&mut self, mut imported: Config) -> ImportSummary {
        imported.normalize();
        let mut summary = ImportSummary::default();
        let mut user_ids: HashMap<String, String> = HashMap::new();

        for mut user in imported.users {
            let reused = if user.username.is_empty() {
                None
            } else {
                self.users
                    .iter()
                    .find(|existing| {
                        existing.domain == user.domain && existing.username == user.username
                    })
                    .map(|existing| existing.id.clone())
            };
            if let Some(existing_id) = reused {
                user_ids.insert(user.id.clone(), existing_id);
                summary.users_reused += 1;
                continue;
            }
            let new_id = uuid::Uuid::new_v4().to_string();
            user_ids.insert(user.id.clone(), new_id.clone());
            user.id = new_id;
            self.users.push(user);
            summary.users_added += 1;
        }

        for mut project in imported.projects {
            let Some(user_id) = user_ids.get(&project.user_id).cloned() else {
                summary.projects_skipped += 1;
                continue;
            };
            if !project.job_path.is_empty()
                && self.projects.iter().any(|existing| {
                    existing.user_id == user_id && existing.job_path == project.job_path
                })
            {
                summary.projects_skipped += 1;
                continue;
            }
            project.id = uuid::Uuid::new_v4().to_string();
            project.user_id = user_id;
            self.projects.push(project);
            summary.projects_added += 1;
        }

        summary
    }
}

/// What a single [`Config::import_merge`] call changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub users_added: usize,
    /// Imported users matched an existing domain+username and were mapped
    /// onto it instead of being duplicated.
    pub users_reused: usize,
    pub projects_added: usize,
    /// Imported projects skipped as duplicates or because their user was
    /// not part of the import.
    pub projects_skipped: usize,
}

/// Fuzzy match a single whitespace-free token against a candidate string.
/// Returns `Some(score)` when every character of `token` appears in
/// `candidate` in order (case-insensitive), favoring exact substrings,
/// prefix/word-boundary matches, and consecutive character runs.
pub fn fuzzy_match_token(token: &str, candidate: &str) -> Option<i32> {
    let query_chars: Vec<char> = token.to_lowercase().chars().collect();
    if query_chars.is_empty() {
        return Some(0);
    }
    let cand_lower = candidate.to_lowercase();
    let cand_chars: Vec<char> = cand_lower.chars().collect();

    let mut qi = 0usize;
    let mut score: i32 = 0;
    let mut prev_match: Option<usize> = None;

    for (ci, &ch) in cand_chars.iter().enumerate() {
        if ch == query_chars[qi] {
            score += 10;
            if let Some(prev) = prev_match {
                if ci == prev + 1 {
                    score += 15;
                } else {
                    score -= (ci - prev - 1).min(10) as i32;
                }
            }
            if ci == 0 || matches!(cand_chars[ci - 1], '-' | '_' | '/' | '.' | ' ') {
                score += 20;
            }
            prev_match = Some(ci);
            qi += 1;
            if qi == query_chars.len() {
                break;
            }
        }
    }

    if qi < query_chars.len() {
        return None;
    }

    let token_lower = token.to_lowercase();
    if let Some(pos) = cand_lower.find(&token_lower) {
        score += 100;
        if pos == 0 {
            score += 30;
        }
    }

    Some(score)
}

fn project_fuzzy_score(project: &Project, query: &str) -> Option<i32> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(0);
    }

    let mut total = 0;
    for token in tokens {
        let best = [
            fuzzy_match_token(token, &project.name).map(|s| s + 50),
            fuzzy_match_token(token, &project.job_path),
            fuzzy_match_token(token, &project.branch),
        ]
        .into_iter()
        .flatten()
        .max()?;
        total += best;
    }
    Some(total)
}

pub fn next_user_color(index: usize) -> String {
    USER_COLORS[index % USER_COLORS.len()].to_string()
}

pub fn is_valid_hex_color(color: &str) -> bool {
    let color = color.trim();
    let Some(hex) = color.strip_prefix('#') else {
        return false;
    };
    hex.len() == 6 && hex.chars().all(|character| character.is_ascii_hexdigit())
}

fn job_name_from_path(path: &str) -> Option<String> {
    let path = path.trim_end_matches('/');
    let name = path.rsplit('/').next()?;
    if name.is_empty() || name == "job" {
        None
    } else {
        Some(name.to_string())
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

pub fn relative_time(timestamp_ms: i64) -> String {
    if timestamp_ms <= 0 {
        return "未知时间".to_string();
    }
    let seconds = ((now_ms() - timestamp_ms).max(0) / 1000) as u64;
    if seconds < 45 {
        "刚刚".to_string()
    } else if seconds < 3600 {
        format!("{} 分钟前", (seconds + 30) / 60)
    } else if seconds < 86_400 {
        format!("{} 小时前", seconds / 3600)
    } else if seconds < 86_400 * 30 {
        format!("{} 天前", seconds / 86_400)
    } else {
        format!("{} 个月前", seconds / (86_400 * 30))
    }
}

pub fn format_duration(duration_ms: u64) -> String {
    let seconds = duration_ms / 1000;
    if seconds < 60 {
        format!("{seconds} 秒")
    } else if seconds < 3600 {
        format!("{} 分 {} 秒", seconds / 60, seconds % 60)
    } else {
        format!("{} 小时 {} 分", seconds / 3600, (seconds % 3600) / 60)
    }
}

pub fn result_label(result: &str) -> &'static str {
    match result {
        "SUCCESS" => "成功",
        "FAILURE" => "失败",
        "UNSTABLE" => "不稳定",
        "ABORTED" => "已中止",
        "NOT_BUILT" => "未构建",
        _ => "未知",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_single_user_config() {
        let json = r#"{
            "schema_version": 1,
            "jenkins": {"username": "alice", "token": "secret"},
            "projects": [
                {"id": "p1", "job_url": "https://jenkins.example.com/view/team/job/web", "name": "web", "branch": "sandbox"},
                {"id": "p2", "job_url": "https://jenkins.example.com/job/api", "name": "api", "branch": "sandbox"}
            ]
        }"#;
        let mut config: Config = serde_json::from_str(json).unwrap();
        config.normalize();

        assert_eq!(config.schema_version, 2);
        assert_eq!(config.users.len(), 1);
        assert_eq!(config.users[0].username, "alice");
        assert_eq!(config.users[0].token, "secret");
        assert_eq!(config.users[0].domain, "https://jenkins.example.com");
        assert_eq!(config.projects.len(), 2);
        assert_eq!(config.projects[0].user_id, config.users[0].id);
        assert_eq!(config.projects[0].job_path, "/view/team/job/web");
        assert_eq!(config.projects[1].job_path, "/job/api");
        assert!(config.projects[0].legacy_job_url.is_none());
    }

    #[test]
    fn keeps_multiple_users_and_projects_apart() {
        let mut config = Config {
            users: vec![
                JenkinsUser {
                    id: "u1".into(),
                    nickname: "Alice".into(),
                    username: "alice".into(),
                    token: "t1".into(),
                    domain: "https://one.example.com".into(),
                    color: "#22A06B".into(),
                },
                JenkinsUser {
                    id: "u2".into(),
                    nickname: String::new(),
                    username: "bob".into(),
                    token: "t2".into(),
                    domain: "https://two.example.com".into(),
                    color: "#E8823A".into(),
                },
            ],
            projects: vec![
                Project {
                    id: "p1".into(),
                    user_id: "u1".into(),
                    job_path: "/job/web".into(),
                    name: "web".into(),
                    branch: "sandbox".into(),
                    ..Default::default()
                },
                Project {
                    id: "p2".into(),
                    user_id: "u2".into(),
                    job_path: "/view/team/job/api".into(),
                    name: "api".into(),
                    branch: "sandbox".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        config.normalize();

        assert_eq!(config.user_project_count("u1"), 1);
        assert_eq!(config.user_project_count("u2"), 1);
        assert_eq!(config.users[0].display_name(), "Alice");
        assert_eq!(config.users[1].display_name(), "bob");
        assert_eq!(
            config.project_job_url(&config.projects[0]).as_deref(),
            Some("https://one.example.com/job/web")
        );
        assert_eq!(
            config.project_job_url(&config.projects[1]).as_deref(),
            Some("https://two.example.com/view/team/job/api")
        );
    }

    #[test]
    fn picks_palette_colors_for_new_users() {
        assert_eq!(next_user_color(0), "#4F8EF7");
        assert_eq!(next_user_color(USER_COLORS.len()), "#4F8EF7");
        assert!(is_valid_hex_color("#22A06B"));
        assert!(!is_valid_hex_color("green"));
    }

    fn shareable_config() -> Config {
        Config {
            schema_version: 2,
            users: vec![
                JenkinsUser {
                    id: "u1".into(),
                    nickname: "Alice".into(),
                    username: "alice".into(),
                    token: "alice-secret-token".into(),
                    domain: "https://one.example.com".into(),
                    color: "#22A06B".into(),
                },
                JenkinsUser {
                    id: "u2".into(),
                    nickname: String::new(),
                    username: "bob".into(),
                    token: "bob-secret-token".into(),
                    domain: "https://two.example.com".into(),
                    color: "#E8823A".into(),
                },
            ],
            projects: vec![Project {
                id: "p1".into(),
                user_id: "u1".into(),
                job_path: "/job/web".into(),
                name: "web".into(),
                branch: "main".into(),
                parameters: vec![ProjectParameter {
                    name: "target_env".into(),
                    value: "prod".into(),
                    choices: vec!["prod".into(), "staging".into()],
                }],
                last_build: Some(LastBuild {
                    number: 7,
                    result: "SUCCESS".into(),
                    url: "https://one.example.com/job/web/7".into(),
                    timestamp_ms: 1_700_000_000_000,
                    duration_ms: Some(42_000),
                }),
                ..Default::default()
            }],
            active_user_id: Some("u2".into()),
            jenkins: Some(JenkinsSettings {
                username: "legacy".into(),
                token: "legacy-secret-token".into(),
            }),
        }
    }

    #[test]
    fn export_blanks_every_token_and_keeps_the_rest() {
        let exported = shareable_config().export_json();

        for token in [
            "alice-secret-token",
            "bob-secret-token",
            "legacy-secret-token",
        ] {
            assert!(!exported.contains(token), "export leaked {token}");
        }

        let parsed: Config = serde_json::from_str(&exported).unwrap();
        assert!(parsed.jenkins.is_none());
        assert!(parsed.active_user_id.is_none());
        assert_eq!(parsed.users.len(), 2);
        assert!(parsed.users.iter().all(|user| user.token.is_empty()));
        assert_eq!(parsed.users[0].username, "alice");
        assert_eq!(parsed.users[0].nickname, "Alice");
        assert_eq!(parsed.users[0].domain, "https://one.example.com");
        assert_eq!(parsed.users[1].username, "bob");
        assert_eq!(parsed.projects.len(), 1);
        assert_eq!(parsed.projects[0].job_path, "/job/web");
        assert_eq!(parsed.projects[0].parameters[0].value, "prod");
        assert_eq!(parsed.projects[0].last_build.as_ref().unwrap().number, 7);
    }

    #[test]
    fn import_merge_remaps_ids_dedupes_and_keeps_local_tokens() {
        let mut config = shareable_config();
        config.jenkins = None;

        let imported = Config {
            // Same Alice (blank token, as exported) plus project p1 again,
            // a new Carol with a project, and an orphan project.
            users: vec![
                JenkinsUser {
                    id: "them-u1".into(),
                    username: "alice".into(),
                    token: String::new(),
                    domain: "https://one.example.com".into(),
                    ..Default::default()
                },
                JenkinsUser {
                    id: "them-u2".into(),
                    username: "carol".into(),
                    token: String::new(),
                    domain: "https://three.example.com".into(),
                    ..Default::default()
                },
            ],
            projects: vec![
                Project {
                    id: "them-p1".into(),
                    user_id: "them-u1".into(),
                    job_path: "/job/web".into(),
                    ..Default::default()
                },
                Project {
                    id: "them-p2".into(),
                    user_id: "them-u2".into(),
                    job_path: "/job/api".into(),
                    ..Default::default()
                },
                Project {
                    id: "them-p3".into(),
                    user_id: "missing-user".into(),
                    job_path: "/job/orphan".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let summary = config.import_merge(imported);

        assert_eq!(
            summary,
            ImportSummary {
                users_added: 1,
                users_reused: 1,
                projects_added: 1,
                projects_skipped: 2,
            }
        );
        assert_eq!(config.users.len(), 3);
        // Alice was reused: her local token survives the import.
        assert_eq!(config.users[0].token, "alice-secret-token");
        let carol = config.users.iter().find(|u| u.username == "carol").unwrap();
        assert!(carol.token.is_empty());
        assert_ne!(carol.id, "them-u2");

        assert_eq!(config.projects.len(), 2);
        let api = config
            .projects
            .iter()
            .find(|p| p.job_path == "/job/api")
            .unwrap();
        assert_eq!(api.user_id, carol.id);
        assert_ne!(api.id, "them-p2");
        assert!(
            config
                .projects
                .iter()
                .all(|p| p.id != "them-p1" && p.id != "them-p3")
        );
    }

    #[test]
    fn import_merge_of_own_export_changes_nothing() {
        let mut config = shareable_config();
        config.jenkins = None;
        let exported: Config = serde_json::from_str(&config.export_json()).unwrap();

        let summary = config.import_merge(exported);

        assert_eq!(
            summary,
            ImportSummary {
                users_added: 0,
                users_reused: 2,
                projects_added: 0,
                projects_skipped: 1,
            }
        );
        assert_eq!(config.users.len(), 2);
        assert_eq!(config.projects.len(), 1);
        assert_eq!(config.users[0].token, "alice-secret-token");
    }

    #[test]
    fn sorted_projects_put_recent_activity_first() {
        let config = Config {
            users: vec![JenkinsUser {
                id: "u1".into(),
                username: "alice".into(),
                domain: "https://one.example.com".into(),
                ..Default::default()
            }],
            projects: vec![
                Project {
                    id: "old-build".into(),
                    user_id: "u1".into(),
                    name: "b".into(),
                    created_at_ms: 100,
                    last_build: Some(LastBuild {
                        timestamp_ms: 2800,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Project {
                    id: "just-operated".into(),
                    user_id: "u1".into(),
                    name: "a".into(),
                    created_at_ms: 200,
                    last_used_at_ms: 3000,
                    ..Default::default()
                },
                Project {
                    id: "just-created".into(),
                    user_id: "u1".into(),
                    name: "c".into(),
                    created_at_ms: 2500,
                    ..Default::default()
                },
                Project {
                    id: "ancient".into(),
                    user_id: "u1".into(),
                    name: "d".into(),
                    created_at_ms: 50,
                    ..Default::default()
                },
                Project {
                    id: "other-user".into(),
                    user_id: "u2".into(),
                    name: "e".into(),
                    created_at_ms: 9999,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let sorted = config.sorted_projects_for_user("u1");
        let ids: Vec<&str> = sorted.iter().map(|project| project.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["just-operated", "old-build", "just-created", "ancient"]
        );

        // Projects from older configs (no last_used) fall back to their
        // last build or creation time.
        assert_eq!(config.project("ancient").unwrap().recency_ms(), 50);
        assert_eq!(config.project("old-build").unwrap().recency_ms(), 2800);
    }

    #[test]
    fn normalize_keeps_valid_active_user_and_clears_missing_one() {
        let mut config = shareable_config();
        config.jenkins = None;
        config.active_user_id = Some("u2".into());
        config.normalize();
        assert_eq!(config.active_user_id.as_deref(), Some("u2"));

        config.active_user_id = Some("deleted-user".into());
        config.normalize();
        assert!(config.active_user_id.is_none());
    }

    #[test]
    fn filter_projects_supports_fuzzy_initials_substring_and_multi_token() {
        let config = Config {
            users: vec![JenkinsUser {
                id: "u1".into(),
                username: "alice".into(),
                domain: "https://one.example.com".into(),
                ..Default::default()
            }],
            projects: vec![
                Project {
                    id: "p1".into(),
                    user_id: "u1".into(),
                    name: "order-api".into(),
                    job_path: "/view/core/job/order-api".into(),
                    branch: "sandbox".into(),
                    created_at_ms: 100,
                    ..Default::default()
                },
                Project {
                    id: "p2".into(),
                    user_id: "u1".into(),
                    name: "payment-web".into(),
                    job_path: "/view/core/job/payment-web".into(),
                    branch: "prod".into(),
                    created_at_ms: 200,
                    ..Default::default()
                },
                Project {
                    id: "p3".into(),
                    user_id: "u1".into(),
                    name: "order-admin".into(),
                    job_path: "/view/ops/job/order-admin".into(),
                    branch: "staging".into(),
                    created_at_ms: 300,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // Empty query preserves recency order.
        let all: Vec<&str> = config
            .filter_projects_for_user("u1", "   ")
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(all, vec!["p3", "p2", "p1"]);

        // Fuzzy subsequence ("oapi" -> "order-api").
        let fuzzy: Vec<&str> = config
            .filter_projects_for_user("u1", "oapi")
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(fuzzy, vec!["p1"]);

        // Case-insensitive multi-token across name + branch ("PAY prod").
        let multi: Vec<&str> = config
            .filter_projects_for_user("u1", "PAY prod")
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(multi, vec!["p2"]);

        // Exact substring matches rank cleanly.
        let sub: Vec<&str> = config
            .filter_projects_for_user("u1", "order")
            .into_iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(sub, vec!["p3", "p1"]);

        // Unmatched query returns empty.
        assert!(config.filter_projects_for_user("u1", "zzzz").is_empty());
    }
}
