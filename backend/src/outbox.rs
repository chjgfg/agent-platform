use sqlx::Row;

use crate::{
    database::Database,
    service::{ServiceError, pool},
};

pub enum DeliveryOutcome {
    NoPendingEvent,
    NotificationStored,
}

/// 首个消费者仅生成平台内通知。没有给外部 URL 发请求，也没有假设已部署消息队列。
pub async fn deliver_one(database: &Database) -> Result<DeliveryOutcome, ServiceError> {
    // 锁定一条待投递事件；通知和事件完成状态一起提交，重启后不会只留一半。
    let mut transaction = pool(database)?
        .begin()
        .await
        .map_err(|_| ServiceError::internal("无法开始事件投递事务"))?;
    let row = sqlx::query("SELECT outbox_event_id, task_id, event_type FROM outbox_events WHERE status = 'pending' AND available_at <= CURRENT_TIMESTAMP ORDER BY created_at, outbox_event_id LIMIT 1 FOR UPDATE")
        .fetch_optional(&mut *transaction).await
        .map_err(|_| ServiceError::unavailable("无法读取待投递事件"))?;
    let Some(row) = row else {
        return Ok(DeliveryOutcome::NoPendingEvent);
    };
    let event_id: String = row.try_get("outbox_event_id").map_err(|_| invalid())?;
    let task_id: Option<String> = row.try_get("task_id").map_err(|_| invalid())?;
    let event_type: String = row.try_get("event_type").map_err(|_| invalid())?;
    if let Some(task_id) = &task_id {
        let user_id: String =
            sqlx::query_scalar("SELECT creator_user_id FROM tasks WHERE task_id = ?")
                .bind(task_id)
                .fetch_one(&mut *transaction)
                .await
                .map_err(|_| invalid())?;
        // 通知和 published 状态同事务提交，崩溃后要么全无，要么两者都在。
        sqlx::query("INSERT INTO notifications (notification_id, user_id, task_id, notification_type, title, body_text, status, created_at) VALUES (?, ?, ?, ?, ?, ?, 'unread', CURRENT_TIMESTAMP)")
            .bind(&event_id).bind(user_id).bind(task_id).bind(&event_type)
            .bind("任务状态有更新").bind(&event_type)
            .execute(&mut *transaction).await.map_err(|_| invalid())?;
    }
    sqlx::query("UPDATE outbox_events SET status = 'published', published_at = CURRENT_TIMESTAMP, attempt_count = attempt_count + 1 WHERE outbox_event_id = ?")
        .bind(event_id).execute(&mut *transaction).await.map_err(|_| invalid())?;
    transaction.commit().await.map_err(|_| invalid())?;
    Ok(DeliveryOutcome::NotificationStored)
}

fn invalid() -> ServiceError {
    ServiceError::internal("事件通知事务未完成")
}
