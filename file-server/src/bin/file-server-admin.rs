//! 独立运维入口，不监听 HTTP，不读取或复制平台数据库/管理令牌。
use platform_file_server::{backup, config::Config};
use std::{env, error::Error, path::PathBuf};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    // 三个子命令显式选择备份、只读校验或恢复；恢复始终要求新目录，不就地覆盖。
    match args.as_slice() {
        [command, destination] if command == "backup" => {
            let _ = dotenvy::dotenv();
            let report = backup::create(&Config::from_env()?, &PathBuf::from(destination)).await?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        [command, source] if command == "verify" => {
            println!("{}", serde_json::to_string_pretty(&backup::verify(&PathBuf::from(source)).await?)?);
        }
        [command, source, destination] if command == "restore" => {
            println!("{}", serde_json::to_string_pretty(&backup::restore(&PathBuf::from(source), &PathBuf::from(destination)).await?)?);
        }
        _ => return Err("用法：file-server-admin backup <新备份目录> | verify <备份目录> | restore <备份目录> <新数据目录>；backup 要求源服务停服，输出父目录须已存在".into()),
    }
    Ok(())
}
