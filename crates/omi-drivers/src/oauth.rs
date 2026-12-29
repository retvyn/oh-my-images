use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL_NOPAD;
use rand::TryRng;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::error::{DriverError, Result};
use crate::http::{ApiClient, SafeClientConfig, SafeHttpClient, bearer, qs};
use crate::util::*;

type UnwrapFn = fn(&[u8]) -> &[u8];

pub_dto! {
    #[derive(Debug, Clone, Default, Serialize, Deserialize)] TokenResult =>
    access_token: String, @s token_type: String, @s refresh_token: String, @s id_token: String, @o extra: Option<Map<String, Value>>
}
pub_dto! {
    #[derive(Debug, Clone, Default, Serialize, Deserialize)] UserProfile =>
    provider_uid: String, username: String, email: String, nickname: String, avatar_url: String, @o raw: Option<Map<String, Value>>
}
pub_dto! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] OidcDiscovery =>
    issuer: String, auth_url: String, token_url: String, userinfo_url: String, scopes: Vec<String>, pkce: bool
}

/// Resolves all configured Rainbow login types (`login_types` multi-channel tags, falling back to `login_type`).
pub fn rainbow_configured_types(opts: &DriverOptions) -> Vec<String> {
    let mut out = Vec::new();
    for raw in opt_string_slice(opts, "login_types", &[]) {
        let t = raw.trim().to_ascii_lowercase();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    if out.is_empty() {
        out.push(opt_string(opts, "login_type", "qq").to_ascii_lowercase());
    }
    out
}

#[async_trait]
pub trait OAuthProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn supports_pkce(&self) -> bool;
    async fn auth_url(&self, state: &str, cc: &str, redirect_uri: &str) -> Result<String>;
    async fn exchange(&self, code: &str, cv: &str, redirect_uri: &str) -> Result<TokenResult>;
    async fn user_info(&self, token: &TokenResult) -> Result<UserProfile>;
    async fn auth_url_with_type(
        &self,
        state: &str,
        cc: &str,
        redirect_uri: &str,
        _login_type: Option<&str>,
    ) -> Result<String> {
        self.auth_url(state, cc, redirect_uri).await
    }
    async fn exchange_with_type(
        &self,
        code: &str,
        cv: &str,
        redirect_uri: &str,
        _expected_type: Option<&str>,
    ) -> Result<TokenResult> {
        self.exchange(code, cv, redirect_uri).await
    }
    async fn user_info_with_type(
        &self,
        token: &TokenResult,
        _expected_type: Option<&str>,
    ) -> Result<UserProfile> {
        self.user_info(token).await
    }
}

pub fn generate_pkce() -> (String, String) {
    let mut buf = [0u8; 32];
    rand::rngs::SysRng
        .try_fill_bytes(&mut buf)
        .expect("OS RNG unavailable");
    let v = B64_URL_NOPAD.encode(buf);
    let ch = B64_URL_NOPAD.encode(Sha256::digest(v.as_bytes()));
    (v, ch)
}
pub fn verify_pkce_s256(verifier: &str, challenge: &str) -> bool {
    let exp = B64_URL_NOPAD.encode(Sha256::digest(verifier.as_bytes()));
    !verifier.is_empty()
        && !challenge.is_empty()
        && constant_time_eq(exp.as_bytes(), challenge.as_bytes())
}

