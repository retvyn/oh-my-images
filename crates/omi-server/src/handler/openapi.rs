use super::prelude::*;

const OPENAPI_PATHS_JSON: &str = r#"{
  "/api/v1/configs": { "get": { "tags": ["System"], "summary": "Public site, appearance, theme & auth configuration", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/appearance": { "get": { "tags": ["Appearance"], "summary": "Public modular appearance configuration", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/layouts/{slug}": { "get": { "tags": ["Appearance"], "summary": "Public published block page layout (home, pricing, or custom slug)", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/explore/authors": { "get": { "tags": ["Explore"], "summary": "Active public authors leaderboard", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/upload": { "post": { "tags": ["Upload"], "summary": "Upload photo (multipart or JSON remote_url) with on_duplicate=ask|reuse|allow", "security": [{ "bearerAuth": [] }, { "cookieAuth": [] }], "responses": { "201": { "description": "Created" }, "200": { "description": "Reused existing photo" }, "409": { "description": "Duplicate conflict" } } } },
  "/api/v1/uploads": {
    "options": { "tags": ["Upload (tus)"], "summary": "tus 1.0.0 capabilities discovery", "responses": { "204": { "description": "No Content" } } },
    "post": { "tags": ["Upload (tus)"], "summary": "Create resumable tus upload session", "responses": { "201": { "description": "Created" } } }
  },
  "/api/v1/uploads/{id}": {
    "head": { "tags": ["Upload (tus)"], "summary": "Query current tus upload offset", "responses": { "200": { "description": "OK" } } },
    "patch": { "tags": ["Upload (tus)"], "summary": "Append tus chunk and auto-finalize on completion", "responses": { "204": { "description": "No Content" } } },
    "delete": { "tags": ["Upload (tus)"], "summary": "Cancel and discard tus upload", "responses": { "204": { "description": "No Content" } } }
  },
  "/api/v1/user/photos": {
    "get": { "tags": ["Photos"], "summary": "List user photos", "security": [{ "bearerAuth": [] }], "responses": { "200": { "description": "OK" } } },
    "delete": { "tags": ["Photos"], "summary": "Batch delete/trash user photos", "security": [{ "bearerAuth": [] }], "responses": { "200": { "description": "OK" } } }
  },
  "/api/v1/user/photos/ocr-search": { "get": { "tags": ["Photos"], "summary": "Full-text OCR search across user photos", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/photos/{id}/meta": { "get": { "tags": ["Photos"], "summary": "Extended photo analysis (dominant colors, RGB histogram, GPS, taken_at, OCR, AIGC)", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/photos/{id}/similar": { "get": { "tags": ["Photos"], "summary": "4-band MIH perceptually similar photos", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/photos/{id}/stats": { "get": { "tags": ["Photos"], "summary": "Per-photo daily traffic and request statistics", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/photos/{id}/replacement": { "put": { "tags": ["Photos"], "summary": "Replace photo file in-place keeping short_key and bumping revision", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/trash": { "get": { "tags": ["Recycle Bin"], "summary": "List soft-deleted photos in recycle bin", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/trash/restore": { "post": { "tags": ["Recycle Bin"], "summary": "Restore soft-deleted photos", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/trash/purge": { "post": { "tags": ["Recycle Bin"], "summary": "Permanently purge selected trashed photos", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/trash/empty": { "delete": { "tags": ["Recycle Bin"], "summary": "Empty user recycle bin", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/albums/{id}/order": { "put": { "tags": ["Albums"], "summary": "Persist manual photo sort order within album", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/albums/smart": { "post": { "tags": ["Albums"], "summary": "Create or update rule-based smart album", "responses": { "201": { "description": "Created" } } } },
  "/api/v1/user/ai/ocr": { "post": { "tags": ["AI"], "summary": "Trigger AI OCR text extraction", "responses": { "202": { "description": "Accepted" } } } },
  "/api/v1/user/ai/filename": { "post": { "tags": ["AI"], "summary": "Trigger AI smart filename suggestion", "responses": { "202": { "description": "Accepted" } } } },
  "/api/v1/user/ai/remove-bg": { "post": { "tags": ["AI"], "summary": "Trigger AI background removal", "responses": { "202": { "description": "Accepted" } } } },
  "/api/v1/user/ai/tasks/{id}/accept": { "post": { "tags": ["AI"], "summary": "Accept non-destructive AI suggestion", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/ai/tasks/{id}/dismiss": { "post": { "tags": ["AI"], "summary": "Dismiss AI suggestion", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/ai/chat-plans": { "get": { "tags": ["AI"], "summary": "List two-phase AI batch chat plans", "responses": { "200": { "description": "OK" } } }, "post": { "tags": ["AI"], "summary": "Create previewable AI chat batch plan", "responses": { "201": { "description": "Created" } } } },
  "/api/v1/user/ai/chat-plans/{id}/confirm": { "post": { "tags": ["AI"], "summary": "Confirm and execute AI chat plan", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/security/totp": { "get": { "tags": ["Security"], "summary": "Get TOTP 2FA status", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/security/passkeys": { "get": { "tags": ["Security"], "summary": "List registered WebAuthn passkeys", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/webhooks": { "get": { "tags": ["Webhooks"], "summary": "List user webhooks", "responses": { "200": { "description": "OK" } } }, "post": { "tags": ["Webhooks"], "summary": "Create HMAC-SHA256 signed webhook", "responses": { "201": { "description": "Created" } } } },
  "/api/v1/user/client-configs/{client}": { "post": { "tags": ["Clients"], "summary": "One-click client config export (sharex, picgo, upic, flameshot) with scoped PAT", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/exports": { "get": { "tags": ["Exports"], "summary": "List sliding-window multi-volume user exports", "responses": { "200": { "description": "OK" } } }, "post": { "tags": ["Exports"], "summary": "Start user self-service photo export", "responses": { "201": { "description": "Created" } } } },
  "/api/v1/user/redeem": { "post": { "tags": ["Billing"], "summary": "Redeem a promo/membership/capacity/traffic code", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/user/referrals": { "get": { "tags": ["Billing"], "summary": "Get user referral code and reward summary", "responses": { "200": { "description": "OK" } } } },
  "/api/v1/public/guest-deletions/{token}": { "get": { "tags": ["Guest"], "summary": "Inspect guest self-deletion link", "responses": { "200": { "description": "OK" } } }, "post": { "tags": ["Guest"], "summary": "Confirm guest self-deletion", "responses": { "200": { "description": "OK" } } } },
  "/i/{short_key}/{preset}": { "get": { "tags": ["Delivery"], "summary": "Deliver image transformed with a named preset", "responses": { "200": { "description": "Image bytes" } } } },
  "/mcp": { "post": { "tags": ["MCP"], "summary": "Streamable HTTP MCP JSON-RPC 2.0 endpoint (5 tools: search_photos, list_albums, add_to_album, get_links, upload_photo)", "security": [{ "bearerAuth": [] }], "responses": { "200": { "description": "JSON-RPC response" } } } }
}"#;

/// `GET /openapi.json` — OpenAPI 3.1.0 specification covering OMI v1 REST, tus 1.0.0, and MCP endpoints.
pub async fn serve_openapi_json(State(state): State<Arc<AppState>>) -> Response {
    let paths: Value = serde_json::from_str(OPENAPI_PATHS_JSON).unwrap_or_else(|_| json!({}));
    let spec = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Oh-My-Images API",
            "version": state.version(),
            "description": "Cloud-Native Image Hosting & Album SaaS API (REST v1, tus 1.0.0 Resumable Uploads, and MCP Streamable HTTP)."
        },
        "components": {
            "securitySchemes": {
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "Scoped Personal Access Token (e.g. photos:upload, photos:read, albums:read, albums:write)."
                },
                "cookieAuth": {
                    "type": "apiKey",
                    "in": "cookie",
                    "name": "omi_session"
                }
            }
        },
        "paths": paths
    });
    let mut r = (StatusCode::OK, axum::Json(spec)).into_response();
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_paths_json_is_valid_and_covers_new_endpoints() {
        let paths: Value =
            serde_json::from_str(OPENAPI_PATHS_JSON).expect("OPENAPI_PATHS_JSON must parse");
        let obj = paths.as_object().expect("paths must be JSON object");
        for required in [
            "/api/v1/upload",
            "/api/v1/uploads",
            "/api/v1/uploads/{id}",
            "/api/v1/appearance",
            "/api/v1/layouts/{slug}",
            "/api/v1/user/trash",
            "/api/v1/user/photos/ocr-search",
            "/api/v1/user/ai/chat-plans",
            "/api/v1/user/security/totp",
            "/api/v1/user/security/passkeys",
            "/api/v1/user/webhooks",
            "/api/v1/user/client-configs/{client}",
            "/i/{short_key}/{preset}",
            "/mcp",
        ] {
            assert!(
                obj.contains_key(required),
                "missing OpenAPI path {required}"
            );
        }
        assert!(
            !obj.contains_key("/api/v2/upload"),
            "/api/v2/upload must not be advertised"
        );
    }
}
