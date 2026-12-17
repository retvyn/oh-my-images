use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{DriverError, Result};
use crate::http::{ApiClient, SafeHttpClient, bearer};
use crate::util::*;

const TAGS_PROMPT: &str = "Analyze this image and return 3 to 8 concise descriptive tags as a JSON array of strings (e.g. [\"sunset\",\"ocean\"]).";
const DESC_PROMPT: &str =
    "Write a concise, accurate one-sentence alt-text description of this image.";
const ENHANCE_PROMPT: &str = "Enhance lighting, color balance, clarity, and fine details while strictly preserving the exact subject, framing, and original aspect ratio.";

pub_dto! { #[derive(Debug, Clone, Serialize, Deserialize)] EnhanceResult => #[serde(skip)] image_bytes: Vec<u8>, mime: String, ext: String, @o raw: Option<Map<String, Value>> }
pub_dto! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] DriverSummary =>
    id: String, name: String, provider: String, provider_group: String, capabilities: Vec<String>, vision_model: String, @s enhance_model: String, is_default: bool
}

#[async_trait]
pub trait AiProvider: Send + Sync {
    fn provider(&self) -> &'static str;
    async fn generate_tags(&self, img_bytes: &[u8], mime: &str) -> Result<Vec<String>>;
    async fn generate_description(&self, img_bytes: &[u8], mime: &str) -> Result<String>;
    async fn enhance_image(
        &self,
        img_bytes: &[u8],
        mime: &str,
        prompt: &str,
    ) -> Result<EnhanceResult>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AiKind {
    OpenAi,
    Volcengine,
    Gemini,
}

struct AiDriver {
    kind: AiKind,
    api: ApiClient,
    cfg: Cfg,
    prompts: BTreeMap<String, String>,
    vision: String,
    enhance: String,
}

pub fn build(provider: &str, opts: &DriverOptions) -> Result<Box<dyn AiProvider>> {
    let cfg = Cfg::from_opts(opts);
    let mut vision = cfg.g("vision_model").to_owned();
    let mut enhance = cfg.g("enhance_model").to_owned();
    let key_ok = !cfg.g("api_key").is_empty();
    let (kind, prov, base) = match provider.trim().to_ascii_lowercase().as_str() {
        "openai_compat" | "openai" => {
            let u = cfg.d("api_url", "https://api.openai.com/v1");
            bail_cfg!(
                !u.is_empty() && key_ok && (!vision.is_empty() || !enhance.is_empty()),
                "ai: openai_compat requires api_url, api_key, and a model"
            );
            (
                AiKind::OpenAi,
                "openai_compat",
                normalize_openai_base_url(u),
            )
        }
        "volcengine" | "ark" => {
            let u = cfg.ep("api_url", "https://ark.cn-beijing.volces.com/api/v3");
            let ak = !cfg.g("access_key").is_empty() && !cfg.g("secret_key").is_empty();
            bail_cfg!(
                !u.is_empty() && (key_ok || ak) && (!vision.is_empty() || !enhance.is_empty()),
                "ai: volcengine requires api_url, credentials, and a model"
            );
            (AiKind::Volcengine, "volcengine", u)
        }
        "gemini" | "nano_banana" => {
            let u = normalize_gemini_base_url(cfg.d(
                "api_url",
                "https://generativelanguage.googleapis.com/v1beta",
            ))?;
            vision = opt_string_allow_empty(opts, "vision_model", "gemini-2.5-flash");
            enhance = opt_string_allow_empty(opts, "enhance_model", "gemini-2.5-flash-image");
            bail_cfg!(
                key_ok && (!vision.is_empty() || !enhance.is_empty()),
                "ai: gemini requires api_key and a model"
            );
            (AiKind::Gemini, "gemini", u)
        }
        other => return Err(unknown_provider("ai", other)),
    };
    let prompts = opt_string_map(opts, "prompt_templates", true).unwrap_or_default();
    let api = ApiClient::new(90, prov, base, &[])?;
    Ok(Box::new(AiDriver {
        kind,
        api,
        cfg,
        prompts,
        vision,
        enhance,
    }))
}

pub fn summarize_options(
    id: &str,
    name: &str,
    provider: &str,
    is_default: bool,
    opts: &DriverOptions,
) -> DriverSummary {
    let mut pg = opt_string(opts, "provider_group", "global");
    if provider.eq_ignore_ascii_case("volcengine") && pg == "global" {
        pg = "china".into();
    }
    let vm = opt_string(opts, "vision_model", "");
    let em = opt_string(opts, "enhance_model", "");
    let mut capabilities = Vec::with_capacity(3);
    if !vm.is_empty() {
        capabilities.extend(["tags".into(), "description".into()]);
    }
    if !em.is_empty() {
        capabilities.push("enhance".into());
    }
    DriverSummary {
        id: id.into(),
        name: name.into(),
        provider: provider.into(),
        provider_group: pg,
        capabilities,
        vision_model: vm,
        enhance_model: em,
        is_default,
    }
}

pub use crate::util::normalize_openai_base_url;

pub fn normalize_gemini_base_url(raw: &str) -> Result<String> {
    let u = raw.trim().trim_end_matches('/');
    if u.is_empty() {
        return Ok("https://generativelanguage.googleapis.com/v1beta".into());
    }
    let p = validate_http_url(u).ok_or_else(|| inv_cfg("gemini api_url must be http(s)"))?;
    Ok(if p.path().is_empty() || p.path() == "/" {
        format!("{u}/v1beta")
    } else {
        u.into()
    })
}

pub fn parse_tags_from_text(raw: &str) -> Vec<String> {
    let text = strip_markdown_fence(raw);
    let cands: Vec<String> = if let Ok(a) = serde_json::from_str::<Vec<String>>(&text)
        && !a.is_empty()
    {
        a
    } else if let Ok(v) = serde_json::from_str::<Value>(&text)
        && !v.arr("tags").is_empty()
    {
        v.arr("tags")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    } else {
        text.split(['，', '、', '\n', ';', ','])
            .map(str::to_string)
            .collect()
    };
    let (mut seen, mut out) = (HashSet::new(), Vec::with_capacity(cands.len().min(12)));
    for c in cands {
        let tag = c
            .trim_matches(['"', '\'', '#', '-', '.', ' ', '\t', '\r', '\n'])
            .trim();
        if !tag.is_empty() && tag.len() <= 64 && seen.insert(tag.to_ascii_lowercase()) {
            out.push(tag.into());
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

pub async fn fetch_image_bytes(base_url: &str, img_url: &str) -> Result<Vec<u8>> {
    const MAX_ENHANCE_BYTES: usize = 32 << 20;
    let p = validate_http_url(img_url)
        .ok_or_else(|| perr("fetch enhanced image", format!("invalid URL {img_url:?}")))?;
    let c = SafeHttpClient::for_endpoint(Duration::from_secs(60), base_url)?;
    let bytes = c
        .get_strict(p.as_str(), MAX_ENHANCE_BYTES, "fetch enhanced image")
        .await?;
    ensure!(
        bytes.len() <= MAX_ENHANCE_BYTES,
        perr(
            "fetch enhanced image",
            "enhanced image exceeds 32 MiB limit"
        )
    );
    Ok(bytes)
}

fn mime_of<'a>(img: &[u8], mime: &'a str) -> &'a str {
    if mime.is_empty() {
        detect_image_mime_ext(img).map_or("application/octet-stream", |(m, _)| m)
    } else {
        mime
    }
}

#[derive(Serialize)]
struct GeminiInlineData<'a> {
    #[serde(rename = "mimeType")]
    mime_type: &'a str,
    data: &'a str,
}
#[derive(Serialize)]
#[serde(untagged)]
enum GeminiReqPart<'a> {
    Text {
        text: &'a str,
    },
    InlineData {
        #[serde(rename = "inlineData")]
        inline_data: GeminiInlineData<'a>,
    },
}
#[derive(Serialize)]
struct GeminiReqContent<'a> {
    parts: [GeminiReqPart<'a>; 2],
}
#[derive(Serialize)]
struct GeminiImageConfig<'a> {
    #[serde(rename = "aspectRatio")]
    aspect_ratio: &'a str,
}
#[derive(Serialize)]
struct GeminiGenConfig<'a> {
    #[serde(rename = "responseModalities")]
    response_modalities: [&'static str; 2],
    #[serde(rename = "imageConfig", skip_serializing_if = "Option::is_none")]
    image_config: Option<GeminiImageConfig<'a>>,
}
#[derive(Serialize)]
struct GeminiReq<'a> {
    contents: [GeminiReqContent<'a>; 1],
    #[serde(rename = "generationConfig", skip_serializing_if = "Option::is_none")]
    generation_config: Option<GeminiGenConfig<'a>>,
}

