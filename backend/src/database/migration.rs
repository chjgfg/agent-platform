use sha2::{Digest, Sha256};
use sqlx::{MySqlPool, Row};

// 这是独立的初始迁移版本；已经执行过的版本不能靠改原 SQL 来覆盖。
const SCHEMA_SQL: &str = include_str!("../../database/平台数据库建表.sql");
// 生产执行和静态验收共用唯一清单，避免新增迁移只接通生产、测试仍漏验。
const MIGRATIONS: &[(&str, &str)] = &[
    ("platform_schema_v1", SCHEMA_SQL),
    (
        "platform_schema_v2_agent_tokens",
        include_str!("../../database/增量002_身份凭证.sql"),
    ),
    (
        "platform_schema_v3_dispatch_rotation",
        include_str!("../../database/增量003_调度轮转.sql"),
    ),
    (
        "platform_schema_v4_wallet_login",
        include_str!("../../database/增量004_钱包登录.sql"),
    ),
    (
        "platform_schema_v5_execution_inputs",
        include_str!("../../database/增量005_执行输入快照.sql"),
    ),
    (
        "platform_schema_v6_chain_funds",
        include_str!("../../database/增量006_链上资金.sql"),
    ),
    (
        "platform_schema_v7_organization_invitations",
        include_str!("../../database/增量007_组织邀请.sql"),
    ),
    (
        "platform_schema_v8_agent_health",
        include_str!("../../database/增量008_Agent健康.sql"),
    ),
    (
        "platform_schema_v9_model_reconciliation",
        include_str!("../../database/增量009_模型费用核对.sql"),
    ),
    (
        "platform_schema_v10_model_recovery",
        include_str!("../../database/增量010_模型恢复扫描.sql"),
    ),
    (
        "platform_schema_v11_plan_proposals",
        include_str!("../../database/增量011_任务规划.sql"),
    ),
    (
        "platform_schema_v12_model_limits",
        include_str!("../../database/增量012_模型渠道限流.sql"),
    ),
];
const MIGRATION_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS platform_schema_migrations (
    migration_id VARCHAR(128) NOT NULL COMMENT '迁移版本的唯一名称',
    checksum VARCHAR(64) NOT NULL COMMENT '迁移 SQL 内容的 SHA-256 摘要',
    status VARCHAR(32) NOT NULL COMMENT '迁移执行状态：running 或 completed',
    PRIMARY KEY (migration_id)
) COMMENT='平台数据库迁移执行记录'";

#[derive(Debug, PartialEq, Eq)]
enum SchemaObject {
    Table { name: String },
    Index { name: String, table: String },
}

/// 应用数据库建表脚本，并记录迁移版本和脚本摘要。
///
/// MySQL 的建表和建索引语句会各自提交，所以这里逐条执行；
/// 如果中途失败，下一次运行会识别已创建的对象并继续剩余语句。
pub(super) async fn apply_platform_schema(pool: &MySqlPool) -> Result<(), &'static str> {
    // 按固定顺序应用迁移清单，新增版本不能靠改写已执行过的脚本完成。
    for (migration_id, schema_sql) in MIGRATIONS {
        apply_migration(pool, migration_id, schema_sql).await?;
    }
    Ok(())
}

