//! 服务与离线管理命令使用相同实例锁，先取得锁，再打开或恢复数据库。
use fs2::FileExt;
use std::{
    fs::{self, File, OpenOptions},
    path::Path,
};

/// 持有期间同时独占数据库和对象目录，防止两个数据库误用同一对象目录。
pub struct InstanceGuard {
    _database: File,
    _objects: File,
}

impl InstanceGuard {
    pub fn acquire(database: &Path, objects: &Path) -> Result<Self, String> {
        if let Some(parent) = database.parent() {
            fs::create_dir_all(parent).map_err(|_| "无法创建数据库目录".to_owned())?;
            if parent.join("restore.incomplete").exists() {
                return Err("恢复尚未完成，拒绝启动或备份该目录".to_owned());
            }
        }
        // 先拿原有数据库锁，兼容升级前已运行的文件服务。
        let database_lock = lock_file(&database.with_extension("lock"))?;
        fs::create_dir_all(objects).map_err(|_| "无法创建文件对象目录".to_owned())?;
        let objects_lock = lock_file(&objects.join(".service.lock"))?;
        Ok(Self {
            _database: database_lock,
            _objects: objects_lock,
        })
    }
}

fn lock_file(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|_| "无法打开文件服务实例锁".to_owned())?;
    file.try_lock_exclusive()
        .map_err(|_| "数据库或对象目录正被其他文件服务/管理命令占用".to_owned())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::InstanceGuard;
    use std::path::PathBuf;

    #[test]
    fn both_database_and_objects_are_exclusive_and_incomplete_restore_is_rejected() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../target/instance-tests")
            .join(uuid::Uuid::new_v4().to_string());
        let database = root.join("files.sqlite");
        let objects = root.join("objects");
        let first = InstanceGuard::acquire(&database, &objects).unwrap();
        assert!(InstanceGuard::acquire(&database, &root.join("other-objects")).is_err());
        assert!(InstanceGuard::acquire(&root.join("other.sqlite"), &objects).is_err());
        drop(first);
        drop(InstanceGuard::acquire(&database, &objects).unwrap());
        std::fs::write(root.join("restore.incomplete"), b"incomplete").unwrap();
        assert!(InstanceGuard::acquire(&database, &objects).is_err());
    }
}