#[derive(Deserialize)]
struct BorrowedStr<'a>(#[serde(borrow)] Cow<'a, str>);

#[derive(Deserialize)]
struct GeminiResp<'a> {
    #[serde(default, borrow)]
    candidates: Vec<GeminiCandidate<'a>>,
}
#[derive(Deserialize)]
struct GeminiCandidate<'a> {
    #[serde(default, borrow)]
    content: Option<GeminiRespContent<'a>>,
}
#[derive(Deserialize)]
struct GeminiRespContent<'a> {
    #[serde(default, borrow)]
    parts: Vec<GeminiRespPart<'a>>,
}
#[derive(Deserialize)]
struct GeminiRespPart<'a> {
    #[serde(default)]
    thought: Option<bool>,
    #[serde(default, borrow)]
    text: Option<BorrowedStr<'a>>,
    #[serde(default, rename = "inlineData", alias = "inline_data", borrow)]
    inline_data: Option<GeminiRespInline<'a>>,
}
#[derive(Deserialize)]
struct GeminiRespInline<'a> {
    #[serde(default, borrow)]
    data: Option<BorrowedStr<'a>>,
}

#[derive(Serialize)]
struct VolcGenReq<'a> {
    model: &'a str,
    prompt: &'a str,
    image: &'a str,
    response_format: &'static str,
    watermark: bool,
}
#[derive(Deserialize)]
struct ImageGenResp<'a> {
    #[serde(default, borrow)]
    data: Vec<ImageGenItem<'a>>,
}
#[derive(Deserialize)]
struct ImageGenItem<'a> {
    #[serde(default, borrow)]
    b64_json: Option<BorrowedStr<'a>>,
    #[serde(default, borrow)]
    url: Option<BorrowedStr<'a>>,
}