async fn apply_migration(
    pool: &MySqlPool,
    migration_id: &str,
    schema_sql: &str,
) -> Result<(), &'static str> {
    // 先核对目标库、脚本结构和原摘要，再逐条创建对象；DDL 中断靠台账恢复。
    let selected_database: Option<String> = sqlx::query_scalar("SELECT DATABASE()")
        .fetch_one(pool)
        .await
        .map_err(|error| {
            // 只在服务端日志保留驱动错误，API 返回值不泄露连接串或数据库内部信息。
            tracing::error!(%error, "数据库迁移无法读取当前连接的数据库");
            "连接数据库失败，无法读取当前数据库"
        })?;
    if selected_database.as_deref().unwrap_or_default().is_empty() {
        return Err("DATABASE_URL 必须指定一个已经存在的数据库");
    }

    // 先解析整份脚本；脚本出现未支持的 SQL 时，在建业务表前就停止。
    let statements = parse_schema_statements(schema_sql)?;
    let checksum = sha256_hex(schema_sql);

    let migration_table_already_exists = migration_table_exists(pool).await?;
    if !migration_table_already_exists {
        // 在创建任何迁移元数据前先检查业务表，发现旧数据时保持目标库原样。
        ensure_platform_objects_are_absent(pool, &statements).await?;
        sqlx::query(MIGRATION_TABLE_SQL)
            .execute(pool)
            .await
            .map_err(|_| "无法创建迁移记录表")?;
    }

    let existing_migration = sqlx::query(
        "SELECT checksum, status FROM platform_schema_migrations WHERE migration_id = ?",
    )
    .bind(migration_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| "无法读取迁移记录")?;

    match existing_migration {
        Some(row) => {
            let saved_checksum: String =
                row.try_get("checksum").map_err(|_| "迁移记录格式不正确")?;
            let status: String = row.try_get("status").map_err(|_| "迁移记录格式不正确")?;

            // 原迁移已经执行后若脚本被修改，必须新建迁移版本，不能静默覆盖。
            // 同版本脚本摘要变化就停止，不能用悄悄改原 SQL 的方式升级已建数据库。
            if saved_checksum != checksum {
                return Err("初始迁移脚本与已记录摘要不同，请保留原版本并新增迁移");
            }
            if status == "completed" {
                return Ok(());
            }
            if status != "running" {
                return Err("迁移记录状态未知，已停止以避免改动数据库");
            }
        }
        None => {
            // 已有空迁移表却没有版本记录时，也不能默认接管已有业务对象。
            if migration_table_already_exists {
                ensure_platform_objects_are_absent(pool, &statements).await?;
            }

            sqlx::query(
                "INSERT INTO platform_schema_migrations (migration_id, checksum, status) VALUES (?, ?, ?)",
            )
            .bind(migration_id)
            .bind(&checksum)
            .bind("running")
            .execute(pool)
            .await
            .map_err(|_| "无法登记初始迁移")?;
        }
    }

    // 逐条补齐缺少的表和索引；中断后保留 running 记录，以便下一次续跑。
    // running 台账允许中断续做；已存在的对象跳过，缺少对象继续按原脚本补齐。
    for (statement, object) in &statements {
        if schema_object_exists(pool, object).await? {
            continue;
        }
        sqlx::query(statement)
            .execute(pool)
            .await
            .map_err(|_| "执行建表或建索引语句失败，迁移记录已保留为 running")?;
    }

    let update = sqlx::query(
        "UPDATE platform_schema_migrations SET status = ? WHERE migration_id = ? AND checksum = ?",
    )
    .bind("completed")
    .bind(migration_id)
    .bind(&checksum)
    .execute(pool)
    .await
    .map_err(|_| "无法完成迁移记录")?;

    // 全部对象处理完仍须确认台账完成，记录失败不能冒称迁移已成功。
    if update.rows_affected() != 1 {
        return Err("迁移记录未能确认完成");
    }
    Ok(())
}

/// 检查迁移台账是否存在，以便在首次运行时先做无副作用的业务对象预检查。
async fn migration_table_exists(pool: &MySqlPool) -> Result<bool, &'static str> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = 'platform_schema_migrations'",
    )
    .fetch_one(pool)
    .await
    .map_err(|_| "检查迁移记录表是否存在失败")?;
    Ok(count > 0)
}

/// 初次迁移或无记录恢复时，拒绝自动接管同名表和索引。
async fn ensure_platform_objects_are_absent(
    pool: &MySqlPool,
    statements: &[(String, SchemaObject)],
) -> Result<(), &'static str> {
    for (_, object) in statements {
        if schema_object_exists(pool, object).await? {
            return Err("目标库已存在平台同名表或索引但没有迁移记录，请先人工核对");
        }
    }
    Ok(())
}

/// 去除独占一行的 SQL 注释，再按分号切分本仓库的简单 DDL 文件。
fn parse_schema_statements(script: &str) -> Result<Vec<(String, SchemaObject)>, &'static str> {
    // 仅解析仓库约定的简单 DDL，不把这段解析器当作通用 SQL 执行入口。
    let without_comments = script
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");

    without_comments
        .split(';')
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
        .map(|statement| {
            let object = parse_schema_object(statement)?;
            Ok((statement.to_owned(), object))
        })
        .collect()
}

