use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::Utc;
use md5::{Digest as _, Md5};
use omi_net::sigv4::fmt_iso8601_utc;
use reqwest::Method;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::error::Result;
use crate::http::{ApiClient, qs};
use crate::util::*;

#[async_trait]
pub trait SmsSender: Send + Sync {
    fn provider(&self) -> &'static str;
    async fn send_code(&self, phone: &str, code: &str, event: &str) -> Result<()>;
}

enum SmsKind {
    Aliyun,
    Tencent,
    Volcengine,
    Qiniu(String),
    SmsBao,
    HttpTemplate(Method, BTreeMap<String, String>),
}
struct SmsDriver {
    kind: SmsKind,
    provider: &'static str,
    api: ApiClient,
    cfg: Cfg,
}

fn tpl(s: &str, p: &str, c: &str, ev: &str) -> String {
    s.replace("{{phone}}", p)
        .replace("{{code}}", c)
        .replace("{{event}}", ev)
}

pub fn build(provider: &str, opts: &DriverOptions) -> Result<Box<dyn SmsSender>> {
    use SmsKind::*;
    let mut cfg = Cfg::from_opts(opts);
    let (kind, prov, tag, def_ep, req) = match provider.trim().to_ascii_lowercase().as_str() {
        "aliyun_sms" | "aliyun" => (
            Aliyun,
            "aliyun_sms",
            "sms/aliyun",
            "https://dysmsapi.aliyuncs.com",
            "access_key_id,access_key_secret,sign_name,template_code",
        ),
        "tencent_sms" | "tencent" => (
            Tencent,
            "tencent_sms",
            "sms/tencent",
            "https://sms.tencentcloudapi.com",
            "secret_id,secret_key,sdk_app_id,sign_name,template_id",
        ),
        "qiniu_sms" | "qiniu" => {
            let raw_ep = cfg.ep("endpoint", "https://sms.qiniuapi.com");
            let parsed = Url::parse(&raw_ep).map_err(|e| inv_cfg(format!("sms/qiniu: {e}")))?;
            (
                Qiniu(url_host_header(&parsed)),
                "qiniu_sms",
                "sms/qiniu",
                "https://sms.qiniuapi.com",
                "access_key,secret_key,template_id",
            )
        }
        "volcengine_sms" | "volcengine" => (
            Volcengine,
            "volcengine_sms",
            "sms/volcengine",
            "https://sms.volcengineapi.com",
            "access_key,secret_key,sms_account,sign,template_id",
        ),
        "smsbao" => (
            SmsBao,
            "smsbao",
            "sms/smsbao",
            "https://api.smsbao.com/sms",
            "username,api_key,sign",
        ),
        "http_template" => {
            let m = cfg.d("method", "POST").to_ascii_uppercase();
            let method = match m.as_str() {
                "GET" => Method::GET,
                "POST" => Method::POST,
                _ => return Err(inv_cfg(format!("sms/http_template: method {m:?}"))),
            };
            let hdrs = opt_string_map(opts, "headers", false)
                .map_err(|e| inv_cfg(format!("sms/http_template: headers: {e}")))?;
            (
                HttpTemplate(method, hdrs),
                "http_template",
                "sms/http_template",
                "",
                "url_template",
            )
        }
        other => return Err(unknown_provider("sms", other)),
    };
    cfg.req(tag, req)?;
    if matches!(kind, SmsBao) && cfg.g("api_key").len() != 32 {
        cfg.set(
            "api_key",
            hex::encode(Md5::digest(cfg.g("api_key").as_bytes())),
        );
    }
    let ep = if matches!(kind, HttpTemplate(..)) {
        tpl(cfg.g("url_template"), "0", "0", "0")
    } else {
        cfg.ep("endpoint", def_ep)
    };
    Ok(Box::new(SmsDriver {
        kind,
        provider: prov,
        api: ApiClient::new(15, tag, ep, &[])?,
        cfg,
    }))
}

