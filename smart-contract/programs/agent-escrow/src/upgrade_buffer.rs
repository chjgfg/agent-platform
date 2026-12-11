//! 校验升级 Buffer 所有者、权限和字节摘要，避免换包或绕过等待期。
use crate::errors::EscrowError;
use anchor_lang::prelude::*;
use anchor_lang::solana_program::bpf_loader_upgradeable::{self, UpgradeableLoaderState};

pub(crate) fn buffer_hash(buffer: &AccountInfo, authority: Pubkey) -> Result<[u8; 32]> {
    validate_buffer_authority(buffer, authority)?;
    let data = buffer.try_borrow_data()?;
    // 跳过 Loader 的 Buffer 元数据，只散列实际程序字节；空程序拒绝。
    let bytes = data
        .get(UpgradeableLoaderState::size_of_buffer_metadata()..)
        .ok_or(EscrowError::InvalidTerms)?;
    require!(!bytes.is_empty(), EscrowError::InvalidTerms);
    // 摘要锁定已转交给配置 PDA 的程序字节，提议后改写缓冲区会被拒绝。
    Ok(anchor_lang::solana_program::hash::hash(bytes).to_bytes())
}

pub(crate) fn validate_buffer_authority(buffer: &AccountInfo, authority: Pubkey) -> Result<()> {
    require_keys_eq!(
        *buffer.owner,
        bpf_loader_upgradeable::ID,
        EscrowError::Unauthorized
    );
    let data = buffer.try_borrow_data()?;
    // 不仅检查账户 owner，还解码为真正的 Buffer 状态并核对当前 authority。
    let state: UpgradeableLoaderState =
        bincode::deserialize(&data).map_err(|_| error!(EscrowError::InvalidTerms))?;
    match state {
        UpgradeableLoaderState::Buffer {
            authority_address: Some(owner),
        } => require_keys_eq!(owner, authority, EscrowError::Unauthorized),
        _ => return err!(EscrowError::InvalidTerms),
    }
    Ok(())
}
