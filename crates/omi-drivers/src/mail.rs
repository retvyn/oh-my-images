use std::net::IpAddr;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lettre::address::Address;
use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::PoolConfig;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message as LettreMessage, Tokio1Executor};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

use crate::error::{DriverError, Result};
use crate::http::{ApiClient, is_metadata_hostname, is_metadata_or_link_local_ip};
use crate::util::*;

pub_dto! { #[derive(Debug, Clone, Default)] MailMessage => to: String, subject: String, text_body: String, html_body: String }

#[async_trait]
pub trait Mailer: Send + Sync {
    fn provider(&self) -> &'static str;
    async fn send(&self, msg: &MailMessage) -> Result<()>;
}

const SMTP_DNS_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
enum SmtpTlsMode {
    Wrapper,
    StartTls,
    None,
}

struct CachedSmtp {
    ip: IpAddr,
    expires_at: Instant,
    transport: AsyncSmtpTransport<Tokio1Executor>,
}

struct SmtpCache {
    tls_params: Option<TlsParameters>,
    pinned: Option<CachedSmtp>,
}

struct SmtpState {
    port: u16,
    tls_mode: SmtpTlsMode,
    cache: Mutex<SmtpCache>,
}

enum MailKind {
    Smtp(Box<SmtpState>),
    Mailgun(ApiClient),
    Postmark(ApiClient),
    Ses(ApiClient),
}
struct MailDriver {
    kind: MailKind,
    provider: &'static str,
    cfg: Cfg,
}

pub fn build(provider: &str, opts: &DriverOptions) -> Result<Box<dyn Mailer>> {
    let cfg = Cfg::from_opts(opts);
    let (prov, req) = match provider.trim().to_ascii_lowercase().as_str() {
        "smtp" => ("smtp", "host,from_address"),
        "mailgun" => ("mailgun", "domain,api_key,from_address"),
        "postmark" => ("postmark", "server_token,from_address"),
        "ses" => ("ses", "region,access_key,secret_key,from_address"),
        other => return Err(unknown_provider("mail", other)),
    };
    cfg.req(prov, req)?;
    let api = |tag, def: &str| ApiClient::new(15, tag, cfg.ep("endpoint", def), &[]);
    let kind = match prov {
        "smtp" => {
            let pr = opt_i64(opts, "port", 587);
            let port = u16::try_from(pr).map_err(|_| inv_cfg(format!("mail/smtp: port {pr}")))?;
            let tls_mode = match cfg
                .d("encryption", "starttls")
                .to_ascii_lowercase()
                .as_str()
            {
                "tls" | "ssl" => SmtpTlsMode::Wrapper,
                "starttls" => SmtpTlsMode::StartTls,
                "none" | "" => SmtpTlsMode::None,
                other => {
                    return Err(inv_cfg(format!(
                        "mail/smtp: unsupported encryption {other:?}"
                    )));
                }
            };
            MailKind::Smtp(Box::new(SmtpState {
                port,
                tls_mode,
                cache: Mutex::new(SmtpCache {
                    tls_params: None,
                    pinned: None,
                }),
            }))
        }
        "mailgun" => {
            let eu = cfg.g("region").eq_ignore_ascii_case("eu");
            let def = if eu {
                "https://api.eu.mailgun.net/v3"
            } else {
                "https://api.mailgun.net/v3"
            };
            MailKind::Mailgun(api("mail/mailgun", def)?)
        }
        "postmark" => {
            MailKind::Postmark(api("mail/postmark", "https://api.postmarkapp.com/email")?)
        }
        _ => MailKind::Ses(api(
            "mail/ses",
            &format!("https://email.{}.amazonaws.com", cfg.g("region")),
        )?),
    };
    Ok(Box::new(MailDriver {
        kind,
        provider: prov,
        cfg,
    }))
}

async fn resolve_smtp_transport(
    c: &Cfg,
    state: &SmtpState,
    host: &str,
) -> Result<(IpAddr, AsyncSmtpTransport<Tokio1Executor>)> {
    let se = DriverError::Smtp;
    let bare_host = host.trim_matches(['[', ']']);
    bail_ssrf!(
        !is_metadata_hostname(bare_host),
        "mail/smtp: metadata {host:?}"
    );
    let mut guard = state.cache.lock().await;
    if let Some(ref entry) = guard.pinned
        && Instant::now() < entry.expires_at
    {
        return Ok((entry.ip, entry.transport.clone()));
    }
    let (pinned_ip, ttl) = match bare_host.parse::<IpAddr>() {
        Ok(ip) => {
            bail_ssrf!(
                !is_metadata_or_link_local_ip(ip),
                "mail/smtp: blocked IP {ip}"
            );
            (ip, Duration::from_secs(3600))
        }
        Err(_) => {
            let ips: Vec<IpAddr> = tokio::net::lookup_host((bare_host, state.port))
                .await
                .map_err(|e| se(format!("resolve: {e}")))?
                .map(|a| a.ip())
                .collect();
            for &ip in &ips {
                bail_ssrf!(
                    !is_metadata_or_link_local_ip(ip),
                    "mail/smtp: blocked IP {ip}"
                );
            }
            let first = *ips
                .first()
                .ok_or_else(|| se(format!("resolve: no IPs for {host:?}")))?;
            (first, SMTP_DNS_CACHE_TTL)
        }
    };
    let expires_at = Instant::now() + ttl;
    if let Some(ref mut entry) = guard.pinned
        && entry.ip == pinned_ip
    {
        entry.expires_at = expires_at;
        return Ok((entry.ip, entry.transport.clone()));
    }
    // Connect to the validated IP literal while keeping the original hostname for
    // TLS SNI and certificate verification (prevents DNS-rebinding TOCTOU).
    let mut b = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(pinned_ip.to_string())
        .port(state.port)
        .timeout(Some(Duration::from_secs(30)));
    match state.tls_mode {
        SmtpTlsMode::Wrapper | SmtpTlsMode::StartTls => {
            let params = if let Some(ref p) = guard.tls_params {
                p.clone()
            } else {
                let lbl = if matches!(state.tls_mode, SmtpTlsMode::Wrapper) {
                    "TLS"
                } else {
                    "STARTTLS"
                };
                let p = TlsParameters::builder(bare_host.to_owned())
                    .build()
                    .map_err(|e| se(format!("{lbl}: {e}")))?;
                guard.tls_params = Some(p.clone());
                p
            };
            b = b.tls(match state.tls_mode {
                SmtpTlsMode::Wrapper => Tls::Wrapper(params),
                SmtpTlsMode::StartTls => Tls::Required(params),
                SmtpTlsMode::None => Tls::None,
            });
        }
        SmtpTlsMode::None => {}
    }
    if !c.g("username").is_empty() {
        let creds = Credentials::new(c.g("username").into(), c.g("password").into());
        b = b
            .credentials(creds)
            .authentication(vec![Mechanism::Plain, Mechanism::Login]);
    }
    let transport = b
        .pool_config(
            PoolConfig::new()
                .min_idle(0)
                .max_size(8)
                .idle_timeout(Duration::from_secs(60)),
        )
        .build();
    guard.pinned = Some(CachedSmtp {
        ip: pinned_ip,
        expires_at,
        transport: transport.clone(),
    });
    Ok((pinned_ip, transport))
}

async fn send_smtp(c: &Cfg, state: &SmtpState, msg: &MailMessage) -> Result<()> {
    let (se, host, fa, fn_, to) = (
        DriverError::Smtp,
        c.g("host"),
        c.g("from_address"),
        c.g("from_name"),
        msg.to.trim(),
    );
    let addr = |s: &str, lbl| {
        s.parse::<Address>()
            .map_err(|e| se(format!("invalid {lbl}: {e}")))
    };
    let crlf = [&msg.to, &msg.subject, fa, fn_]
        .iter()
        .any(|s| s.contains(['\r', '\n']));
    ensure!(!crlf, se("CRLF forbidden in email headers".into()));
    ensure!(!to.is_empty(), se("recipient is required".into()));
    let (body, ct) = if !msg.html_body.is_empty() {
        (&msg.html_body, ContentType::TEXT_HTML)
    } else {
        (&msg.text_body, ContentType::TEXT_PLAIN)
    };
    let from = Mailbox::new(
        (!fn_.is_empty()).then(|| fn_.into()),
        addr(fa, "from_address")?,
    );
    let email = LettreMessage::builder()
        .from(from)
        .to(Mailbox::new(None, addr(to, "recipient")?))
        .subject(msg.subject.trim())
        .header(ct)
        .body(body.clone())
        .map_err(|e| se(format!("build email: {e}")))?;
    let (pinned_ip, transport) = resolve_smtp_transport(c, state, host).await?;
    if let Err(e) = transport.send(email).await {
        let mut guard = state.cache.lock().await;
        if guard.pinned.as_ref().is_some_and(|p| p.ip == pinned_ip) {
            guard.pinned = None;
        }
        return Err(se(format!("send failed: {e}")));
    }
    Ok(())
}

#[async_trait]
impl Mailer for MailDriver {
    fn provider(&self) -> &'static str {
        self.provider
    }
    async fn send(&self, msg: &MailMessage) -> Result<()> {
        if let MailKind::Smtp(state) = &self.kind {
            return send_smtp(&self.cfg, state, msg).await;
        }
        let c = &self.cfg;
        let cl = |v: &str| v.trim().replace(['\r', '\n'], "");
        let (fn_, fa, to, subj) = (
            cl(c.g("from_name")),
            cl(c.g("from_address")),
            cl(&msg.to),
            cl(&msg.subject),
        );
        let from = if fn_.is_empty() {
            fa
        } else {
            format!("{fn_} <{fa}>")
        };
        match &self.kind {
            MailKind::Mailgun(api) => {
                let mut f = vec![("from", from.as_str()), ("to", &to), ("subject", &subj)];
                for (k, v) in [("text", &msg.text_body), ("html", &msg.html_body)] {
                    if !v.is_empty() {
                        f.push((k, v));
                    }
                }
                let u = format!(
                    "{}/{}/messages",
                    api.ep,
                    aliyun_percent_encode(c.g("domain"))
                );
                let auth = basic_auth("api", c.g("api_key"));
                api.post_form(&u, &f, &[("Authorization", &auth)]).await?;
            }
            MailKind::Postmark(api) => {
                let mut p = Map::from_iter([
                    ("From".into(), json!(from)),
                    ("To".into(), json!(to)),
                    ("Subject".into(), json!(subj)),
                ]);
                for (k, v) in [("TextBody", &msg.text_body), ("HtmlBody", &msg.html_body)] {
                    if !v.is_empty() {
                        p.insert(k.into(), json!(v));
                    }
                }
                let h = [
                    ("Accept", "application/json"),
                    ("X-Postmark-Server-Token", c.g("server_token")),
                ];
                api.post_json_raw(&api.ep, &Value::Object(p), &h, 0).await?;
            }
            MailKind::Ses(api) => {
                let bm: Map<_, _> = [("Text", &msg.text_body), ("Html", &msg.html_body)]
                    .into_iter()
                    .filter(|(_, v)| !v.is_empty())
                    .map(|(k, v)| (k.into(), json!({"Data": v, "Charset": "UTF-8"})))
                    .collect();
                let val = json!({"FromEmailAddress": from, "Destination": {"ToAddresses": [to]}, "Content": {"Simple": {"Subject": {"Data": subj, "Charset": "UTF-8"}, "Body": Value::Object(bm)}}});
                let u = format!("{}/v2/email/outbound-emails", api.ep);
                api.post_v4(&u, &val, c, ("ses", "us-east-1", SigV4Opts::AWS, 0))
                    .await?;
            }
            MailKind::Smtp(_) => {}
        }
        Ok(())
    }
}
