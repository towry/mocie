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

    pub fn next_user_color(&self) -> String {
        next_user_color(self.users.len())
    }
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
}