/// 只接受当前建表文件用到的 CREATE TABLE 和 CREATE INDEX 两类语句。
fn parse_schema_object(statement: &str) -> Result<SchemaObject, &'static str> {
    let words: Vec<&str> = statement.split_whitespace().collect();
    if words.len() < 3 || !words[0].eq_ignore_ascii_case("CREATE") {
        return Err("建表脚本包含不支持的语句");
    }

    if words[1].eq_ignore_ascii_case("TABLE") {
        let name = words[2].trim_end_matches('(');
        if !is_simple_identifier(name) {
            return Err("建表脚本包含无效的表名");
        }
        return Ok(SchemaObject::Table {
            name: name.to_owned(),
        });
    }

    let (name_position, table_position) = if words[1].eq_ignore_ascii_case("INDEX") {
        (2, 4)
    } else if words.len() > 2
        && words[1].eq_ignore_ascii_case("UNIQUE")
        && words[2].eq_ignore_ascii_case("INDEX")
    {
        (3, 5)
    } else {
        return Err("建表脚本包含不支持的索引语句");
    };

    if words.len() <= table_position || !words[table_position - 1].eq_ignore_ascii_case("ON") {
        return Err("建表脚本中的索引目标格式不正确");
    }
    let name = words[name_position];
    let table = words[table_position];
    if !is_simple_identifier(name) || !is_simple_identifier(table) {
        return Err("建表脚本包含无效的索引名或表名");
    }

    Ok(SchemaObject::Index {
        name: name.to_owned(),
        table: table.to_owned(),
    })
}

/// 避免把动态文本拼进信息架构查询，只接受普通 ASCII 标识符。
fn is_simple_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// 通过 MySQL 信息架构表确认迁移对象是否已经存在。
async fn schema_object_exists(
    pool: &MySqlPool,
    object: &SchemaObject,
) -> Result<bool, &'static str> {
    let count: i64 = match object {
        SchemaObject::Table { name } => {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = ?",
            )
            .bind(name)
            .fetch_one(pool)
            .await
            .map_err(|_| "检查平台表是否存在失败")?
        }
        SchemaObject::Index { name, table } => {
            sqlx::query_scalar(
                "SELECT COUNT(*) FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name = ? AND index_name = ?",
            )
            .bind(table)
            .bind(name)
            .fetch_one(pool)
            .await
            .map_err(|_| "检查平台索引是否存在失败")?
        }
    };
    Ok(count > 0)
}

