use omi_core::model::{
    AI_TASK_TYPE_DESCRIPTION, AI_TASK_TYPE_ENHANCE, AI_TASK_TYPE_FILENAME, AI_TASK_TYPE_OCR,
    AI_TASK_TYPE_REMOVE_BG, AI_TASK_TYPE_TAGS, AITask,
};
use omi_drivers::ai::DriverSummary;
use omi_svc_media::{AITaskService, AiChatPlanDTO};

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

const PHOTO_READ_PERMS: &[&str] = &["photos:read", "photos:write", "photos:delete"];
const PHOTO_WRITE_PERMS: &[&str] = &["photos:write"];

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
    let can_write = admin_has_perm(svc, p, PHOTO_WRITE_PERMS).await;
    let task = ai_svc(svc)?
        .enqueue_task_with_idempotency(
            &p.user_id,
            can_write,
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

pub async fn trigger_ocr(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AiTriggerReq>,
) -> Result<ApiAccepted<Value>, ApiError> {
    trigger_task(&svc, &headers, &p, req, AI_TASK_TYPE_OCR).await
}

pub async fn trigger_filename(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AiTriggerReq>,
) -> Result<ApiAccepted<Value>, ApiError> {
    trigger_task(&svc, &headers, &p, req, AI_TASK_TYPE_FILENAME).await
}

pub async fn trigger_remove_bg(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AiTriggerReq>,
) -> Result<ApiAccepted<Value>, ApiError> {
    trigger_task(&svc, &headers, &p, req, AI_TASK_TYPE_REMOVE_BG).await
}

pub async fn accept_suggestion(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<AITask>, ApiError> {
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    Ok(ApiOk(
        ai_svc(&svc)?
            .respond_suggestion(&id, &p.user_id, can_write, true)
            .await?,
    ))
}

pub async fn dismiss_suggestion(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<AITask>, ApiError> {
    let can_write = admin_has_perm(&svc, &p, PHOTO_WRITE_PERMS).await;
    Ok(ApiOk(
        ai_svc(&svc)?
            .respond_suggestion(&id, &p.user_id, can_write, false)
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct AiChatPlanReq {
    pub prompt: String,
    pub photo_ids: Vec<String>,
}

fn chat_plan_session_key(p: &Principal) -> String {
    match p.session_cookie() {
        Some((sid, _)) if !sid.is_empty() => format!("sess:{sid}"),
        _ => format!("user:{}", p.user_id),
    }
}

pub async fn list_chat_plans(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Vec<AiChatPlanDTO>>, ApiError> {
    Ok(ApiOk(ai_svc(&svc)?.list_chat_plans(&p.user_id).await?))
}

pub async fn create_chat_plan(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<AiChatPlanReq>,
) -> Result<ApiCreated<AiChatPlanDTO>, ApiError> {
    let sk = chat_plan_session_key(&p);
    Ok(ApiCreated(
        ai_svc(&svc)?
            .create_chat_plan(&p.user_id, &sk, &req.prompt, &req.photo_ids)
            .await?,
    ))
}

pub async fn confirm_chat_plan(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<AiChatPlanDTO>, ApiError> {
    let sk = chat_plan_session_key(&p);
    Ok(ApiOk(
        ai_svc(&svc)?
            .confirm_chat_plan(&id, &p.user_id, &sk)
            .await?,
    ))
}

pub async fn cancel_chat_plan(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    ai_svc(&svc)?.cancel_chat_plan(&id, &p.user_id).await?;
    Ok(ApiOk(json!({ "cancelled": true })))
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
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    let (items, total) = ai_svc(&svc)?
        .list_tasks(&p.user_id, can_read, q.photo_id.trim(), pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn get_task(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<AITask>, ApiError> {
    let can_read = admin_has_perm(&svc, &p, PHOTO_READ_PERMS).await;
    Ok(ApiOk(
        ai_svc(&svc)?.get_task(&id, &p.user_id, can_read).await?,
    ))
}
