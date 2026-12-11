//! RPC URL 只由部署配置决定，不接受用户传入地址，也不把上游错误正文写入日志。
use serde_json::{Value, json};
use sqlx::Row;
use std::time::Duration;

use super::{Binding, ChainConfig, accounts, failed, load};
use crate::{
    database::Database,
    service::{ServiceError, id, pool},
};

pub(super) struct Rpc {
    client: reqwest::Client,
    config: ChainConfig,
}
impl Rpc {
    pub fn new(binding: &Binding) -> Result<Self, ServiceError> {
        let config = ChainConfig::from_env()?;
        config.matches(binding)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| failed())?;
        Ok(Self { client, config })
    }
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, ServiceError> {
        // RPC 地址只来自部署配置；限制回包大小，并确认 JSON-RPC 响应格式后才交给业务。
        let mut response = self
            .client
            .post(&self.config.rpc_url)
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .send()
            .await
            .map_err(|_| unavailable())?;
        if !response.status().is_success() {
            return Err(unavailable());
        }
        let mut content = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
            if content.len() + chunk.len() > 262144 {
                return Err(unavailable());
            }
            content.extend_from_slice(&chunk);
        }
        let body: Value = serde_json::from_slice(&content).map_err(|_| unavailable())?;
        if body.get("id") != Some(&json!(1))
            || body.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || body.get("error").is_some()
        {
            return Err(unavailable());
        }
        body.get("result").cloned().ok_or_else(unavailable)
    }
    pub async fn verify_network(&self) -> Result<(), ServiceError> {
        // 比对 genesis hash，防止同一个程序地址在错误网络上被误认为正确资金环境。
        if self.call("getGenesisHash", json!([])).await?.as_str()
            != Some(self.config.identity.genesis_hash.as_str())
        {
            return Err(ServiceError::conflict(
                "RPC 所在网络与冻结 genesis hash 不同",
            ));
        }
        Ok(())
    }
}
fn unavailable() -> ServiceError {
    ServiceError::unavailable("RPC 查询或广播未取得可靠结果，请核对原交易，不要重复付款")
}

/// finalized 是 RPC 提供的事实；这是受信 RPC 核验器，不声称实现轻客户端共识证明。
pub async fn synchronize(database: &Database, task_id: &str) -> Result<Value, ServiceError> {
    let binding = load(database, task_id)
        .await?
        .ok_or_else(|| ServiceError::conflict("资金条款尚未冻结"))?;
    synchronize_binding(database, &binding, 0).await
}

