use std::env::{self, VarError};

use sqlx::{MySqlPool, mysql::MySqlPoolOptions};

mod migration;

#[derive(Clone, Debug)]
pub struct Database {
    pool: Option<MySqlPool>,
}

impl Database {
    pub fn from_env() -> Result<Self, &'static str> {
        // 数据库 URL 只从进程环境读取，避免把账号密码写入仓库文件或日志。
        let connection_url = match env::var("DATABASE_URL") {
            Ok(value) => value,
            Err(VarError::NotPresent) => return Ok(Self::unconfigured()),
            Err(VarError::NotUnicode(_)) => {
                return Err("DATABASE_URL 包含无效字符");
            }
        };
        Self::from_url(&connection_url)
    }

    /// 接收调用方内存中的连接信息；用于嵌入运行和隔离联调，不修改进程全局环境。
    pub fn from_url(connection_url: &str) -> Result<Self, &'static str> {
        if connection_url.trim().is_empty() {
            return Ok(Self::unconfigured());
        }

        // 先解析连接配置但不主动联网，数据库暂时没启动时 HTTP 服务仍能运行。
        let options = connection_url
            .parse()
            .map_err(|_| "DATABASE_URL 不是有效的 MySQL 连接地址")?;
        let pool = MySqlPoolOptions::new()
            .max_connections(5)
            // 登录挑战、执行租约和会话过期统一按 UTC 计算，不跟随数据库机器的时区。
            .after_connect(|connection, _| {
                Box::pin(async move {
                    sqlx::query("SET time_zone = '+00:00'")
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_lazy_with(options);

        Ok(Self { pool: Some(pool) })
    }

    pub fn unconfigured() -> Self {
        Self { pool: None }
    }

    pub async fn is_available(&self) -> bool {
        // readiness 通过轻量查询确认连接可用；失败时不把驱动错误或连接信息返回给客户端。
        match &self.pool {
            Some(pool) => sqlx::query("SELECT 1").execute(pool).await.is_ok(),
            None => false,
        }
    }

    /// 只在用户显式运行 `--migrate` 时应用平台初始建表脚本。
    pub async fn migrate_platform_schema(&self) -> Result<(), &'static str> {
        // 普通启动不走此入口；只有显式迁移命令会执行建表操作。
        match &self.pool {
            Some(pool) => migration::apply_platform_schema(pool).await,
            None => Err("未配置 DATABASE_URL，不能执行数据库迁移"),
        }
    }

    pub(crate) fn pool(&self) -> Option<&MySqlPool> {
        self.pool.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::Database;

    #[tokio::test]
    async fn migration_does_not_run_without_database_configuration() {
        let result = Database::unconfigured().migrate_platform_schema().await;

        assert_eq!(result, Err("未配置 DATABASE_URL，不能执行数据库迁移"));
    }
}
