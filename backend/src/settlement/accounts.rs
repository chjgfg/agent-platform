//! 只解码本仓库 rule_version=1 的账户布局；遇到新版本或不完整数据即停止投影。
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use sha2::{Digest, Sha256};
use solana_pubkey::Pubkey;

use super::{Binding, address, failed, hash32, token_amount};
use crate::service::ServiceError;

pub(super) const TOKEN_PROGRAM: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";

#[derive(Serialize)]
pub(super) struct MilestoneState {
    pub beneficiary: String,
    pub maximum_amount: String,
    pub award_amount: String,
    pub accepted: bool,
    pub status: &'static str,
    pub artifact_hash: String,
    pub revision_count: u8,
}

#[derive(Serialize)]
pub(super) struct EscrowState {
    pub status: &'static str,
    pub total: String,
    pub claimed: String,
    pub refunded: String,
    pub vault_balance: String,
    pub execution_allowed: bool,
    pub milestones: Vec<MilestoneState>,
}

/// owner、executable 与数据编码一起检查，不把任意程序的同名字段当成托管账户。
fn data(account: &serde_json::Value, owner: &str) -> Result<Vec<u8>, ServiceError> {
    if account.get("owner").and_then(|v| v.as_str()) != Some(owner)
        || account.get("executable").and_then(|v| v.as_bool()) != Some(false)
    {
        return Err(mismatch());
    }
    let data = account
        .get("data")
        .and_then(|v| v.as_array())
        .ok_or_else(mismatch)?;
    if data.len() != 2 || data[1].as_str() != Some("base64") {
        return Err(mismatch());
    }
    STANDARD
        .decode(data[0].as_str().ok_or_else(mismatch)?)
        .map_err(|_| mismatch())
}

/// getMultipleAccounts 的账户顺序由服务端固定；调用方不能提供地址列表。
pub(super) fn verify(
    binding: &Binding,
    accounts: &[serde_json::Value],
    chain_time: i64,
) -> Result<EscrowState, ServiceError> {
    // 按固定顺序核对本程序账户与 PDA，先验证身份和环境，再解释托管状态。
    if accounts.len() != 5 {
        return Err(mismatch());
    }
    verify_environment(binding, accounts)?;
    let program = address(&binding.chain.program_id)?;
    let mut identity = Reader::new(data(&accounts[2], &binding.chain.program_id)?);
    identity.discriminator("TaskIdentity")?;
    let publisher = address(&binding.request.publisher)?;
    let task_hash = hash32(&binding.task_hash)?;
    if identity.key()? != publisher || identity.fixed::<32>()? != task_hash {
        return Err(mismatch());
    }
    identity.i64()?;
    let identity_bump = identity.u8()?;
    identity.padding()?;
    let (identity_key, bump) =
        Pubkey::find_program_address(&[b"identity", publisher.as_ref(), &task_hash], &program);
    if identity_key.to_string() != binding.identity_address || identity_bump != bump {
        return Err(mismatch());
    }

    let mut escrow = Reader::new(data(&accounts[0], &binding.chain.program_id)?);
    escrow.discriminator("TaskEscrow")?;
    if escrow.fixed::<32>()? != task_hash
        || escrow.fixed::<32>()? != hash32(&binding.terms_hash)?
        || escrow.key()? != publisher
        || escrow.key()? != address(&binding.request.reviewer)?
        || escrow.key()? != address(&binding.request.arbitrator)?
        || escrow.key()? != address(&binding.chain.mint)?
        || escrow.u16()? != 1
    {
        return Err(mismatch());
    }
    verify_escrow(
        binding,
        escrow,
        program,
        publisher,
        task_hash,
        chain_time,
        &accounts[1],
    )
}

/// 即使托管尚未创建，也必须验证程序可执行及 config 的 Mint/PDA，不能跳过环境核对。
pub(super) fn verify_environment(
    binding: &Binding,
    accounts: &[serde_json::Value],
) -> Result<(), ServiceError> {
    // 即使还没创建托管，也必须确认程序可执行、配置地址和 Mint 正确。
    if accounts.len() != 5
        || accounts[4]
            .get("executable")
            .and_then(|value| value.as_bool())
            != Some(true)
    {
        return Err(mismatch());
    }
    let program = address(&binding.chain.program_id)?;
    let mut config = Reader::new(data(&accounts[3], &binding.chain.program_id)?);
    config.discriminator("GlobalConfig")?;
    config.key()?; // administrator 由链上治理管理，不参与本次任务的收款指派。
    if config.key()? != address(&binding.chain.mint)? {
        return Err(mismatch());
    }
    config.boolean()?;
    config.i64()?;
    config.fixed::<32>()?;
    config.key()?;
    config.i64()?;
    let config_bump = config.u8()?;
    config.padding()?;
    let (global, bump) = Pubkey::find_program_address(&[b"config"], &program);
    if global.to_string() != binding.config_address || bump != config_bump {
        return Err(mismatch());
    }

    Ok(())
}