pub fn extract_dot_path(data: &Value, path: &str) -> Option<String> {
    let t = path.trim();
    if t.is_empty() || data.is_null() {
        return None;
    }
    let mut cur = data;
    for seg in t.split('.').map(str::trim) {
        if seg.is_empty() {
            return None;
        }
        cur = match cur {
            Value::Object(m) => m.get(seg)?,
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
        if cur.is_null() {
            return None;
        }
    }
    match cur {
        Value::String(s) => (!s.trim().is_empty()).then(|| s.trim().into()),
        Value::Number(n) => Some(if let Some(i) = n.as_i64() {
            i.to_string()
        } else if let Some(u) = n.as_u64() {
            u.to_string()
        } else if let Some(v) = n.as_f64().filter(|v| {
            v.is_finite() && v.fract() == 0.0 && *v >= i64::MIN as f64 && *v <= i64::MAX as f64
        }) {
            (v as i64).to_string()
        } else {
            n.to_string()
        }),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn unwrap_qq_jsonp(raw: &[u8]) -> &[u8] {
    let t = raw.trim_ascii();
    if t.starts_with(b"callback(")
        && let (Some(a), Some(b)) = (
            t.iter().position(|&c| c == b'{'),
            t.iter().rposition(|&c| c == b'}'),
        )
        && b > a
    {
        return &t[a..=b];
    }
    raw
}
fn dot(v: &Value, path: &str) -> String {
    extract_dot_path(v, path).unwrap_or_default()
}
fn req_uid(v: &Value, path: &str, msg: impl Into<String>) -> Result<String> {
    extract_dot_path(v, path).ok_or_else(|| DriverError::MissingUid(msg.into()))
}
fn q_url(base: &str, p: &[(&str, &str)]) -> String {
    format!("{base}?{}", qs(p))
}
fn mk_profile(uid: String, [user, email, nick, av]: [String; 4], val: Value) -> UserProfile {
    let nickname = if nick.is_empty() { user.clone() } else { nick };
    UserProfile {
        provider_uid: uid,
        username: user,
        email,
        nickname,
        avatar_url: av,
        raw: Some(into_obj(val)),
    }
}

pub async fn discover_oidc(discovery_url: &str) -> Result<OidcDiscovery> {
    let client = SafeHttpClient::new(SafeClientConfig::metadata_guard(Duration::from_secs(20)))?;
    discover_oidc_with_client(&client, discovery_url).await
}

pub async fn discover_oidc_with_client(
    client: &SafeHttpClient,
    discovery_url: &str,
) -> Result<OidcDiscovery> {
    let mut u = discovery_url.trim().to_string();
    bail_cfg!(
        u.starts_with("http://") || u.starts_with("https://"),
        "oauth: discovery_url must be http(s)"
    );
    if !u.contains("/.well-known/openid-configuration") {
        u = format!(
            "{}/.well-known/openid-configuration",
            u.trim_end_matches('/')
        );
    }
    let h = hmap! { "Accept" => "application/json" };
    let raw = client
        .do_req(Method::GET, &u, None, &h, 0, "oidc discovery")
        .await?;
    let doc: Value = from_json("oidc discovery", &raw)?;
    let (auth_url, token_url) = (
        dot(&doc, "authorization_endpoint"),
        dot(&doc, "token_endpoint"),
    );
    ensure!(
        !auth_url.is_empty() && !token_url.is_empty(),
        perr("oidc discovery", "missing endpoints")
    );
    let strs = |k| {
        doc.arr(k)
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
    };
    let sup = strs("scopes_supported");
    let defs = ["openid", "profile", "email"];
    let pref: Vec<String> = defs
        .iter()
        .filter(|w| sup.contains(w))
        .map(|s| (*s).into())
        .collect();
    let methods = strs("code_challenge_methods_supported");
    Ok(OidcDiscovery {
        issuer: dot(&doc, "issuer"),
        auth_url,
        token_url,
        userinfo_url: dot(&doc, "userinfo_endpoint"),
        scopes: if pref.is_empty() {
            defs.map(str::to_string).to_vec()
        } else {
            pref
        },
        pkce: methods.is_empty() || methods.contains(&"S256"),
    })
}

enum OAuthKind {
    Oidc(BTreeMap<String, String>),
    GitHub,
    Qq,
    Rainbow,
}
struct OAuthDriver {
    kind: OAuthKind,
    pkce: bool,
    basic_auth: bool,
    scopes: Vec<String>,
    api: ApiClient,
    cfg: Cfg,
}

pub fn build(provider: &str, opts: &DriverOptions) -> Result<Box<dyn OAuthProvider>> {
    let mut cfg = Cfg::from_opts(opts);
    let (mut pkce, mut basic_auth, mut scopes) = (false, false, Vec::new());
    let (kind, name, eps): (OAuthKind, &'static str, Vec<String>) = match provider
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "oidc" | "oauth2" | "generic" => {
            cfg.req("oauth/oidc", "auth_url,token_url,userinfo_url,client_id")?;
            pkce = opt_bool(opts, "pkce", true);
            basic_auth = matches!(
                cfg.d("auth_method", "post").to_ascii_lowercase().as_str(),
                "basic" | "client_secret_basic"
            );
            scopes = opt_string_slice(opts, "scopes", &["openid", "profile", "email"]);
            let mut fm = hmap! { "uid" => "sub", "username" => "preferred_username", "email" => "email", "nickname" => "name", "avatar" => "picture" };
            if let Ok(custom) = opt_string_map(opts, "field_mapping", true) {
                fm.extend(custom);
            }
            (
                OAuthKind::Oidc(fm),
                "oidc",
                vec![cfg.g("token_url").into(), cfg.g("userinfo_url").into()],
            )
        }
        "github" => {
            cfg.req("oauth/github", "client_id,client_secret")?;
            cfg.defs(&kv! { "auth_url" => "https://github.com/login/oauth/authorize", "token_url" => "https://github.com/login/oauth/access_token", "userinfo_url" => "https://api.github.com/user", "emails_url" => "https://api.github.com/user/emails" });
            scopes = opt_string_slice(opts, "scopes", &["read:user", "user:email"]);
            (
                OAuthKind::GitHub,
                "github",
                vec![
                    cfg.g("token_url").into(),
                    cfg.g("userinfo_url").into(),
                    cfg.g("emails_url").into(),
                ],
            )
        }
        "qq" => {
            cfg.req("oauth/qq", "app_id,app_key")?;
            cfg.defs(&kv! { "auth_url" => "https://graph.qq.com/oauth2.0/authorize", "token_url" => "https://graph.qq.com/oauth2.0/token", "me_url" => "https://graph.qq.com/oauth2.0/me", "userinfo_url" => "https://graph.qq.com/user/get_user_info" });
            (
                OAuthKind::Qq,
                "qq",
                vec![
                    cfg.g("token_url").into(),
                    cfg.g("me_url").into(),
                    cfg.g("userinfo_url").into(),
                ],
            )
        }
        "rainbow" => {
            cfg.req("oauth/rainbow", "api_url,app_id,app_key")?;
            let api_url = cfg.ep("api_url", "");
            cfg.set("api_url", api_url.clone());
            cfg.defs(&[("login_type", "qq")]);
            (OAuthKind::Rainbow, "rainbow", vec![api_url])
        }
        other => return Err(unknown_provider("oauth", other)),
    };
    let rest: Vec<&str> = eps[1..].iter().map(String::as_str).collect();
    let api = ApiClient::new(20, name, eps[0].clone(), &rest)?;
    Ok(Box::new(OAuthDriver {
        kind,
        pkce,
        basic_auth,
        scopes,
        api,
        cfg,
    }))
}

fn parse_token(
    name: &str,
    raw: &[u8],
    unwrap: Option<UnwrapFn>,
    def_type: &str,
) -> Result<TokenResult> {
    let slice = unwrap.map_or(raw, |f| f(raw));
    let fail = |m: &str| perr(format!("{name}: token exchange failed"), m);
    let mk = |acc: String, get: &dyn Fn(&str) -> Option<String>| TokenResult {
        access_token: acc,
        token_type: get("token_type").unwrap_or_else(|| def_type.into()),
        refresh_token: get("refresh_token").unwrap_or_default(),
        id_token: get("id_token").unwrap_or_default(),
        extra: None,
    };
    if let Ok(val @ Value::Object(_)) = serde_json::from_slice::<Value>(slice) {
        if let Some(code) = extract_dot_path(&val, "error") {
            return Err(fail(&format!("{code}: {}", dot(&val, "error_description"))));
        }
        if let Some(tok) = extract_dot_path(&val, "access_token") {
            return Ok(mk(tok, &|k| extract_dot_path(&val, k)));
        }
        if let Some(desc) = extract_dot_path(&val, "error_description") {
            return Err(perr(format!("{name}: token error"), desc));
        }
        ensure!(unwrap.is_some(), fail("missing access_token in response"));
    }
    let body = String::from_utf8_lossy(raw);
    let parsed: BTreeMap<String, String> = url::form_urlencoded::parse(body.trim().as_bytes())
        .into_owned()
        .collect();
    if let Some(tok) = parsed.get("access_token").filter(|t| !t.is_empty()) {
        return Ok(mk(tok.clone(), &|k| parsed.get(k).cloned()));
    }
    Err(fail("unable to parse access_token from response"))
}

impl OAuthDriver {
    async fn json_val(
        &self,
        url: &str,
        hdrs: &[(&str, &str)],
        unwrap: Option<UnwrapFn>,
    ) -> Result<Value> {
        let raw = self.api.get(url, hdrs).await?;
        let val: Value = self.api.json(unwrap.map_or(raw.as_slice(), |f| f(&raw)))?;
        ensure!(
            val.is_object(),
            dec_err(self.api.tag, "expected JSON object")
        );
        Ok(val)
    }
    async fn rainbow_call(
        &self,
        extra: &[(&str, &str)],
        op: &str,
        type_override: Option<&str>,
    ) -> Result<Value> {
        let chosen_type = type_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.cfg.g("login_type"));
        let mut p = extra.to_vec();
        p.extend(kv! { "appid" => self.cfg.g("app_id"), "appkey" => self.cfg.g("app_key"), "type" => chosen_type });
        let url = q_url(&format!("{}/connect.php", self.cfg.g("api_url")), &p);
        let val = self.json_val(&url, &[], None).await?;
        if let Some(code) = extract_dot_path(&val, "code").filter(|c| c != "0") {
            return Err(perr(
                format!("rainbow: {op}"),
                format!("API error {code}: {}", dot(&val, "msg")),
            ));
        }
        Ok(val)
    }
    async fn github_profile(&self, tok: &str) -> Result<UserProfile> {
        let auth = bearer(tok);
        let h = kv! { "Authorization" => auth.as_str(), "Accept" => "application/vnd.github+json", "User-Agent" => "Oh-My-Images" };
        let val = self.json_val(self.cfg.g("userinfo_url"), &h, None).await?;
        let uid = req_uid(&val, "id", "github userinfo missing id")?;
        let mut email = dot(&val, "email");
        let eu = self.cfg.g("emails_url");
        if email.is_empty()
            && !eu.is_empty()
            && let Ok(raw) = self.api.get(eu, &h).await
            && let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&raw)
        {
            let fl = |e: &Value, k| e.get(k).and_then(Value::as_bool).unwrap_or(false);
            let mut best = None;
            for e in arr.iter().filter(|e| fl(e, "verified")) {
                if let Some(em) = e.str_opt("email").filter(|s| !s.is_empty()) {
                    if fl(e, "primary") {
                        best = Some(em);
                        break;
                    }
                    best.get_or_insert(em);
                }
            }
            if let Some(em) = best {
                email = em.into();
            }
        }
        Ok(mk_profile(
            uid,
            [
                dot(&val, "login"),
                email,
                dot(&val, "name"),
                dot(&val, "avatar_url"),
            ],
            val,
        ))
    }
}

#[async_trait]
impl OAuthProvider for OAuthDriver {
    fn name(&self) -> &'static str {
        self.api.tag
    }
    fn supports_pkce(&self) -> bool {
        self.pkce
    }

    async fn auth_url(&self, state: &str, cc: &str, redirect_uri: &str) -> Result<String> {
        self.auth_url_with_type(state, cc, redirect_uri, None).await
    }

    async fn auth_url_with_type(
        &self,
        state: &str,
        cc: &str,
        redirect_uri: &str,
        login_type: Option<&str>,
    ) -> Result<String> {
        let c = &self.cfg;
        match &self.kind {
            OAuthKind::Oidc(_) | OAuthKind::GitHub => {
                let mut p = Url::parse(c.g("auth_url"))
                    .map_err(|e| inv_cfg(format!("{}: auth_url: {e}", self.api.tag)))?;
                let sc = self.scopes.join(" ");
                {
                    let mut q = p.query_pairs_mut();
                    q.append_pair("response_type", "code")
                        .append_pair("client_id", c.g("client_id"));
                    for (k, v) in kv! { "redirect_uri" => redirect_uri, "scope" => sc.as_str(), "state" => state }
                    {
                        if !v.is_empty() {
                            q.append_pair(k, v);
                        }
                    }
                    if self.pkce && !cc.is_empty() {
                        q.append_pair("code_challenge", cc)
                            .append_pair("code_challenge_method", "S256");
                    }
                }
                Ok(p.to_string())
            }
            OAuthKind::Qq => Ok(q_url(
                c.g("auth_url"),
                &kv! { "response_type" => "code", "client_id" => c.g("app_id"), "redirect_uri" => redirect_uri, "state" => state, "scope" => "get_user_info" },
            )),
            OAuthKind::Rainbow => {
                let mut cb = redirect_uri.to_string();
                if let Ok(mut p) = Url::parse(redirect_uri)
                    && !state.is_empty()
                    && !p.query_pairs().any(|(k, _)| k == "state")
                {
                    p.query_pairs_mut().append_pair("state", state);
                    cb = p.to_string();
                }
                let val = self
                    .rainbow_call(
                        &kv! { "act" => "login", "redirect_uri" => cb.as_str() },
                        "login",
                        login_type,
                    )
                    .await?;
                let u = extract_dot_path(&val, "url")
                    .ok_or_else(|| self.api.err("login missing url"))?;
                ensure!(
                    validate_http_url(&u).is_some(),
                    self.api.err(format!("invalid redirect url {u:?}"))
                );
                Ok(u)
            }
        }
    }

    async fn exchange(&self, code: &str, cv: &str, redirect_uri: &str) -> Result<TokenResult> {
        self.exchange_with_type(code, cv, redirect_uri, None).await
    }

    async fn exchange_with_type(
        &self,
        code: &str,
        cv: &str,
        redirect_uri: &str,
        expected_type: Option<&str>,
    ) -> Result<TokenResult> {
        let c = &self.cfg;
        match &self.kind {
            OAuthKind::Oidc(_) | OAuthKind::GitHub => {
                let mut form = vec![("grant_type", "authorization_code"), ("code", code)];
                if !redirect_uri.is_empty() {
                    form.push(("redirect_uri", redirect_uri));
                }
                if self.pkce && !cv.is_empty() {
                    form.push(("code_verifier", cv));
                }
                let (cid, csec) = (c.g("client_id"), c.g("client_secret"));
                let auth = self
                    .basic_auth
                    .then(|| basic_auth(&query_escape(cid), &query_escape(csec)));
                let mut hdrs = vec![("Accept", "application/json")];
                if let Some(ref a) = auth {
                    hdrs.push(("Authorization", a));
                } else {
                    form.push(("client_id", cid));
                    if !csec.is_empty() {
                        form.push(("client_secret", csec));
                    }
                }
                let raw = self.api.post_form(c.g("token_url"), &form, &hdrs).await?;
                parse_token(self.api.tag, &raw, None, "")
            }
            OAuthKind::Qq => {
                let u = q_url(
                    c.g("token_url"),
                    &kv! { "grant_type" => "authorization_code", "client_id" => c.g("app_id"), "client_secret" => c.g("app_key"), "code" => code, "redirect_uri" => redirect_uri, "fmt" => "json" },
                );
                parse_token(
                    "qq",
                    &self.api.get(&u, &[]).await?,
                    Some(unwrap_qq_jsonp),
                    "Bearer",
                )
            }
            OAuthKind::Rainbow => {
                let val = self
                    .rainbow_call(
                        &kv! { "act" => "callback", "code" => code },
                        "callback",
                        expected_type,
                    )
                    .await?;
                if let Some(exp) = expected_type.map(str::trim).filter(|s| !s.is_empty())
                    && let Some(got) = extract_dot_path(&val, "type")
                {
                    ensure!(
                        got.eq_ignore_ascii_case(exp),
                        self.api.err(format!(
                            "rainbow login type mismatch: expected {exp:?}, got {got:?}"
                        ))
                    );
                }
                let access_token =
                    extract_dot_path(&val, "access_token").unwrap_or_else(|| code.into());
                Ok(TokenResult {
                    access_token,
                    token_type: "rainbow".into(),
                    extra: Some(into_obj(val)),
                    ..Default::default()
                })
            }
        }
    }

    async fn user_info(&self, token: &TokenResult) -> Result<UserProfile> {
        self.user_info_with_type(token, None).await
    }

    async fn user_info_with_type(
        &self,
        token: &TokenResult,
        expected_type: Option<&str>,
    ) -> Result<UserProfile> {
        let tok = token.access_token.as_str();
        ensure!(
            matches!(self.kind, OAuthKind::Rainbow) || !tok.is_empty(),
            self.api.err("missing access_token")
        );
        match &self.kind {
            OAuthKind::Oidc(fm) => {
                let auth = bearer(tok);
                let h = kv! { "Authorization" => auth.as_str(), "Accept" => "application/json" };
                let val = self.json_val(self.cfg.g("userinfo_url"), &h, None).await?;
                let uid_p = fm.get("uid").map_or("sub", String::as_str);
                let uid = req_uid(&val, uid_p, format!("dot path {uid_p:?} not found"))?;
                let g = |k| fm.get(k).map_or_else(String::new, |p| dot(&val, p));
                Ok(mk_profile(
                    uid,
                    [g("username"), g("email"), g("nickname"), g("avatar")],
                    val,
                ))
            }
            OAuthKind::GitHub => self.github_profile(tok).await,
            OAuthKind::Qq => {
                let c = &self.cfg;
                let mu = q_url(
                    c.g("me_url"),
                    &kv! { "access_token" => tok, "unionid" => "1", "fmt" => "json" },
                );
                let me = self.json_val(&mu, &[], Some(unwrap_qq_jsonp)).await?;
                let oid = req_uid(&me, "openid", "qq openid missing")?;
                let uid = extract_dot_path(&me, "unionid").unwrap_or_else(|| oid.clone());
                let uu = q_url(
                    c.g("userinfo_url"),
                    &kv! { "access_token" => tok, "oauth_consumer_key" => c.g("app_id"), "openid" => oid.as_str() },
                );
                let val = serde_json::from_slice::<Value>(&self.api.get(&uu, &[]).await?)
                    .unwrap_or(Value::Object(Map::new()));
                let nick = dot(&val, "nickname");
                let av = extract_dot_path(&val, "figureurl_qq_2")
                    .or_else(|| extract_dot_path(&val, "figureurl_qq_1"))
                    .unwrap_or_default();
                Ok(mk_profile(
                    uid,
                    [nick.clone(), String::new(), nick, av],
                    val,
                ))
            }
            OAuthKind::Rainbow => {
                let extra = token
                    .extra
                    .clone()
                    .ok_or_else(|| self.api.err("missing callback payload"))?;
                let val = Value::Object(extra);
                if let Some(exp) = expected_type.map(str::trim).filter(|s| !s.is_empty())
                    && let Some(got) = extract_dot_path(&val, "type")
                {
                    ensure!(
                        got.eq_ignore_ascii_case(exp),
                        self.api.err(format!(
                            "rainbow userinfo type mismatch: expected {exp:?}, got {got:?}"
                        ))
                    );
                }
                let raw_uid = req_uid(&val, "social_uid", "rainbow callback missing social_uid")?;
                let uid = match expected_type.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(t) if !raw_uid.contains(':') => format!("{t}:{raw_uid}"),
                    _ => raw_uid,
                };
                let nick = dot(&val, "nickname");
                Ok(mk_profile(
                    uid,
                    [nick.clone(), dot(&val, "email"), nick, dot(&val, "faceimg")],
                    val,
                ))
            }
        }
    }
}
