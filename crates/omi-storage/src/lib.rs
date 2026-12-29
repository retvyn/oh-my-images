//! Pure-Rust storage driver abstraction, schema registry, secret helpers,
//! and all 10 storage backends for Oh-My-Images:
//! `local`, `s3`, `r2`, `oss`, `cos`, `qiniu`, `upyun`, `sftp`, `ftp`, `webdav`.

pub mod error;
pub mod ftp;
pub mod local;
pub mod s3;
pub mod schema;
pub mod sftp;
pub mod types;
pub mod upyun;
pub mod util;
pub mod webdav;

pub use error::{StorageError, StorageResult};
pub use ftp::FtpDriver;
pub use local::LocalDriver;
pub use omi_net::set_allow_storage_loopback_dns;
pub use s3::S3Driver;
pub use schema::{
    FieldOption, FieldSchema, ProviderSchema, build_driver, build_from_map, cached_schemas,
    get_schema, is_valid_provider, list_schemas,
};
pub use sftp::{HostKeyVerifier, SftpDriver};
pub use types::{
    ALL_PROVIDERS, ByteStream, CompletedPart, ListResult, MultipartUploader, ObjectInfo,
    PROVIDER_COS, PROVIDER_FTP, PROVIDER_LOCAL, PROVIDER_OSS, PROVIDER_QINIU, PROVIDER_R2,
    PROVIDER_S3, PROVIDER_SFTP, PROVIDER_UPYUN, PROVIDER_WEBDAV, StorageDriver, StorageOptions,
    bytes_to_stream, collect_stream, collect_stream_capped, collect_stream_strict,
};
pub use upyun::UpyunDriver;
pub use util::{
    SECRET_MASK_SENTINEL, STORAGE_SECRET_FIELDS, clean_key, decode_storage_options, file_etag,
    is_storage_secret_field, join_public_url, mask_storage_options, merge_storage_secrets,
    mime_from_ext, norm_root_dir, remote_path, sort_parts, validate_bucket_name,
    validate_list_prefix, validate_root_dir, validate_storage_options, validate_url_prefix,
};
pub use webdav::WebDavDriver;