fn verify_escrow(
    binding: &Binding,
    mut escrow: Reader,
    program: Pubkey,
    publisher: Pubkey,
    task_hash: [u8; 32],
    chain_time: i64,
    vault_account: &serde_json::Value,
) -> Result<EscrowState, ServiceError> {
    // 核对总额、已领、已退和每个里程碑权益，任何不一致都停止资金投影。
    let total = escrow.u64()?;
    let claimed = escrow.u64()?;
    let refunded = escrow.u64()?;
    if total != token_amount(&binding.total)?
        || claimed
            .checked_add(refunded)
            .filter(|paid| *paid <= total)
            .is_none()
    {
        return Err(mismatch());
    }
    for expected in [
        &binding.request.deadline,
        &binding.request.review_deadline,
        &binding.request.dispute_deadline,
        &binding.request.arbitration_deadline,
    ] {
        if escrow.i64()?.to_string() != *expected {
            return Err(mismatch());
        }
    }
    let status = escrow_status(escrow.u8()?)?;
    escrow.fixed::<32>()?;
    escrow.fixed::<32>()?; // 争议与裁决摘要保存在 raw_accounts，不能据零摘要推断付款。
    let count = escrow.u32()? as usize;
    if count == 0 || count > 8 || count != binding.request.milestones.len() {
        return Err(mismatch());
    }
    let mut milestones = Vec::with_capacity(count);
    let mut claimed_sum = 0_u64;
    let mut approved_sum = 0_u64;
    let mut maximum_sum = 0_u64;
    for expected in &binding.request.milestones {
        let beneficiary = escrow.key()?;
        let maximum = escrow.u64()?;
        let award = escrow.u64()?;
        let accepted = escrow.boolean()?;
        let state = milestone_status(escrow.u8()?)?;
        let artifact_hash = super::hex(&escrow.fixed::<32>()?);
        let revision_count = escrow.u8()?;
        if beneficiary != address(&expected.beneficiary)?
            || maximum != token_amount(&expected.amount)?
            || award > maximum
            || revision_count > 3
        {
            return Err(mismatch());
        }
        maximum_sum = maximum_sum.checked_add(maximum).ok_or_else(mismatch)?;
        // Claimed 才计入已经领取的金额，Approved 仍是需保留的未领权益。
        if state == "Claimed" {
            claimed_sum = claimed_sum.checked_add(award).ok_or_else(mismatch)?;
        }
        if state == "Approved" {
            approved_sum = approved_sum.checked_add(award).ok_or_else(mismatch)?;
        }
        milestones.push(MilestoneState {
            beneficiary: beneficiary.to_string(),
            maximum_amount: maximum.to_string(),
            award_amount: award.to_string(),
            accepted,
            status: state,
            artifact_hash,
            revision_count,
        });
    }
    let escrow_bump = escrow.u8()?;
    escrow.padding()?;
    let (escrow_key, bump) =
        Pubkey::find_program_address(&[b"escrow", publisher.as_ref(), &task_hash], &program);
    if escrow_key.to_string() != binding.escrow_address
        || escrow_bump != bump
        || maximum_sum != total
        || claimed_sum != claimed
    {
        return Err(mismatch());
    }
    // 前面的边界检查已证明已领加已退不超总额，剩余额度必须覆盖尚未领取的批准权益。
    let unpaid = total - claimed - refunded;
    if approved_sum > unpaid {
        return Err(mismatch());
    }
    let vault = data(vault_account, TOKEN_PROGRAM)?;
    if vault.len() != 165 || vault[108] != 1 {
        return Err(mismatch());
    }
    let mut token = Reader::new(vault);
    if token.key()? != address(&binding.chain.mint)? || token.key()? != escrow_key {
        return Err(mismatch());
    }
    let balance = token.u64()?;
    // 第三方可以向 vault 捐款。只能要求余额覆盖权益，不能强行要求相等。
    if !["Created", "Cancelled"].contains(&status) && balance < unpaid {
        return Err(mismatch());
    }
    let deadline = binding
        .request
        .deadline
        .parse::<i64>()
        .map_err(|_| failed())?;
    // 任务处于执行阶段、未过截止且所有参与方已接单，才允许后端继续派发。
    let execution_allowed = ["Executing", "Submitted", "PartiallyReleased"].contains(&status)
        && chain_time < deadline
        && milestones.iter().all(|item| item.accepted);
    Ok(EscrowState {
        status,
        total: total.to_string(),
        claimed: claimed.to_string(),
        refunded: refunded.to_string(),
        vault_balance: balance.to_string(),
        execution_allowed,
        milestones,
    })
}

