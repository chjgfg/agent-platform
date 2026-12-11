//! 联调辅助：真实 MySQL 与文件服务，后端用独立子进程，凭证只通过环境传入。
use std::{
    env, format,
    net::{SocketAddr, TcpListener as StdListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use platform_file_server::{config::Config, http, storage::FileStore};
use reqwest::{Client, Response};
use serde_json::{Value, json};
use sqlx::{MySqlPool, mysql::MySqlPoolOptions};
use tokio::net::TcpListener;
use uuid::Uuid;

pub const ORIGIN: &str = "http://127.0.0.1:5173";

/// 析构时只停止测试自己启动的后端，绝不接触 8080/8090 的既有进程。
pub struct BackendProcess {
    child: Child,
}

impl Drop for BackendProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Harness {
    pub http: Client,
    pub pool: MySqlPool,
    pub base: String,
    pub file_base: String,
    pub admin_token: String,
    pub file_token: String,
    pub database_name: String,
    database_url: String,
    backend_address: SocketAddr,
    binary: PathBuf,
    files: tokio::task::JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.files.abort();
    }
}

impl Harness {
    /// 调度使用同一隔离库，显式注入连接，避免并发测试通过环境变量串库。
    pub fn database(&self) -> platform_backend::database::Database {
        platform_backend::database::Database::from_url(&self.database_url)
            .expect("隔离数据库连接配置应有效")
    }

    pub async fn new() -> Self {
        // 每次新建唯一隔离库和文件目录，只启动测试自己的进程，既有开发服务不参与。
        let raw = env::var("PLATFORM_TEST_MYSQL_URL")
            .expect("请用进程环境设置 PLATFORM_TEST_MYSQL_URL，不能把数据库密码写入文件");
        let mut url = reqwest::Url::parse(&raw).expect("MySQL 测试连接格式有效");
        assert_eq!(url.scheme(), "mysql");
        assert!(
            ["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or_default()),
            "联调只允许本机 MySQL"
        );
        // 仅创建全新隔离库；不迁移、清空或删除用户已有数据库。
        let database_name = format!("agent_platform_e2e_{}", Uuid::new_v4().simple());
        let admin = MySqlPoolOptions::new()
            .max_connections(1)
            .connect(&raw)
            .await
            .expect("本机 MySQL 测试连接应成功");
        sqlx::query(&format!(
            "CREATE DATABASE {database_name} CHARACTER SET utf8mb4"
        ))
        .execute(&admin)
        .await
        .expect("创建独立联调数据库");
        admin.close().await;
        url.set_path(&database_name);
        let database_url = url.to_string();
        let pool = MySqlPoolOptions::new()
            .max_connections(3)
            .after_connect(|connection, _| {
                Box::pin(async move {
                    sqlx::query("SET time_zone = '+00:00'")
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect(&database_url)
            .await
            .expect("连接隔离库");
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let data = project
            .join("target/platform-file-e2e")
            .join(&database_name);
        let file_token = format!("test-only-{}", Uuid::new_v4().simple());
        let store = FileStore::open(
            &data.join("files.sqlite"),
            &data.join("objects"),
            10 * 1024 * 1024,
            None,
        )
        .await
        .expect("打开隔离文件目录");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let file_address = listener.local_addr().unwrap();
        let config = Config {
            bind_address: file_address,
            database_path: data.join("files.sqlite"),
            objects_root: data.join("objects"),
            web_root: project.join("file-server/web/dist"),
            max_upload_bytes: 10 * 1024 * 1024,
            max_storage_bytes: None,
            admin_token: Some(file_token.clone()),
        };
        let files = tokio::spawn(async move {
            axum::serve(listener, http::router(store, config))
                .await
                .unwrap();
        });
        let reservation = StdListener::bind("127.0.0.1:0").unwrap();
        let backend_address = reservation.local_addr().unwrap();
        drop(reservation);
        let harness = Self {
            http: Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap(),
            pool,
            base: format!("http://{backend_address}"),
            file_base: format!("http://{file_address}"),
            admin_token: format!("test-only-{}", Uuid::new_v4().simple()),
            file_token,
            database_name,
            database_url,
            backend_address,
            files,
            binary: PathBuf::from(env!("CARGO_BIN_EXE_platform-backend")),
        };
        // 连续迁移两次，证明本次 v1–v11 可以首次应用及安全重放。
        for _ in 0..2 {
            let result = harness
                .command()
                .arg("--migrate")
                .output()
                .expect("执行显式迁移");
            assert!(
                result.status.success(),
                "迁移失败：{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        harness
    }

    fn command(&self) -> Command {
        // 数据库连接及临时凭证只注入测试子进程环境，不写仓库或改变父进程全局配置。
        let mut command = Command::new(&self.binary);
        command
            .env("DATABASE_URL", &self.database_url)
            .env("PLATFORM_BIND", self.backend_address.to_string())
            .env("PLATFORM_ADMIN_TOKEN", &self.admin_token)
            .env("PLATFORM_PUBLIC_ORIGIN", ORIGIN)
            .env("PLATFORM_WALLET_NETWORK", "solana-devnet")
            .env("PLATFORM_AGENT_DOMAIN", "integration.agent-platform.local")
            .env("FILE_SERVICE_URL", &self.file_base)
            .env("FILE_SERVICE_ADMIN_TOKEN", &self.file_token)
            .env("RUST_LOG", "error")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }

    pub async fn start_backend(&self) -> BackendProcess {
        self.start_backend_with_environment(&[]).await
    }

    /// 在同一隔离库执行生产恢复命令；不启动访问链的调度 worker。
    pub async fn recover_model_calls(&self) -> Value {
        let output = self.run_model_recovery_command().await;
        assert!(
            output.status.success(),
            "恢复命令失败：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).expect("恢复命令应返回 JSON 报告")
    }

    pub async fn run_model_recovery_command(&self) -> std::process::Output {
        let mut command = self.command();
        command.arg("--recover-model-calls").stdout(Stdio::piped());
        tokio::task::spawn_blocking(move || command.output())
            .await
            .unwrap()
            .unwrap()
    }

    /// 隔离库无链绑定/交易；再显式清空 RPC 配置，只验生产 worker 的模型扫描入口。
    pub fn start_worker_without_chain(&self) -> BackendProcess {
        BackendProcess {
            child: self
                .command()
                .arg("--worker")
                .env("PLATFORM_SOLANA_RPC_URL", "")
                .spawn()
                .expect("启动隔离 worker"),
        }
    }

    /// 仅给测试子进程注入内存凭证；不修改父进程全局环境，也不写配置文件。
    pub async fn start_backend_with_environment(&self, values: &[(&str, &str)]) -> BackendProcess {
        let mut command = self.command();
        command.envs(values.iter().copied());
        let mut process = BackendProcess {
            child: command.spawn().expect("启动测试后端"),
        };
        for _ in 0..100 {
            assert!(
                process.child.try_wait().unwrap().is_none(),
                "测试后端提前退出"
            );
            if let Ok(response) = self.http.get(format!("{}/ready", self.base)).send().await
                && response.status().is_success()
            {
                return process;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("测试后端未在期限内就绪");
    }

    /// 签名密钥每次随机生成，仅签测试登录消息，不读取本机钱包或连接链。
    pub async fn login(&self) -> Value {
        let mut seed = [0_u8; 32];
        getrandom::fill(&mut seed).unwrap();
        let signer = SigningKey::from_bytes(&seed);
        let challenge = json_response(self.http.post(format!("{}/api/v1/auth/wallet/challenge", self.base))
            .header("Origin", ORIGIN).json(&json!({"wallet_address":bs58::encode(signer.verifying_key().to_bytes()).into_string()}))
            .send().await.unwrap()).await;
        let signature = STANDARD.encode(
            signer
                .sign(challenge["message"].as_str().unwrap().as_bytes())
                .to_bytes(),
        );
        json_response(
            self.http
                .post(format!("{}/api/v1/auth/wallet/login", self.base))
                .header("Origin", ORIGIN)
                .json(
                    &json!({"challenge_id":challenge["challenge_id"],"signature_base64":signature}),
                )
                .send()
                .await
                .unwrap(),
        )
        .await
    }
}

pub async fn json_response(response: Response) -> Value {
    let status = response.status();
    let value: Value = response.json().await.expect("API 返回 JSON");
    assert!(status.is_success(), "API 返回 {status}：{value}");
    value
}
