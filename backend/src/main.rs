use std::{env, error::Error, io::Error as IoError, net::SocketAddr, println};

use platform_backend::config::Config;
use platform_backend::database::Database;
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // API、迁移与 worker 使用显式启动分支，启动网页服务不会自动派发任务或迁移数据库。
    // 本机开发允许从未纳入版本控制的 .env 读取配置；部署环境仍可直接设置进程变量。
    let _ = dotenvy::dotenv();

    // 日志级别允许由 RUST_LOG 设置，未设置时使用 info 方便本机排查。
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let database = Database::from_env()?;

    // 迁移是可能修改数据库结构的显式操作，普通启动路径不会自动执行。
    let arguments: Vec<String> = env::args().skip(1).collect();
    match arguments.as_slice() {
        [command] if command == "--worker" => {
            platform_backend::scheduler::worker(database).await?;
            return Ok(());
        }
        [command] if command == "--recover-model-calls" => {
            // 一次处理最多 64 条，不启动链 worker；输出便于运维和隔离测试核对。
            let report = platform_backend::models::recover_expired_calls(&database).await?;
            println!("{}", serde_json::to_string(&report)?);
            return Ok(());
        }
        [command] if command == "--migrate" => {
            database
                .migrate_platform_schema()
                .await
                .map_err(IoError::other)?;
            info!("平台数据库迁移完成");
            return Ok(());
        }
        [] => {}
        _ => {
            return Err(IoError::other(
                "用法：cargo run -p platform-backend [-- --migrate、--worker 或 --recover-model-calls]",
            )
            .into());
        }
    }

    // 只有普通 API 启动需要监听地址；迁移命令不依赖 HTTP 配置。
    let config = Config::from_env()?;

    let listener = TcpListener::bind(config.bind_address).await?;
    let actual_address = listener.local_addr()?;
    let app = platform_backend::http::router(database);

    // 记录实际监听地址，便于确认 PLATFORM_BIND 是否生效。
    info!(address = %actual_address, environment = %config.environment, "平台后端已启动");

    // 退出进程前等待当前请求处理完成，避免更新或关闭时中断健康检查响应。
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    Ok(())
}

async fn shutdown_signal() {
    // Ctrl+C 用于本机开发时正常停止服务；关闭流程会先排空已经接收的请求。
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "监听关闭信号失败");
    }
}
