use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use chrono::Utc;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::error::Result;
use crate::http::{ApiClient, bearer, qs};
use crate::util::*;

str_consts! { MODE_SYNC = "sync", MODE_ASYNC = "async", BLOCKED_ACTION_QUARANTINE = "quarantine", BLOCKED_ACTION_DELETE = "delete" }
const OPENAI_PROMPT: &str = "Inspect this image for NSFW, explicit nudity, extreme violence, gore, terrorism, or illegal content.\nRespond with ONLY a valid JSON object matching: {\"verdict\":\"pass\"|\"suspect\"|\"blocked\",\"reason\":\"short reason\",\"confidence\":0.0}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Pass,
    Suspect,
    Blocked,
}
impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Suspect => "suspect",
            Self::Blocked => "blocked",
        }
    }
}

pub_dto! { #[derive(Debug, Clone, Serialize, Deserialize)] ScanResult => verdict: Verdict, reason: String, confidence: f32, @o raw: Option<Map<String, Value>> }
pub_dto! { #[derive(Debug, Clone, Default, PartialEq, Eq)] ScanPolicy => driver_id: String, provider: String, mode: String, suspect_action: String, blocked_action: String, llm_review_driver_id: String }

#[async_trait]
pub trait Scanner: Send + Sync {
    fn provider(&self) -> &'static str;
    async fn scan(&self, img_url: &str, img_bytes: &[u8]) -> Result<ScanResult>;
}

pub fn parse_policy(driver_id: &str, provider: &str, opts: &DriverOptions) -> ScanPolicy {
    let sync = opt_string(opts, "mode", MODE_ASYNC).eq_ignore_ascii_case(MODE_SYNC);
    let del = opt_string(opts, "blocked_action", BLOCKED_ACTION_QUARANTINE)
        .eq_ignore_ascii_case(BLOCKED_ACTION_DELETE);
    let llm_rev =
        opt_string(opts, "suspect_action", "manual_review").eq_ignore_ascii_case("llm_review");
    let llm_driver = opt_string(opts, "llm_review_driver_id", "");
    ScanPolicy {
        driver_id: driver_id.into(),
        provider: provider.into(),
        mode: if sync { MODE_SYNC } else { MODE_ASYNC }.into(),
        suspect_action: if llm_rev && !llm_driver.is_empty() {
            "llm_review"
        } else {
            "manual_review"
        }
        .into(),
        blocked_action: if del {
            BLOCKED_ACTION_DELETE
        } else {
            BLOCKED_ACTION_QUARANTINE
        }
        .into(),
        llm_review_driver_id: llm_driver,
    }
}

pub fn normalize_verdict(s: &str) -> Option<Verdict> {
    match s.trim().to_ascii_lowercase().as_str() {
        "pass" | "passed" | "safe" | "normal" | "ok" | "allow" => Some(Verdict::Pass),
        "suspect" | "review" | "manual_review" | "uncertain" | "warning" | "medium" => {
            Some(Verdict::Suspect)
        }
        "block" | "blocked" | "reject" | "rejected" | "violation" | "unsafe" | "high" => {
            Some(Verdict::Blocked)
        }
        _ => None,
    }
}

enum ScanKind {
    OpenAi,
    NsfwJs(f64, f64),
    ModerateContent,
    SteamData,
    Baidu(TokenCache),
    Tencent,
    AliyunV1(Vec<String>),
    AliyunV2,
}
struct ScanDriver {
    kind: ScanKind,
    api: ApiClient,
    cfg: Cfg,
}

pub fn build(provider: &str, opts: &DriverOptions) -> Result<Box<dyn Scanner>> {
    use ScanKind::*;
    let cfg = Cfg::from_opts(opts);
    let reg = cfg.d("region", "cn-shanghai");
    let mut extra = None::<&str>;
    let ep_or = |def: String| {
        let x = cfg.ep("endpoint", "");
        if x.is_empty() { def } else { x }
    };
    let (kind, prov, ep, req) = match provider.trim().to_ascii_lowercase().as_str() {
        "openai_vision" => {
            let raw = cfg.ep("api_url", "https://api.openai.com/v1");
            let ep = if raw.ends_with("/chat/completions") {
                raw
            } else if raw.contains("/v1/") {
                format!("{raw}/chat/completions")
            } else {
                format!("{}/chat/completions", normalize_openai_base_url(&raw))
            };
            (OpenAi, "openai_vision", ep, "api_key")
        }
        "nsfwjs" => {
            let s = opt_f64(opts, "suspect_threshold", 0.45);
            let s = if 0.0 < s && s < 1.0 { s } else { 0.45 };
            let b = opt_f64(opts, "block_threshold", 0.75);
            (
                NsfwJs(s, if b <= s || b > 1.0 { 0.75 } else { b }),
                "nsfwjs",
                cfg.g("endpoint").into(),
                "endpoint",
            )
        }
        "moderate_content" => (
            ModerateContent,
            "moderate_content",
            cfg.ep("endpoint", "https://api.moderatecontent.com/moderate/"),
            "api_key",
        ),
        "steamdata" => (
            SteamData,
            "steamdata",
            cfg.ep("endpoint", ""),
            "endpoint,api_key",
        ),
        "baidu" => {
            extra = Some(cfg.d("token_endpoint", "https://aip.baidubce.com/oauth/2.0/token"));
            let def = "https://aip.baidubce.com/rest/2.0/solution/v1/img_censor/v2/user_defined";
            (
                Baidu(TokenCache::new()),
                "baidu",
                cfg.d("endpoint", def).into(),
                "api_key,secret_key",
            )
        }
        "tencent_ims" => (
            Tencent,
            "tencent_ims",
            cfg.ep("endpoint", "https://ims.tencentcloudapi.com/"),
            "secret_id,secret_key",
        ),
        "aliyun_v1" => (
            AliyunV1(opt_string_slice(opts, "scenes", &["porn", "terrorism"])),
            "aliyun_v1",
            ep_or(format!("https://green.{reg}.aliyuncs.com/green/image/scan")),
            "access_key_id,access_key_secret",
        ),
        "aliyun_v2" => (
            AliyunV2,
            "aliyun_v2",
            ep_or(format!("https://green-cip.{reg}.aliyuncs.com/")),
            "access_key_id,access_key_secret",
        ),
        other => return Err(unknown_provider("scan", other)),
    };
    cfg.req(prov, req)?;
    let ex: Vec<&str> = extra.into_iter().collect();
    Ok(Box::new(ScanDriver {
        kind,
        api: ApiClient::new(30, prov, ep, &ex)?,
        cfg,
    }))
}

fn parse_verdict(prov: &str, raw: &str) -> Result<Verdict> {
    normalize_verdict(raw).ok_or_else(|| perr(prov, format!("unrecognized verdict {raw:?}")))
}
fn scan_res(verdict: Verdict, reason: String, confidence: f32, val: Value) -> ScanResult {
    ScanResult {
        verdict,
        reason,
        confidence,
        raw: Some(into_obj(val)),
    }
}
fn check_code(prov: &str, p: &Value, ck: &str, ok: &[i64], mk: &str) -> Result<()> {
    let code = p.i64(ck);
    ensure!(
        ok.contains(&code),
        perr(prov, format!("API error {code}: {}", p.s(mk)))
    );
    Ok(())
}
fn pick_img<'a>(prov: &str, url: &'a str, bytes: &[u8], pref_b: bool) -> Result<Option<&'a str>> {
    let (u, has_b) = (url.trim(), !bytes.is_empty());
    if (pref_b && has_b) || (u.is_empty() && has_b) {
        Ok(None)
    } else if !u.is_empty() {
        Ok(Some(u))
    } else {
        Err(perr(prov, "image url or bytes required"))
    }
}

