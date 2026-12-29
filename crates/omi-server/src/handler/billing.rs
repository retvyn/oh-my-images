use std::collections::BTreeMap;

use axum::body::{Body, Bytes};
use axum::http::Uri;
use omi_core::model::{
    Feedback, Notice, Notification, Order, OrderPreview, Page, PayInitResult, Ticket,
};
use omi_drivers::payment::WebhookRequest;
use omi_svc_admin::order::{InitiatePaymentInput, OrderService};

use super::prelude::*;

pub(super) fn orders_svc(svc: &AppServices) -> Result<&Arc<OrderService>, ApiError> {
    require_opt(&svc.orders, AppError::not_installed)
}

fn pay_orders(svc: &AppServices) -> Result<&Arc<OrderService>, ApiError> {
    svc.orders.as_ref().ok_or_else(|| {
        ApiError(AppError::not_found(
            "PAYMENT_DRIVER_NOT_FOUND",
            "payment driver not found or disabled",
        ))
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct OrderPlanReq {
    pub plan_id: String,
    pub plan_price_id: String,
    pub coupon_code: String,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct InitiatePayReq {
    pub driver_id: String,
    pub sub_channel: String,
    pub return_url: String,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct CreateTicketReq {
    pub subject: String,
    pub content: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ContentReq {
    pub content: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct FeedbackReq {
    pub contact: String,
    pub content: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct NotificationsQuery {
    #[serde(flatten)]
    pub page: Pagination,
    pub unread_only: String,
}

pub async fn payment_webhook(
    Services(svc): Services,
    Path(driver_id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let did = driver_id.trim();
    ensure_ok(!did.is_empty(), || {
        AppError::bad_request("MISSING_DRIVER_ID", "driver_id is required")
    })?;
    let header_map = headers
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.as_str().into(), s.into())))
        .collect();
    let res = pay_orders(&svc)?
        .handle_payment_webhook(
            did,
            &WebhookRequest {
                headers: header_map,
                query: uri.query().unwrap_or("").into(),
                body: body.to_vec(),
            },
        )
        .await?;
    let mut r = Response::new(Body::from(first_non_empty(&[&res.ack_body, "success"])));
    *r.status_mut() = StatusCode::OK;
    set_str_header(
        r.headers_mut(),
        header::CONTENT_TYPE,
        &first_non_empty(&[&res.ack_content_type, "text/plain; charset=utf-8"]),
    );
    Ok(r)
}

pub async fn list_public_plans(Services(svc): Services) -> Result<ApiOk<Value>, ApiError> {
    let (plans, channels) = svc.plans.list_public_plans().await?;
    Ok(ApiOk(json!({
        "plans": plans,
        "payment_channels": channels,
    })))
}

pub async fn payment_return(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(did): Path<String>,
    Query(q): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
) -> Result<Response, ApiError> {
    let origin = resolve_request_base_url(&st, &headers, Some(&ip)).await;
    let res = pay_orders(&svc)?
        .handle_payment_return(&did, &q, &origin)
        .await?;
    let wants_json = q.get("format").is_some_and(|v| v == "json")
        || header_str(&headers, &header::ACCEPT).is_some_and(|a| a.contains("application/json"));
    Ok(if wants_json {
        ok_json(res)
    } else {
        redirect_302(&res.redirect_url, None)
    })
}

pub async fn list_user_subscriptions(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let (groups, capacities) = orders_svc(&svc)?
        .list_user_subscriptions(&p.user_id)
        .await?;
    Ok(ApiOk(json!({
        "groups": groups,
        "capacities": capacities,
    })))
}

pub async fn preview_order(
    Services(svc): Services,
    principal: Option<AuthUser>,
    AppJson(req): AppJson<OrderPlanReq>,
) -> Result<ApiOk<OrderPreview>, ApiError> {
    let uid = principal.as_ref().map(|AuthUser(u)| u.user_id.as_str());
    Ok(ApiOk(
        orders_svc(&svc)?
            .preview_order_for_user(&req.plan_id, &req.plan_price_id, &req.coupon_code, uid)
            .await?,
    ))
}

pub async fn list_user_orders(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<StatusPageQuery>,
) -> Result<ApiList<Vec<Order>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = orders_svc(&svc)?
        .list_user_orders(&p.user_id, q.status.trim(), pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn create_order(
    Services(svc): Services,
    headers: HeaderMap,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<OrderPlanReq>,
) -> Result<ApiCreated<Order>, ApiError> {
    let order = orders_svc(&svc)?
        .create_order_with_idempotency(
            &p.user_id,
            &req.plan_id,
            &req.plan_price_id,
            &req.coupon_code,
            idempotency_key(&headers, req.idempotency_key.as_deref()),
        )
        .await?;
    Ok(ApiCreated(order))
}

const ORDER_MANAGE_PERMS: &[&str] = &["orders:manage"];
const TICKET_MANAGE_PERMS: &[&str] = &["tickets:manage"];

pub async fn get_user_order(
    Services(svc): Services,
    Path(trade_no): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Order>, ApiError> {
    let can_manage = admin_has_perm(&svc, &p, ORDER_MANAGE_PERMS).await;
    Ok(ApiOk(
        orders_svc(&svc)?
            .get_order(&trade_no, &p.user_id, can_manage)
            .await?,
    ))
}

pub async fn initiate_payment(
    State(st): State<Arc<AppState>>,
    Services(svc): Services,
    Path(trade_no): Path<String>,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<InitiatePayReq>,
) -> Result<ApiOk<PayInitResult>, ApiError> {
    let cip = ip.ip_string();
    let origin = resolve_request_base_url(&st, &headers, Some(&ip)).await;
    let res = orders_svc(&svc)?
        .initiate_payment_with_channel(
            InitiatePaymentInput {
                user_id: &p.user_id,
                trade_no: &trade_no,
                driver_id: &req.driver_id,
                return_url: &req.return_url,
                client_ip: &cip,
                fallback_base_url: &origin,
                idempotency_key: idempotency_key(&headers, req.idempotency_key.as_deref()),
            },
            non_empty_opt(&req.sub_channel),
        )
        .await?;
    Ok(ApiOk(res))
}

pub async fn cancel_order(
    Services(svc): Services,
    Path(trade_no): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let can_manage = admin_has_perm(&svc, &p, ORDER_MANAGE_PERMS).await;
    orders_svc(&svc)?
        .cancel_order(&p.user_id, &trade_no, can_manage)
        .await?;
    Ok(ApiOk(json!({ "cancelled": true })))
}

pub async fn list_user_tickets(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<StatusPageQuery>,
) -> Result<ApiList<Vec<Ticket>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .tickets
        .list_user_tickets(&p.user_id, q.status.trim(), pg, pp)
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn create_ticket(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<CreateTicketReq>,
) -> Result<ApiCreated<Ticket>, ApiError> {
    Ok(ApiCreated(
        svc.tickets
            .create_ticket(&p.user_id, &req.subject, &req.content)
            .await?,
    ))
}

pub async fn get_user_ticket(
    Services(svc): Services,
    Path(no): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Ticket>, ApiError> {
    let can_manage = admin_has_perm(&svc, &p, TICKET_MANAGE_PERMS).await;
    Ok(ApiOk(
        svc.tickets.get_ticket(&no, &p.user_id, can_manage).await?,
    ))
}

pub async fn reply_user_ticket(
    Services(svc): Services,
    Path(no): Path<String>,
    AuthUser(p): AuthUser,
    AppJson(req): AppJson<ContentReq>,
) -> Result<ApiOk<Ticket>, ApiError> {
    let can_manage = admin_has_perm(&svc, &p, TICKET_MANAGE_PERMS).await;
    Ok(ApiOk(
        svc.tickets
            .reply_ticket(&no, &p.user_id, can_manage, &req.content)
            .await?,
    ))
}

pub async fn close_user_ticket(
    Services(svc): Services,
    Path(no): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Ticket>, ApiError> {
    let can_manage = admin_has_perm(&svc, &p, TICKET_MANAGE_PERMS).await;
    Ok(ApiOk(
        svc.tickets
            .close_ticket(&no, &p.user_id, can_manage)
            .await?,
    ))
}

pub async fn list_public_notices(Services(svc): Services) -> Result<ApiOk<Vec<Notice>>, ApiError> {
    Ok(ApiOk(svc.ops.list_public_notices().await?))
}

pub async fn list_public_pages(Services(svc): Services) -> Result<ApiOk<Vec<Page>>, ApiError> {
    Ok(ApiOk(svc.ops.list_public_pages().await?))
}

pub async fn get_public_page(
    Services(svc): Services,
    Path(slug): Path<String>,
) -> Result<ApiOk<Page>, ApiError> {
    Ok(ApiOk(svc.ops.get_public_page_by_slug(&slug).await?))
}

pub async fn create_feedback(
    Services(svc): Services,
    principal: Option<AuthUser>,
    AppJson(req): AppJson<FeedbackReq>,
) -> Result<ApiCreated<Feedback>, ApiError> {
    let uid = principal.as_ref().map(|AuthUser(u)| u.user_id.as_str());
    Ok(ApiCreated(
        svc.ops
            .create_feedback(uid, &req.contact, &req.content)
            .await?,
    ))
}

pub async fn list_notifications(
    Services(svc): Services,
    AuthUser(p): AuthUser,
    Query(q): Query<NotificationsQuery>,
) -> Result<ApiList<Vec<Notification>>, ApiError> {
    let (pg, pp) = q.page.clamped();
    let (items, total) = svc
        .ops
        .list_notifications(
            &p.user_id,
            q.unread_only.trim().eq_ignore_ascii_case("true"),
            pg,
            pp,
        )
        .await?;
    Ok(ApiList::new(items, pg, pp, total))
}

pub async fn mark_all_notifications_read(
    Services(svc): Services,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    let marked = svc.ops.mark_all_notifications_read(&p.user_id).await?;
    Ok(ApiOk(json!({ "marked_read": marked })))
}

pub async fn mark_notification_read(
    Services(svc): Services,
    Path(id): Path<String>,
    AuthUser(p): AuthUser,
) -> Result<ApiOk<Value>, ApiError> {
    svc.ops.mark_notification_read(&p.user_id, &id).await?;
    Ok(ApiOk(json!({ "read": true })))
}
