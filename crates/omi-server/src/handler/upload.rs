use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::{Body, Bytes};
use axum::extract::multipart::{Field, MultipartError};
use axum::extract::{FromRequest, Multipart, Request};
use futures_util::StreamExt as _;
use omi_core::model::PhotoDTO;
use omi_svc_media::{PrecheckRequest, PrecheckResult, StagedUpload, UploadRequest, UploadService};

use super::prelude::*;
use crate::router::MULTIPART_FRAMING_SLACK;

const MULTIPART_HEADER_BUDGET: usize = 64 * 1024;
const MULTIPART_TOTAL_META_BUDGET: usize = 256 * 1024;
const MAX_BOUNDARY_LEN: usize = 256;
const MAX_JSON_UPLOAD_BYTES: usize = 64 * 1024;
const MAX_ORIG_NAME_BYTES: usize = 255;

fn cap_utf8_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        s
    } else {
        let mut end = max;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }
}

#[derive(Debug, Clone)]
pub(crate) struct MultipartBudget(Arc<AtomicBool>);

impl MultipartBudget {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn mark_exceeded(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_exceeded(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub(crate) fn parse_content_length(h: &HeaderMap) -> Option<u64> {
    header_str(h, &header::CONTENT_LENGTH)?.trim().parse().ok()
}

pub(crate) fn upload_body_limit_for(up: &UploadService) -> usize {
    usize::try_from(up.max_upload_bytes_ceiling().max(0))
        .unwrap_or(usize::MAX)
        .saturating_add(MULTIPART_FRAMING_SLACK)
}

fn parse_multipart_boundary(ct: &str) -> Option<Result<Vec<u8>, AppError>> {
    for part in ct.split(';').skip(1) {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case("boundary") {
            continue;
        }
        let mut val = v.trim();
        if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
            val = &val[1..val.len() - 1];
        }
        if val.is_empty()
            || val.len() > MAX_BOUNDARY_LEN
            || val.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Some(Err(AppError::bad_request(
                "INVALID_MULTIPART",
                "invalid multipart boundary",
            )));
        }
        return Some(Ok(val.as_bytes().to_vec()));
    }
    None
}

enum ScanState {
    Preamble {
        used: usize,
        at_line_start: bool,
        matched: usize,
    },
    AfterBoundary {
        used: usize,
        prev_dash: bool,
    },
    PartHeaders {
        used: usize,
        line_len: usize,
    },
    PartBody {
        at_line_start: bool,
        matched: usize,
    },
    Epilogue {
        used: usize,
    },
    NoBoundary,
}

struct MultipartHeaderScanner {
    total_bytes: usize,
    body_limit: usize,
    total_meta: usize,
    dash_boundary: Vec<u8>,
    state: ScanState,
}

impl MultipartHeaderScanner {
    fn new(boundary: Option<Vec<u8>>, body_limit: usize) -> Self {
        match boundary {
            Some(b) => {
                let mut db = Vec::with_capacity(b.len() + 2);
                db.extend_from_slice(b"--");
                db.extend_from_slice(&b);
                Self {
                    total_bytes: 0,
                    body_limit,
                    total_meta: 0,
                    dash_boundary: db,
                    state: ScanState::Preamble {
                        used: 0,
                        at_line_start: true,
                        matched: 0,
                    },
                }
            }
            None => Self {
                total_bytes: 0,
                body_limit: body_limit.min(MULTIPART_HEADER_BUDGET),
                total_meta: 0,
                dash_boundary: Vec::new(),
                state: ScanState::NoBoundary,
            },
        }
    }

    #[inline]
    fn bump_meta(total_meta: &mut usize, used: usize) -> bool {
        *total_meta = total_meta.saturating_add(1);
        used <= MULTIPART_HEADER_BUDGET && *total_meta <= MULTIPART_TOTAL_META_BUDGET
    }

