use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use omi_svc_media::{PhotoListFilter, UploadRequest};

use super::prelude::*;
use super::upload::post_upload_enforce_and_enrich;

const PHOTO_READ_PERMS: &[&str] = &["photos:read", "photos:write", "photos:delete"];
const ALBUM_MANAGE_PERMS: &[&str] = &["albums:manage"];

#[derive(Debug, Deserialize)]
pub struct JsonRpcReq {
    #[serde(default)]
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
    )
        .into_response()
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message.into() }
        })),
    )
        .into_response()
}

fn tool_ok(id: Value, summary: String, structured: Value) -> Response {
    rpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": summary }],
            "structuredContent": structured,
            "isError": false
        }),
    )
}

fn tool_err(id: Value, msg: impl Into<String>) -> Response {
    let text = msg.into();
    rpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": true
        }),
    )
}

fn mcp_tool_catalog() -> Value {
    json!({
        "tools": [
            {
                "name": "search_photos",
                "description": "Search the authenticated user's photos by keyword, tag, album, or OCR text.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Keyword or OCR search query" },
                        "tag": { "type": "string" },
                        "album_id": { "type": "string" },
                        "ocr": { "type": "boolean", "description": "Search extracted OCR text" },
                        "page": { "type": "integer", "default": 1 },
                        "per_page": { "type": "integer", "default": 20 }
                    }
                }
            },
            {
                "name": "list_albums",
                "description": "List the authenticated user's albums.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "page": { "type": "integer", "default": 1 },
                        "per_page": { "type": "integer", "default": 20 }
                    }
                }
            },
            {
                "name": "add_to_album",
                "description": "Add one or more photos to a target album owned by the user.",
                "inputSchema": {
                    "type": "object",
                    "required": ["album_id", "photo_ids"],
                    "properties": {
                        "album_id": { "type": "string" },
                        "photo_ids": { "type": "array", "items": { "type": "string" } }
                    }
                }
            },
            {
                "name": "get_links",
                "description": "Retrieve direct URL, Markdown, HTML, and BBCode links for a photo.",
                "inputSchema": {
                    "type": "object",
                    "required": ["photo_id"],
                    "properties": {
                        "photo_id": { "type": "string" }
                    }
                }
            },
            {
                "name": "upload_photo",
                "description": "Upload a photo from base64-encoded bytes or an http(s) remote_url.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "base64_data": { "type": "string", "description": "Base64-encoded image bytes" },
                        "remote_url": { "type": "string", "description": "Remote image URL to fetch and upload" },
                        "filename": { "type": "string", "default": "mcp-upload.png" },
                        "storage_id": { "type": "string" },
                        "album_id": { "type": "string" },
                        "visibility": { "type": "string", "enum": ["public", "private"] }
                    }
                }
            }
        ]
    })
}

/// Stateless Streamable HTTP MCP Endpoint (`POST /mcp`) exposing 5 restrained tools over Bearer PAT.
pub async fn handle_mcp(
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    principal: Option<AuthUser>,
    AppJson(req): AppJson<JsonRpcReq>,
) -> Response {
    let Some(AuthUser(p)) = principal else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "error": { "code": -32001, "message": "Bearer PAT authentication required" }
            })),
        )
            .into_response();
    };
    let id = req.id.clone();
    match req.method.as_str() {
        "initialize" => rpc_ok(
            id,
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "oh-my-images-mcp", "version": "1.0.0" }
            }),
        ),
        "notifications/initialized" | "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, mcp_tool_catalog()),
        "tools/call" => {
            let name = req
                .params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            dispatch_tool(&svc, &headers, &ip, &p, id, name, args).await
        }
        other => rpc_err(id, -32601, format!("method not found: {other}")),
    }
}

