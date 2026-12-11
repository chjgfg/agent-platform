use std::error::Error;

use platform_file_server::{config::Config, http, instance::InstanceGuard, storage::FileStore};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    // 文件服务有自己的环境变量前缀和 SQLite，不连接平台后端数据库。
    let _ = dotenvy::dotenv();
    let config = Config::from_env()?;
    // 先独占数据库与对象目录，第二个进程不能先建表再发现已有实例。
    let instance_lock = InstanceGuard::acquire(&config.database_path, &config.objects_root)?;
    let store = FileStore::open(
        &config.database_path,
        &config.objects_root,
        config.max_upload_bytes,
        config.max_storage_bytes,
    )
    .await?;
    store.recover_deletion_claims().await?;

    // 启动时先恢复中断上传、缺失对象和删除任务；恢复失败直接阻止服务提供不完整数据。
    let recovery = store.recover_incomplete_state().await?;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    info!(
        expired_upload_sessions = recovery.expired_upload_sessions,
        missing_objects = recovery.missing_objects,
        queued_deletions = recovery.queued_deletions,
        quarantined_objects = recovery.quarantined_objects,
        "文件服务启动恢复完成"
    );

    // 维护任务复用同一个 FileStore 和锁，清理与 HTTP 上传遵守相同的互斥规则。
    let maintenance_task = tokio::spawn(store.clone().maintenance_loop());

    let listener = TcpListener::bind(config.bind_address).await?;
    let address = listener.local_addr()?;
    info!(address = %address, "文件服务已启动");

    // 所有 API 和文件链接共用这个监听地址，方便单独部署到一台服务器。
    axum::serve(listener, http::router(store, config))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    // 监听退出后停止维护任务，再释放实例锁；下次启动会接管中断的清理工作。
    maintenance_task.abort();
    drop(instance_lock);
    Ok(())
}

async fn shutdown_signal() {
    // Ctrl+C 会先结束监听，再让已接收的请求自然完成。
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "监听关闭信号失败");
    }
}
