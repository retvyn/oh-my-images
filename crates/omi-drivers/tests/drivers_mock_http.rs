mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use omi_drivers::ai::{
    build as build_ai, fetch_image_bytes, normalize_gemini_base_url, normalize_openai_base_url,
    parse_tags_from_text, summarize_options,
};
use omi_drivers::error::DriverError;
use omi_drivers::http::SafeHttpClient;
use omi_drivers::mail::{MailMessage, build as build_mail};
use omi_drivers::oauth::{
    TokenResult, build as build_oauth, discover_oidc, discover_oidc_with_client, generate_pkce,
};
use omi_drivers::scan::{Verdict, build as build_scan, parse_policy};
use omi_drivers::sms::build as build_sms;
use serde_json::{Map, json};

use crate::common::{MockResponse, MockServer, opts};

#[tokio::test]
async fn mail_providers_auth_serialization_and_crlf_guard() {
    let srv = MockServer::start(|r| {
        let (auth, body) = (
            r.header("authorization").unwrap_or(""),
            String::from_utf8_lossy(&r.body),
        );
        match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/mg.example.com/messages")
                if auth.starts_with("Basic ") && body.contains("to=user%40example.com") =>
            {
                MockResponse::ok_json(r#"{"id":"mg-1"}"#)
            }
            ("POST", "/email") if r.header("x-postmark-server-token") == Some("pm-tok") => {
                MockResponse::ok_json(r#"{"MessageID":"pm-1"}"#)
            }
            ("POST", "/v2/email/outbound-emails")
                if auth.starts_with("AWS4-HMAC-SHA256 ") && r.header("x-amz-date").is_some() =>
            {
                MockResponse::ok_json(r#"{"MessageId":"ses-1"}"#)
            }
            _ => MockResponse::status_text(403, "rejected"),
        }
    })
    .await;
    let msg = MailMessage {
        to: "user@example.com".into(),
        subject: "Verify".into(),
        text_body: "123456".into(),
        html_body: "<p>123456</p>".into(),
    };
    let u = srv.url();
    let run = |p: &'static str, c: serde_json::Value| {
        let m_msg = msg.clone();
        async move {
            let m = build_mail(p, &opts(c)).expect(p);
            assert_eq!(m.provider(), p);
            m.send(&m_msg).await.expect(p);
        }
    };
    run("mailgun", json!({"domain": "mg.example.com", "api_key": "k", "from_name": "OMI", "from_address": "a@mg.example.com", "endpoint": u})).await;
    run("postmark", json!({"server_token": "pm-tok", "from_name": "OMI", "from_address": "a@example.com", "endpoint": format!("{u}/email")})).await;
    run("ses", json!({"region": "us-east-1", "access_key": "AKIA", "secret_key": "SEC", "from_name": "OMI", "from_address": "a@example.com", "endpoint": u})).await;

    let smtp = build_mail("smtp", &opts(json!({"host": "smtp.example.com", "port": 587, "username": "u", "password": "p", "encryption": "starttls", "from_name": "OMI", "from_address": "a@example.com"}))).expect("smtp");
    assert_eq!(smtp.provider(), "smtp");
    let crlf = MailMessage {
        to: "v@example.com\r\nBcc: e@example.com".into(),
        subject: "Hi".into(),
        text_body: "x".into(),
        html_body: String::new(),
    };
    assert!(matches!(smtp.send(&crlf).await, Err(DriverError::Smtp(_))));
    let meta = build_mail(
        "smtp",
        &opts(json!({"host": "metadata.google.internal", "from_address": "a@example.com"})),
    )
    .expect("meta");
    assert!(matches!(
        meta.send(&msg).await,
        Err(DriverError::SsrfBlocked(_))
    ));
    let link_local = build_mail(
        "smtp",
        &opts(json!({"host": "169.254.169.254", "encryption": "none", "from_address": "a@example.com"})),
    )
    .expect("ll");
    assert!(matches!(
        link_local.send(&msg).await,
        Err(DriverError::SsrfBlocked(_))
    ));
    assert!(build_mail("unknown_mail", &Map::new()).is_err());
}

#[tokio::test]
async fn sms_all_six_providers_mock_http() {
    let srv = MockServer::start(|r| {
        let (auth, body) = (
            r.header("authorization").unwrap_or(""),
            String::from_utf8_lossy(&r.body),
        );
        match r.path.as_str() {
            "/" if r.header("x-tc-action") == Some("SendSms")
                && auth.starts_with("TC3-HMAC-SHA256 ") =>
            {
                MockResponse::ok_json(r#"{"Response":{"SendStatusSet":[]}}"#)
            }
            "/" if r.query.contains("Action=SendSms")
                && r.header("x-date").is_some()
                && r.header("x-content-sha256").is_some()
                && auth.starts_with("HMAC-SHA256 ") =>
            {
                MockResponse::ok_json(r#"{"ResponseMetadata":{}}"#)
            }
            "/" if body.contains("Action=SendSms") && body.contains("Signature=") => {
                MockResponse::ok_json(r#"{"Code":"OK","Message":"OK"}"#)
            }
            "/v1/message/single" if auth.starts_with("Qiniu qak:") => {
                MockResponse::ok_json(r#"{"message_id":"q1"}"#)
            }
            "/sms" => MockResponse::ok_text(
                if r.query.contains("u=suser") && r.query.contains("m=%2B8613800138000") {
                    "0"
                } else {
                    "41"
                },
            ),
            "/tpl" if r.header("x-custom") == Some("ok") && body.contains("654321") => {
                MockResponse::ok_text("sent")
            }
            _ => MockResponse::status_text(400, "bad sms"),
        }
    })
    .await;
    let u = srv.url();
    for (p, c, ph, cd) in [
        (
            "aliyun_sms",
            json!({"access_key_id": "ak", "access_key_secret": "sk", "sign_name": "OMI", "template_code": "SMS_1", "endpoint": u}),
            "+8613800138000",
            "123456",
        ),
        (
            "tencent_sms",
            json!({"secret_id": "sid", "secret_key": "skey", "sdk_app_id": "140000", "sign_name": "OMI", "template_id": "T1", "endpoint": u}),
            "+8613800138000",
            "123456",
        ),
        (
            "qiniu_sms",
            json!({"access_key": "qak", "secret_key": "qsk", "template_id": "QT1", "endpoint": u}),
            "13800138000",
            "123456",
        ),
        (
            "volcengine_sms",
            json!({"access_key": "vak", "secret_key": "vsk", "sms_account": "a1", "sign": "OMI", "template_id": "VT1", "endpoint": u}),
            "13800138000",
            "123456",
        ),
        (
            "smsbao",
            json!({"username": "suser", "api_key": "rawpass", "sign": "【OMI】", "endpoint": format!("{u}/sms")}),
            "+8613800138000",
            "123456",
        ),
        (
            "http_template",
            json!({"method": "POST", "url_template": format!("{u}/tpl?p={{{{phone}}}}"), "headers": r#"{"Content-Type":"application/json","X-Custom":"ok"}"#, "body_template": r#"{"phone":"{{phone}}","code":"{{code}}","event":"{{event}}"}"#}),
            "13800138000",
            "654321",
        ),
    ] {
        build_sms(p, &opts(c))
            .expect(p)
            .send_code(ph, cd, "login")
            .await
            .expect(p);
    }
}

#[tokio::test]
async fn oauth_all_four_providers_and_discovery() {
    let srv = MockServer::start(|r| match r.path.as_str() {
        "/.well-known/openid-configuration" => MockResponse::ok_json(r#"{"issuer":"https://idp.example","authorization_endpoint":"https://idp.example/auth","token_endpoint":"https://idp.example/token","userinfo_endpoint":"https://idp.example/userinfo","scopes_supported":["openid","email"],"code_challenge_methods_supported":["S256"]}"#),
        "/oidc/token" if r.header("authorization").unwrap_or("").starts_with("Basic ") => MockResponse::ok_json(r#"{"access_token":"oidc_tok","token_type":"Bearer","id_token":"id1"}"#),
        "/oidc/userinfo" => MockResponse::ok_json(r#"{"data":{"user":{"id":0,"login":"zero_user","mail":"z@example.com"}}}"#),
        "/gh/token" => MockResponse::ok_text("access_token=gh_tok&token_type=bearer"),
        "/gh/user" => MockResponse::ok_json(r#"{"id":42,"login":"octo","avatar_url":"https://a"}"#),
        "/gh/emails" => MockResponse::ok_json(r#"[{"email":"unv@example.com","primary":true,"verified":false},{"email":"pri@example.com","primary":true,"verified":true}]"#),
        "/qq/token" => MockResponse::ok_text(r#"callback( {"access_token":"qq_tok"} );"#),
        "/qq/me" => MockResponse::ok_text(r#"callback( {"openid":"OPEN1","unionid":"UNION1"} );"#),
        "/qq/userinfo" => MockResponse::ok_json(r#"{"nickname":"QQUser","figureurl_qq_1":"https://qq/1.png"}"#),
        "/connect.php" if r.query.contains("act=login") => MockResponse::ok_json(r#"{"code":0,"url":"https://rainbow.idp/go"}"#),
        "/connect.php" => MockResponse::ok_json(r#"{"code":0,"social_uid":"rb_7","nickname":"Rain","faceimg":"https://rb/a.png","email":"r@example.com"}"#),
        _ => MockResponse::status_text(401, "rejected"),
    })
    .await;
    let u = srv.url();
    assert!(matches!(
        discover_oidc("http://169.254.169.254/latest").await,
        Err(DriverError::SsrfBlocked(_))
    ));
    let allow = SafeHttpClient::for_endpoint(Duration::from_secs(5), &u).expect("c");
    let d = discover_oidc_with_client(&allow, &u).await.expect("disc");
    assert!(d.issuer == "https://idp.example" && d.scopes == vec!["openid", "email"] && d.pkce);

    let oidc = build_oauth("oidc", &opts(json!({"auth_url": format!("{u}/oidc/auth"), "token_url": format!("{u}/oidc/token"), "userinfo_url": format!("{u}/oidc/userinfo"), "client_id": "cid", "client_secret": "csec", "auth_method": "basic", "pkce": true, "field_mapping": r#"{"uid":"data.user.id","username":"data.user.login","email":"data.user.mail"}"#}))).expect("oidc");
    let (v, c) = generate_pkce();
    assert!(
        oidc.supports_pkce()
            && oidc
                .auth_url("st1", &c, "https://app/cb")
                .await
                .expect("au")
                .contains("code_challenge_method=S256")
    );
    let tok = oidc
        .exchange("code1", &v, "https://app/cb")
        .await
        .expect("ex");
    let p = oidc.user_info(&tok).await.expect("ui");
    assert!(
        tok.id_token == "id1"
            && p.provider_uid == "0"
            && p.username == "zero_user"
            && p.email == "z@example.com"
    );
    assert!(oidc.user_info(&TokenResult::default()).await.is_err());

    let gh = build_oauth("github", &opts(json!({"client_id": "id", "client_secret": "sec", "auth_url": format!("{u}/gh/auth"), "token_url": format!("{u}/gh/token"), "userinfo_url": format!("{u}/gh/user"), "emails_url": format!("{u}/gh/emails")}))).expect("gh");
    let gp = gh
        .user_info(&gh.exchange("c", "", "https://app/cb").await.expect("gt"))
        .await
        .expect("gu");
    assert!(gp.provider_uid == "42" && gp.email == "pri@example.com");

    let qq = build_oauth("qq", &opts(json!({"app_id": "id", "app_key": "k", "auth_url": format!("{u}/qq/auth"), "token_url": format!("{u}/qq/token"), "me_url": format!("{u}/qq/me"), "userinfo_url": format!("{u}/qq/userinfo")}))).expect("qq");
    let qp = qq
        .user_info(&qq.exchange("c", "", "https://app/cb").await.expect("qt"))
        .await
        .expect("qu");
    assert!(qp.provider_uid == "UNION1" && qp.avatar_url == "https://qq/1.png");

    let rb = build_oauth(
        "rainbow",
        &opts(json!({"api_url": u, "app_id": "id", "app_key": "k", "login_type": "wx"})),
    )
    .expect("rb");
    assert_eq!(
        rb.auth_url("s1", "", "https://app/cb").await.expect("au"),
        "https://rainbow.idp/go"
    );
    let rp = rb
        .user_info(&rb.exchange("rc", "", "").await.expect("re"))
        .await
        .expect("ru");
    assert!(rp.provider_uid == "rb_7" && rp.nickname == "Rain");
}

#[tokio::test]
async fn scan_all_eight_providers_mock_http() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hc = Arc::clone(&hits);
    let srv = MockServer::start(move |r| {
        let auth = r.header("authorization").unwrap_or("");
        match r.path.as_str() {
            "/v1/chat/completions" => MockResponse::ok_json(r#"{"choices":[{"message":{"content":"```json\n{\"verdict\":\"suspect\",\"reason\":\"borderline\",\"confidence\":0.61}\n```"}}]}"#),
            "/nsfw/arr" => MockResponse::ok_json(r#"[{"className":"Porn","probability":0.82},{"className":"Neutral","probability":0.18}]"#),
            "/nsfw/obj" => MockResponse::ok_json(r#"{"porn":0.1,"hentai":0.05,"sexy":0.55}"#),
            "/moderate" => MockResponse::ok_json(r#"{"error_code":0,"rating_index":3,"rating_label":"adult","predictions":{"adult":91.5,"teen":5.0,"everyone":3.5}}"#),
            "/steamdata" => MockResponse::ok_json(r#"{"suggestion":"pass","label":"clean","score":0.99}"#),
            "/baidu/token" => { hc.fetch_add(1, Ordering::SeqCst); MockResponse::ok_json(r#"{"access_token":"bd_tok","expires_in":3600}"#) }
            "/baidu/censor" => MockResponse::ok_json(r#"{"error_code":0,"conclusion":"不合规","conclusionType":2,"data":[{"msg":"色情","probability":0.95}]}"#),
            "/tencent/ims" if auth.starts_with("TC3-HMAC-SHA256 ") => MockResponse::ok_json(r#"{"Response":{"Suggestion":"Review","Label":"Porn","Score":68}}"#),
            "/green/image/scan" if auth.starts_with("acs ak:") => MockResponse::ok_json(r#"{"code":200,"data":[{"results":[{"scene":"porn","suggestion":"block","label":"porn","rate":98.5}]}]}"#),
            "/aliyun/v2" if auth.starts_with("ACS3-HMAC-SHA256 ") => MockResponse::ok_json(r#"{"Code":200,"Data":{"RiskLevel":"none","Result":[{"Label":"nonLabel","Confidence":99.0},{"Label":"sexy","Confidence":65.0}]}}"#),
            _ => MockResponse::status_text(403, "rejected"),
        }
    })
    .await;
    let pol = parse_policy(
        "d1",
        "openai_vision",
        &opts(json!({"mode": "sync", "blocked_action": "delete"})),
    );
    assert!(
        pol.mode == "sync"
            && pol.blocked_action == "delete"
            && pol.suspect_action == "manual_review"
    );

    let (png, u): (&[u8], String) = (b"\x89PNG\r\n\x1a\n1234", srv.url());
    for (p, c, v, rsn) in [
        (
            "openai_vision",
            json!({"api_url": u, "api_key": "k", "model": "gpt-4o-mini"}),
            Verdict::Suspect,
            "",
        ),
        (
            "nsfwjs",
            json!({"endpoint": format!("{u}/nsfw/arr")}),
            Verdict::Blocked,
            "",
        ),
        (
            "nsfwjs",
            json!({"endpoint": format!("{u}/nsfw/obj")}),
            Verdict::Suspect,
            "",
        ),
        (
            "steamdata",
            json!({"endpoint": format!("{u}/steamdata"), "api_key": "sk"}),
            Verdict::Pass,
            "",
        ),
        (
            "tencent_ims",
            json!({"secret_id": "sid", "secret_key": "skey", "endpoint": format!("{u}/tencent/ims")}),
            Verdict::Suspect,
            "",
        ),
        (
            "aliyun_v1",
            json!({"access_key_id": "ak", "access_key_secret": "sk", "endpoint": format!("{u}/green/image/scan")}),
            Verdict::Blocked,
            "porn:porn",
        ),
        (
            "aliyun_v2",
            json!({"access_key_id": "ak", "access_key_secret": "sk", "endpoint": format!("{u}/aliyun/v2")}),
            Verdict::Suspect,
            "sexy",
        ),
    ] {
        let r = build_scan(p, &opts(c))
            .expect(p)
            .scan("", png)
            .await
            .expect(p);
        assert!(
            r.verdict == v && (rsn.is_empty() || r.reason == rsn),
            "{p}: {r:?}"
        );
    }
    let mc = build_scan(
        "moderate_content",
        &opts(json!({"api_key": "mk", "endpoint": format!("{u}/moderate")})),
    )
    .expect("mc");
    assert_eq!(
        mc.scan("https://cdn.example/a.jpg", &[])
            .await
            .expect("mc")
            .verdict,
        Verdict::Blocked
    );

    let bd = build_scan("baidu", &opts(json!({"api_key": "bak", "secret_key": "bsk", "token_endpoint": format!("{u}/baidu/token"), "endpoint": format!("{u}/baidu/censor")}))).expect("bd");
    let (b1, b2) = tokio::join!(bd.scan("", png), bd.scan("", png));
    assert_eq!(b1.expect("b1").verdict, Verdict::Blocked);
    assert_eq!(b2.expect("b2").verdict, Verdict::Blocked);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn ai_all_three_providers_and_helpers() {
    assert_eq!(
        normalize_openai_base_url("https://proxy.example"),
        "https://proxy.example/v1"
    );
    assert_eq!(
        normalize_openai_base_url("https://proxy.example/v3/"),
        "https://proxy.example/v3"
    );
    assert_eq!(
        normalize_gemini_base_url("https://gem.example").expect("g"),
        "https://gem.example/v1beta"
    );
    assert!(normalize_gemini_base_url("ftp://bad").is_err());
    assert_eq!(
        parse_tags_from_text("```json\n[\"Sunset\", \"sunset\", \"Ocean\"]\n```"),
        vec!["Sunset", "Ocean"]
    );
    let sum = summarize_options(
        "ai-1",
        "Ark",
        "volcengine",
        true,
        &opts(json!({"vision_model": "v", "enhance_model": "e"})),
    );
    assert!(
        sum.provider_group == "china" && sum.capabilities == vec!["tags", "description", "enhance"]
    );

    let png = b"\x89PNG\r\n\x1a\nFAKEPNG".to_vec();
    let (b64_s, png_s) = (B64_STD.encode(&png), png.clone());
    let srv = MockServer::start(move |r| match r.path.as_str() {
        "/v1/chat/completions" | "/ark/chat/completions" => MockResponse::ok_json(r#"{"choices":[{"message":{"content":"[\"mountain\",\"lake\"]"}}]}"#),
        "/v1/images/edits" if r.header("content-type").unwrap_or("").starts_with("multipart/form-data") => MockResponse::ok_json(format!(r#"{{"data":[{{"b64_json":"{b64_s}"}}]}}"#)),
        "/ark/images/generations" if r.header("x-date").is_some() && r.header("authorization").unwrap_or("").starts_with("HMAC-SHA256 ") => MockResponse::ok_json(format!(r#"{{"data":[{{"b64_json":"{b64_s}"}}]}}"#)),
        "/v1beta/models/gemini-2.5-flash:generateContent" if r.header("x-goog-api-key") == Some("gem-key") => MockResponse::ok_json(r#"{"candidates":[{"content":{"parts":[{"text":"internal thought","thought":true},{"text":"A calm alpine lake at dawn."}]}}]}"#),
        "/v1beta/models/gemini-2.5-flash-image:generateContent" => MockResponse::ok_json(format!(r#"{{"candidates":[{{"content":{{"parts":[{{"inline_data":{{"mime_type":"image/png","data":"{b64_s}"}}}}]}}}}]}}"#)),
        "/img/out.png" => MockResponse::ok_bytes("image/png", png_s.clone()),
        _ => MockResponse::status_text(403, "rejected"),
    })
    .await;
    let u = srv.url();

    let oai = build_ai("openai_compat", &opts(json!({"api_url": u, "api_key": "sk", "vision_model": "gpt-4o", "enhance_model": "gpt-image-1"}))).expect("oai");
    assert_eq!(
        oai.generate_tags(&png, "image/png").await.expect("t"),
        vec!["mountain", "lake"]
    );
    let enh = oai
        .enhance_image(&png, "image/png", "sharpen")
        .await
        .expect("e");
    assert!(enh.mime == "image/png" && enh.image_bytes == png);

    let volc = build_ai("volcengine", &opts(json!({"api_url": format!("{u}/ark"), "access_key": "vak", "secret_key": "vsk", "vision_model": "v", "enhance_model": "e"}))).expect("v");
    assert_eq!(
        volc.generate_tags(&png, "image/png").await.expect("t"),
        vec!["mountain", "lake"]
    );
    assert_eq!(
        volc.enhance_image(&png, "image/png", "")
            .await
            .expect("e")
            .ext,
        "png"
    );

    let gem = build_ai(
        "gemini",
        &opts(json!({"api_url": u, "api_key": "gem-key", "aspect_ratio": "16:9"})),
    )
    .expect("g");
    assert_eq!(
        gem.generate_description(&png, "image/png")
            .await
            .expect("d"),
        "A calm alpine lake at dawn."
    );
    assert_eq!(
        gem.enhance_image(&png, "image/png", "")
            .await
            .expect("e")
            .image_bytes,
        png
    );
    let ssrf = fetch_image_bytes(&u, "http://169.254.169.254/latest/meta-data/").await;
    assert!(matches!(ssrf, Err(DriverError::SsrfBlocked(_))));
}