impl AiDriver {
    fn cap(&self, f: &str, v: &str) -> Result<()> {
        ensure!(
            !v.is_empty(),
            DriverError::CapabilityDisabled(format!("{} {f} not configured", self.api.tag))
        );
        Ok(())
    }
    fn prompt(&self, ov: &str, k: &str, fb: &str) -> String {
        first_non_empty(&[ov, self.prompts.get(k).map_or("", String::as_str), fb]).into()
    }
    async fn post_compat<T: Serialize + ?Sized>(
        &self,
        path: &str,
        val: &T,
        cap: usize,
    ) -> Result<Vec<u8>> {
        let u = format!("{}{path}", self.api.ep);
        if !self.cfg.g("api_key").is_empty() {
            let auth = bearer(self.cfg.g("api_key"));
            let h = kv! { "Authorization" => auth.as_str() };
            self.api.post_json_raw(&u, val, &h, cap).await
        } else {
            self.api
                .post_v4(
                    &u,
                    val,
                    &self.cfg,
                    ("ark", "cn-beijing", SigV4Opts::VOLCENGINE, cap),
                )
                .await
        }
    }
    async fn gemini_call(
        &self,
        model: &str,
        img: &[u8],
        mime: &str,
        prompt: &str,
        gen_cfg: Option<GeminiGenConfig<'_>>,
        cap: usize,
    ) -> Result<Vec<u8>> {
        let b64 = B64_STD.encode(img);
        let req = GeminiReq {
            contents: [GeminiReqContent {
                parts: [
                    GeminiReqPart::Text { text: prompt },
                    GeminiReqPart::InlineData {
                        inline_data: GeminiInlineData {
                            mime_type: mime_of(img, mime),
                            data: &b64,
                        },
                    },
                ],
            }],
            generation_config: gen_cfg,
        };
        let u = format!(
            "{}/models/{}:generateContent",
            self.api.ep,
            aliyun_percent_encode(model)
        );
        let h = kv! { "x-goog-api-key" => self.cfg.g("api_key") };
        self.api.post_json_raw(&u, &req, &h, cap).await
    }
    fn gemini_parts<'a>(&self, raw: &'a [u8]) -> Result<Vec<GeminiRespPart<'a>>> {
        let resp: GeminiResp<'a> =
            serde_json::from_slice(raw).map_err(|e| dec_err(self.api.tag, e.to_string()))?;
        Ok(resp
            .candidates
            .into_iter()
            .next()
            .ok_or_else(|| self.api.err("empty candidates"))?
            .content
            .map_or_else(Vec::new, |c| c.parts))
    }
    async fn vision(&self, img: &[u8], mime: &str, prompt: &str) -> Result<String> {
        self.cap("vision_model", &self.vision)?;
        if self.kind == AiKind::Gemini {
            let raw = self
                .gemini_call(&self.vision, img, mime, prompt, None, 4 << 20)
                .await?;
            let parts = self.gemini_parts(&raw)?;
            let ls: Vec<&str> = parts
                .iter()
                .filter(|p| !p.thought.unwrap_or(false))
                .filter_map(|p| p.text.as_ref().map(|t| t.0.trim()))
                .filter(|t| !t.is_empty())
                .collect();
            return Ok(ls.join("\n"));
        }
        let uri = data_uri(img, mime_of(img, mime));
        let payload = openai_vision_payload(&self.vision, prompt, &uri, 300, None);
        let raw = self
            .post_compat("/chat/completions", &payload, 4 << 20)
            .await?;
        let resp: OpenAiChatResp = from_json(&format!("{}: chat", self.api.tag), &raw)?;
        Ok(resp
            .choices
            .first()
            .ok_or_else(|| self.api.err("empty choices"))?
            .message
            .content
            .as_deref()
            .map_or("", str::trim)
            .into())
    }
    fn finish(&self, bytes: Vec<u8>) -> Result<EnhanceResult> {
        let (mime, ext) = detect_image_mime_ext(&bytes)
            .ok_or_else(|| self.api.err("enhanced payload is not a recognized image"))?;
        let raw = Map::from_iter([
            ("provider".into(), json!(self.api.tag)),
            ("model".into(), json!(self.enhance)),
        ]);
        Ok(EnhanceResult {
            image_bytes: bytes,
            mime: mime.into(),
            ext: ext.into(),
            raw: Some(raw),
        })
    }
}

