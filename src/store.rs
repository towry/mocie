use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::{Config, now_ms};

pub struct LoadedConfig {
    pub config: Config,
    pub warning: Option<String>,
}

pub fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mocie")
        .join("config.json")
}

pub fn load(path: &Path) -> LoadedConfig {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return LoadedConfig {
                config: Config::default(),
                warning: None,
            };
        }
        Err(error) => {
            return LoadedConfig {
                config: Config::default(),
                warning: Some(format!("读取配置失败：{error}。本次将使用空配置。")),
            };
        }
    };

    match serde_json::from_slice::<Config>(&bytes) {
        Ok(mut config) => {
            config.normalize();
            LoadedConfig {
                config,
                warning: None,
            }
        }
        Err(error) => {
            let backup = backup_path(path);
            let backup_note = match fs::rename(path, &backup) {
                Ok(()) => format!("原文件已备份到 {}", backup.display()),
                Err(rename_error) => format!("备份原文件失败：{rename_error}"),
            };
            LoadedConfig {
                config: Config::default(),
                warning: Some(format!(
                    "配置文件无法解析（{error}）。{backup_note}。本次使用空配置。"
                )),
            }
        }
    }
}

pub fn save(path: &Path, config: &Config) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "配置路径没有父目录",
        ));
    };
    fs::create_dir_all(parent)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    let data = serde_json::to_vec_pretty(config)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let tmp_path = path.with_extension("json.tmp");

    fs::write(&tmp_path, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    }

    #[cfg(windows)]
    if path.exists() {
        fs::remove_file(path)?;
    }

    fs::rename(&tmp_path, path)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }

    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_file_name(format!("config.corrupt-{}.json", now_ms()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{JenkinsUser, Project};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("mocie-{name}-{unique}"))
            .join("config.json")
    }

    #[test]
    fn round_trips_config() {
        let path = temp_path("roundtrip");
        let mut config = Config {
            users: vec![JenkinsUser {
                id: "user-1".into(),
                nickname: String::new(),
                username: "alice".into(),
                token: "secret-token".into(),
                domain: "https://jenkins.example.com".into(),
                color: "#22A06B".into(),
            }],
            projects: vec![Project {
                id: "project-1".into(),
                user_id: "user-1".into(),
                job_path: "/view/team/job/web".into(),
                name: "web".into(),
                branch: "sandbox".into(),
                branch_parameter: "RELEASE_ENV".into(),
                parameters: Vec::new(),
                created_at_ms: 123,
                last_used_at_ms: 0,
                no_parameters: false,
                last_build: None,
                legacy_job_url: None,
            }],
            ..Default::default()
        };
        config.normalize();

        save(&path, &config).unwrap();
        let loaded = load(&path);

        assert!(loaded.warning.is_none());
        assert_eq!(loaded.config.users[0].username, "alice");
        assert_eq!(loaded.config.users[0].token, "secret-token");
        assert_eq!(loaded.config.users[0].domain, "https://jenkins.example.com");
        assert_eq!(loaded.config.projects.len(), 1);
        assert_eq!(loaded.config.projects[0].job_path, "/view/team/job/web");
        assert_eq!(loaded.config.projects[0].user_id, "user-1");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn backs_up_broken_config() {
        let path = temp_path("broken");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{ not json").unwrap();

        let loaded = load(&path);

        assert!(loaded.warning.is_some());
        assert!(loaded.config.projects.is_empty());
        assert!(!path.exists());
        let parent = path.parent().unwrap();
        let backup_count = fs::read_dir(parent)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.corrupt-")
            })
            .count();
        assert_eq!(backup_count, 1);

        let _ = fs::remove_dir_all(parent);
    }

    #[test]
    fn missing_file_is_not_a_warning() {
        let path = temp_path("missing");
        let loaded = load(&path);
        assert!(loaded.warning.is_none());
        assert!(loaded.config.projects.is_empty());
    }
}