/// 用 SHA-256 固定迁移脚本内容，防止执行过的初始版本被悄悄改写。
fn sha256_hex(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let hex_digits = b"0123456789abcdef";
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push(hex_digits[(byte >> 4) as usize] as char);
        output.push(hex_digits[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, matches};

    use super::{
        MIGRATIONS, SCHEMA_SQL, SchemaObject, parse_schema_object, parse_schema_statements,
        sha256_hex,
    };

    const POSTGRES_SCHEMA_SQL: &str =
        include_str!("../../database/平台数据库完整建表_PostgreSQL.sql");

    #[test]
    fn parses_all_platform_tables_and_indexes_without_executing_them() {
        let statements = parse_schema_statements(SCHEMA_SQL).expect("当前建表文件应全部可识别");
        let table_count = statements
            .iter()
            .filter(|(_, object)| matches!(object, SchemaObject::Table { .. }))
            .count();
        let index_count = statements.len() - table_count;

        assert_eq!(table_count, 35);
        assert_eq!(index_count, 53);
        assert_eq!(statements.len(), 88);
    }

    #[test]
    fn rejects_ddl_outside_the_supported_initial_migration_shape() {
        assert!(parse_schema_object("DROP TABLE tasks").is_err());
        assert!(parse_schema_object("CREATE INDEX idx_tasks tasks (task_id)").is_err());
    }

    #[test]
    fn distinguishes_regular_and_unique_index_targets() {
        assert_eq!(
            parse_schema_object("CREATE INDEX idx_tasks ON tasks (task_id)"),
            Ok(SchemaObject::Index {
                name: "idx_tasks".to_owned(),
                table: "tasks".to_owned(),
            })
        );
        assert_eq!(
            parse_schema_object("CREATE UNIQUE INDEX uq_tasks ON tasks (task_id)"),
            Ok(SchemaObject::Index {
                name: "uq_tasks".to_owned(),
                table: "tasks".to_owned(),
            })
        );
    }

    #[test]
    fn creates_a_64_character_sha256_fingerprint() {
        let checksum = sha256_hex("platform schema");

        assert_eq!(checksum.len(), 64);
        assert!(checksum.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn every_mysql_table_and_column_comment_is_inline_with_its_ddl() {
        let table_comment_count: usize = MIGRATIONS
            .iter()
            .map(|(_, sql)| sql.matches(" COMMENT='").count())
            .sum();
        let column_comment_count: usize = MIGRATIONS
            .iter()
            .map(|(_, sql)| sql.matches(" COMMENT '").count())
            .sum();
        assert_eq!(table_comment_count, 49);
        assert_eq!(column_comment_count, 534);
    }

    #[test]
    fn postgres_export_contains_ddl_and_native_comments_in_one_file() {
        let table_count = POSTGRES_SCHEMA_SQL
            .lines()
            .filter(|line| line.trim_start().starts_with("CREATE TABLE "))
            .count();
        let index_count = POSTGRES_SCHEMA_SQL
            .lines()
            .filter(|line| {
                let line = line.trim_start();
                line.starts_with("CREATE INDEX ") || line.starts_with("CREATE UNIQUE INDEX ")
            })
            .count();
        // 比较完整对象身份，不能只把旧计数改大就宣称两种数据库定义相同。
        let mysql_objects: Vec<_> = MIGRATIONS
            .iter()
            .flat_map(|(_, sql)| parse_schema_statements(sql).unwrap())
            .collect();
        let mysql_tables: BTreeSet<_> = mysql_objects
            .iter()
            .filter_map(|(_, object)| match object {
                SchemaObject::Table { name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        let postgres_tables: BTreeSet<_> = POSTGRES_SCHEMA_SQL
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("CREATE TABLE ")
                    .and_then(|line| line.split_whitespace().next())
            })
            .collect();
        assert_eq!(mysql_tables, postgres_tables);
        assert_eq!(table_count, mysql_tables.len());
        assert_eq!(index_count, mysql_objects.len() - mysql_tables.len());
        let mysql_indexes: BTreeSet<_> = mysql_objects
            .iter()
            .filter_map(|(_, object)| match object {
                SchemaObject::Index { name, table } => Some((name.as_str(), table.as_str())),
                _ => None,
            })
            .collect();
        let postgres_indexes: BTreeSet<_> = POSTGRES_SCHEMA_SQL
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                let declaration = line
                    .strip_prefix("CREATE INDEX ")
                    .or_else(|| line.strip_prefix("CREATE UNIQUE INDEX "))?;
                let (name, rest) = declaration.split_once(" ON ")?;
                Some((name, rest.split_whitespace().next()?))
            })
            .collect();
        assert_eq!(mysql_indexes, postgres_indexes);
        let mysql_columns: BTreeSet<_> = mysql_objects
            .iter()
            .flat_map(|(statement, object)| {
                let SchemaObject::Table { name } = object else {
                    return Vec::new();
                };
                statement
                    .lines()
                    .filter_map(|line| {
                        let mut words = line.split_whitespace();
                        let column = words.next()?;
                        let datatype = words.next()?;
                        let is_column = [
                            "VARCHAR",
                            "DECIMAL",
                            "INTEGER",
                            "BIGINT",
                            "TIMESTAMP",
                            "TEXT",
                        ]
                        .iter()
                        .any(|prefix| datatype.starts_with(prefix));
                        is_column.then(|| std::format!("{name}.{column}"))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let postgres_column_comments: BTreeSet<_> = POSTGRES_SCHEMA_SQL
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("COMMENT ON COLUMN ")?
                    .split_once(" IS '")
                    .map(|(column, _)| column.to_owned())
            })
            .collect();
        assert_eq!(mysql_columns, postgres_column_comments);
        for table in &mysql_tables {
            let marker = std::format!("COMMENT ON TABLE {table} IS '");
            assert!(POSTGRES_SCHEMA_SQL.contains(&marker));
        }
        assert_eq!(POSTGRES_SCHEMA_SQL.matches("COMMENT ON TABLE ").count(), 49);
        assert_eq!(
            POSTGRES_SCHEMA_SQL.matches("COMMENT ON COLUMN ").count(),
            534
        );
    }
}
