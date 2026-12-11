//! 平台额度的共同入口：旧费用与新报价共用整个任务预算，不按约定版本重新清零。
use sqlx::{MySql, Transaction};

use crate::{amount::Amount, service::ServiceError};

/// 调用方须先锁定 tasks 行，并在同一事务内写入新增占用，避免并发请求都看到旧余额。
/// 换约定版本时先在该事务释放可退的旧报价，再以 additional=0 检查新预算。
pub(crate) async fn require_capacity(
    transaction: &mut Transaction<'_, MySql>,
    task_id: &str,
    total: Amount,
    additional: Amount,
) -> Result<(), ServiceError> {
    // spent 已实际发生，unknown 尚不能证明免费，两者都不能因换版本而漏算。
    // 让数据库做精确 DECIMAL 累计与比较：多笔费用之和可能超过单行 Amount 上限，
    // 此时仍是“没有剩余额度”，不能把累计值塞回单笔类型而误报请求金额错误。
    let (valid, fits): (bool, bool) = sqlx::query_as(
        r#"
        SELECT
            COALESCE(MIN(
                amount >= 0 AND amount = FLOOR(amount)
                AND currency_code = 'platform_units'
            ), 1) AS valid_amounts,
            COALESCE(SUM(amount), 0) + CAST(? AS DECIMAL(38,18))
                <= CAST(? AS DECIMAL(38,18)) AS fits_budget
        FROM budget_reservations
        WHERE task_id = ? AND status IN ('reserved','spent','unknown')
        "#,
    )
    .bind(additional.value().to_string())
    .bind(total.value().to_string())
    .bind(task_id)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| ServiceError::internal("无法核对任务已占用预算"))?;
    if !valid {
        // 异常账本必须先核对，不能把负数、零点几单位或另一货币当作可用额度。
        return Err(ServiceError::internal(
            "预算账本金额或计价单位异常，请先核对历史记录",
        ));
    }
    if !fits {
        return Err(ServiceError::conflict(
            "已有预算占用与本次新增合计超过任务预算",
        ));
    }
    Ok(())
}