fn escrow_status(value: u8) -> Result<&'static str, ServiceError> {
    [
        "Created",
        "Funded",
        "Accepted",
        "Executing",
        "Submitted",
        "PartiallyReleased",
        "Frozen",
        "Refundable",
        "Settled",
        "Refunded",
        "Cancelled",
    ]
    .get(value as usize)
    .copied()
    .ok_or_else(mismatch)
}
fn milestone_status(value: u8) -> Result<&'static str, ServiceError> {
    [
        "Pending",
        "Submitted",
        "RevisionRequested",
        "Approved",
        "Claimed",
        "Refunded",
    ]
    .get(value as usize)
    .copied()
    .ok_or_else(mismatch)
}
fn mismatch() -> ServiceError {
    ServiceError::conflict("链上账户布局、权限、条款或资金守恒不匹配，停止资金投影")
}

/// 有界顺序读，任何截断、未知 bool/枚举都会失败；允许 Anchor 最大空间尾部的零填充。
struct Reader {
    bytes: Vec<u8>,
    position: usize,
}
impl Reader {
    fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, position: 0 }
    }
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], ServiceError> {
        // 每次取字段都检查剩余长度，截断账户会返回错误，不能用默认零值补齐。
        let end = self.position.checked_add(N).ok_or_else(mismatch)?;
        let value = self
            .bytes
            .get(self.position..end)
            .ok_or_else(mismatch)?
            .try_into()
            .map_err(|_| mismatch())?;
        self.position = end;
        Ok(value)
    }
    fn discriminator(&mut self, name: &str) -> Result<(), ServiceError> {
        // Anchor 类型标识必须匹配，不能把另一种账户的字节当成托管字段读。
        let mut hash = Sha256::new();
        hash.update(b"account:");
        hash.update(name.as_bytes());
        if self.fixed::<8>()?.as_slice() != &hash.finalize()[..8] {
            return Err(mismatch());
        }
        Ok(())
    }
    fn key(&mut self) -> Result<Pubkey, ServiceError> {
        Ok(Pubkey::new_from_array(self.fixed()?))
    }
    fn u8(&mut self) -> Result<u8, ServiceError> {
        Ok(self.fixed::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, ServiceError> {
        Ok(u16::from_le_bytes(self.fixed()?))
    }
    fn u32(&mut self) -> Result<u32, ServiceError> {
        Ok(u32::from_le_bytes(self.fixed()?))
    }
    fn u64(&mut self) -> Result<u64, ServiceError> {
        Ok(u64::from_le_bytes(self.fixed()?))
    }
    fn i64(&mut self) -> Result<i64, ServiceError> {
        Ok(i64::from_le_bytes(self.fixed()?))
    }
    fn boolean(&mut self) -> Result<bool, ServiceError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(mismatch()),
        }
    }
    fn padding(&self) -> Result<(), ServiceError> {
        // 当前版本只允许尾部零填充；未知非零字段说明布局不匹配，不能继续猜读。
        if self.bytes[self.position..].iter().all(|byte| *byte == 0) {
            Ok(())
        } else {
            Err(mismatch())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Reader, escrow_status, milestone_status};
    use sha2::{Digest, Sha256};

    #[test]
    fn account_reader_rejects_wrong_discriminator_truncation_and_nonzero_padding() {
        let mut bytes = Sha256::digest(b"account:TaskEscrow")[..8].to_vec();
        bytes.extend_from_slice(&[0, 0]);
        let mut reader = Reader::new(bytes.clone());
        assert!(reader.discriminator("TaskEscrow").is_ok());
        assert!(reader.padding().is_ok());
        assert!(
            Reader::new(bytes.clone())
                .discriminator("TaskIdentity")
                .is_err()
        );
        assert!(
            Reader::new(bytes[..7].to_vec())
                .discriminator("TaskEscrow")
                .is_err()
        );
        bytes[9] = 1;
        let mut reader = Reader::new(bytes);
        reader.discriminator("TaskEscrow").expect("原类型仍匹配");
        assert!(reader.padding().is_err());
        assert!(Reader::new(std::vec![2]).boolean().is_err());
        assert!(escrow_status(11).is_err());
        assert!(milestone_status(6).is_err());
    }
}
