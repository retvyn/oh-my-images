use std::collections::BTreeMap;
use std::sync::OnceLock;

pub use omi_net::schema::{FieldOption, FieldSchema, ProviderSchema};

const SCAN: &str = "r|mode|Execution Mode|select|async|||Asynchronous (Non-blocking Queue)=async;Synchronous (Check Before Return)=sync;;r|suspect_action|Suspect Verdict Action|select|manual_review|||Quarantine for Manual Review=manual_review;Escalate to LLM Second Review=llm_review;;o|llm_review_driver_id|LLM Reviewer Driver ID|text|||Optional vision scan driver invoked when cloud verdict is suspect;;r|blocked_action|Blocked Verdict Action|select|quarantine|||Move to Quarantine=quarantine;Delete Immediately=delete;;";
const AI_P: &str = r#";;o|prompt_templates|Prompt Templates (JSON)|json|{"tags":"Return comma-separated tags","description":"Describe this image concisely"}"#;
const MFROM: &str = ";;r|from_name|From Name|text;;r|from_address|From Email Address|text";

// Tab-separated rows: category \t provider \t name \t description \t fields_spec
const SPEC: &str = r#"handle	omi_rust	Rust SIMD Media Engine	Upload-time transcoding, resizing, EXIF stripping, thumbnailing, and watermarking via omi-media-engine	o|max_width|Max Width (px)|number|:0||0 preserves original width;;o|max_height|Max Height (px)|number|:0||0 preserves original height;;o|fit|Resize Fit Mode|select|scale-down|||Scale Down Only=scale-down;Contain=contain;Cover (Crop)=cover;Fill (Stretch)=fill;;o|target_format|Target Format|select|:""|||Keep Original Format=;WebP=webp;AVIF=avif;JPEG=jpeg;PNG=png;;o|quality|Encoding Quality (1-100)|number|:75;;o|strip_exif|Strip Privacy EXIF Metadata|boolean|:true;;o|watermark_type|Watermark Type|select|none|||Disabled=none;Text Watermark=text;Image Watermark=image;;o|watermark_text|Watermark Text|text||© Oh-My-Images;;o|watermark_image_base64|Watermark Image (Base64 PNG)|textarea;;o|watermark_position|Watermark Position|select|bottom-right|||Top Left=top-left;Top Center=top-center;Top Right=top-right;Center Left=center-left;Center=center;Center Right=center-right;Bottom Left=bottom-left;Bottom Center=bottom-center;Bottom Right=bottom-right;Full-Image Tile=tile;;o|watermark_opacity|Watermark Opacity (0.0-1.0)|number|:0.5;;o|watermark_angle|Watermark Rotation Angle (deg)|number|:-30;;o|watermark_font_size|Watermark Font Size (px)|number|:24
process	omi_cloud	Dynamic Cloud Processing	On-the-fly URL image transformation (?w=&h=&fmt=&q=) with singleflight deduplication and cache quota	r|allowed_params|Allowed Query Params|tags|:["w","h","fit","fmt","q"];;o|require_hmac_signature|Require HMAC URL Signature|boolean|:false;;r|cache_ttl|Cache TTL|duration|:86400;;r|max_cache_bytes|Max Cache Disk Quota|capacity|:1073741824
scan	openai_vision	OpenAI-Compatible Vision Moderation	Uses OpenAI Chat Completions (/chat/completions, Authorization: Bearer, image_url). Works with OpenAI GPT-4o, Qwen-VL, or OpenAI-compatible gateways/proxies (NOT native Anthropic or native Gemini REST endpoints directly)	r|api_url|API Base URL|text||https://api.openai.com/v1;;r|api_key|API Key|password;;r|model|Vision Model ID|text|gpt-4o-mini;;o|prompt|Moderation System Prompt|textarea
scan	aliyun_v1	Aliyun Green v1	Alibaba Cloud Content Security v1 image moderation	r|access_key_id|AccessKey ID|text;;r|access_key_secret|AccessKey Secret|password;;r|region|Region|text|cn-shanghai;;r|scenes|Detection Scenes|tags|:["porn","terrorism"]
scan	aliyun_v2	Aliyun Green v2 (CIP)	Alibaba Cloud Content Security 2.0 enhanced image moderation	r|access_key_id|AccessKey ID|text;;r|access_key_secret|AccessKey Secret|password;;r|region|Region|text|cn-shanghai;;r|service|Service Code|text|baselineCheck
scan	tencent_ims	Tencent Cloud IMS	Tencent Cloud Image Moderation System	r|secret_id|SecretId|text;;r|secret_key|SecretKey|password;;r|region|Region|text|ap-guangzhou;;o|biz_type|BizType|text
scan	baidu	Baidu AI Content Censor	Baidu Cloud image content censorship API	r|api_key|API Key|text;;r|secret_key|Secret Key|password
scan	nsfwjs	Self-Hosted NSFWJS	Open-source self-hosted NSFWJS classification service	r|endpoint|Service Endpoint|text||http://nsfwjs:3000/classify;;r|suspect_threshold|Suspect Threshold (0-1)|number|:0.45;;r|block_threshold|Block Threshold (0-1)|number|:0.75
scan	moderate_content	ModerateContent	ModerateContent.com remote image rating API	r|api_key|API Key|password
scan	steamdata	SteamData / Custom Webhook	External HTTP content moderation adapter	r|endpoint|API Endpoint|text;;r|api_key|API Key / Bearer Token|password
ai	openai_compat	OpenAI-Compatible Vision & Enhance	Auto-tagging, alt descriptions, and image-to-image enhancement via any OpenAI-compatible API	r|provider_group|Provider Group|select|global|||Global=global;China=china;Other / Custom=other;;r|api_url|API Base URL (with /v1)|text||https://api.openai.com/v1;;r|api_key|API Key|password;;r|vision_model|Vision Model ID|text||gpt-4o;;o|enhance_model|Image Enhance Model ID|text||gpt-image-1
ai	volcengine	Volcengine Ark / Visual Enhance	Volcengine Ark vision & image-to-image enhancement keeping original aspect ratio	r|api_url|Endpoint URL|text|https://ark.cn-beijing.volces.com/api/v3;;r|api_key|API Key|password;;r|vision_model|Vision Endpoint ID|text;;o|enhance_model|Enhance Endpoint ID|text
ai	gemini	Google Gemini (Nano Banana)	Native Gemini generateContent API for vision auto-tagging, alt descriptions, and Nano Banana image enhancement	o|api_url|API Base URL|text|https://generativelanguage.googleapis.com/v1beta|https://generativelanguage.googleapis.com/v1beta;;r|api_key|Gemini API Key|password;;o|vision_model|Vision Model ID|text|gemini-2.5-flash|gemini-2.5-flash;;o|enhance_model|Enhance Model ID (Nano Banana)|text|gemini-2.5-flash-image|gemini-2.5-flash-image;;o|aspect_ratio|Output Aspect Ratio|select|:""|||Default / Auto=;1:1=1:1;4:3=4:3;3:4=3:4;16:9=16:9;9:16=9:16;3:2=3:2;2:3=2:3
payment	alipay	Alipay (Open Platform)	Alipay Web/Wap/Face-to-Face payment gateway (RSA2)	r|app_id|App ID|text;;r|private_key_pem|Merchant Private Key (PEM)|pem_file;;r|alipay_public_key_pem|Alipay Public Key (PEM)|pem_file;;o|sandbox|Sandbox Mode|boolean|:false;;o|notify_url|Webhook Notify URL|text;;r|currency|Currency|text|CNY
payment	wechat_v3	WeChat Pay v3	WeChat Pay API v3 Native / JSAPI / H5 gateway	r|mch_id|Merchant ID (mchid)|text;;r|app_id|App ID|text;;r|api_v3_key|API v3 Key (32 chars)|password;;r|cert_serial_no|Merchant Cert Serial No|text;;r|private_key_pem|Merchant Private Key (PEM)|pem_file;;r|platform_cert_pem|WeChat Platform Public Key / Cert (PEM)|pem_file;;o|notify_url|Webhook Notify URL|text;;r|currency|Currency|text|CNY
payment	unionpay	China UnionPay	UnionPay gateway requiring both middle and sign certificates for webhook verification	r|mer_id|Merchant ID|text;;r|sign_cert_pem|Signing Certificate (PEM)|pem_file;;r|sign_key_pem|Signing Private Key (PEM)|pem_file;;r|middle_cert_pem|UnionPay Middle Certificate (PEM)|pem_file|||Mandatory for verifying UnionPay callback certificate chains;;o|root_cert_pem|UnionPay Root Certificate (PEM)|pem_file;;o|sandbox|Sandbox Mode|boolean|:false;;r|currency|Currency|text|CNY
payment	paypal_v2	PayPal Checkout v2	PayPal REST Orders v2 with explicit Capture confirmation	r|client_id|Client ID|text;;r|client_secret|Client Secret|password;;r|webhook_id|Webhook ID|text;;o|sandbox|Sandbox Mode|boolean|:false;;r|currency|Currency|text|USD;;o|exchange_rate|Exchange Rate (per 1 Base Currency)|number|:1
payment	stripe	Stripe Checkout	Stripe Checkout Sessions & signed webhook verification	r|secret_key|Secret Key (sk_...)|password;;r|webhook_secret|Webhook Signing Secret (whsec_...)|password;;r|currency|Currency|text|USD;;o|exchange_rate|Exchange Rate|number|:1
payment	epay	Epay (易支付)	Standard Epay aggregator payment gateway (supports multi-channel aggregation)	r|api_url|Gateway URL|text||https://pay.example.com;;r|pid|Merchant PID|text;;r|key|Merchant Secret Key|password;;r|pay_type|Default Channel Type|select|alipay|||Alipay=alipay;WeChat Pay=wxpay;QQ Pay=qqpay;;o|pay_types|Enabled Channels|tags|:["alipay","wxpay"];;o|custom_channels|Custom Channels (JSON)|json|{}||Map of channel_code -> display label (e.g. {"usdt":"USDT"});;r|currency|Currency|text|CNY
mail	smtp	SMTP	Standard SMTP / SMTPS / STARTTLS mail server	r|host|SMTP Host|text||smtp.example.com;;r|port|Port|number|:587;;r|username|Username|text;;r|password|Password|password;;r|encryption|Encryption|select|starttls|||STARTTLS=starttls;Implicit TLS (SSL)=tls;None=none;;r|from_name|From Name|text|Oh-My-Images;;r|from_address|From Email Address|text||no-reply@example.com
mail	mailgun	Mailgun	Mailgun transactional email HTTP API	r|domain|Sending Domain|text;;r|api_key|API Key|password;;r|region|Region|select|us|||US (api.mailgun.net)=us;EU (api.eu.mailgun.net)=eu
mail	postmark	Postmark	Postmark transactional email API	r|server_token|Server API Token|password
mail	ses	Amazon SES	AWS Simple Email Service v2 API	r|region|AWS Region|text|us-east-1;;r|access_key|Access Key ID|text;;r|secret_key|Secret Access Key|password
sms	aliyun_sms	Aliyun SMS	Alibaba Cloud Dysmsapi verification SMS	r|access_key_id|AccessKey ID|text;;r|access_key_secret|AccessKey Secret|password;;r|sign_name|Signature Name|text;;r|template_code|Template Code|text
sms	tencent_sms	Tencent Cloud SMS	Tencent Cloud SMS v3 verification API	r|secret_id|SecretId|text;;r|secret_key|SecretKey|password;;r|sdk_app_id|SmsSdkAppId|text;;r|sign_name|Sign Name|text;;r|template_id|Template ID|text
sms	qiniu_sms	Qiniu SMS	Qiniu Cloud SMS API	r|access_key|AccessKey|text;;r|secret_key|SecretKey|password;;r|template_id|Template ID|text
sms	volcengine_sms	Volcengine SMS	Volcengine Cloud SMS gateway	r|access_key|AccessKey|text;;r|secret_key|SecretKey|password;;r|sms_account|SMS Account|text;;r|sign|Signature|text;;r|template_id|Template ID|text
sms	smsbao	SMSBao (短信宝)	SMSBao HTTP SMS gateway	r|username|Username|text;;r|api_key|API Key / MD5 Password|password;;r|sign|Signature Prefix|text||【OhMyImages】
sms	http_template	Declarative HTTP SMS Template	Flexible HTTP template supporting {{phone}} and {{code}} placeholders	r|method|HTTP Method|select|POST|||POST=POST;GET=GET;;r|url_template|URL Template|text||https://sms.example.com/send;;o|headers|HTTP Headers (JSON)|json|{"Content-Type":"application/json"};;o|body_template|Body Template|textarea||{"phone":"{{phone}}","code":"{{code}}"}
oauth	oidc	Generic OAuth2 / OIDC	Universal OAuth2 & OpenID Connect with Discovery, PKCE S256, and nested userinfo field mapping	o|discovery_url|OIDC Discovery URL|text||https://idp.example.com/.well-known/openid-configuration;;r|auth_url|Authorization URL|text;;r|token_url|Token URL|text;;r|userinfo_url|UserInfo URL|text;;r|client_id|Client ID|text;;r|client_secret|Client Secret|password;;r|auth_method|Token Auth Method|select|post|||client_secret_post=post;client_secret_basic=basic;;o|pkce|Enable PKCE (S256)|boolean|:true;;r|scopes|Scopes|tags|:["openid","profile","email"];;o|field_mapping|UserInfo Field Mapping (JSON)|json|{"uid":"sub","username":"preferred_username","email":"email","nickname":"name","avatar":"picture"}||Supports dotted paths like data.user.id;;o|icon_url|Provider Icon URL|text
oauth	github	GitHub OAuth	Sign in with GitHub account	r|client_id|Client ID|text;;r|client_secret|Client Secret|password;;o|scopes|Scopes|tags|:["read:user","user:email"]
oauth	qq	QQ Connect	Sign in with Tencent QQ Connect	r|app_id|App ID|text;;r|app_key|App Key|password
oauth	rainbow	Rainbow Aggregate Login (彩虹聚合)	Rainbow aggregate social login bridge (supports multi-channel aggregation with session type lock)	r|api_url|Gateway URL|text||https://login.example.com;;r|app_id|App ID|text;;r|app_key|App Key|password;;r|login_type|Default Login Type|select|qq|||QQ=qq;WeChat=wx;Alipay=alipay;Weibo=sina;;o|login_types|Enabled Login Types|tags|:["qq","wx","alipay"]"#;