pub(super) async fn synchronize_binding(
    database: &Database,
    binding: &Binding,
    minimum_slot: u64,
) -> Result<Value, ServiceError> {
    // 从受信 RPC 读取 finalized 账户，并把验证后的事实整体保存为投影。
    let rpc = Rpc::new(binding)?;
    rpc.verify_network().await?;
    let previous_slot: Option<i64> =
        sqlx::query_scalar("SELECT chain_slot FROM chain_projections WHERE task_version_id = ?")
            .bind(&binding.task_version_id)
            .fetch_optional(pool(database)?)
            .await
            .map_err(|_| failed())?;
    let minimum_slot = minimum_slot.max(
        previous_slot
            .and_then(|slot| u64::try_from(slot).ok())
            .unwrap_or(0),
    );
    let result = rpc.call("getMultipleAccounts", json!([[binding.escrow_address,binding.vault_address,binding.identity_address,
        binding.config_address,binding.chain.program_id],{"commitment":"finalized","encoding":"base64","minContextSlot":minimum_slot}])).await?;
    let slot = result
        .pointer("/context/slot")
        .and_then(Value::as_u64)
        .filter(|slot| *slot >= minimum_slot)
        .ok_or_else(unavailable)?;
    let accounts = result
        .get("value")
        .and_then(Value::as_array)
        .ok_or_else(unavailable)?;
    if accounts.len() != 5 {
        return Err(unavailable());
    }
    accounts::verify_environment(binding, accounts)?;
    // 未创建与已关闭不能混为一谈。账户缺失时持久化为未知，绝不补造已退款事实。
    let missing = accounts[0].is_null() || accounts[1].is_null() || accounts[2].is_null();
    let (status, allowed, state) = if missing {
        ("AccountMissing", false, Value::Null)
    } else {
        let chain_time = rpc
            .call("getBlockTime", json!([slot]))
            .await?
            .as_i64()
            .ok_or_else(unavailable)?;
        let state = accounts::verify(binding, accounts, chain_time)?;
        (
            state.status,
            state.execution_allowed,
            serde_json::to_value(&state).map_err(|_| failed())?,
        )
    };
    let evidence = json!({"schema":"chain_projection_v1","task_version_id":binding.task_version_id,
        "terms_hash":binding.terms_hash,"network":binding.chain.network,"genesis_hash":binding.chain.genesis_hash,
        "slot":slot.to_string(),"chain_status":status,"execution_allowed":allowed,"state":state,"raw_accounts":accounts});
    let text = serde_json::to_string(&evidence).map_err(|_| failed())?;
    if text.len() > 65535 {
        return Err(ServiceError::conflict("链上证据超过存储上限"));
    }
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let task =
        sqlx::query("SELECT current_version_id, status FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(&binding.task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    if task
        .try_get::<String, _>("current_version_id")
        .map_err(|_| failed())?
        != binding.task_version_id
    {
        return Err(ServiceError::conflict("链上投影引用旧任务版本"));
    }
    let previous = sqlx::query(
        "SELECT chain_slot, evidence_text FROM chain_projections WHERE task_version_id = ?",
    )
    .bind(&binding.task_version_id)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    let slot = i64::try_from(slot).map_err(|_| failed())?;
    if let Some(previous) = &previous {
        let previous_slot: i64 = previous.try_get("chain_slot").map_err(|_| failed())?;
        let previous_text: String = previous.try_get("evidence_text").map_err(|_| failed())?;
        // 旧 slot 不能覆盖更新资金事实；RPC 短暂落后时保留较新的证据。
        if previous_slot > slot {
            return Err(ServiceError::conflict(
                "RPC 返回旧 slot，拒绝覆盖较新资金事实",
            ));
        }
        // 同一 finalized slot 的冲突证据需要核查，不能仅因后一次响应到达就覆盖。
        if previous_slot == slot && previous_text != text {
            return Err(ServiceError::conflict(
                "同一 finalized slot 返回冲突账户证据，拒绝覆盖",
            ));
        }
    }
    let deadline = binding
        .request
        .deadline
        .parse::<i64>()
        .map_err(|_| failed())?;
    if previous.is_some() {
        sqlx::query("UPDATE chain_projections SET chain_slot = ?, chain_status = ?, execution_allowed = ?, execution_deadline = ?, evidence_text = ?, verified_at = CURRENT_TIMESTAMP WHERE task_version_id = ?")
            .bind(slot).bind(status).bind(i32::from(allowed)).bind(deadline).bind(&text).bind(&binding.task_version_id)
            .execute(&mut *transaction).await.map_err(|_| failed())?;
    } else {
        sqlx::query("INSERT INTO chain_projections (task_version_id, chain_slot, chain_status, execution_allowed, execution_deadline, evidence_text, verified_at) VALUES (?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP)")
            .bind(&binding.task_version_id).bind(slot).bind(status).bind(i32::from(allowed)).bind(deadline).bind(&text)
            .execute(&mut *transaction).await.map_err(|_| failed())?;
    }
    // Funded 仍要等待全部接单和锁计划；执行调度还会再次检查 fresh 投影门。
    if !["Created", "Cancelled", "AccountMissing"].contains(&status) {
        sqlx::query("UPDATE tasks SET status = 'Funded', updated_at = CURRENT_TIMESTAMP WHERE task_id = ? AND status = 'Published'")
            .bind(&binding.task_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    }
    sqlx::query("INSERT INTO settlement_events (settlement_event_id, task_id, network, event_type, chain_slot, event_data, observed_at, created_at) VALUES (?, ?, ?, 'account_projection', ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(id("chainevent")).bind(&binding.task_id).bind(&binding.chain.network).bind(slot).bind(text)
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(evidence)
}

/// 由已存在的 worker 循环调用，有界刷新一份旧投影；不创建操作系统定时任务。
pub async fn synchronize_next(database: &Database) -> Result<(), ServiceError> {
    // 每轮只领取一份到期投影；轮转状态落库，重启或多实例仍按同一节奏检查。
    if std::env::var("PLATFORM_SOLANA_RPC_URL")
        .ok()
        .is_none_or(|url| url.trim().is_empty())
    {
        return Ok(());
    }
    let task: Option<String> = sqlx::query_scalar("SELECT b.task_id FROM task_chain_bindings b JOIN tasks t ON t.current_version_id = b.task_version_id WHERE b.next_sync_at <= CURRENT_TIMESTAMP ORDER BY b.next_sync_at, b.task_id LIMIT 1")
        .fetch_optional(pool(database)?).await.map_err(|_| failed())?;
    if let Some(task_id) = task {
        // 查询失败也轮转，不让一个错误 Program/Mint 或缺失账户持续堵住其余任务。
        let claimed = sqlx::query("UPDATE task_chain_bindings SET next_sync_at = DATE_ADD(CURRENT_TIMESTAMP, INTERVAL 25 SECOND) WHERE task_id = ? AND next_sync_at <= CURRENT_TIMESTAMP")
            .bind(&task_id).execute(pool(database)?).await.map_err(|_| failed())?;
        if claimed.rows_affected() == 0 {
            return Ok(());
        }
        let outcome = synchronize(database, &task_id).await;
        let error_code = outcome.as_ref().err().map(|error| error.code);
        sqlx::query("UPDATE task_chain_bindings SET last_sync_error = ? WHERE task_id = ?")
            .bind(error_code)
            .bind(&task_id)
            .execute(pool(database)?)
            .await
            .map_err(|_| failed())?;
        outcome?;
    }
    Ok(())
}
