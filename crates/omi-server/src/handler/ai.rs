use omi_core::model::{AI_TASK_TYPE_DESCRIPTION, AI_TASK_TYPE_ENHANCE, AI_TASK_TYPE_TAGS, AITask};
use omi_drivers::ai::DriverSummary;
use omi_svc_media::AITaskService;

use super::prelude::*;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AiTriggerReq {
    pub photo_id: String,
    pub driver_id: String,
    pub prompt: String,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AiTaskListQuery {
    #[serde(flatten)]
    pub page: Pagination,
    pub photo_id: String,
}

fn ai_svc(svc: &AppServices) -> Result<&Arc<AITaskService>, ApiError> {
    require_opt(&svc.ai_tasks, AppError::no_ai_driver)
}

async fn trigger_task(
    svc: &AppServices,
    headers: &HeaderMap,
    p: &Principal,
    req: AiTriggerReq,
    kind: &str,
) -> Result<ApiAccepted<Value>, ApiError> {
    let pid = req.photo_id.trim();
    ensure_ok(!pid.is_empty(), || {
        AppError::validation_error("photo_id is required")
    })?;
    let task = ai_svc(svc)?
        .enqueue_task_with_idempotency(
            &p.user_id,
            p.is_admin(),
            pid,
            &req.driver_id,
            kind,
            &req.prompt,
            idempotency_key(headers, req.idempotency_key.as_deref()),
        )
        .await?;
    Ok(ApiAccepted(json!({ "task": task })))
}

pub async fn trigger_tags(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AiTriggerReq>,
) -> Result<ApiAccepted<Value>, ApiError> {
    trigger_task(&svc, &headers, &p, req, AI_TASK_TYPE_TAGS).await
}

pub async fn trigger_description(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AiTriggerReq>,
) -> Result<ApiAccepted<Value>, ApiError> {
    trigger_task(&svc, &headers, &p, req, AI_TASK_TYPE_DESCRIPTION).await
}

pub async fn trigger_enhance(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AiTriggerReq>,
) -> Result<ApiAccepted<Value>, ApiError> {
    trigger_task(&svc, &headers, &p, req, AI_TASK_TYPE_ENHANCE).await
}

pub async fn list_drivers(Services(svc): Services) -> Result<ApiOk<Vec<DriverSummary>>, ApiError> {
    Ok(ApiOk(ai_svc(&svc)?.list_enabled_drivers().await?))
}

pub async fn list_tasks(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<AiTaskListQuery>,
) -> Result<ApiList<Vec<AITask>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = ai_svc(&svc)?
        .list_tasks(&p.user_id, p.is_admin(), q.photo_id.trim(), pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn get_task(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<AITask>, ApiError> {
    Ok(ApiOk(
        ai_svc(&svc)?
            .get_task(&id, &p.user_id, p.is_admin())
            .await?,
    ))
}