    fn feed(&mut self, chunk: &[u8]) -> bool {
        self.total_bytes = self.total_bytes.saturating_add(chunk.len());
        if self.total_bytes > self.body_limit {
            return false;
        }
        if matches!(self.state, ScanState::NoBoundary) {
            return true;
        }
        let db = &self.dash_boundary;
        let db_len = db.len();
        let total_meta = &mut self.total_meta;
        let mut i = 0usize;
        while i < chunk.len() {
            match self.state {
                ScanState::Preamble {
                    mut used,
                    mut at_line_start,
                    mut matched,
                } => {
                    let b = chunk[i];
                    i += 1;
                    used += 1;
                    if !Self::bump_meta(total_meta, used) {
                        return false;
                    }
                    if at_line_start {
                        if b == db[matched] {
                            matched += 1;
                            if matched == db_len {
                                self.state = ScanState::AfterBoundary {
                                    used: 0,
                                    prev_dash: false,
                                };
                                continue;
                            }
                        } else {
                            at_line_start = b == b'\n';
                            matched = 0;
                        }
                    } else if b == b'\n' {
                        at_line_start = true;
                    }
                    self.state = ScanState::Preamble {
                        used,
                        at_line_start,
                        matched,
                    };
                }
                ScanState::AfterBoundary {
                    mut used,
                    mut prev_dash,
                } => {
                    let b = chunk[i];
                    i += 1;
                    used += 1;
                    if !Self::bump_meta(total_meta, used) {
                        return false;
                    }
                    if used == 1 && b == b'-' {
                        prev_dash = true;
                    } else if used == 2 && prev_dash && b == b'-' {
                        self.state = ScanState::Epilogue { used: 0 };
                        continue;
                    } else if b == b'\n' {
                        self.state = ScanState::PartHeaders {
                            used: 0,
                            line_len: 0,
                        };
                        continue;
                    } else {
                        prev_dash = false;
                    }
                    self.state = ScanState::AfterBoundary { used, prev_dash };
                }
                ScanState::PartHeaders {
                    mut used,
                    mut line_len,
                } => {
                    let b = chunk[i];
                    i += 1;
                    used += 1;
                    if !Self::bump_meta(total_meta, used) {
                        return false;
                    }
                    if b == b'\r' {
                        // CRLF ends a header line without increasing line_len.
                    } else if b == b'\n' {
                        if line_len == 0 {
                            self.state = ScanState::PartBody {
                                at_line_start: true,
                                matched: 0,
                            };
                            continue;
                        }
                        line_len = 0;
                    } else {
                        line_len += 1;
                    }
                    self.state = ScanState::PartHeaders { used, line_len };
                }
                ScanState::PartBody {
                    mut at_line_start,
                    mut matched,
                } => {
                    if !at_line_start {
                        match chunk[i..].iter().position(|&x| x == b'\n') {
                            Some(off) => {
                                i += off + 1;
                                at_line_start = true;
                            }
                            None => break,
                        }
                    } else {
                        let b = chunk[i];
                        i += 1;
                        if b == db[matched] {
                            matched += 1;
                            if matched == db_len {
                                self.state = ScanState::AfterBoundary {
                                    used: 0,
                                    prev_dash: false,
                                };
                                continue;
                            }
                        } else {
                            at_line_start = b == b'\n';
                            matched = 0;
                        }
                    }
                    self.state = ScanState::PartBody {
                        at_line_start,
                        matched,
                    };
                }
                ScanState::Epilogue { mut used } => {
                    let rem = chunk.len() - i;
                    used = used.saturating_add(rem);
                    *total_meta = total_meta.saturating_add(rem);
                    if used > MULTIPART_HEADER_BUDGET || *total_meta > MULTIPART_TOTAL_META_BUDGET {
                        return false;
                    }
                    self.state = ScanState::Epilogue { used };
                    break;
                }
                ScanState::NoBoundary => break,
            }
        }
        true
    }
}

pub(crate) fn check_mp_err(
    budget: &MultipartBudget,
    err_msg: &'static str,
    err: &MultipartError,
) -> AppError {
    if budget.is_exceeded() || err.status() == StatusCode::PAYLOAD_TOO_LARGE {
        AppError::file_too_large()
    } else {
        AppError::bad_request("INVALID_MULTIPART", err_msg)
    }
}

pub(crate) async fn extract_guarded_multipart(
    req: Request,
    state: &Arc<AppState>,
    body_limit: usize,
) -> Result<(Multipart, MultipartBudget), AppError> {
    if parse_content_length(req.headers()).is_some_and(|cl| cl > body_limit as u64) {
        return Err(AppError::file_too_large());
    }
    let boundary =
        match header_str(req.headers(), &header::CONTENT_TYPE).and_then(parse_multipart_boundary) {
            Some(Ok(b)) => Some(b),
            Some(Err(e)) => return Err(e),
            None => None,
        };
    let budget = MultipartBudget::new();
    let flag = budget.clone();
    let (parts, body) = req.into_parts();
    let mut scanner = MultipartHeaderScanner::new(boundary, body_limit);
    let stream = body
        .into_data_stream()
        .map(move |item| -> Result<Bytes, std::io::Error> {
            match item {
                Ok(chunk) => {
                    if !scanner.feed(&chunk) {
                        flag.mark_exceeded();
                        return Err(std::io::Error::other(
                            "multipart size or header budget exceeded",
                        ));
                    }
                    Ok(chunk)
                }
                Err(err) => {
                    let msg = err.to_string();
                    if msg.contains("length limit exceeded") {
                        flag.mark_exceeded();
                    }
                    Err(std::io::Error::other(msg))
                }
            }
        });
    let wrapped = Request::from_parts(parts, Body::from_stream(stream));
    let mp = Multipart::from_request(wrapped, state).await.map_err(|_| {
        AppError::bad_request("INVALID_MULTIPART", "failed to parse multipart upload")
    })?;
    Ok((mp, budget))
}

async fn read_body_bytes_limited(body: Body, max_bytes: usize) -> Result<Vec<u8>, AppError> {
    let mut stream = body.into_data_stream();
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        let chunk = item.map_err(|err| {
            if err.to_string().contains("length limit exceeded") {
                AppError::payload_too_large(
                    "PAYLOAD_TOO_LARGE",
                    "request payload exceeds maximum allowed size",
                )
            } else {
                AppError::bad_request("INVALID_BODY", "failed to read request body")
            }
        })?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AppError::payload_too_large(
                "PAYLOAD_TOO_LARGE",
                "request payload exceeds maximum allowed size",
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct UploadJsonReq {
    pub sha256: String,
    pub size_bytes: i64,
    pub remote_url: String,
    pub storage_id: String,
    pub original_name: String,
    pub visibility: String,
    pub album_id: String,
    pub expires_in_hours: i32,
    pub on_duplicate: String,
}

pub(crate) enum StagedUploadOutcome {
    Created(PhotoDTO),
    Reused(PhotoDTO),
    DuplicateConflict(PhotoDTO),
}

pub(crate) async fn read_capped_chunk_bytes_guarded(
    field: &mut Field<'_>,
    max_bytes: usize,
    budget: &MultipartBudget,
    too_large: fn() -> AppError,
) -> Result<Vec<u8>, AppError> {
    let mut buf = Vec::new();
    while let Some(c) = field
        .chunk()
        .await
        .map_err(|e| check_mp_err(budget, "failed reading multipart field", &e))?
    {
        if buf.len().saturating_add(c.len()) > max_bytes {
            return Err(too_large());
        }
        buf.extend_from_slice(&c);
    }
    Ok(buf)
}

pub(crate) fn idem_err_response(err: AppError) -> Response {
    let in_prog = err.code == "IDEMPOTENCY_IN_PROGRESS";
    let mut resp = ApiError(err).into_response();
    if in_prog {
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    }
    resp
}

#[expect(
    clippy::too_many_arguments,
    reason = "multipart upload pipeline threads request metadata, budget guard, and builder closure"
)]
pub(crate) async fn run_staged_multipart_upload_with_idem(
    state: &AppState,
    user_id: &str,
    client_ip: &str,
    idem_key: &str,
    content_length: Option<u64>,
    mut multipart: Multipart,
    budget: &MultipartBudget,
    build_req: impl FnOnce(String, &HashMap<String, String>) -> UploadRequest,
) -> Result<StagedUploadOutcome, AppError> {
    let svc = state.services().ok_or_else(AppError::not_installed)?;
    let up = svc
        .upload
        .as_ref()
        .ok_or_else(AppError::storage_unavailable)?;
    let (pol, _, slot) = up
        .preflight_upload_with_idem(user_id, "", client_ip, idem_key)
        .await?;
    if !pol.is_guest && pol.options.max_photo_count > 0 {
        svc.photo_ext
            .check_photo_count_quota(user_id, pol.options.max_photo_count)
            .await?;
    }
    let max_b = up.effective_max_bytes(&pol).await.max(0) as u64;
    if let Some(cl) = content_length {
        if cl > max_b.saturating_add(MULTIPART_FRAMING_SLACK as u64) {
            return Err(AppError::file_too_large());
        }
        if !pol.is_guest {
            let rem = pol.remaining_capacity.max(0) as u64;
            if cl > rem.saturating_add(MULTIPART_FRAMING_SLACK as u64) {
                return Err(AppError::quota_exceeded());
            }
        }
    }
    let mp_err = |msg: &'static str| AppError::bad_request("INVALID_MULTIPART", msg);

    let mut staged: Option<StagedUpload> = None;
    let mut orig_name = String::new();
    let mut fields = HashMap::new();
    let mut non_file: usize = 0;

    let parse_res: Result<(), AppError> = async {
        while let Some(mut f) = multipart
            .next_field()
            .await
            .map_err(|e| check_mp_err(budget, "malformed multipart stream", &e))?
        {
            let name = f.name().unwrap_or("").to_string();
            if name == "file" {
                if staged.is_some() {
                    return Err(mp_err(
                        "multiple file parts are not supported in a single upload request",
                    ));
                }
                orig_name =
                    cap_utf8_bytes(f.file_name().unwrap_or(""), MAX_ORIG_NAME_BYTES).to_string();
                let mut stager = up.new_stager(&pol).await;
                loop {
                    match f.chunk().await {
                        Ok(Some(chunk)) => {
                            if let Err(err) = stager.push_bytes(chunk).await {
                                stager.abort().await;
                                return Err(err);
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            stager.abort().await;
                            return Err(check_mp_err(budget, "failed reading uploaded file", &err));
                        }
                    }
                }
                staged = Some(stager.finish().await?);
            } else if !name.is_empty() {
                non_file += 1;
                if non_file > 16 {
                    return Err(mp_err("too many multipart form fields"));
                }
                let buf =
                    read_capped_chunk_bytes_guarded(&mut f, 8192, budget, AppError::file_too_large)
                        .await?;
                fields.insert(name, String::from_utf8_lossy(&buf).into_owned());
            } else {
                return Err(mp_err("unnamed multipart field is not allowed"));
            }
        }
        Ok(())
    }
    .await;

    if let Err(err) = parse_res {
        if let Some(s) = staged {
            s.cleanup().await;
        }
        return Err(err);
    }

    let Some(staged) = staged else {
        return Err(AppError::unprocessable(
            "FILE_REQUIRED",
            "multipart field 'file' is required",
        ));
    };

    // Explicit duplicate strategy (`ask` | `reuse` | `allow`)
    let dup_mode = fields
        .get("on_duplicate")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if !pol.is_guest
        && matches!(dup_mode.as_str(), "ask" | "reuse")
        && let Ok(Some(existing)) = svc
            .photo_ext
            .find_user_duplicate_by_sha256(user_id, staged.sha256())
            .await
    {
        staged.cleanup().await;
        return Ok(if dup_mode == "reuse" {
            StagedUploadOutcome::Reused(existing)
        } else {
            StagedUploadOutcome::DuplicateConflict(existing)
        });
    }

    let dto = up
        .upload_staged(build_req(orig_name, &fields), staged, pol, slot)
        .await?;
    Ok(StagedUploadOutcome::Created(dto))
}

pub(crate) async fn post_upload_enforce_and_enrich(
    svc: &Arc<AppServices>,
    uid: &str,
    dto: &PhotoDTO,
) -> Result<HeaderMap, AppError> {
    if let Some(ph) = dto.phash {
        if svc.photo_ext.check_phash_blocked(ph).await?.is_some() {
            if let Err(e) = svc
                .photos
                .hard_delete_photos(std::slice::from_ref(&dto.id), "", true)
                .await
            {
                tracing::warn!(photo_id = %dto.id, err = %e, "hard-delete blocked-hash upload failed");
            }
            return Err(AppError::content_blocked_hash());
        }
        // Synchronously index 4-band MIH columns so similar-photo lookup works deterministically right away.
        svc.photo_ext.write_phash_bands(&dto.blob_id, ph).await;
    }
    let mut rh = HeaderMap::new();
    if uid.is_empty() {
        if let Ok(tok) = svc.photo_ext.issue_guest_deletion_token(&dto.id).await {
            set_str_header(
                &mut rh,
                axum::http::HeaderName::from_static("x-guest-delete-token"),
                &tok,
            );
            set_str_header(
                &mut rh,
                axum::http::HeaderName::from_static("x-guest-delete-url"),
                &format!("/guest-delete/{tok}"),
            );
        }
    } else if let Some(ph) = dto.phash
        && let Some(sim_key) = svc.photo_ext.find_top_similar_key(uid, &dto.id, ph).await
    {
        set_str_header(
            &mut rh,
            axum::http::HeaderName::from_static("x-similar-photo-key"),
            &sim_key,
        );
    }

    // Best-effort async visual analysis (dominant colors, RGB histogram, GPS, taken_at, 4-band pHash, AIGC) + user webhook
    let svc_bg = Arc::clone(svc);
    let uid_bg = uid.to_string();
    let dto_bg = dto.clone();
    tokio::spawn(async move {
        if let Some(ref sf) = svc_bg.storage_factory
            && dto_bg.size_bytes > 0
            && dto_bg.size_bytes <= (32 << 20)
            && let Ok((drv, _)) = sf.for_storage_id(&dto_bg.storage_id).await
            && let Ok((stream, _)) = drv.get(&dto_bg.object_key).await
            && let Ok(raw) = omi_storage::collect_stream_strict(stream, 32 << 20).await
        {
            let exif_map = dto_bg.raw_exif.as_ref().and_then(Value::as_object);
            svc_bg
                .photo_ext
                .enrich_uploaded_photo(
                    &dto_bg.id,
                    &dto_bg.blob_id,
                    &raw,
                    dto_bg.phash,
                    exif_map,
                    None,
                )
                .await;
        }
        if !uid_bg.is_empty() {
            svc_bg
                .account_security
                .dispatch_event(
                    &uid_bg,
                    "photo.uploaded",
                    json!({
                        "photo_id": dto_bg.id,
                        "short_key": dto_bg.short_key,
                        "url": dto_bg.url,
                        "size_bytes": dto_bg.size_bytes,
                    }),
                )
                .await;
        }
    });
    Ok(rh)
}

pub async fn precheck(
    Services(svc): Services,
    headers: HeaderMap,
    ClientIp(ip): ClientIp,
    principal: Option<AuthUser>,
    AppJson(req): AppJson<UploadJsonReq>,
) -> Result<ApiOk<PrecheckResult>, Response> {
    let up = require_opt(&svc.upload, AppError::storage_unavailable)
        .map_err(|e| idem_err_response(e.0))?;
    let uid = principal
        .map(|AuthUser(u)| u.user_id.clone())
        .unwrap_or_default();
    let res = up
        .precheck(PrecheckRequest {
            user_id: uid.clone(),
            client_ip: ip.ip_string(),
            user_agent: header_str(&headers, &header::USER_AGENT)
                .unwrap_or("")
                .into(),
            sha256: req.sha256,
            size_bytes: req.size_bytes,
            storage_id: clean_opt(&req.storage_id),
            original_name: cap_utf8_bytes(&req.original_name, MAX_ORIG_NAME_BYTES).to_string(),
            visibility: clean_opt(&req.visibility),
            album_id: clean_opt(&req.album_id),
            expires_hours: req.expires_in_hours,
            idempotency_key: idempotency_key(&headers, None).unwrap_or("").into(),
        })
        .await
        .map_err(idem_err_response)?;
    if let Some(ref dto) = res.photo {
        post_upload_enforce_and_enrich(&svc, &uid, dto)
            .await
            .map_err(idem_err_response)?;
    }
    Ok(ApiOk(res))
}

#[expect(clippy::too_many_arguments)]
fn build_upload_request(
    user_id: String,
    client_ip: String,
    user_agent: String,
    storage_id: &str,
    original_name: String,
    visibility: &str,
    album_id: &str,
    expires_hours: i32,
    idempotency_key: String,
) -> UploadRequest {
    UploadRequest {
        user_id,
        client_ip,
        user_agent,
        storage_id: clean_opt(storage_id),
        original_name,
        visibility: clean_opt(visibility),
        album_id: clean_opt(album_id),
        expires_hours,
        idempotency_key,
    }
}

pub async fn upload_v1(
    State(state): State<Arc<AppState>>,
    Services(svc): Services,
    ClientIp(ip_info): ClientIp,
    principal: Option<AuthUser>,
    req: Request,
) -> Result<Response, Response> {
    let up = require_opt(&svc.upload, AppError::storage_unavailable)
        .map_err(|e| idem_err_response(e.0))?;
    let uid = principal
        .map(|AuthUser(u)| u.user_id.clone())
        .unwrap_or_default();
    let ip = ip_info.ip_string();
    let ua = header_str(req.headers(), &header::USER_AGENT)
        .unwrap_or("")
        .to_string();
    let idem_key = idempotency_key(req.headers(), None)
        .unwrap_or("")
        .to_string();
    let content_length = parse_content_length(req.headers());

    if header_str(req.headers(), &header::CONTENT_TYPE)
        .is_some_and(|ct| ct.len() >= 16 && ct[..16].eq_ignore_ascii_case("application/json"))
    {
        if content_length.is_some_and(|cl| cl > MAX_JSON_UPLOAD_BYTES as u64) {
            return Err(idem_err_response(AppError::payload_too_large(
                "PAYLOAD_TOO_LARGE",
                "request payload exceeds maximum allowed size",
            )));
        }
        let raw = read_body_bytes_limited(req.into_body(), MAX_JSON_UPLOAD_BYTES)
            .await
            .map_err(idem_err_response)?;
        let j: UploadJsonReq = serde_json::from_slice(&raw).map_err(|_| {
            idem_err_response(AppError::bad_request(
                "INVALID_JSON",
                "invalid JSON upload payload",
            ))
        })?;
        let ureq = build_upload_request(
            uid.clone(),
            ip,
            ua,
            &j.storage_id,
            cap_utf8_bytes(&j.original_name, MAX_ORIG_NAME_BYTES).to_string(),
            &j.visibility,
            &j.album_id,
            j.expires_in_hours,
            idem_key,
        );
        let dto = up
            .upload_remote_url(ureq, &j.remote_url)
            .await
            .map_err(idem_err_response)?;
        let rh = post_upload_enforce_and_enrich(&svc, &uid, &dto)
            .await
            .map_err(idem_err_response)?;
        return Ok(ok_json_with_headers(StatusCode::CREATED, rh, dto));
    }

    let (mp, budget) = extract_guarded_multipart(req, &state, upload_body_limit_for(up))
        .await
        .map_err(idem_err_response)?;
    let (u2, ip2, ik2) = (uid.clone(), ip.clone(), idem_key.clone());
    let outcome = run_staged_multipart_upload_with_idem(
        &state,
        &uid,
        &ip,
        &idem_key,
        content_length,
        mp,
        &budget,
        move |orig, f| {
            let g = |k: &str| f.get(k).map(String::as_str).unwrap_or("");
            build_upload_request(
                u2,
                ip2,
                ua,
                g("storage_id"),
                orig,
                g("visibility"),
                g("album_id"),
                clean_opt(g("expires_in_hours")).parse().unwrap_or(0),
                ik2,
            )
        },
    )
    .await
    .map_err(idem_err_response)?;
    match outcome {
        StagedUploadOutcome::Created(dto) => {
            let rh = post_upload_enforce_and_enrich(&svc, &uid, &dto)
                .await
                .map_err(idem_err_response)?;
            Ok(ok_json_with_headers(StatusCode::CREATED, rh, dto))
        }
        StagedUploadOutcome::Reused(existing) => {
            let mut rh = HeaderMap::new();
            set_str_header(
                &mut rh,
                axum::http::HeaderName::from_static("x-omi-reused"),
                "true",
            );
            let mut payload = serde_json::to_value(&existing).unwrap_or_else(|_| json!({}));
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("reused".into(), json!(true));
            }
            Ok(ok_json_with_headers(StatusCode::OK, rh, payload))
        }
        StagedUploadOutcome::DuplicateConflict(existing) => Ok((
            StatusCode::CONFLICT,
            axum::Json(json!({
                "status": "error",
                "code": "DUPLICATE_PHOTO",
                "message": "an identical photo already exists in your library",
                "existing_photo": existing,
            })),
        )
            .into_response()),
    }
}