async fn dispatch_tool(
    svc: &Arc<AppServices>,
    headers: &HeaderMap,
    ip: &ClientIpInfo,
    p: &Principal,
    id: Value,
    name: &str,
    args: Value,
) -> Response {
    let str_arg = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    match name {
        "search_photos" => {
            if !p.has_ability("photos:read") {
                return tool_err(id, "token lacks photos:read ability");
            }
            let q = str_arg("query");
            let pg = args.get("page").and_then(Value::as_i64).unwrap_or(1);
            let pp = args
                .get("per_page")
                .and_then(Value::as_i64)
                .unwrap_or(20)
                .clamp(1, 50);
            let use_ocr =
                args.get("ocr").and_then(Value::as_bool).unwrap_or(false) && !q.is_empty();
            let res = if use_ocr {
                svc.photo_ext
                    .search_photos_ocr(&p.user_id, &q, pg, pp)
                    .await
            } else {
                svc.photos
                    .list_user_photos(
                        &p.user_id,
                        PhotoListFilter {
                            page: pg,
                            per_page: pp,
                            query: q,
                            tag: str_arg("tag"),
                            album_id: str_arg("album_id"),
                            ..Default::default()
                        },
                    )
                    .await
            };
            match res {
                Ok((items, total)) => tool_ok(
                    id,
                    format!("Found {total} photo(s), returning {}", items.len()),
                    json!({ "total": total, "items": items }),
                ),
                Err(e) => tool_err(id, e.message),
            }
        }
        "list_albums" => {
            if !p.has_ability("albums:read") {
                return tool_err(id, "token lacks albums:read ability");
            }
            let pg = args.get("page").and_then(Value::as_i64).unwrap_or(1);
            let pp = args
                .get("per_page")
                .and_then(Value::as_i64)
                .unwrap_or(20)
                .clamp(1, 50);
            match svc
                .albums
                .list_user_albums(&p.user_id, pg, pp, &str_arg("query"))
                .await
            {
                Ok((items, total)) => tool_ok(
                    id,
                    format!("Found {total} album(s)"),
                    json!({ "total": total, "items": items }),
                ),
                Err(e) => tool_err(id, e.message),
            }
        }
        "add_to_album" => {
            if !p.has_ability("albums:write") {
                return tool_err(id, "token lacks albums:write ability");
            }
            let aid = str_arg("album_id");
            let pids: Vec<String> = args
                .get("photo_ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if aid.is_empty() || pids.is_empty() {
                return tool_err(id, "album_id and non-empty photo_ids are required");
            }
            let can_manage = admin_has_perm(svc, p, ALBUM_MANAGE_PERMS).await;
            match svc
                .albums
                .add_photos(&aid, &p.user_id, can_manage, &pids)
                .await
            {
                Ok(added) => tool_ok(
                    id,
                    format!("Added {added} photo(s) to album {aid}"),
                    json!({ "album_id": aid, "added": added }),
                ),
                Err(e) => tool_err(id, e.message),
            }
        }
        "get_links" => {
            if !p.has_ability("photos:read") {
                return tool_err(id, "token lacks photos:read ability");
            }
            let pid = str_arg("photo_id");
            if pid.is_empty() {
                return tool_err(id, "photo_id is required");
            }
            let can_read = admin_has_perm(svc, p, PHOTO_READ_PERMS).await;
            match svc.photos.get_photo(&pid, &p.user_id, can_read).await {
                Ok(dto) => tool_ok(
                    id,
                    format!("URL: {}\nMarkdown: {}", dto.links.url, dto.links.markdown),
                    json!({
                        "photo_id": dto.id,
                        "short_key": dto.short_key,
                        "links": dto.links,
                    }),
                ),
                Err(e) => tool_err(id, e.message),
            }
        }
        "upload_photo" => {
            if !p.has_ability("photos:upload") {
                return tool_err(id, "token lacks photos:upload ability");
            }
            let Some(ref up) = svc.upload else {
                return tool_err(id, "upload service unavailable");
            };
            let ua = header_str(headers, &header::USER_AGENT)
                .unwrap_or("mcp-client")
                .to_string();
            let ureq = UploadRequest {
                user_id: p.user_id.clone(),
                client_ip: ip.ip_string(),
                user_agent: ua,
                storage_id: str_arg("storage_id"),
                original_name: first_non_empty(&[&str_arg("filename"), "mcp-upload.png"]),
                visibility: str_arg("visibility"),
                album_id: str_arg("album_id"),
                expires_hours: 0,
                idempotency_key: String::new(),
            };
            let b64 = str_arg("base64_data");
            let rurl = str_arg("remote_url");
            let res = if !b64.is_empty() {
                let raw_b64 = b64.split_once(",").map_or(b64.as_str(), |(_, rhs)| rhs);
                match B64.decode(raw_b64) {
                    Ok(bytes) => up.upload_bytes(ureq, bytes).await,
                    Err(_) => return tool_err(id, "invalid base64_data payload"),
                }
            } else if !rurl.is_empty() {
                up.upload_remote_url(ureq, &rurl).await
            } else {
                return tool_err(id, "provide either base64_data or remote_url");
            };
            match res {
                Ok(dto) => {
                    if let Err(e) = post_upload_enforce_and_enrich(svc, &p.user_id, &dto).await {
                        return tool_err(id, e.message);
                    }
                    tool_ok(
                        id,
                        format!("Uploaded photo {} ({})", dto.short_key, dto.url),
                        json!({ "photo": dto }),
                    )
                }
                Err(e) => tool_err(id, e.message),
            }
        }
        other => tool_err(id, format!("unknown MCP tool: {other}")),
    }
}
