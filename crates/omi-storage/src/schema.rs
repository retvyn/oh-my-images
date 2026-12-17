use std::sync::{Arc, OnceLock};

use serde_json::{Map, Value};

pub use omi_net::schema::{FieldOption, FieldSchema, ProviderSchema};

use crate::error::{StorageError, StorageResult};
use crate::ftp::FtpDriver;
use crate::local::LocalDriver;
use crate::s3::S3Driver;
use crate::sftp::SftpDriver;
use crate::types::{
    ALL_PROVIDERS, PROVIDER_COS, PROVIDER_FTP, PROVIDER_LOCAL, PROVIDER_OSS, PROVIDER_QINIU,
    PROVIDER_R2, PROVIDER_S3, PROVIDER_SFTP, PROVIDER_UPYUN, PROVIDER_WEBDAV, StorageDriver,
    StorageOptions,
};
use crate::upyun::UpyunDriver;
use crate::util::decode_storage_options;
use crate::webdav::WebDavDriver;

type DynDriver = Arc<dyn StorageDriver>;

const S3_TAIL: &str = r#"r|bucket|Bucket|text||my-images-bucket;;r|access_key|Access Key ID|text;;r|secret_key|Secret Access Key|password;;r|url_prefix|Public URL Prefix|text||https://cdn.example.com|Public base URL used to construct direct image links;;o|use_path_style|Force Path-Style URL|boolean|:false;;o|custom_params|Custom Put Parameters (JSON)|json|{}|{"ACL": ""}|Extra headers/parameters (e.g., disable ACL for Backblaze B2)"#;

const SPEC: &str = r#"local	Local Filesystem	Store image files directly on local server disk or mounted volume	r|root_dir|Root Directory|text|./data/uploads|./data/uploads;;r|url_prefix|Public URL Prefix|text|/i|https://img.example.com/i
s3	AWS S3 / S3-Compatible (MinIO / B2)	Standard Amazon S3, MinIO, Backblaze B2, and any S3-compatible object store	@s3:https://s3.us-east-1.amazonaws.com|us-east-1
r2	Cloudflare R2	Zero-egress Cloudflare R2 object storage via S3-compatible API	@s3:https://<account_id>.r2.cloudflarestorage.com|auto
oss	Aliyun OSS	Alibaba Cloud Object Storage Service via S3-compatible endpoint	@s3:https://oss-cn-hangzhou.aliyuncs.com|oss-cn-hangzhou
cos	Tencent Cloud COS	Tencent Cloud Object Storage via S3-compatible endpoint	@s3:https://cos.ap-shanghai.myqcloud.com|ap-shanghai
qiniu	Qiniu Kodo	Qiniu Cloud Object Storage via S3-compatible endpoint	@s3:https://s3.cn-east-1.qiniucs.com|cn-east-1
upyun	Upyun USS	Upyun Storage Service via REST API	r|bucket|Service Name (Bucket)|text;;r|operator|Operator Name|text;;r|password|Operator Password|password;;o|endpoint|API Endpoint|text|https://v0.api.upyun.com|https://v0.api.upyun.com;;r|url_prefix|Public URL Prefix|text||https://cdn.example.com
sftp	SFTP (SSH)	Remote Linux/POSIX storage over SSH SFTP protocol	r|host|Host|text||sftp.example.com;;r|port|Port|number|:22;;r|username|Username|text;;o|password|Password|password|||Optional if Private Key is configured;;o|private_key|SSH Private Key (PEM)|pem_file;;o|passphrase|Private Key Passphrase|password;;r|host_key|SSH Host Public Key or SHA256 Fingerprint|text||SHA256:... or ssh-ed25519 AAAA...;;r|root_dir|Remote Root Directory|text|/var/www/uploads;;r|url_prefix|Public URL Prefix|text||https://static.example.com
ftp	FTP / FTPS	Legacy FTP or explicit FTPS remote file storage	r|host|Host|text||ftp.example.com;;r|port|Port|number|:21;;r|username|Username|text;;r|password|Password|password;;o|use_tls|Enable Explicit TLS (FTPS)|boolean|:false;;r|root_dir|Remote Root Directory|text|/uploads;;r|url_prefix|Public URL Prefix|text||https://static.example.com
webdav	WebDAV	HTTP/HTTPS WebDAV storage backend	r|endpoint|WebDAV URL|text||https://dav.example.com/dav;;r|username|Username|text;;r|password|Password|password;;o|root_dir|Remote Prefix|text|/;;r|url_prefix|Public URL Prefix|text||https://cdn.example.com"#;

fn parse_fields(spec: &str) -> Vec<FieldSchema> {
    let expanded;
    let body = if let Some(rest) = spec.strip_prefix("@s3:") {
        let (ep, reg) = rest.split_once('|').unwrap_or((rest, ""));
        expanded = format!(
            "r|endpoint|Endpoint|text||{ep}|S3-compatible API endpoint URL;;r|region|Region|text|{reg}|{reg};;{S3_TAIL}"
        );
        expanded.as_str()
    } else {
        spec
    };
    omi_net::schema::parse_field_schemas(body)
}

pub fn cached_schemas() -> &'static [ProviderSchema] {
    static CACHE: OnceLock<Vec<ProviderSchema>> = OnceLock::new();
    CACHE.get_or_init(|| {
        SPEC.lines()
            .map(|line| {
                let mut it = line.split('\t');
                let mut n = || it.next().unwrap_or("");
                let (p, name, desc, spec) = (n(), n(), n(), n());
                ProviderSchema {
                    provider: p.into(),
                    category: None,
                    name: name.into(),
                    description: desc.into(),
                    fields: parse_fields(spec),
                }
            })
            .collect()
    })
}

pub fn list_schemas() -> Vec<ProviderSchema> {
    cached_schemas().to_vec()
}
pub fn get_schema(kind: &str) -> Option<ProviderSchema> {
    cached_schemas()
        .iter()
        .find(|s| s.provider.eq_ignore_ascii_case(kind.trim()))
        .cloned()
}
pub fn is_valid_provider(kind: &str) -> bool {
    ALL_PROVIDERS
        .iter()
        .any(|p| p.eq_ignore_ascii_case(kind.trim()))
}

pub fn build_driver(kind: &str, opts: StorageOptions) -> StorageResult<DynDriver> {
    let norm = kind.trim().to_ascii_lowercase();
    match norm.as_str() {
        PROVIDER_LOCAL => Ok(Arc::new(LocalDriver::new(opts)?)),
        PROVIDER_S3 | PROVIDER_R2 | PROVIDER_OSS | PROVIDER_COS => {
            Ok(Arc::new(S3Driver::new(&norm, opts)?))
        }
        PROVIDER_QINIU => Ok(Arc::new(S3Driver::new_qiniu(opts)?)),
        PROVIDER_UPYUN => Ok(Arc::new(UpyunDriver::new(opts)?)),
        PROVIDER_SFTP => Ok(Arc::new(SftpDriver::new(opts)?)),
        PROVIDER_FTP => Ok(Arc::new(FtpDriver::new(opts)?)),
        PROVIDER_WEBDAV => Ok(Arc::new(WebDavDriver::new(opts)?)),
        _ => Err(StorageError::UnsupportedProvider(kind.to_owned())),
    }
}
pub fn build_from_map(kind: &str, raw: &Map<String, Value>) -> StorageResult<DynDriver> {
    build_driver(kind, decode_storage_options(raw)?)
}