fn cached_schemas() -> &'static BTreeMap<String, Vec<ProviderSchema>> {
    static CACHE: OnceLock<BTreeMap<String, Vec<ProviderSchema>>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut map: BTreeMap<String, Vec<ProviderSchema>> = BTreeMap::new();
        for line in SPEC.lines() {
            let mut it = line.split('\t');
            let mut n = || it.next().unwrap_or("");
            let (cat, p, name, desc, spec) = (n(), n(), n(), n(), n());
            let pre = if cat == "scan" { SCAN } else { "" };
            let sfx = match (cat, p) {
                ("ai", "openai_compat" | "gemini") => AI_P,
                ("mail", "mailgun" | "postmark" | "ses") => MFROM,
                _ => "",
            };
            map.entry(cat.into()).or_default().push(ProviderSchema {
                provider: p.into(),
                category: Some(cat.into()),
                name: name.into(),
                description: desc.into(),
                fields: omi_net::schema::parse_field_schemas(&format!("{pre}{spec}{sfx}")),
            });
        }
        map
    })
}

pub fn driver_schemas() -> &'static BTreeMap<String, Vec<ProviderSchema>> {
    cached_schemas()
}
pub fn get_provider_schema(category: &str, provider: &str) -> Option<ProviderSchema> {
    let p = provider.trim();
    cached_schemas()
        .get(&category.trim().to_ascii_lowercase())?
        .iter()
        .find(|s| s.provider.eq_ignore_ascii_case(p))
        .cloned()
}
