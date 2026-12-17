use std::collections::HashMap;
use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{Stream, TryStreamExt};
use serde::{Deserialize, Serialize};

use crate::error::{StorageError, StorageResult};

macro_rules! str_consts { ($($n:ident = $v:literal),+ $(,)?) => { $(pub const $n: &str = $v;)+ }; }
macro_rules! pub_dto {
    ($(#[$m:meta])* $n:ident => $($body:tt)*) => { pub_dto!(@a $(#[$m])* $n {} $($body)*); };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* }) => { $(#[$m])* pub struct $n { $($o)* } };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } @s $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* #[serde(skip_serializing_if = "String::is_empty")] pub $f: $t, } $($($r)*)?);
    };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } @b $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* #[serde(skip_serializing_if = "std::ops::Not::not")] pub $f: $t, } $($($r)*)?);
    };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } @n $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* #[serde(skip_serializing_if = "Option::is_none")] pub $f: $t, } $($($r)*)?);
    };
    (@a $(#[$m:meta])* $n:ident { $($o:tt)* } $(#[$fm:meta])* $f:ident : $t:ty $(, $($r:tt)*)?) => {
        pub_dto!(@a $(#[$m])* $n { $($o)* $(#[$fm])* pub $f: $t, } $($($r)*)?);
    };
}
macro_rules! storage_meta {
    (@field $f:ident $(, $tag:ident)*) => {
        fn provider(&self) -> &str { &self.$f }
        fn public_url(&self, key: &str) -> String { crate::util::join_public_url(&self.url_prefix, key) }
        $(storage_meta!(@ $tag);)*
    };
    ($prov:expr $(, $tag:ident)*) => {
        fn provider(&self) -> &str { $prov }
        fn public_url(&self, key: &str) -> String { crate::util::join_public_url(&self.url_prefix, key) }
        $(storage_meta!(@ $tag);)*
    };
    (@ multipart) => { fn as_multipart(&self) -> Option<&dyn crate::types::MultipartUploader> { Some(self) } };
    (@ local) => { fn as_local(&self) -> Option<&crate::LocalDriver> { Some(self) } };
}
pub(crate) use storage_meta;

str_consts! {
    PROVIDER_LOCAL = "local", PROVIDER_S3 = "s3", PROVIDER_R2 = "r2", PROVIDER_OSS = "oss",
    PROVIDER_COS = "cos", PROVIDER_QINIU = "qiniu", PROVIDER_UPYUN = "upyun",
    PROVIDER_SFTP = "sftp", PROVIDER_FTP = "ftp", PROVIDER_WEBDAV = "webdav",
}
pub const ALL_PROVIDERS: [&str; 10] = [
    PROVIDER_LOCAL,
    PROVIDER_S3,
    PROVIDER_R2,
    PROVIDER_OSS,
    PROVIDER_COS,
    PROVIDER_QINIU,
    PROVIDER_UPYUN,
    PROVIDER_SFTP,
    PROVIDER_FTP,
    PROVIDER_WEBDAV,
];

pub type ByteStream = Pin<Box<dyn Stream<Item = StorageResult<Bytes>> + Send + 'static>>;

pub_dto! { #[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)] ObjectInfo => key: String, size: u64, content_type: String, etag: String }
pub_dto! { #[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)] ListResult => objects: Vec<ObjectInfo>, next_continuation_token: Option<String>, is_truncated: bool }
pub_dto! { #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] CompletedPart => part_number: u32, etag: String }
pub_dto! {
    #[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)] #[serde(default)] StorageOptions =>
    @s root_dir: String, @s url_prefix: String, @s endpoint: String, @s region: String, @s bucket: String,
    @s access_key: String, @s secret_key: String, @b use_path_style: bool,
    #[serde(skip_serializing_if = "HashMap::is_empty")] custom_params: HashMap<String, String>,
    @s operator: String, @s host: String, #[serde(skip_serializing_if = "is_zero_u16")] port: u16,
    @s username: String, @s password: String, @s private_key: String, @s passphrase: String,
    @s host_key: String, @b use_tls: bool
}
impl std::fmt::Debug for StorageOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mask = |s: &str| if s.is_empty() { "" } else { "[REDACTED]" };
        let mut param_keys: Vec<&str> = self.custom_params.keys().map(String::as_str).collect();
        param_keys.sort_unstable();
        f.debug_struct("StorageOptions")
            .field("root_dir", &self.root_dir)
            .field("url_prefix", &self.url_prefix)
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .field("access_key", &mask(&self.access_key))
            .field("secret_key", &mask(&self.secret_key))
            .field("use_path_style", &self.use_path_style)
            .field("custom_param_keys", &param_keys)
            .field("operator", &self.operator)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &mask(&self.password))
            .field("private_key", &mask(&self.private_key))
            .field("passphrase", &mask(&self.passphrase))
            .field("host_key", &self.host_key)
            .field("use_tls", &self.use_tls)
            .finish()
    }
}
fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

#[async_trait]
pub trait StorageDriver: Send + Sync {
    fn provider(&self) -> &str;
    async fn put(&self, key: &str, data: Bytes, content_type: &str) -> StorageResult<()>;
    async fn put_if_absent(
        &self,
        key: &str,
        data: Bytes,
        content_type: &str,
    ) -> StorageResult<bool> {
        if self.exists(key).await? {
            return Ok(false);
        }
        self.put(key, data, content_type).await?;
        Ok(true)
    }
    async fn put_stream(
        &self,
        key: &str,
        stream: ByteStream,
        _size: Option<u64>,
        content_type: &str,
    ) -> StorageResult<()> {
        self.put(key, collect_stream(stream).await?, content_type)
            .await
    }
    async fn get(&self, key: &str) -> StorageResult<(ByteStream, ObjectInfo)>;
    async fn get_bytes(&self, key: &str) -> StorageResult<(Bytes, ObjectInfo)> {
        let (stream, info) = self.get(key).await?;
        Ok((collect_stream(stream).await?, info))
    }
    async fn stat(&self, key: &str) -> StorageResult<ObjectInfo>;
    async fn exists(&self, key: &str) -> StorageResult<bool> {
        match self.stat(key).await {
            Ok(_) => Ok(true),
            Err(StorageError::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }
    async fn delete(&self, key: &str) -> StorageResult<()>;
    async fn list(
        &self,
        prefix: &str,
        continuation_token: Option<&str>,
        max_keys: usize,
    ) -> StorageResult<ListResult>;
    fn public_url(&self, key: &str) -> String;
    async fn signed_url(&self, key: &str, _ttl: Duration) -> StorageResult<String> {
        Ok(self.public_url(&crate::util::clean_key(key)?))
    }
    async fn presign_get(&self, key: &str, ttl: Duration) -> StorageResult<String> {
        self.signed_url(key, ttl).await
    }
    async fn test_connection(&self) -> StorageResult<()>;
    fn as_multipart(&self) -> Option<&dyn MultipartUploader> {
        None
    }
    fn as_local(&self) -> Option<&crate::LocalDriver> {
        None
    }
}

#[async_trait]
pub trait MultipartUploader: Send + Sync {
    async fn initiate_multipart(&self, key: &str, content_type: &str) -> StorageResult<String>;
    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_num: u32,
        data: Bytes,
    ) -> StorageResult<String>;
    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[CompletedPart],
    ) -> StorageResult<()>;
    async fn abort_multipart(&self, key: &str, upload_id: &str) -> StorageResult<()>;
}

pub async fn collect_stream(mut stream: ByteStream) -> StorageResult<Bytes> {
    let Some(first) = stream.try_next().await? else {
        return Ok(Bytes::new());
    };
    let Some(second) = stream.try_next().await? else {
        return Ok(first);
    };
    let mut buf = Vec::with_capacity(first.len() + second.len());
    buf.extend_from_slice(&first);
    buf.extend_from_slice(&second);
    while let Some(chunk) = stream.try_next().await? {
        buf.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buf))
}

pub async fn collect_stream_capped(
    mut stream: ByteStream,
    max_bytes: usize,
) -> StorageResult<Bytes> {
    if max_bytes == 0 {
        return collect_stream(stream).await;
    }
    let Some(first) = stream.try_next().await? else {
        return Ok(Bytes::new());
    };
    if first.len() >= max_bytes {
        return Ok(first.slice(..max_bytes));
    }
    let Some(second) = stream.try_next().await? else {
        return Ok(first);
    };
    let mut buf = Vec::with_capacity((first.len() + second.len()).min(max_bytes));
    buf.extend_from_slice(&first);
    let take = max_bytes.saturating_sub(buf.len()).min(second.len());
    buf.extend_from_slice(&second[..take]);
    while buf.len() < max_bytes
        && let Some(chunk) = stream.try_next().await?
    {
        let take = max_bytes.saturating_sub(buf.len()).min(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
    }
    Ok(Bytes::from(buf))
}

/// Collects a `ByteStream` strictly bounded to `max_bytes`, returning `StorageError::TooLarge`
/// if more than `max_bytes` bytes are yielded (never silently truncating).
pub async fn collect_stream_strict(
    mut stream: ByteStream,
    max_bytes: usize,
) -> StorageResult<Bytes> {
    let mut buf = Vec::new();
    while let Some(chunk) = stream.try_next().await? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(StorageError::TooLarge { limit: max_bytes });
        }
        if buf.is_empty() && chunk.len() == max_bytes {
            // Still must probe next chunk to detect overflow.
            buf.extend_from_slice(&chunk);
            continue;
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buf))
}

pub fn bytes_to_stream(data: Bytes) -> ByteStream {
    Box::pin(futures_util::stream::once(async move { Ok(data) }))
}
