//! 服务端构造单钱包、单业务指令交易；钱包只能签固定消息，广播结果不代替 finalized。
use base64::{Engine, engine::general_purpose::STANDARD};
use bincode::Options;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use solana_hash::Hash;
use solana_instruction::{AccountMeta, Instruction};
use solana_message::Message;
use solana_pubkey::Pubkey;
use solana_signature::Signature;
use solana_system_interface::program as system_program;
use solana_transaction::Transaction as SolanaTransaction;
use sqlx::Row;
use std::{format, str::FromStr, vec};

use super::{
    Binding,
    accounts::TOKEN_PROGRAM,
    address, digest, failed, hash32, load, now,
    rpc::{Rpc, synchronize_binding},
    signer_wallet, token_amount,
};
use crate::{
    auth::Principal,
    database::Database,
    service::{ServiceError, id, pool},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Create,
    Fund {
        source: String,
    },
    Accept,
    LockPlan,
    Submit {
        index: u8,
    },
    Approve {
        index: u8,
    },
    Revision {
        index: u8,
    },
    Dispute {
        evidence_sha256: String,
    },
    Resolve {
        awards: Vec<String>,
        resolution_sha256: String,
    },
    Timeout,
    Claim {
        index: u8,
        destination: String,
    },
    Refund {
        destination: String,
    },
    Cancel,
    Close {
        destination: String,
    },
}
impl Operation {
    fn name(&self) -> &'static str {
        match self {
            Self::Create => "create_task",
            Self::Fund { .. } => "fund_task",
            Self::Accept => "accept_task",
            Self::LockPlan => "lock_plan",
            Self::Submit { .. } => "submit_milestone",
            Self::Approve { .. } => "approve_milestone",
            Self::Revision { .. } => "request_revision",
            Self::Dispute { .. } => "open_dispute",
            Self::Resolve { .. } => "resolve_dispute",
            Self::Timeout => "trigger_timeout",
            Self::Claim { .. } => "claim_milestone",
            Self::Refund { .. } => "request_refund",
            Self::Cancel => "cancel_before_funding",
            Self::Close { .. } => "close_task",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntentRequest {
    pub expected_task_version_id: String,
    pub signer: String,
    pub operation: Operation,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedTransactionRequest {
    pub transaction_base64: String,
}

#[derive(Serialize)]
pub struct IntentView {
    pub intent_id: String,
    pub operation: String,
    pub status: String,
    pub signer: String,
    pub transaction_base64: String,
    pub transaction_signature: Option<String>,
    pub last_valid_block_height: String,
    pub summary: Value,
}

pub(super) async fn list(
    database: &Database,
    task_id: &str,
) -> Result<Vec<IntentView>, ServiceError> {
    let rows = sqlx::query("SELECT t.settlement_transaction_id, t.transaction_type, t.status, t.transaction_signature, t.intent_payload, m.signer_address, m.unsigned_transaction_base64, m.last_valid_block_height FROM settlement_transactions t JOIN chain_intent_messages m ON m.settlement_transaction_id = t.settlement_transaction_id WHERE t.task_id = ? ORDER BY t.created_at DESC, t.settlement_transaction_id DESC LIMIT 100")
        .bind(task_id).fetch_all(pool(database)?).await.map_err(|_| failed())?;
    rows.iter().map(view).collect()
}
fn view(row: &sqlx::mysql::MySqlRow) -> Result<IntentView, ServiceError> {
    let text: String = row.try_get("intent_payload").map_err(|_| failed())?;
    Ok(IntentView {
        intent_id: row
            .try_get("settlement_transaction_id")
            .map_err(|_| failed())?,
        operation: row.try_get("transaction_type").map_err(|_| failed())?,
        status: row.try_get("status").map_err(|_| failed())?,
        signer: row.try_get("signer_address").map_err(|_| failed())?,
        transaction_base64: row
            .try_get("unsigned_transaction_base64")
            .map_err(|_| failed())?,
        transaction_signature: row.try_get("transaction_signature").map_err(|_| failed())?,
        last_valid_block_height: row
            .try_get("last_valid_block_height")
            .map_err(|_| failed())?,
        summary: serde_json::from_str(&text).map_err(|_| failed())?,
    })
}

async fn one(
    database: &Database,
    task_id: &str,
    intent_id: &str,
) -> Result<IntentView, ServiceError> {
    let row = sqlx::query("SELECT t.settlement_transaction_id, t.transaction_type, t.status, t.transaction_signature, t.intent_payload, m.signer_address, m.unsigned_transaction_base64, m.last_valid_block_height FROM settlement_transactions t JOIN chain_intent_messages m ON m.settlement_transaction_id = t.settlement_transaction_id WHERE t.task_id = ? AND t.settlement_transaction_id = ?")
        .bind(task_id).bind(intent_id).fetch_optional(pool(database)?).await.map_err(|_| failed())?
        .ok_or_else(|| ServiceError::not_found("资金交易意图不存在"))?;
    view(&row)
}

/// 先查幂等结果，再查询链；RPC 失败不会让同一请求失去已经保存的交易。
pub async fn prepare(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    key: &str,
    request: IntentRequest,
) -> Result<IntentView, ServiceError> {
    // 先恢复原幂等交易意图，再读取链事实；钱包重复点击不会生成第二笔待签资金操作。
    super::authorize_read(database, principal, task_id).await?;
    if key.is_empty() || key.len() > 255 {
        return Err(ServiceError::invalid("资金交易需要稳定的 Idempotency-Key"));
    }
    let binding = load(database, task_id)
        .await?
        .ok_or_else(|| ServiceError::conflict("请先冻结资金条款"))?;
    if request.expected_task_version_id != binding.task_version_id {
        return Err(ServiceError::conflict("交易引用旧资金条款"));
    }
    let request_hash = digest(&json!({"task_id":task_id,"request":request}))?;
    let saved = sqlx::query("SELECT settlement_transaction_id, request_sha256 FROM chain_intent_messages WHERE actor_id = ? AND idempotency_key = ?")
        .bind(principal.user_id()).bind(key).fetch_optional(pool(database)?).await.map_err(|_| failed())?;
    if let Some(saved) = saved {
        if saved
            .try_get::<String, _>("request_sha256")
            .map_err(|_| failed())?
            != request_hash
        {
            return Err(ServiceError::conflict("幂等键已经绑定其他资金请求"));
        }
        let intent_id: String = saved
            .try_get("settlement_transaction_id")
            .map_err(|_| failed())?;
        return one(database, task_id, &intent_id).await;
    }
    let projection = synchronize_binding(database, &binding, 0).await?;
    let rpc = Rpc::new(&binding)?;
    rpc.verify_network().await?;
    verify_token_destination(&rpc, &binding, &request.operation).await?;
    let recent = rpc
        .call("getLatestBlockhash", json!([{"commitment":"finalized"}]))
        .await?;
    let blockhash = recent
        .pointer("/value/blockhash")
        .and_then(Value::as_str)
        .ok_or_else(failed)?;
    let height = recent
        .pointer("/value/lastValidBlockHeight")
        .and_then(Value::as_u64)
        .ok_or_else(failed)?;
    let signer = address(&request.signer)?;
    // 指令及产物摘要在任务锁内构造，保持本次钱包确认与冻结业务内容一致。
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    let task =
        sqlx::query("SELECT current_version_id, status FROM tasks WHERE task_id = ? FOR UPDATE")
            .bind(task_id)
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| failed())?;
    if task
        .try_get::<String, _>("current_version_id")
        .map_err(|_| failed())?
        != binding.task_version_id
    {
        return Err(ServiceError::conflict("准备交易期间任务版本发生变化"));
    }
    signer_wallet(&mut transaction, principal, &binding, &request.signer).await?;
    // 单任务只允许一个未解决意图，防止钱包未返回就换键创建第二笔资金操作。
    let pending: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settlement_transactions WHERE task_version_id = ? AND status NOT IN ('finalized','failed','expired')")
        .bind(&binding.task_version_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    if pending > 0 {
        return Err(ServiceError::conflict(
            "已有待签名或待确认交易，请先处理原意图",
        ));
    }
    let local_status: String = task.try_get("status").map_err(|_| failed())?;
    if ["Cancelled", "Expired", "Failed"].contains(&local_status.as_str())
        && std::matches!(
            request.operation,
            Operation::Create | Operation::Fund { .. } | Operation::LockPlan
        )
    {
        return Err(ServiceError::conflict(
            "链下任务已经终止，不能新建或启动资金托管",
        ));
    }
    let instruction = instruction(&mut transaction, &binding, &request, &projection).await?;
    let instruction_summary = json!({"program_id":instruction.program_id.to_string(),"data_base64":STANDARD.encode(&instruction.data),
        "accounts":instruction.accounts.iter().map(|account| json!({"address":account.pubkey.to_string(),"is_signer":account.is_signer,"is_writable":account.is_writable})).collect::<Vec<_>>()});
    let mut message = Message::new(&[instruction], Some(&signer));
    message.recent_blockhash = Hash::from_str(blockhash).map_err(|_| failed())?;
    // 后端只生成未签名消息，网络手续费与账户租金由钱包确认，不在服务器保存用户私钥。
    let unsigned = SolanaTransaction::new_unsigned(message);
    let encoded = bincode::serialize(&unsigned).map_err(|_| failed())?;
    if encoded.len() > 1232 {
        return Err(ServiceError::invalid(
            "交易超出链上数据包上限，请减少里程碑规模",
        ));
    }
    let tx_base64 = STANDARD.encode(encoded);
    let summary = json!({"request":request,"network":binding.chain,"task_hash":binding.task_hash,"terms_hash":binding.terms_hash,
        "escrow":binding.escrow_address,"total":binding.total,"milestones":binding.request.milestones,
        "instruction":instruction_summary,"fee_payer":request.signer,"fee_policy":"wallet_pays_network_fee_and_account_rent"});
    let transfer_amount = if std::matches!(request.operation, Operation::Fund { .. }) {
        Some(binding.total.clone())
    } else {
        None
    };
    let intent_id = id("intent");
    sqlx::query("INSERT INTO settlement_transactions (settlement_transaction_id, task_id, task_version_id, transaction_type, network, program_id, amount, asset_mint, status, intent_payload, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'prepared', ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
        .bind(&intent_id).bind(task_id).bind(&binding.task_version_id).bind(request.operation.name()).bind(&binding.chain.network)
        .bind(&binding.chain.program_id).bind(transfer_amount).bind(&binding.chain.mint).bind(summary.to_string())
        .execute(&mut *transaction).await.map_err(|_| failed())?;
    sqlx::query("INSERT INTO chain_intent_messages (settlement_transaction_id, task_version_id, actor_id, idempotency_key, request_sha256, signer_address, message_base64, unsigned_transaction_base64, last_valid_block_height, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, CURRENT_TIMESTAMP)")
        .bind(&intent_id).bind(&binding.task_version_id).bind(principal.user_id()).bind(key).bind(request_hash).bind(&request.signer)
        .bind(STANDARD.encode(unsigned.message_data())).bind(tx_base64).bind(height.to_string())
        .execute(&mut *transaction).await.map_err(|_| ServiceError::conflict("资金请求已并发登记，请用原幂等键查询"))?;
    transaction.commit().await.map_err(|_| failed())?;
    one(database, task_id, &intent_id).await
}

/// 此处只固定业务指令；不包含任意转账、任意程序调用或代签入口。
async fn instruction(
    transaction: &mut sqlx::Transaction<'_, sqlx::MySql>,
    binding: &Binding,
    request: &IntentRequest,
    projection: &Value,
) -> Result<Instruction, ServiceError> {
    // 只根据冻结条款构造允许的业务指令，不能让浏览器传入任意程序或转账数据。
    let signer = address(&request.signer)?;
    let escrow = address(&binding.escrow_address)?;
    let mint = address(&binding.chain.mint)?;
    let vault = address(&binding.vault_address)?;
    let token_program = address(TOKEN_PROGRAM)?;
    let mut data =
        Sha256::digest(format!("global:{}", request.operation.name()).as_bytes())[..8].to_vec();
    let mut metas = vec![
        AccountMeta::new_readonly(signer, true),
        AccountMeta::new(escrow, false),
    ];
    let publisher = || {
        if request.signer == binding.request.publisher {
            Ok(())
        } else {
            Err(unauthorized())
        }
    };
    let reviewer = || {
        if request.signer == binding.request.reviewer {
            Ok(())
        } else {
            Err(unauthorized())
        }
    };
    let milestone = |index: u8| {
        binding
            .request
            .milestones
            .get(index as usize)
            .ok_or_else(|| ServiceError::invalid("里程碑索引越界"))
    };
    let status = projection
        .get("chain_status")
        .and_then(Value::as_str)
        .ok_or_else(failed)?;
    match &request.operation {
        Operation::Create => {
            publisher()?;
            if status != "AccountMissing" {
                return Err(ServiceError::conflict("托管账户已经存在"));
            }
            // 只能在三类任务账户全部缺失时创建；identity 单独存在代表历史任务，禁止重建。
            let raw = projection
                .get("raw_accounts")
                .and_then(Value::as_array)
                .ok_or_else(failed)?;
            // 永久身份仍在就代表任务曾存在，不能因主账户已关闭而重建同一任务。
            if !raw[..3].iter().all(Value::is_null) {
                return Err(ServiceError::conflict(
                    "存在历史任务身份或残留账户，不能重建",
                ));
            }
            if now()?
                >= binding
                    .request
                    .deadline
                    .parse::<i64>()
                    .map_err(|_| failed())?
            {
                return Err(ServiceError::conflict("任务期限已经过去"));
            }
            data.extend_from_slice(&hash32(&binding.task_hash)?);
            data.extend_from_slice(&hash32(&binding.terms_hash)?);
            data.extend_from_slice(&1_u16.to_le_bytes());
            data.extend_from_slice(address(&binding.request.reviewer)?.as_ref());
            data.extend_from_slice(address(&binding.request.arbitrator)?.as_ref());
            for value in [
                &binding.request.deadline,
                &binding.request.review_deadline,
                &binding.request.dispute_deadline,
                &binding.request.arbitration_deadline,
            ] {
                data.extend_from_slice(&value.parse::<i64>().map_err(|_| failed())?.to_le_bytes());
            }
            data.extend_from_slice(&(binding.request.milestones.len() as u32).to_le_bytes());
            for item in &binding.request.milestones {
                data.extend_from_slice(address(&item.beneficiary)?.as_ref());
                data.extend_from_slice(&token_amount(&item.amount)?.to_le_bytes());
            }
            metas = vec![
                AccountMeta::new(signer, true),
                AccountMeta::new_readonly(address(&binding.config_address)?, false),
                AccountMeta::new(escrow, false),
                AccountMeta::new(address(&binding.identity_address)?, false),
                AccountMeta::new_readonly(mint, false),
                AccountMeta::new(vault, false),
                AccountMeta::new_readonly(token_program, false),
                AccountMeta::new_readonly(system_program::id(), false),
            ];
        }
        Operation::Fund { source } => {
            publisher()?;
            ensure_status(status, &["Created"])?;
            metas = vec![
                AccountMeta::new_readonly(signer, true),
                AccountMeta::new(escrow, false),
                AccountMeta::new_readonly(mint, false),
                AccountMeta::new(address(source)?, false),
                AccountMeta::new(vault, false),
                AccountMeta::new_readonly(token_program, false),
            ];
        }
        Operation::Accept => {
            ensure_status(status, &["Funded", "Accepted"])?;
            if !binding
                .request
                .milestones
                .iter()
                .any(|item| item.beneficiary == request.signer)
            {
                return Err(unauthorized());
            }
        }
        Operation::LockPlan => {
            publisher()?;
            ensure_status(status, &["Accepted"])?;
        }
        Operation::Submit { index } => {
            if milestone(*index)?.beneficiary != request.signer {
                return Err(unauthorized());
            }
            ensure_status(status, &["Executing", "Submitted", "PartiallyReleased"])?;
            ensure_milestone(projection, *index, &["Pending", "RevisionRequested"])?;
            let hash = artifact_hash(transaction, binding, *index).await?;
            data.push(*index);
            data.extend_from_slice(&hash32(&hash)?);
        }
        Operation::Approve { index } | Operation::Revision { index } => {
            reviewer()?;
            milestone(*index)?;
            data.push(*index);
            ensure_milestone(projection, *index, &["Submitted"])?;
            if std::matches!(request.operation, Operation::Approve { .. }) {
                let hash = artifact_hash(transaction, binding, *index).await?;
                let path = format!("/state/milestones/{index}/artifact_hash");
                // 批准对象必须是链上已提交的同一份交付摘要，不能批准本地后来替换的产物。
                if projection.pointer(&path).and_then(Value::as_str) != Some(hash.as_str()) {
                    return Err(ServiceError::conflict(
                        "链上提交摘要与当前交付证据不同，不能批准",
                    ));
                }
                let accepted: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reviews WHERE task_version_id = ? AND decision = 'approve'")
                    .bind(&binding.task_version_id).fetch_one(&mut **transaction).await.map_err(|_| failed())?;
                // 链下验收和链上权益是两个步骤，先有可追溯验收，才能准备批准交易。
                if accepted == 0 {
                    return Err(ServiceError::conflict("先完成链下交付验收，再批准资金权益"));
                }
            }
        }
        Operation::Dispute { evidence_sha256 } => {
            if request.signer != binding.request.publisher
                && request.signer != binding.request.reviewer
                && !binding
                    .request
                    .milestones
                    .iter()
                    .any(|item| item.beneficiary == request.signer)
            {
                return Err(unauthorized());
            }
            data.extend_from_slice(&nonzero_hash(evidence_sha256)?);
        }
        Operation::Resolve {
            awards,
            resolution_sha256,
        } => {
            if request.signer != binding.request.arbitrator {
                return Err(unauthorized());
            }
            ensure_status(status, &["Frozen"])?;
            if awards.len() != binding.request.milestones.len() {
                return Err(ServiceError::invalid("裁决需覆盖全部里程碑"));
            }
            data.extend_from_slice(&(awards.len() as u32).to_le_bytes());
            for (award, item) in awards.iter().zip(&binding.request.milestones) {
                let amount = canonical_u64(award)?;
                if amount > token_amount(&item.amount)? {
                    return Err(ServiceError::invalid("裁决超出里程碑报价"));
                }
                data.extend_from_slice(&amount.to_le_bytes());
            }
            data.extend_from_slice(&nonzero_hash(resolution_sha256)?);
        }
        Operation::Timeout => { /* 超时动作不转钱，合约使用链上时钟判断。 */ }
        Operation::Claim { index, destination } => {
            milestone(*index)?;
            ensure_milestone(projection, *index, &["Approved"])?;
            data.push(*index);
            metas = payout(
                signer,
                escrow,
                mint,
                vault,
                address(destination)?,
                token_program,
            );
        }
        Operation::Refund { destination } => {
            publisher()?;
            metas = payout(
                signer,
                escrow,
                mint,
                vault,
                address(destination)?,
                token_program,
            );
        }
        Operation::Cancel => {
            publisher()?;
            ensure_status(status, &["Created"])?;
        }
        Operation::Close { destination } => {
            publisher()?;
            ensure_status(status, &["Settled", "Refunded", "Cancelled"])?;
            metas = payout(
                signer,
                escrow,
                mint,
                vault,
                address(destination)?,
                token_program,
            );
            metas[0].is_writable = true;
        }
    }
    Ok(Instruction {
        program_id: address(&binding.chain.program_id)?,
        accounts: metas,
        data,
    })
}

fn ensure_milestone(projection: &Value, index: u8, allowed: &[&str]) -> Result<(), ServiceError> {
    let path = format!("/state/milestones/{index}/status");
    ensure_status(
        projection
            .pointer(&path)
            .and_then(Value::as_str)
            .ok_or_else(failed)?,
        allowed,
    )
}

/// 收/付款 Token 账户必须属于冻结参与者，不能把显示的钱包与真实 destination 分离。
async fn verify_token_destination(
    rpc: &Rpc,
    binding: &Binding,
    operation: &Operation,
) -> Result<(), ServiceError> {
    // 钱包地址和 Token 账户是两层身份，出款前核对账户 owner、Mint 和有效状态。
    let (account, owner) = match operation {
        Operation::Fund { source } => (source, &binding.request.publisher),
        Operation::Refund { destination } | Operation::Close { destination } => {
            (destination, &binding.request.publisher)
        }
        Operation::Claim { index, destination } => (
            destination,
            &binding
                .request
                .milestones
                .get(*index as usize)
                .ok_or_else(|| ServiceError::invalid("里程碑不存在"))?
                .beneficiary,
        ),
        _ => return Ok(()),
    };
    address(account)?;
    let result = rpc
        .call(
            "getAccountInfo",
            json!([account,{"commitment":"finalized","encoding":"base64"}]),
        )
        .await?;
    let account = result.get("value").ok_or_else(failed)?;
    if account.get("owner").and_then(Value::as_str) != Some(TOKEN_PROGRAM)
        || account.get("executable").and_then(Value::as_bool) != Some(false)
        || account.pointer("/data/1").and_then(Value::as_str) != Some("base64")
    {
        return Err(ServiceError::conflict("收付款账户不是传统 SPL Token 账户"));
    }
    let raw = STANDARD
        .decode(
            account
                .pointer("/data/0")
                .and_then(Value::as_str)
                .ok_or_else(failed)?,
        )
        .map_err(|_| failed())?;
    if raw.len() != 165
        || raw[108] != 1
        || &raw[..32] != address(&binding.chain.mint)?.as_ref()
        || &raw[32..64] != address(owner)?.as_ref()
    {
        return Err(ServiceError::conflict(
            "收付款 Token 账户的 Mint 或所有者不匹配",
        ));
    }
    Ok(())
}
fn payout(
    signer: Pubkey,
    escrow: Pubkey,
    mint: Pubkey,
    vault: Pubkey,
    destination: Pubkey,
    token: Pubkey,
) -> Vec<AccountMeta> {
    vec![
        AccountMeta::new_readonly(signer, true),
        AccountMeta::new(escrow, false),
        AccountMeta::new_readonly(mint, false),
        AccountMeta::new(vault, false),
        AccountMeta::new(destination, false),
        AccountMeta::new_readonly(token, false),
    ]
}
fn ensure_status(status: &str, allowed: &[&str]) -> Result<(), ServiceError> {
    if allowed.contains(&status) {
        Ok(())
    } else {
        Err(ServiceError::conflict("链上当前状态不允许准备该操作"))
    }
}
fn unauthorized() -> ServiceError {
    ServiceError::forbidden("当前钱包不是此操作锁定的链上参与者")
}
fn canonical_u64(text: &str) -> Result<u64, ServiceError> {
    let value = text
        .parse::<u64>()
        .map_err(|_| ServiceError::invalid("金额不是 u64 整数文本"))?;
    if value.to_string() != text {
        return Err(ServiceError::invalid("金额需为规范整数文本"));
    }
    Ok(value)
}
fn nonzero_hash(text: &str) -> Result<[u8; 32], ServiceError> {
    let hash = hash32(text)?;
    if hash == [0; 32] {
        return Err(ServiceError::invalid("证据摘要不能全零"));
    }
    Ok(hash)
}

/// 交付摘要由数据库证据生成，不让浏览器提供一个与交付物无关的 artifact_hash。
async fn artifact_hash(
    transaction: &mut sqlx::Transaction<'_, sqlx::MySql>,
    binding: &Binding,
    index: u8,
) -> Result<String, ServiceError> {
    // 按当前里程碑的真实交付记录生成摘要，浏览器不能自行指定无关文件证据。
    let item = binding
        .request
        .milestones
        .get(index as usize)
        .ok_or_else(|| ServiceError::invalid("里程碑不存在"))?;
    let mut evidence = Vec::new();
    for step_id in &item.step_ids {
        let state: String = sqlx::query_scalar(
            "SELECT status FROM task_steps WHERE step_id = ? AND task_version_id = ?",
        )
        .bind(step_id)
        .bind(&binding.task_version_id)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|_| failed())?;
        if !["Submitted", "Completed"].contains(&state.as_str()) {
            return Err(ServiceError::conflict("里程碑对应步骤尚未全部交付"));
        }
        let rows = sqlx::query("SELECT a.artifact_id, a.file_id, a.sha256, a.execution_id FROM artifacts a JOIN execution_runs e ON e.execution_id = a.execution_id WHERE a.step_id = ? AND e.task_version_id = ? AND a.status = 'submitted' ORDER BY a.artifact_id")
            .bind(step_id).bind(&binding.task_version_id).fetch_all(&mut **transaction).await.map_err(|_| failed())?;
        let mut artifacts = Vec::new();
        for row in rows {
            artifacts.push(json!({"artifact_id":row.try_get::<String,_>("artifact_id").map_err(|_| failed())?,
            "file_id":row.try_get::<String,_>("file_id").map_err(|_| failed())?,"sha256":row.try_get::<String,_>("sha256").map_err(|_| failed())?,
            "execution_id":row.try_get::<String,_>("execution_id").map_err(|_| failed())?}));
        }
        if artifacts.is_empty() {
            return Err(ServiceError::conflict("资金结算里程碑需要可核验的交付文件"));
        }
        evidence.push(json!({"step_id":step_id,"artifacts":artifacts}));
    }
    digest(
        &json!({"schema":"milestone_artifacts_v1","terms_hash":binding.terms_hash,"milestone_index":index,"steps":evidence}),
    )
}

/// 签名先落数据库，再发 RPC。重试同一已登记签名只查询，不再次广播。
pub async fn relay(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    intent_id: &str,
    request: SignedTransactionRequest,
) -> Result<IntentView, ServiceError> {
    // 验证签名消息与服务端原意图逐字节一致，再保存签名，最后才允许一次广播。
    super::authorize_read(database, principal, task_id).await?;
    let binding = load(database, task_id).await?.ok_or_else(failed)?;
    let rpc = Rpc::new(&binding)?;
    rpc.verify_network().await?;
    if request.transaction_base64.len() > 1700 {
        return Err(ServiceError::invalid("签名交易过大"));
    }
    let encoded = STANDARD
        .decode(&request.transaction_base64)
        .map_err(|_| ServiceError::invalid("交易 Base64 无效"))?;
    if encoded.len() > 1232 {
        return Err(ServiceError::invalid("交易超出链上数据包上限"));
    }
    let signed = decode_transaction(&encoded)?;
    if bincode::serialize(&signed).map_err(|_| failed())? != encoded {
        return Err(ServiceError::invalid("交易包含多余或非规范编码"));
    }
    signed
        .verify()
        .map_err(|_| ServiceError::invalid("钱包交易签名无效"))?;
    // 当前签名协议只接受一个钱包，额外签名者或改变付费人都不属于原意图。
    if signed.signatures.len() != 1 || signed.message.header.num_required_signatures != 1 {
        return Err(ServiceError::invalid("当前流程只接受单钱包交易"));
    }
    let signature = signed.signatures[0].to_string();
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    sqlx::query("SELECT task_id FROM tasks WHERE task_id = ? FOR UPDATE")
        .bind(task_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    let row = sqlx::query("SELECT t.status, t.task_version_id, t.transaction_signature, m.message_base64, m.signer_address, m.actor_id FROM settlement_transactions t JOIN chain_intent_messages m ON m.settlement_transaction_id = t.settlement_transaction_id WHERE t.task_id = ? AND t.settlement_transaction_id = ? FOR UPDATE")
        .bind(task_id).bind(intent_id).fetch_optional(&mut *transaction).await.map_err(|_| failed())?.ok_or_else(|| ServiceError::not_found("资金意图不存在"))?;
    let actor: String = row.try_get("actor_id").map_err(|_| failed())?;
    let signer: String = row.try_get("signer_address").map_err(|_| failed())?;
    if actor != principal.user_id()
        || row
            .try_get::<String, _>("task_version_id")
            .map_err(|_| failed())?
            != binding.task_version_id
    {
        return Err(unauthorized());
    }
    signer_wallet(&mut transaction, principal, &binding, &signer).await?;
    let expected: String = row.try_get("message_base64").map_err(|_| failed())?;
    if signed
        .message
        .account_keys
        .first()
        .map(ToString::to_string)
        .as_deref()
        != Some(signer.as_str())
        || STANDARD.encode(signed.message_data()) != expected
    {
        return Err(ServiceError::invalid("钱包修改了固定交易消息，拒绝广播"));
    }
    // 同签名重试直接转确认查询；不再次广播，也不允许换一个签名覆盖原记录。
    let saved: Option<String> = row.try_get("transaction_signature").map_err(|_| failed())?;
    if let Some(saved) = saved {
        if saved != signature {
            return Err(ServiceError::conflict("交易意图已经登记另一签名"));
        }
        transaction.commit().await.map_err(|_| failed())?;
        return confirm(database, principal, task_id, intent_id).await;
    }
    if row.try_get::<String, _>("status").map_err(|_| failed())? != "prepared" {
        return Err(ServiceError::conflict("该意图不再接受签名"));
    }
    sqlx::query("UPDATE settlement_transactions SET transaction_signature = ?, status = 'broadcasting', updated_at = CURRENT_TIMESTAMP WHERE settlement_transaction_id = ?")
        .bind(&signature).bind(intent_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    transaction.commit().await.map_err(|_| failed())?;
    // 签名已持久化才广播；RPC 返回失败或断线也可能已经收到交易，因此记 unknown。
    let outcome = rpc.call("sendTransaction", json!([request.transaction_base64,{"encoding":"base64","skipPreflight":false,"preflightCommitment":"finalized","maxRetries":0}])).await;
    let state = match outcome {
        Ok(value) if value.as_str() == Some(signature.as_str()) => "submitted",
        _ => "unknown",
    };
    sqlx::query("UPDATE settlement_transactions SET status = ?, updated_at = CURRENT_TIMESTAMP WHERE settlement_transaction_id = ? AND status = 'broadcasting'")
        .bind(state).bind(intent_id).execute(pool(database)?).await.map_err(|_| failed())?;
    one(database, task_id, intent_id).await
}

/// 只使用已登记签名；调用方不能填一个别人的成功交易来推进平台状态。
pub async fn confirm(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    intent_id: &str,
) -> Result<IntentView, ServiceError> {
    super::authorize_read(database, principal, task_id).await?;
    confirm_internal(database, task_id, intent_id).await
}

async fn confirm_internal(
    database: &Database,
    task_id: &str,
    intent_id: &str,
) -> Result<IntentView, ServiceError> {
    // 只查询意图已经登记的签名；finalized 状态还须配合实际交易正文和账户证据核验。
    let binding = load(database, task_id).await?.ok_or_else(failed)?;
    let intent = one(database, task_id, intent_id).await?;
    if ["finalized", "failed", "expired"].contains(&intent.status.as_str()) {
        return Ok(intent);
    }
    let Some(signature) = &intent.transaction_signature else {
        return Ok(intent);
    };
    Signature::from_str(signature).map_err(|_| failed())?;
    let rpc = Rpc::new(&binding)?;
    rpc.verify_network().await?;
    let result = rpc
        .call(
            "getSignatureStatuses",
            json!([[signature],{"searchTransactionHistory":true}]),
        )
        .await?;
    // 只有 finalized 才进入最终核对，暂缺签名状态时保留原意图等待后续查询。
    let status = result.pointer("/value/0").ok_or_else(failed)?;
    if status.is_null()
        || status.get("confirmationStatus").and_then(Value::as_str) != Some("finalized")
    {
        return Ok(intent);
    }
    let slot = status
        .get("slot")
        .and_then(Value::as_u64)
        .ok_or_else(failed)?;
    let transaction_result = rpc.call("getTransaction", json!([signature,{"encoding":"base64","commitment":"finalized","maxSupportedTransactionVersion":0}])).await?;
    if transaction_result.is_null() {
        return Err(ServiceError::conflict(
            "finalized 签名缺少可核验交易历史，保留原意图待核对",
        ));
    }
    if transaction_result.get("slot").and_then(Value::as_u64) != Some(slot) {
        return Err(ServiceError::conflict("交易历史与签名状态 slot 不同"));
    }
    let tx = transaction_result
        .get("transaction")
        .and_then(Value::as_array)
        .ok_or_else(failed)?;
    if tx.len() != 2 || tx[1].as_str() != Some("base64") {
        return Err(ServiceError::conflict("链上交易编码不匹配"));
    }
    let encoded = STANDARD
        .decode(tx[0].as_str().ok_or_else(failed)?)
        .map_err(|_| failed())?;
    let signed = decode_transaction(&encoded)?;
    signed
        .verify()
        .map_err(|_| ServiceError::conflict("链上交易验签失败"))?;
    let saved_message: String = sqlx::query_scalar(
        "SELECT message_base64 FROM chain_intent_messages WHERE settlement_transaction_id = ?",
    )
    .bind(intent_id)
    .fetch_one(pool(database)?)
    .await
    .map_err(|_| failed())?;
    // 核对链上真实交易与原固定消息，不能用别人的成功交易充当本任务付款证据。
    if STANDARD.encode(signed.message_data()) != saved_message
        || signed
            .signatures
            .first()
            .map(ToString::to_string)
            .as_deref()
            != Some(signature.as_str())
    {
        return Err(ServiceError::conflict("链上交易与本意图消息或签名不同"));
    }
    let error = transaction_result.pointer("/meta/err").ok_or_else(failed)?;
    if status.get("err") != Some(error) {
        return Err(ServiceError::conflict("签名与交易的执行结果不同"));
    }
    let next = if error.is_null() {
        "finalized"
    } else {
        "failed"
    };
    // 先保存账户事实，后确认意图；任一阶段失败都能用同一签名重查，不重发交易。
    if next == "finalized" {
        synchronize_binding(database, &binding, slot).await?;
    }
    // 完整有签名的交易正文足以重验消息；不把无关的大量日志挤入通用 TEXT 字段。
    let evidence = json!({"slot":slot.to_string(),"signature_status":status,"transaction_base64":tx[0],
        "meta_err":error,"network_fee":transaction_result.pointer("/meta/fee"),"block_time":transaction_result.get("blockTime"),
        "rpc_transaction_result_sha256":digest(&transaction_result)?}).to_string();
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    sqlx::query("UPDATE settlement_transactions SET status = ?, confirmation_data = ?, updated_at = CURRENT_TIMESTAMP WHERE settlement_transaction_id = ? AND transaction_signature = ?")
        .bind(next).bind(&evidence).bind(intent_id).bind(signature).execute(&mut *transaction).await.map_err(|_| failed())?;
    let duplicate: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settlement_events WHERE settlement_transaction_id = ? AND event_type = 'transaction_finalized'")
        .bind(intent_id).fetch_one(&mut *transaction).await.map_err(|_| failed())?;
    if duplicate == 0 {
        sqlx::query("INSERT INTO settlement_events (settlement_event_id, settlement_transaction_id, task_id, network, event_type, chain_slot, transaction_signature, event_data, observed_at, created_at) VALUES (?, ?, ?, ?, 'transaction_finalized', ?, ?, ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)")
            .bind(id("chainevent")).bind(intent_id).bind(task_id).bind(&binding.chain.network)
            .bind(i64::try_from(slot).map_err(|_| failed())?).bind(signature).bind(evidence)
            .execute(&mut *transaction).await.map_err(|_| failed())?;
    }
    transaction.commit().await.map_err(|_| failed())?;
    one(database, task_id, intent_id).await
}

/// 与 bincode::serialize 的固定整数编码一致，并限制总输入及拒绝尾随内容。
fn decode_transaction(encoded: &[u8]) -> Result<SolanaTransaction, ServiceError> {
    if encoded.len() > 1232 {
        return Err(ServiceError::invalid("交易超过数据包上限"));
    }
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(1232)
        .reject_trailing_bytes()
        .deserialize(encoded)
        .map_err(|_| ServiceError::invalid("只接受规范的 legacy 交易编码"))
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::{canonical_u64, decode_transaction};
    use solana_hash::Hash;
    use solana_instruction::Instruction;
    use solana_keypair::Keypair;
    use solana_message::Message;
    use solana_pubkey::Pubkey;
    use solana_signer::Signer;
    use solana_transaction::Transaction;

    #[test]
    fn signed_message_roundtrip_rejects_tampering_trailing_bytes_and_truncation() {
        // 只在将来执行测试时生成内存测试密钥，不保存部署钱包。
        let signer = Keypair::new();
        let instruction = Instruction {
            program_id: Pubkey::new_from_array([7; 32]),
            accounts: std::vec![],
            data: std::vec![1, 2, 3],
        };
        let message = Message::new(&[instruction], Some(&signer.pubkey()));
        let mut transaction = Transaction::new_unsigned(message);
        transaction.sign(&[&signer], Hash::new_from_array([8; 32]));
        let bytes = bincode::serialize(&transaction).expect("测试交易可编码");
        let decoded = decode_transaction(&bytes).expect("原交易可还原");
        assert!(decoded.verify().is_ok());
        let mut changed = decoded;
        changed.message.instructions[0].data.push(9);
        assert!(changed.verify().is_err(), "改变消息后原签名必须失效");
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(decode_transaction(&trailing).is_err());
        assert!(decode_transaction(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn token_amounts_never_pass_through_float_or_noncanonical_text() {
        assert_eq!(canonical_u64("18446744073709551615").ok(), Some(u64::MAX));
        for invalid in ["01", "1.0", "-1", "+1", " 1", "18446744073709551616"] {
            assert!(canonical_u64(invalid).is_err());
        }
    }
}

/// 用户拒签或关闭钱包后可释放 prepared 意图。必须等原 blockhash 的有效高度过去并重建账户事实。
/// 已登记签名的 unknown 意图不能走这条路；历史缺失时仍需人工核对，不能伪装成失败。
pub async fn expire_prepared(
    database: &Database,
    principal: &Principal,
    task_id: &str,
    intent_id: &str,
) -> Result<IntentView, ServiceError> {
    // 只允许释放从未登记签名且 blockhash 已失效的意图，在途未知交易必须另行核对。
    super::authorize_read(database, principal, task_id).await?;
    let binding = load(database, task_id).await?.ok_or_else(failed)?;
    let intent = one(database, task_id, intent_id).await?;
    if intent.status == "expired" {
        return Ok(intent);
    }
    if intent.status != "prepared" || intent.transaction_signature.is_some() {
        return Err(ServiceError::conflict(
            "只能释放尚未登记签名的 prepared 意图",
        ));
    }
    let rpc = Rpc::new(&binding)?;
    rpc.verify_network().await?;
    let height = rpc
        .call("getBlockHeight", json!([{"commitment":"finalized"}]))
        .await?
        .as_u64()
        .ok_or_else(failed)?;
    // 未签意图要等原 blockhash 彻底失效，避免旧交易仍有效时又准备第二笔。
    if height <= canonical_u64(&intent.last_valid_block_height)? {
        return Err(ServiceError::conflict("原交易仍在有效高度内，请等待到期"));
    }
    let slot = rpc
        .call("getSlot", json!([{"commitment":"finalized"}]))
        .await?
        .as_u64()
        .ok_or_else(failed)?;
    synchronize_binding(database, &binding, slot).await?;
    let mut transaction = pool(database)?.begin().await.map_err(|_| failed())?;
    sqlx::query("SELECT task_id FROM tasks WHERE task_id = ? FOR UPDATE")
        .bind(task_id)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| failed())?;
    let actor: String = sqlx::query_scalar(
        "SELECT actor_id FROM chain_intent_messages WHERE settlement_transaction_id = ?",
    )
    .bind(intent_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| failed())?;
    if actor != principal.user_id() {
        return Err(unauthorized());
    }
    signer_wallet(&mut transaction, principal, &binding, &intent.signer).await?;
    let result = sqlx::query("UPDATE settlement_transactions SET status = 'expired', confirmation_data = ?, updated_at = CURRENT_TIMESTAMP WHERE settlement_transaction_id = ? AND task_id = ? AND status = 'prepared' AND transaction_signature IS NULL")
        .bind(json!({"reason":"unsigned_intent_blockhash_expired","finalized_block_height":height.to_string(),"account_context_min_slot":slot.to_string(),
            "warning":"absence_of_registered_signature_does_not_prove_no_out_of_band_transaction"}).to_string())
        .bind(intent_id).bind(task_id).execute(&mut *transaction).await.map_err(|_| failed())?;
    if result.rows_affected() != 1 {
        return Err(ServiceError::conflict(
            "交易刚登记签名，不能按未签名意图释放",
        ));
    }
    transaction.commit().await.map_err(|_| failed())?;
    one(database, task_id, intent_id).await
}

/// 在现有 worker 内重查一份签名，轮转时间持久化；不自动广播，不改变已冻结消息。
pub(crate) async fn confirm_next(database: &Database) -> Result<(), ServiceError> {
    // 后台只核对原签名，不自动广播或替钱包重新签名。
    if std::env::var("PLATFORM_SOLANA_RPC_URL")
        .ok()
        .is_none_or(|url| url.trim().is_empty())
    {
        return Ok(());
    }
    let row = sqlx::query("SELECT settlement_transaction_id, task_id FROM settlement_transactions WHERE status IN ('broadcasting','submitted','unknown') AND transaction_signature IS NOT NULL AND updated_at < DATE_SUB(CURRENT_TIMESTAMP, INTERVAL 15 SECOND) ORDER BY updated_at, settlement_transaction_id LIMIT 1")
        .fetch_optional(pool(database)?).await.map_err(|_| failed())?;
    if let Some(row) = row {
        let intent: String = row
            .try_get("settlement_transaction_id")
            .map_err(|_| failed())?;
        let task: String = row.try_get("task_id").map_err(|_| failed())?;
        sqlx::query("UPDATE settlement_transactions SET updated_at = CURRENT_TIMESTAMP WHERE settlement_transaction_id = ? AND status IN ('broadcasting','submitted','unknown')")
            .bind(&intent).execute(pool(database)?).await.map_err(|_| failed())?;
        confirm_internal(database, &task, &intent).await?;
    }
    Ok(())
}
