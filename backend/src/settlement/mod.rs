//! 资金条款、钱包交易和链上事实分层保存，任何一层都不能替另一层宣布付款成功。
use std::{
    collections::BTreeSet,
    env, format,
    str::FromStr,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use solana_hash::Hash;
use solana_pubkey::Pubkey;
use sqlx::{MySql, Row, Transaction};

use crate::{
    auth::Principal,
    database::Database,
    permissions::{self, TaskAccess},
    service::{ServiceError, pool},
};

mod accounts;
mod rpc;
mod transactions;
pub use rpc::{synchronize, synchronize_next};
pub(crate) use transactions::confirm_next;
pub use transactions::{
    IntentRequest, IntentView, SignedTransactionRequest, confirm, expire_prepared, prepare, relay,
};

#[derive(Clone, Serialize, Deserialize)]
pub struct ChainIdentity {
    pub network: String,
    pub genesis_hash: String,
    pub program_id: String,
    pub mint: String,
}

/// URL 可能携带 RPC 密钥，只存在进程内，不进入资金证据和 API 返回值。
pub(super) struct ChainConfig {
    pub identity: ChainIdentity,
    pub rpc_url: String,
}
impl ChainConfig {
    pub fn from_env() -> Result<Self, ServiceError> {
        let required = |name| {
            env::var(name)
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| ServiceError::unavailable("链上资金配置未完整设置"))
        };
        let rpc_url = required("PLATFORM_SOLANA_RPC_URL")?;
        let url =
            reqwest::Url::parse(&rpc_url).map_err(|_| ServiceError::invalid("RPC URL 格式无效"))?;
        let local = ["127.0.0.1", "localhost", "[::1]"].contains(&url.host_str().unwrap_or(""));
        if url.scheme() != "https" && !(local && url.scheme() == "http") {
            return Err(ServiceError::invalid(
                "RPC 需要 HTTPS，本地验证器可用回环 HTTP",
            ));
        }
        let identity = ChainIdentity {
            network: required("PLATFORM_WALLET_NETWORK")?,
            genesis_hash: required("PLATFORM_SOLANA_GENESIS_HASH")?,
            program_id: required("PLATFORM_SOLANA_PROGRAM_ID")?,
            mint: required("PLATFORM_SOLANA_MINT")?,
        };
        address(&identity.program_id)?;
        address(&identity.mint)?;
        Hash::from_str(&identity.genesis_hash)
            .map_err(|_| ServiceError::invalid("genesis hash 无效"))?;
        Ok(Self { identity, rpc_url })
    }

    pub fn matches(&self, binding: &Binding) -> Result<(), ServiceError> {
        if self.identity.network != binding.chain.network
            || self.identity.genesis_hash != binding.chain.genesis_hash
            || self.identity.program_id != binding.chain.program_id
            || self.identity.mint != binding.chain.mint
        {
            return Err(ServiceError::conflict(
                "环境链配置与冻结条款不同，不能静默迁移资金",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MilestoneRequest {
    pub agent_id: String,
    pub agent_version_id: String,
    pub beneficiary: String,
    /// 与 Agent 运维者已经签名验证的钱包核对，不能把任意地址写成 Agent 的收款钱包。
    pub step_ids: Vec<String>,
    pub amount: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingRequest {
    pub expected_task_version_id: String,
    pub publisher: String,
    pub reviewer: String,
    pub arbitrator: String,
    pub deadline: String,
    pub review_deadline: String,
    pub dispute_deadline: String,
    pub arbitration_deadline: String,
    pub milestones: Vec<MilestoneRequest>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Binding {
    pub schema: String,
    pub platform_domain: String,
    pub task_id: String,
    pub task_version_id: String,
    pub agreement_sha256: String,
    pub plan_sha256: String,
    pub chain: ChainIdentity,
    pub task_hash: String,
    pub terms_hash: String,
    pub escrow_address: String,
    pub identity_address: String,
    pub vault_address: String,
    pub config_address: String,
    pub total: String,
    pub request: BindingRequest,
}

#[derive(Serialize)]
pub struct SettlementView {
    pub binding: Option<Binding>,
    pub projection: Option<serde_json::Value>,
    pub projection_fresh: bool,
    pub intents: Vec<IntentView>,
}

pub async fn view(
    database: &Database,
    principal: &Principal,
    task_id: &str,
) -> Result<SettlementView, ServiceError> {
    authorize_read(database, principal, task_id).await?;
    let binding = load(database, task_id).await?;
    let mut projection = None;
    let mut projection_fresh = false;
    if let Some(binding) = &binding {
        let row = sqlx::query("SELECT evidence_text, CASE WHEN verified_at >= DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 60 SECOND) AND execution_deadline > UNIX_TIMESTAMP(CURRENT_TIMESTAMP) THEN 1 ELSE 0 END AS fresh FROM chain_projections WHERE task_version_id = ?")
            .bind(&binding.task_version_id).fetch_optional(pool(database)?).await.map_err(|_| failed())?;
        if let Some(row) = row {
            let text: String = row.try_get("evidence_text").map_err(|_| failed())?;
            projection = Some(serde_json::from_str(&text).map_err(|_| failed())?);
            projection_fresh = row.try_get::<i32, _>("fresh").map_err(|_| failed())? == 1;
        }
    }
    Ok(SettlementView {
        binding,
        projection,
        projection_fresh,
        intents: transactions::list(database, task_id).await?,
    })
}

/// 资金参与人可以查看自己签署的条款；此授权不授予任务输入文件或模型凭证的访问权。
pub(crate) async fn authorize_read(
    database: &Database,
    principal: &Principal,
    task_id: &str,
) -> Result<(), ServiceError> {
    match permissions::require_read(database, principal, task_id).await {
        Ok(()) => return Ok(()),
        Err(error) if error.code != "not_found" && error.code != "forbidden" => return Err(error),
        Err(_) => {}
    }
    let binding = load(database, task_id)
        .await?
        .ok_or_else(|| ServiceError::not_found("任务不存在或无权访问"))?;
    let wallets = sqlx::query("SELECT wallet_address FROM wallet_identities WHERE user_id = ? AND network = ? AND status = 'active' AND verified_at IS NOT NULL")
        .bind(principal.user_id()).bind(&binding.chain.network).fetch_all(pool(database)?).await.map_err(|_| failed())?;
    for wallet in wallets {
        let wallet: String = wallet.try_get("wallet_address").map_err(|_| failed())?;
        if wallet == binding.request.publisher
            || wallet == binding.request.reviewer
            || wallet == binding.request.arbitrator
            || binding
                .request
                .milestones
                .iter()
                .any(|item| item.beneficiary == wallet)
        {
            return Ok(());
        }
    }
    Err(ServiceError::not_found("任务不存在或无权访问"))
}

pub fn network() -> Result<ChainIdentity, ServiceError> {
    Ok(ChainConfig::from_env()?.identity)
}

/// 冻结发生在发布之后、创建托管之前。重复提交只接受完全相同条款。
pub async fn bind(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    mut request: BindingRequest,
) -> Result<Binding, ServiceError> {
    // 已发布约定只允许冻结一份完整资金条款；重复请求必须与原收款人、金额和期限完全一致。
    let config = ChainConfig::from_env()?;
    validate_request(&request, 0)?;
    for milestone in &mut request.milestones {
        milestone.step_ids.sort();
    }
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    permissions::authorize_task(&mut transaction, principal, task_id, TaskAccess::Write).await?;
    let task = sqlx::query("SELECT t.status, t.creator_user_id, t.current_version_id, v.terms_hash, v.plan_hash, v.settlement_asset FROM tasks t JOIN task_versions v ON v.task_version_id = t.current_version_id WHERE t.task_id = ?")
        .bind(task_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    let version: String = task.try_get("current_version_id").map_err(|_| failed())?;
    if version != request.expected_task_version_id {
        return Err(ServiceError::conflict("资金条款引用旧任务版本"));
    }
    let previous = sqlx::query(
        "SELECT binding_text, binding_sha256 FROM task_chain_bindings WHERE task_version_id = ?",
    )
    .bind(&version)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    if let Some(row) = previous {
        let saved = checked_binding(&row)?;
        if bytes(&saved.request)? != bytes(&request)? {
            return Err(ServiceError::conflict(
                "资金条款已经冻结，请先核对原托管，不能替换收款人",
            ));
        }
        config.matches(&saved)?;
        return Ok(saved);
    }
    if task.try_get::<String, _>("status").map_err(|_| failed())? != "Published" {
        return Err(ServiceError::conflict("请先发布任务约定，再冻结资金条款"));
    }
    validate_request(&request, now()?)?;
    let asset: Option<String> = task.try_get("settlement_asset").map_err(|_| failed())?;
    if asset.as_deref() != Some(config.identity.mint.as_str()) {
        return Err(ServiceError::conflict(
            "任务结算资产必须明确填写当前配置的 Token Mint",
        ));
    }
    let creator: String = task.try_get("creator_user_id").map_err(|_| failed())?;
    verified_wallet(
        &mut transaction,
        &creator,
        &config.identity.network,
        &request.publisher,
    )
    .await?;
    let steps: Vec<String> = sqlx::query_scalar(
        "SELECT step_id FROM task_steps WHERE task_version_id = ? ORDER BY step_id",
    )
    .bind(&version)
    .fetch_all(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    let all_steps: BTreeSet<_> = request
        .milestones
        .iter()
        .flat_map(|milestone| milestone.step_ids.iter().cloned())
        .collect();
    // 每个正式步骤必须恰好分配到一个资金里程碑，不能遗漏执行或重复报价。
    if steps.is_empty() || all_steps != steps.into_iter().collect() {
        return Err(ServiceError::conflict(
            "资金里程碑必须恰好覆盖当前版本的所有步骤",
        ));
    }
    for (index, milestone) in request.milestones.iter().enumerate() {
        let operator: Option<String> = sqlx::query_scalar("SELECT a.operator_user_id FROM agents a JOIN agent_versions v ON v.agent_id = a.agent_id WHERE a.agent_id = ? AND v.agent_version_id = ? AND a.status = 'active' AND v.status = 'active' FOR SHARE")
            .bind(&milestone.agent_id).bind(&milestone.agent_version_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?.flatten();
        let operator = operator
            .ok_or_else(|| ServiceError::conflict("Agent 版本不可用或尚未设置运维者账号"))?;
        verified_wallet(
            &mut transaction,
            &operator,
            &config.identity.network,
            &milestone.beneficiary,
        )
        .await?;
        for step_id in &milestone.step_ids {
            let capable: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_steps s JOIN agent_capabilities c ON c.capability_key = s.capability_key WHERE s.step_id = ? AND c.agent_version_id = ? AND c.status = 'active'")
                .bind(step_id).bind(&milestone.agent_version_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
            if capable == 0 {
                return Err(ServiceError::conflict("所选 Agent 版本没有步骤要求的能力"));
            }
            sqlx::query("INSERT INTO chain_step_bindings (step_id, task_version_id, milestone_index, agent_id, agent_version_id, beneficiary) VALUES (?, ?, ?, ?, ?, ?)")
                .bind(step_id).bind(&version).bind(index as i32).bind(&milestone.agent_id).bind(&milestone.agent_version_id)
                .bind(&milestone.beneficiary).execute(&mut *transaction).await.map_err(|_| failed())?;
        }
    }
    let domain = env::var("PLATFORM_AGENT_DOMAIN")
        .ok()
        .filter(|value| platform_agent_sdk::protocol::valid_domain(value))
        .ok_or_else(|| ServiceError::invalid("缺少稳定的平台标识"))?;
    let agreement: String = task
        .try_get::<Option<String>, _>("terms_hash")
        .map_err(|_| failed())?
        .ok_or_else(|| ServiceError::conflict("约定尚未确认"))?;
    let plan: String = task
        .try_get::<Option<String>, _>("plan_hash")
        .map_err(|_| failed())?
        .ok_or_else(|| ServiceError::conflict("计划尚未确认"))?;
    let task_hash = digest(
        &serde_json::json!({"schema":"chain_task_v1","platform_domain":domain,"task_id":task_id,"task_version_id":version}),
    )?;
    // terms_hash 不包含自身和派生账户，防止循环摘要；包含原约定、计划及全部链上参与者/金额/时间。
    let terms_hash = digest(
        &serde_json::json!({"schema":"chain_terms_v1","platform_domain":domain,"task_hash":task_hash,
        "agreement_sha256":agreement,"plan_sha256":plan,"chain":config.identity,"request":request}),
    )?;
    let program = address(&config.identity.program_id)?;
    let publisher = address(&request.publisher)?;
    let hash = hash32(&task_hash)?;
    let (escrow, _) =
        Pubkey::find_program_address(&[b"escrow", publisher.as_ref(), &hash], &program);
    let (identity, _) =
        Pubkey::find_program_address(&[b"identity", publisher.as_ref(), &hash], &program);
    let (vault, _) = Pubkey::find_program_address(&[b"vault", escrow.as_ref()], &program);
    let (global, _) = Pubkey::find_program_address(&[b"config"], &program);
    let binding = Binding {
        schema: "chain_binding_v1".to_owned(),
        platform_domain: domain,
        task_id: task_id.to_owned(),
        task_version_id: version,
        agreement_sha256: agreement,
        plan_sha256: plan,
        chain: config.identity,
        task_hash,
        terms_hash,
        escrow_address: escrow.to_string(),
        identity_address: identity.to_string(),
        vault_address: vault.to_string(),
        config_address: global.to_string(),
        total: total(&request)?.to_string(),
        request,
    };
    let text = serde_json::to_string(&binding).map_err(|_| failed())?;
    if text.len() > 65535 {
        return Err(ServiceError::invalid("资金条款超过 64 KiB"));
    }
    sqlx::query("INSERT INTO task_chain_bindings (task_version_id, task_id, binding_sha256, binding_text, next_sync_at, created_at) VALUES (?, ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(&binding.task_version_id).bind(task_id).bind(digest(&binding)?).bind(text)
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    transaction.commit().await.map_err(|_| failed())?;
    Ok(binding)
}

/// 原始地址逐字比较，避免数据库默认的不区分大小写排序规则混淆 Base58 地址。
async fn verified_wallet(
    transaction: &mut Transaction<'_, MySql>,
    user: &str,
    network: &str,
    wallet: &str,
) -> Result<(), ServiceError> {
    let rows = sqlx::query("SELECT wallet_address FROM wallet_identities WHERE user_id = ? AND network = ? AND status = 'active' AND verified_at IS NOT NULL FOR SHARE")
        .bind(user).bind(network).fetch_all(&mut **transaction).await.map_err(|_| failed())?;
    if rows
        .iter()
        .any(|row| row.try_get::<String, _>("wallet_address").ok().as_deref() == Some(wallet))
    {
        return Ok(());
    }
    Err(ServiceError::forbidden(
        "发布者或 Agent 运维者尚未验证此收款钱包",
    ))
}

pub(super) async fn signer_wallet(
    transaction: &mut Transaction<'_, MySql>,
    principal: &Principal,
    binding: &Binding,
    signer: &str,
) -> Result<(), ServiceError> {
    // 交易角色来自已验证钱包，管理引导身份不能替代真实钱包持有人。
    // 管理令牌也不能冒充用户钱包；交易最终仍需所选地址的真实签名。
    permissions::authorize_identity(transaction, principal).await?;
    verified_wallet(
        transaction,
        principal.user_id(),
        &binding.chain.network,
        signer,
    )
    .await
}

pub(super) async fn load(
    database: &Database,
    task_id: &str,
) -> Result<Option<Binding>, ServiceError> {
    let row = sqlx::query("SELECT b.binding_text, b.binding_sha256 FROM task_chain_bindings b JOIN tasks t ON t.current_version_id = b.task_version_id WHERE t.task_id = ?")
        .bind(task_id).fetch_optional(pool(database)?).await.map_err(|_| failed())?;
    row.as_ref().map(checked_binding).transpose()
}

fn decode_binding(text: &str) -> Result<Binding, ServiceError> {
    serde_json::from_str(text).map_err(|_| failed())
}
fn checked_binding(row: &sqlx::mysql::MySqlRow) -> Result<Binding, ServiceError> {
    // 每次使用冻结条款前校验摘要，持久数据损坏时停止构造资金交易。
    let text: String = row.try_get("binding_text").map_err(|_| failed())?;
    let checksum: String = row.try_get("binding_sha256").map_err(|_| failed())?;
    let binding = decode_binding(&text)?;
    if digest(&binding)? != checksum {
        return Err(ServiceError::conflict("冻结资金条款摘要损坏，停止构造交易"));
    }
    Ok(binding)
}

/// 新派发、领取和模型开销共用此门；投影不存在、过期或链上停机都拒绝开始新工作。
pub(crate) async fn require_execution(
    transaction: &mut Transaction<'_, MySql>,
    version: &str,
) -> Result<(), ServiceError> {
    // 平台状态不能替代新鲜链上投影；无法核验资金时停止新增执行与费用。
    let ready: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chain_projections WHERE task_version_id = ? AND execution_allowed = 1 AND verified_at >= DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 60 SECOND) AND execution_deadline > UNIX_TIMESTAMP(CURRENT_TIMESTAMP)")
        .bind(version).fetch_one(&mut **transaction).await.map_err(|_| failed())?;
    if ready != 1 {
        return Err(ServiceError::conflict(
            "资金状态未核验、已过期或已冻结，暂停新增执行和费用",
        ));
    }
    Ok(())
}

fn validate_request(request: &BindingRequest, now: i64) -> Result<(), ServiceError> {
    // 先检查参与地址、期限顺序和里程碑覆盖，冻结后不再接受任意替换收款人。
    for value in [&request.publisher, &request.reviewer, &request.arbitrator] {
        address(value)?;
    }
    let times = [
        &request.deadline,
        &request.review_deadline,
        &request.dispute_deadline,
        &request.arbitration_deadline,
    ]
    .map(|value| {
        value
            .parse::<i64>()
            .map_err(|_| ServiceError::invalid("期限使用 Unix 秒整数文本"))
    });
    let [a, b, c, d] = times;
    let values = [now, a?, b?, c?, d?];
    for (text, value) in [
        &request.deadline,
        &request.review_deadline,
        &request.dispute_deadline,
        &request.arbitration_deadline,
    ]
    .into_iter()
    .zip(&values[1..])
    {
        if value.to_string() != *text {
            return Err(ServiceError::invalid("期限需为规范 Unix 秒整数文本"));
        }
    }
    if !values.windows(2).all(|pair| pair[0] < pair[1])
        || request.milestones.is_empty()
        || request.milestones.len() > 8
    {
        return Err(ServiceError::invalid(
            "需 1–8 个里程碑，四个期限必须递增且晚于当前时间",
        ));
    }
    let mut seen = BTreeSet::new();
    for milestone in &request.milestones {
        address(&milestone.beneficiary)?;
        if milestone.step_ids.is_empty() || milestone.step_ids.len() > 128 {
            return Err(ServiceError::invalid("里程碑步骤数量无效"));
        }
        for step in &milestone.step_ids {
            if !seen.insert(step) {
                return Err(ServiceError::invalid("步骤不能重复分配到资金里程碑"));
            }
        }
    }
    total(request)?;
    Ok(())
}

fn total(request: &BindingRequest) -> Result<u64, ServiceError> {
    request.milestones.iter().try_fold(0_u64, |sum, item| {
        sum.checked_add(token_amount(&item.amount)?)
            .ok_or_else(|| ServiceError::invalid("Token 金额合计超出 u64"))
    })
}

pub(super) fn token_amount(text: &str) -> Result<u64, ServiceError> {
    // Token 使用链上最小单位的 u64 整数，禁止浮点换算、零值和非规范文本。
    let number = text
        .parse::<u64>()
        .map_err(|_| ServiceError::invalid("Token 金额需为 u64 最小单位整数"))?;
    if number == 0 || number.to_string() != text {
        return Err(ServiceError::invalid("Token 金额需为规范的正整数文本"));
    }
    Ok(number)
}

pub(super) fn address(text: &str) -> Result<Pubkey, ServiceError> {
    let key = Pubkey::from_str(text).map_err(|_| ServiceError::invalid("链上地址格式无效"))?;
    if key == Pubkey::default() || key.to_string() != text {
        return Err(ServiceError::invalid("地址不能为零地址或非规范编码"));
    }
    Ok(key)
}

pub(super) fn hash32(text: &str) -> Result<[u8; 32], ServiceError> {
    if !platform_agent_sdk::protocol::valid_sha256(text) {
        return Err(ServiceError::invalid("需要小写 SHA-256 摘要"));
    }
    let mut output = [0; 32];
    for (index, pair) in text.as_bytes().chunks_exact(2).enumerate() {
        let digit = |byte: u8| {
            if byte <= b'9' {
                byte - b'0'
            } else {
                byte - b'a' + 10
            }
        };
        output[index] = digit(pair[0]) * 16 + digit(pair[1]);
    }
    Ok(output)
}

pub(super) fn bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, ServiceError> {
    platform_agent_sdk::protocol::canonical_bytes(
        &serde_json::to_value(value).map_err(|_| failed())?,
    )
    .map_err(|_| failed())
}
pub(super) fn digest<T: Serialize>(value: &T) -> Result<String, ServiceError> {
    Ok(hex(&Sha256::digest(bytes(value)?)))
}
pub(super) fn hex(value: &[u8]) -> String {
    value.iter().map(|byte| format!("{byte:02x}")).collect()
}
pub(super) fn now() -> Result<i64, ServiceError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| i64::try_from(time.as_secs()).ok())
        .ok_or_else(failed)
}
pub(super) fn failed() -> ServiceError {
    ServiceError::internal("资金条款或链上证据读写失败")
}

/// 部分里程碑已批准时，不能因为同任务还有别的里程碑执行中就重复运行已结算步骤。
pub(crate) async fn require_step_execution(
    transaction: &mut Transaction<'_, MySql>,
    version: &str,
    step_id: &str,
) -> Result<(), ServiceError> {
    // 除了任务可执行，还要确认此里程碑仍待执行，已批准的步骤不能因其他步骤未完而重跑。
    require_execution(transaction, version).await?;
    let row = sqlx::query("SELECT b.milestone_index, p.evidence_text FROM chain_step_bindings b JOIN chain_projections p ON p.task_version_id = b.task_version_id WHERE b.step_id = ? AND b.task_version_id = ?")
        .bind(step_id).bind(version).fetch_optional(&mut **transaction).await.map_err(|_| failed())?.ok_or_else(|| ServiceError::conflict("步骤没有冻结的资金归属"))?;
    let index: i32 = row.try_get("milestone_index").map_err(|_| failed())?;
    let text: String = row.try_get("evidence_text").map_err(|_| failed())?;
    let evidence: serde_json::Value = serde_json::from_str(&text).map_err(|_| failed())?;
    let path = format!("/state/milestones/{index}/status");
    if !evidence
        .pointer(&path)
        .and_then(serde_json::Value::as_str)
        .is_some_and(|state| ["Pending", "RevisionRequested"].contains(&state))
    {
        return Err(ServiceError::conflict(
            "该里程碑已经提交或结算，返工需先完成链上返工授权",
        ));
    }
    Ok(())
}