#[derive(Serialize)]
struct SteamDataReq<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    image_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_base64: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mime_type: Option<&'static str>,
}
#[derive(Serialize)]
struct TencentReq<'a> {
    #[serde(rename = "DataId")]
    data_id: &'a str,
    #[serde(rename = "BizType", skip_serializing_if = "Option::is_none")]
    biz_type: Option<&'a str>,
    #[serde(rename = "FileUrl", skip_serializing_if = "Option::is_none")]
    file_url: Option<&'a str>,
    #[serde(rename = "FileContent", skip_serializing_if = "Option::is_none")]
    file_content: Option<&'a str>,
}
#[derive(Serialize)]
struct AliyunV1Task<'a> {
    #[serde(rename = "dataId")]
    data_id: &'a str,
    url: &'a str,
}
#[derive(Serialize)]
struct AliyunV1Req<'a> {
    scenes: &'a [String],
    tasks: [AliyunV1Task<'a>; 1],
}
#[derive(Serialize)]
struct AliyunV2Params<'a> {
    #[serde(rename = "dataId")]
    data_id: &'a str,
    #[serde(rename = "imageUrl", skip_serializing_if = "Option::is_none")]
    image_url: Option<&'a str>,
    #[serde(rename = "imageBase64", skip_serializing_if = "Option::is_none")]
    image_base64: Option<&'a str>,
}