#[async_trait]
impl SmsSender for SmsDriver {
    fn provider(&self) -> &'static str {
        self.provider
    }
    async fn send_code(&self, phone: &str, code: &str, event: &str) -> Result<()> {
        let (ph, c, api) = (phone.trim(), &self.cfg, &self.api);
        match &self.kind {
            SmsKind::Aliyun => {
                let iso = fmt_iso8601_utc(Utc::now());
                let ts = std::str::from_utf8(&iso).unwrap_or("");
                let p = hmap! {
                    "AccessKeyId" => c.g("access_key_id"), "Action" => "SendSms", "Format" => "JSON", "PhoneNumbers" => ph,
                    "RegionId" => "cn-hangzhou", "SignName" => c.g("sign_name"), "SignatureMethod" => "HMAC-SHA1",
                    "SignatureNonce" => Uuid::new_v4().simple(), "SignatureVersion" => "1.0", "TemplateCode" => c.g("template_code"),
                    "TemplateParam" => json!({"code": code}), "Timestamp" => ts, "Version" => "2017-05-25",
                };
                let body = sign_aliyun_rpc(&p, c.g("access_key_secret")).into_bytes();
                let h = kv! { "Content-Type" => "application/x-www-form-urlencoded" };
                let raw = api.post(&format!("{}/", api.ep), body, &h, 0).await?;
                if let Ok(v) = serde_json::from_slice::<Value>(&raw)
                    && let Some(cd) = v.str_opt("Code").filter(|x| !x.is_empty() && *x != "OK")
                {
                    return Err(api.err(format!("{cd}: {}", v.s("Message"))));
                }
            }
            SmsKind::Tencent => {
                let val = json!({"PhoneNumberSet": [ph], "SmsSdkAppId": c.g("sdk_app_id"), "SignName": c.g("sign_name"), "TemplateId": c.g("template_id"), "TemplateParamSet": [code]});
                let spec = (
                    "sms",
                    "SendSms",
                    "2021-01-11",
                    "application/json; charset=utf-8",
                    true,
                );
                api.post_tc3(&format!("{}/", api.ep), &val, c, spec).await?;
            }
            SmsKind::Volcengine => {
                let val = json!({"SmsAccount": c.g("sms_account"), "Sign": c.g("sign"), "TemplateID": c.g("template_id"), "TemplateParam": json!({"code": code}).to_string(), "PhoneNumbers": ph});
                let u = format!("{}/?Action=SendSms&Version=2020-01-01", api.ep);
                api.post_v4(
                    &u,
                    &val,
                    c,
                    ("volcSMS", "cn-north-1", SigV4Opts::VOLCENGINE, 0),
                )
                .await?;
            }
            SmsKind::Qiniu(host) => {
                let u = format!("{}/v1/message/single", api.ep);
                let body = api.to_vec(&json!({"template_id": c.g("template_id"), "mobile": ph, "parameters": {"code": code}}))?;
                let sig = hmac_sha1_b64_parts(
                    c.g("secret_key").as_bytes(),
                    &[
                        b"POST /v1/message/single\nHost: ",
                        host.as_bytes(),
                        b"\nContent-Type: application/json\n\n",
                        &body,
                    ],
                    true,
                );
                let auth = format!("Qiniu {}:{sig}", c.g("access_key"));
                let h =
                    kv! { "Content-Type" => "application/json", "Authorization" => auth.as_str() };
                api.post(&u, body, &h, 0).await?;
            }
            SmsKind::SmsBao => {
                let msg = format!(
                    "{}Your verification code is {code} (valid for 10 minutes).",
                    c.g("sign")
                );
                let q = qs(
                    &kv! { "u" => c.g("username"), "p" => c.g("api_key"), "m" => ph, "c" => msg.as_str() },
                );
                let raw = api.get(&format!("{}?{q}", api.ep), &[]).await?;
                let res = String::from_utf8_lossy(&raw).trim().to_string();
                ensure!(
                    res == "0",
                    api.err(format!("gateway rejected (code={res:?})"))
                );
            }
            SmsKind::HttpTemplate(m, hdrs) => {
                let (cd, ev, bt) = (code.trim(), event.trim(), c.g("body_template"));
                let u = tpl(
                    c.g("url_template"),
                    &query_escape(ph),
                    &query_escape(cd),
                    &query_escape(ev),
                );
                let body = (*m == Method::POST && !bt.is_empty())
                    .then(|| tpl(bt, ph, cd, ev).into_bytes());
                api.http
                    .do_req(m.clone(), &u, body, hdrs, 4096, api.tag)
                    .await?;
            }
        }
        Ok(())
    }
}