#[async_trait]
impl AiProvider for AiDriver {
    fn provider(&self) -> &'static str {
        self.api.tag
    }
    async fn generate_tags(&self, img: &[u8], mime: &str) -> Result<Vec<String>> {
        let txt = self
            .vision(img, mime, &self.prompt("", "tags", TAGS_PROMPT))
            .await?;
        let tags = parse_tags_from_text(&txt);
        ensure!(!tags.is_empty(), self.api.err("no parseable tags"));
        Ok(tags)
    }
    async fn generate_description(&self, img: &[u8], mime: &str) -> Result<String> {
        let txt = self
            .vision(img, mime, &self.prompt("", "description", DESC_PROMPT))
            .await?;
        self.api.need(&txt, "empty description")
    }
    async fn enhance_image(&self, img: &[u8], mime: &str, prompt: &str) -> Result<EnhanceResult> {
        self.cap("enhance_model", &self.enhance)?;
        let rp = self.prompt(prompt, "enhance", ENHANCE_PROMPT);
        let rm = mime_of(img, mime);
        let pn = self.api.tag;
        if self.kind == AiKind::Gemini {
            let ar = self.cfg.g("aspect_ratio");
            let gen_cfg = GeminiGenConfig {
                response_modalities: ["IMAGE", "TEXT"],
                image_config: (!ar.is_empty()).then_some(GeminiImageConfig { aspect_ratio: ar }),
            };
            let raw = self
                .gemini_call(&self.enhance, img, mime, &rp, Some(gen_cfg), 32 << 20)
                .await?;
            let parts = self.gemini_parts(&raw)?;
            let enc = parts
                .iter()
                .filter_map(|p| p.inline_data.as_ref())
                .find_map(|i| {
                    let d = i.data.as_ref()?.0.trim();
                    (!d.is_empty()).then_some(d)
                })
                .ok_or_else(|| self.api.err("no inline image data"))?;
            let dec = B64_STD
                .decode(enc.as_bytes())
                .map_err(|e| dec_err("gemini: inlineData", e.to_string()))?;
            return self.finish(dec);
        }
        let raw = if self.kind == AiKind::Volcengine {
            let uri = data_uri(img, rm);
            let req = VolcGenReq {
                model: &self.enhance,
                prompt: &rp,
                image: &uri,
                response_format: "b64_json",
                watermark: false,
            };
            self.post_compat("/images/generations", &req, 32 << 20)
                .await?
        } else {
            let ext = match rm {
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                _ => "png",
            };
            let part = Part::bytes(img.to_vec())
                .file_name(format!("source.{ext}"))
                .mime_str(rm)
                .map_err(|e| inv_cfg(e.to_string()))?;
            let form = Form::new()
                .part("image", part)
                .text("model", self.enhance.clone())
                .text("prompt", rp)
                .text("response_format", "b64_json");
            let auth = bearer(self.cfg.g("api_key"));
            let u = format!("{}/images/edits", self.api.ep);
            self.api
                .post_mp(
                    &u,
                    form,
                    &kv! { "Authorization" => auth.as_str() },
                    32 << 20,
                )
                .await?
        };
        enum ImagePayload {
            Bytes(Vec<u8>),
            Url(String),
        }
        let payload = {
            let resp: ImageGenResp<'_> = serde_json::from_slice(&raw)
                .map_err(|e| dec_err(format!("{pn}: enhance"), e.to_string()))?;
            let first = resp
                .data
                .first()
                .ok_or_else(|| self.api.err("no image data"))?;
            let b64 = first.b64_json.as_ref().map_or("", |s| s.0.trim());
            let url = first.url.as_ref().map_or("", |s| s.0.trim());
            if !b64.is_empty() {
                ImagePayload::Bytes(
                    B64_STD
                        .decode(b64.as_bytes())
                        .map_err(|e| dec_err(format!("{pn}: b64_json"), e.to_string()))?,
                )
            } else if !url.is_empty() {
                ImagePayload::Url(url.to_owned())
            } else {
                return Err(self.api.err("enhance item missing b64_json and url"));
            }
        };
        drop(raw);
        let bytes = match payload {
            ImagePayload::Bytes(b) => b,
            ImagePayload::Url(u) => fetch_image_bytes(&self.api.ep, &u).await?,
        };
        self.finish(bytes)
    }
}