#[async_trait]
impl Scanner for ScanDriver {
    fn provider(&self) -> &'static str {
        self.api.tag
    }

    async fn scan(&self, img_url: &str, img_bytes: &[u8]) -> Result<ScanResult> {
        let now = Utc::now();
        let nanos = now.timestamp_nanos_opt().unwrap_or_default();
        let sep = if self.api.ep.contains('?') { "&" } else { "?" };
        let (c, api) = (&self.cfg, &self.api);
        match &self.kind {
            ScanKind::OpenAi => {
                let url_opt = pick_img("openai_vision", img_url, img_bytes, true)?;
                let uri = url_opt.is_none().then(|| data_uri(img_bytes, ""));
                let img = uri.as_deref().or(url_opt).unwrap_or("");
                let body = openai_vision_payload(
                    c.d("model", "gpt-4o-mini"),
                    c.d("prompt", OPENAI_PROMPT),
                    img,
                    200,
                    Some(0),
                );
                let auth = bearer(c.g("api_key"));
                let v: OpenAiChatResp = api
                    .post_json(&api.ep, &body, &kv! { "Authorization" => auth.as_str() }, 0)
                    .await?;
                let first = v.choices.first().ok_or_else(|| api.err("empty choices"))?;
                let content = strip_markdown_fence(first.message.content.as_deref().unwrap_or(""));
                let vp: Value = from_json("openai_vision: verdict JSON", content.as_bytes())?;
                let raw = Some(Map::from_iter([("content".into(), Value::String(content))]));
                Ok(ScanResult {
                    verdict: parse_verdict("openai_vision", vp.s("verdict"))?,
                    reason: vp.trim("reason").into(),
                    confidence: vp.f32("confidence"),
                    raw,
                })
            }
            ScanKind::NsfwJs(suspect, block) => {
                ensure!(!img_bytes.is_empty(), api.err("image bytes required"));
                let form = Form::new().part(
                    "image",
                    Part::bytes(img_bytes.to_vec()).file_name("image.bin"),
                );
                let mut scores = BTreeMap::new();
                match api.json::<Value>(&api.post_mp(&api.ep, form, &[], 2 << 20).await?)? {
                    Value::Array(arr) if !arr.is_empty() => {
                        for it in arr {
                            scores.insert(
                                it.trim("className").to_ascii_lowercase(),
                                it.get("probability").and_then(Value::as_f64).unwrap_or(0.0),
                            );
                        }
                    }
                    Value::Object(obj) => {
                        for (k, v) in obj {
                            if let Some(f) = v.as_f64() {
                                scores.insert(k.trim().to_ascii_lowercase(), f);
                            }
                        }
                    }
                    _ => return Err(dec_err("nsfwjs", "expected JSON array or object")),
                }
                let g = |k| scores.get(k).copied().unwrap_or(0.0);
                let (nsfw, sexy) = (g("porn") + g("hentai"), g("sexy"));
                let (risk, lbl) = if sexy > nsfw {
                    (sexy, "sexy")
                } else {
                    (nsfw, "porn/hentai")
                };
                let (verdict, reason) = if nsfw >= *block {
                    (Verdict::Blocked, format!("nsfwjs:{lbl}({risk:.2})"))
                } else if risk >= *suspect {
                    (Verdict::Suspect, format!("nsfwjs:{lbl}({risk:.2})"))
                } else {
                    (Verdict::Pass, String::new())
                };
                Ok(ScanResult {
                    verdict,
                    reason,
                    confidence: risk as f32,
                    raw: Some(Map::from_iter([("scores".into(), json!(scores))])),
                })
            }
            ScanKind::ModerateContent => {
                let u = img_url.trim();
                ensure!(
                    !u.is_empty(),
                    api.err("publicly accessible imgURL is required")
                );
                let q = qs(&kv! { "key" => c.g("api_key"), "url" => u });
                let p: Value = api.json(&api.get(&format!("{}{sep}{q}", api.ep), &[]).await?)?;
                check_code("moderate_content", &p, "error_code", &[0], "error")?;
                let pred = p.get("predictions").unwrap_or(&Value::Null);
                let pick = |a, b| pred.f32(a).max(pred.f32(b)) / 100.0;
                let (v, cf) = match p.i64("rating_index") {
                    3 => (Verdict::Blocked, pick("adult", "Adult")),
                    2 => (Verdict::Suspect, pick("teen", "Teen")),
                    _ => (Verdict::Pass, pick("everyone", "Everyone")),
                };
                Ok(scan_res(v, p.s("rating_label").into(), cf, p))
            }
            ScanKind::SteamData => {
                let trimmed_url = img_url.trim();
                let image_url = (!trimmed_url.is_empty()).then_some(trimmed_url);
                let b64 = (!img_bytes.is_empty()).then(|| B64_STD.encode(img_bytes));
                let mime_type = (!img_bytes.is_empty())
                    .then(|| detect_image_mime_ext(img_bytes).map(|(m, _)| m))
                    .flatten();
                ensure!(
                    image_url.is_some() || b64.is_some(),
                    api.err("image bytes or url required")
                );
                let req = SteamDataReq {
                    image_url,
                    image_base64: b64.as_deref(),
                    mime_type,
                };
                let auth = bearer(c.g("api_key"));
                let p: Value = api
                    .post_json(&api.ep, &req, &kv! { "Authorization" => auth.as_str() }, 0)
                    .await?;
                let v = parse_verdict(
                    "steamdata",
                    p.any(&[
                        "verdict",
                        "Verdict",
                        "suggestion",
                        "Suggestion",
                        "status",
                        "Status",
                    ]),
                )?;
                let cf = ["confidence", "Confidence", "score", "Score"]
                    .into_iter()
                    .map(|k| p.f32(k))
                    .find(|&x| x != 0.0)
                    .unwrap_or(0.0);
                Ok(scan_res(
                    v,
                    p.any(&["reason", "Reason", "label", "Label"]).into(),
                    cf,
                    p,
                ))
            }
            ScanKind::Baidu(cache) => {
                let url_opt = pick_img("baidu", img_url, img_bytes, true)?;
                let tok = cache
                    .get_or_refresh(|| async {
                        let q = qs(
                            &kv! { "grant_type" => "client_credentials", "client_id" => c.g("api_key"), "client_secret" => c.g("secret_key") },
                        );
                        let tu = format!(
                            "{}?{q}",
                            c.d("token_endpoint", "https://aip.baidubce.com/oauth/2.0/token")
                        );
                        let tr: Value = api.json(&api.post(&tu, Vec::new(), &[], 0).await?)?;
                        let t = tr.s("access_token").to_string();
                        ensure!(
                            !t.is_empty(),
                            perr(
                                "baidu: oauth",
                                format!("error {}: {}", tr.s("error"), tr.s("error_description"))
                            )
                        );
                        let ttl =
                            Duration::from_secs((tr.i64("expires_in") - 60).max(300) as u64);
                        Ok((t, ttl))
                    })
                    .await?;
                let b64 = url_opt.is_none().then(|| B64_STD.encode(img_bytes));
                let form = if let Some(ref b) = b64 {
                    [("image", b.as_str())]
                } else {
                    [("imgUrl", url_opt.unwrap_or(""))]
                };
                let p: Value = api.json(
                    &api.post_form(
                        &format!("{}{sep}access_token={}", api.ep, query_escape(&tok)),
                        &form,
                        &[],
                    )
                    .await?,
                )?;
                check_code("baidu", &p, "error_code", &[0], "error_msg")?;
                let concl = p.s("conclusion");
                let verdict = match p.i64("conclusionType") {
                    1 => Verdict::Pass,
                    2 => Verdict::Blocked,
                    3 => Verdict::Suspect,
                    n => return Err(api.err(format!("audit failed ({n} {concl})"))),
                };
                let (mut reason, mut conf) = (concl.to_string(), 0.0f32);
                for d in p.arr("data") {
                    let prob = d.f32("probability");
                    if prob > conf {
                        (conf, reason) = (prob, first_non_empty(&[d.s("msg"), &reason]).into());
                    }
                }
                Ok(scan_res(verdict, reason, conf, p))
            }
            ScanKind::Tencent => {
                let url_opt = pick_img("tencent_ims", img_url, img_bytes, true)?;
                let b64 = url_opt.is_none().then(|| B64_STD.encode(img_bytes));
                let data_id = format!("omi-{nanos}");
                let biz = c.g("biz_type");
                let req = TencentReq {
                    data_id: &data_id,
                    biz_type: (!biz.is_empty()).then_some(biz),
                    file_url: url_opt,
                    file_content: b64.as_deref(),
                };
                let spec = (
                    "ims",
                    "ImageModeration",
                    "2020-12-29",
                    "application/json",
                    false,
                );
                let out = api.post_tc3(&api.ep, &req, c, spec).await?;
                let r = out.get("Response").unwrap_or(&Value::Null);
                Ok(scan_res(
                    parse_verdict("tencent_ims", r.s("Suggestion"))?,
                    r.s("Label").into(),
                    r.i64("Score") as f32 / 100.0,
                    out,
                ))
            }
            ScanKind::AliyunV1(scenes) => {
                let url_opt = pick_img("aliyun_v1", img_url, img_bytes, false)?;
                let uri = url_opt.is_none().then(|| data_uri(img_bytes, ""));
                let img = uri.as_deref().or(url_opt).unwrap_or("");
                let data_id = format!("omi-{nanos}");
                let req = AliyunV1Req {
                    scenes,
                    tasks: [AliyunV1Task {
                        data_id: &data_id,
                        url: img,
                    }],
                };
                let body = api.to_vec(&req)?;
                let (ak, sk, ns) = (
                    c.g("access_key_id"),
                    c.g("access_key_secret"),
                    nanos.to_string(),
                );
                let hdrs = sign_aliyun_roa_v1_headers_at(&api.ep, &body, ak, sk, now, &ns)?;
                let p: Value = api.json(&api.post_map(&api.ep, body, &hdrs, 0).await?)?;
                check_code("aliyun_v1", &p, "code", &[200], "msg")?;
                let (mut verdict, mut reason, mut conf) = (Verdict::Pass, String::new(), 0.0f32);
                for r in p.arr("data").iter().flat_map(|item| item.arr("results")) {
                    let lbl = format!(
                        "{}:{}",
                        r.any(&["scene", "Scene"]),
                        r.any(&["label", "Label"])
                    );
                    let rate = r.f32("rate").max(r.f32("Rate")) / 100.0;
                    match normalize_verdict(r.any(&["suggestion", "Suggestion"])) {
                        Some(Verdict::Blocked) => {
                            (verdict, reason, conf) = (Verdict::Blocked, lbl, rate);
                            break;
                        }
                        Some(Verdict::Suspect) if verdict != Verdict::Blocked => {
                            (verdict, reason, conf) = (Verdict::Suspect, lbl, rate)
                        }
                        _ => {}
                    }
                }
                Ok(scan_res(verdict, reason, conf, p))
            }
            ScanKind::AliyunV2 => {
                let url_opt = pick_img("aliyun_v2", img_url, img_bytes, false)?;
                let b64 = url_opt.is_none().then(|| B64_STD.encode(img_bytes));
                let data_id = format!("omi-{nanos}");
                let params = AliyunV2Params {
                    data_id: &data_id,
                    image_url: url_opt,
                    image_base64: b64.as_deref(),
                };
                let sp = serde_json::to_string(&params)
                    .map_err(|e| dec_err("aliyun_v2", e.to_string()))?;
                let body = qs(&kv! { "Service" => c.d("service", "baselineCheck"), "ServiceParameters" => sp.as_str() }).into_bytes();
                let (ak, sk, nonce) = (
                    c.g("access_key_id"),
                    c.g("access_key_secret"),
                    Uuid::new_v4().simple().to_string(),
                );
                let mut hdrs = sign_aliyun_acs3_headers_at(
                    "POST",
                    &api.ep,
                    &body,
                    ak,
                    sk,
                    "ImageModeration",
                    "2022-03-02",
                    now,
                    &nonce,
                )?;
                hdrs.insert(
                    "Content-Type".into(),
                    "application/x-www-form-urlencoded".into(),
                );
                let p: Value = api.json(&api.post_map(&api.ep, body, &hdrs, 0).await?)?;
                check_code("aliyun_v2", &p, "Code", &[200, 0], "Msg")?;
                let data = p.get("Data").unwrap_or(&Value::Null);
                let mut verdict = match data.trim("RiskLevel").to_ascii_lowercase().as_str() {
                    "high" => Verdict::Blocked,
                    "medium" | "low" => Verdict::Suspect,
                    _ => Verdict::Pass,
                };
                let (mut reason, mut conf) = (String::new(), 0.0f32);
                for r in data.arr("Result") {
                    let label = r.s("Label");
                    if label.eq_ignore_ascii_case("nonLabel") {
                        continue;
                    }
                    let cf = r.f32("Confidence");
                    if cf > conf {
                        (conf, reason) = (cf, label.into());
                    }
                    if verdict == Verdict::Pass && !label.is_empty() {
                        if cf >= 80.0 {
                            verdict = Verdict::Blocked;
                        } else if cf >= 50.0 {
                            verdict = Verdict::Suspect;
                        }
                    }
                }
                Ok(scan_res(verdict, reason, conf / 100.0, p))
            }
        }
    }
}
