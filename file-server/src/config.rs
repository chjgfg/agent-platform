use std::{
    env,
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub bind_address: SocketAddr,
    pub database_path: PathBuf,
    pub objects_root: PathBuf,
    pub web_root: PathBuf,
    pub max_upload_bytes: u64,
    pub max_storage_bytes: Option<u64>,
    pub admin_token: Option<String>,
}

impl Config {
    pub fn from_env() -> Result<Self, &'static str> {
        let bind = env::var("FILE_SERVER_BIND").unwrap_or_else(|_| "127.0.0.1:8090".to_owned());
        // 所有相对路径固定相对于 file-server 项目目录，而不是启动命令所在目录。
        // 兼容仓库根目录 .env 里旧的 file-server/... 路径，避免生成嵌套的 file-server/file-server。
        let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let database_path = resolve_project_path(
            &project_root,
            &env::var("FILE_SERVER_DATABASE").unwrap_or_else(|_| "data/files.sqlite".to_owned()),
        );
        let objects_root = resolve_project_path(
            &project_root,
            &env::var("FILE_SERVER_OBJECTS").unwrap_or_else(|_| "objects".to_owned()),
        );
        let web_root = resolve_project_path(
            &project_root,
            &env::var("FILE_SERVER_WEB_ROOT").unwrap_or_else(|_| "web/dist".to_owned()),
        );
        let max_upload_bytes = env::var("FILE_SERVER_MAX_UPLOAD_BYTES")
            .ok()
            .map(|value| {
                value
                    .parse::<u64>()
                    .map_err(|_| "FILE_SERVER_MAX_UPLOAD_BYTES 必须是整数")
            })
            .transpose()?
            .unwrap_or(1024 * 1024 * 1024);
        let max_storage_bytes =
            parse_optional_limit(env::var("FILE_SERVER_MAX_STORAGE_BYTES").ok())?;
        let admin_token = env::var("FILE_SERVER_ADMIN_TOKEN").ok();

        Self::from_values(
            &bind,
            database_path,
            objects_root,
            web_root,
            max_upload_bytes,
            max_storage_bytes,
            admin_token,
        )
    }

    fn from_values(
        bind: &str,
        database_path: PathBuf,
        objects_root: PathBuf,
        web_root: PathBuf,
        max_upload_bytes: u64,
        max_storage_bytes: Option<u64>,
        admin_token: Option<String>,
    ) -> Result<Self, &'static str> {
        let bind_address = bind
            .parse::<SocketAddr>()
            .map_err(|_| "FILE_SERVER_BIND 必须是有效的 IP:端口地址")?;
        // 配置在监听前校验；大小上限为零通常是误配，不能让服务带着不可上传的设置启动。
        if max_upload_bytes == 0 {
            return Err("FILE_SERVER_MAX_UPLOAD_BYTES 必须大于 0");
        }
        if max_storage_bytes == Some(0) {
            return Err("FILE_SERVER_MAX_STORAGE_BYTES 必须大于 0");
        }

        Ok(Self {
            bind_address,
            database_path,
            objects_root,
            web_root,
            max_upload_bytes,
            max_storage_bytes,
            admin_token,
        })
    }
}

/// 空白配置表示不启用可选总配额，与 .env.example 的留空写法保持一致。
fn parse_optional_limit(value: Option<String>) -> Result<Option<u64>, &'static str> {
    value
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            value
                .trim()
                .parse::<u64>()
                .map_err(|_| "FILE_SERVER_MAX_STORAGE_BYTES 必须是整数")
        })
        .transpose()
}

/// 把配置路径固定到服务项目目录，并兼容从仓库根目录填写的旧式前缀。
fn resolve_project_path(project_root: &Path, configured_path: &str) -> PathBuf {
    // 绝对路径按用户配置使用；相对路径固定到服务目录，避免换启动位置后读写另一份数据。
    let path = Path::new(configured_path);
    if path.is_absolute() {
        return path.to_path_buf();
    }

    let has_legacy_project_prefix = path
        .components()
        .next()
        .and_then(|component| component.as_os_str().to_str())
        == project_root.file_name().and_then(|name| name.to_str());
    if has_legacy_project_prefix && let Some(repository_root) = project_root.parent() {
        return repository_root.join(path);
    }
    project_root.join(path)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Config, parse_optional_limit, resolve_project_path};

    #[test]
    fn empty_optional_storage_limit_disables_the_quota() {
        assert_eq!(parse_optional_limit(None), Ok(None));
        assert!(parse_optional_limit(Some("-1".to_owned())).is_err());
        assert!(parse_optional_limit(Some("abc".to_owned())).is_err());
        assert_eq!(parse_optional_limit(Some(String::new())), Ok(None));
        assert_eq!(parse_optional_limit(Some("  ".to_owned())), Ok(None));
        assert_eq!(
            parse_optional_limit(Some("4096".to_owned())),
            Ok(Some(4096))
        );
    }

    #[test]
    fn service_paths_do_not_depend_on_the_shell_working_directory() {
        let project = PathBuf::from(r"D:\workspace\agent-platform\file-server");
        assert_eq!(
            resolve_project_path(&project, "data/files.sqlite"),
            project.join("data/files.sqlite")
        );
        assert_eq!(
            resolve_project_path(&project, "file-server/data/files.sqlite"),
            project.join("data/files.sqlite")
        );
    }

    #[test]
    fn rejects_an_invalid_bind_address() {
        // 配置错误必须在监听端口前发现，避免服务启动后才暴露问题。
        let result = Config::from_values(
            "not-an-address",
            PathBuf::from("data/files.sqlite"),
            PathBuf::from("objects"),
            PathBuf::from("web/dist"),
            1024,
            None,
            None,
        );
        assert!(result.is_err());
    }

    #[test]
    fn rejects_a_zero_upload_limit() {
        let result = Config::from_values(
            "127.0.0.1:8090",
            PathBuf::from("data/files.sqlite"),
            PathBuf::from("objects"),
            PathBuf::from("web/dist"),
            0,
            None,
            None,
        );
        assert_eq!(result, Err("FILE_SERVER_MAX_UPLOAD_BYTES 必须大于 0"));
    }

    #[test]
    fn rejects_a_zero_storage_quota() {
        let result = Config::from_values(
            "127.0.0.1:8090",
            PathBuf::from("data/files.sqlite"),
            PathBuf::from("objects"),
            PathBuf::from("web/dist"),
            1024,
            Some(0),
            None,
        );
        assert_eq!(result, Err("FILE_SERVER_MAX_STORAGE_BYTES 必须大于 0"));
    }
}
