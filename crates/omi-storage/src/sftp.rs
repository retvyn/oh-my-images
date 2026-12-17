use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD as B64_NO_PAD;
use bytes::{Bytes, BytesMut};
use futures_util::TryStreamExt;
use russh::client;
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, decode_secret_key};
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpClientError;
use russh_sftp::protocol::StatusCode as SftpStatusCode;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex as AsyncMutex;

use crate::error::{StorageError, StorageResult};
use crate::types::{
    ByteStream, ListResult, ObjectInfo, PROVIDER_SFTP, StorageDriver, StorageOptions, storage_meta,
};
use crate::util::*;

const SFTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SFTP_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const SFTP_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);

struct SharedSftp {
    handle: client::Handle<SftpHandler>,
    sftp: SftpSession,
}

fn is_sftp_transport_err(sess: &SharedSftp, e: &SftpClientError) -> bool {
    sess.handle.is_closed() || !matches!(e, SftpClientError::Status(_))
}

fn is_op_unsupported(e: &SftpClientError) -> bool {
    matches!(e, SftpClientError::Status(s) if s.status_code == SftpStatusCode::OpUnsupported)
}

macro_rules! sftp_op {
    ($self:expr, |$sftp:ident| $body:expr) => {{
        let (sess, reused) = $self.acquire().await?;
        let first = {
            let $sftp = &sess.sftp;
            $body
        };
        match first {
            Err(e) if reused && is_sftp_transport_err(&sess, &e) => {
                $self.invalidate(&sess).await;
                let (sess, _) = $self.acquire().await?;
                let second = {
                    let $sftp = &sess.sftp;
                    $body
                };
                (sess, second)
            }
            res => (sess, res),
        }
    }};
}

fn is_no_such_file(e: &SftpClientError) -> bool {
    matches!(e, SftpClientError::Status(s) if s.status_code == SftpStatusCode::NoSuchFile)
}
trait SftpErr<T> {
    fn serr(self, op: &str, path: &str) -> StorageResult<T>;
}
impl<T> SftpErr<T> for Result<T, SftpClientError> {
    fn serr(self, op: &str, path: &str) -> StorageResult<T> {
        self.map_err(|e| {
            if is_no_such_file(&e) {
                StorageError::NotFound
            } else {
                StorageError::backend(PROVIDER_SFTP, format!("{op} {path}: {e}"))
            }
        })
    }
}

#[derive(Debug, Clone)]
pub enum HostKeyVerifier {
    Sha256Fingerprint(String),
    PublicKey(PublicKey),
}

impl HostKeyVerifier {
    pub fn parse(raw: &str) -> StorageResult<Self> {
        let s = raw.trim();
        bail_cfg!(!s.is_empty(), "storage/sftp: host_key is required");
        if s.len() >= 7 && s[..7].eq_ignore_ascii_case("SHA256:") {
            let b64 = s[7..].trim().trim_end_matches('=');
            bail_cfg!(!b64.is_empty(), "storage/sftp: invalid SHA256 fingerprint");
            let dec = B64_NO_PAD
                .decode(b64)
                .map_err(|_| inv_cfg("storage/sftp: invalid SHA256 encoding"))?;
            bail_cfg!(
                dec.len() == 32,
                "storage/sftp: SHA256 fingerprint must be 32 bytes"
            );
            return Ok(Self::Sha256Fingerprint(format!("SHA256:{b64}")));
        }
        PublicKey::from_openssh(s)
            .map(Self::PublicKey)
            .map_err(|e| inv_cfg(format!("storage/sftp: invalid host_key: {e}")))
    }

    pub fn verify(&self, server_key: &PublicKey) -> StorageResult<()> {
        let eq = |a: &[u8], b: &[u8]| a.len() == b.len() && bool::from(a.ct_eq(b));
        let mm = StorageError::HostKeyMismatch;
        match self {
            Self::Sha256Fingerprint(exp) => {
                let got = server_key.fingerprint(HashAlg::Sha256).to_string();
                ensure!(
                    eq(got.as_bytes(), exp.as_bytes()),
                    mm(format!("sftp host key mismatch: got {got}, expected {exp}"))
                );
            }
            Self::PublicKey(ek) => {
                let gb = server_key
                    .to_bytes()
                    .map_err(|e| mm(format!("encode server key: {e}")))?;
                let eb = ek
                    .to_bytes()
                    .map_err(|e| mm(format!("encode expected key: {e}")))?;
                let (gf, ef) = (
                    server_key.fingerprint(HashAlg::Sha256),
                    ek.fingerprint(HashAlg::Sha256),
                );
                ensure!(
                    eq(&gb, &eb),
                    mm(format!("sftp host key mismatch: got {gf}, expected {ef}"))
                );
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct SftpDriver {
    host: String,
    port: u16,
    username: String,
    password: Option<String>,
    private_key: Option<Arc<PrivateKey>>,
    host_key_verifier: HostKeyVerifier,
    root_dir: String,
    url_prefix: String,
    config: Arc<client::Config>,
    pool: Arc<AsyncMutex<Option<Arc<SharedSftp>>>>,
    dirs: DirCache,
}

impl fmt::Debug for SftpDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SftpDriver")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("root_dir", &self.root_dir)
            .finish_non_exhaustive()
    }
}

impl SftpDriver {
    pub fn new(opts: StorageOptions) -> StorageResult<Self> {
        let (host, username, port) = parse_host_user_port(&opts, 22, PROVIDER_SFTP)?;
        let private_key = (!opts.private_key.trim().is_empty())
            .then(|| {
                let pass = (!opts.passphrase.is_empty()).then_some(opts.passphrase.as_str());
                decode_secret_key(&opts.private_key, pass)
                    .map(Arc::new)
                    .map_err(|e| inv_cfg(format!("storage/sftp: private_key: {e}")))
            })
            .transpose()?;
        let password = (!opts.password.is_empty()).then_some(opts.password);
        bail_cfg!(
            private_key.is_some() || password.is_some(),
            "storage/sftp: password or private_key required"
        );
        let host_key_verifier = HostKeyVerifier::parse(&opts.host_key)?;
        let root_dir = validate_root_dir(PROVIDER_SFTP, &opts.root_dir)?;
        let url_prefix = validate_url_prefix(PROVIDER_SFTP, &opts.url_prefix)?;
        let config = Arc::new(client::Config {
            inactivity_timeout: Some(SFTP_IDLE_TIMEOUT),
            keepalive_interval: Some(SFTP_KEEPALIVE_INTERVAL),
            ..Default::default()
        });
        Ok(Self {
            host,
            port,
            username,
            password,
            private_key,
            host_key_verifier,
            root_dir,
            url_prefix,
            config,
            pool: Arc::new(AsyncMutex::new(None)),
            dirs: DirCache::default(),
        })
    }

    pub fn host_key_verifier(&self) -> &HostKeyVerifier {
        &self.host_key_verifier
    }

    async fn acquire(&self) -> StorageResult<(Arc<SharedSftp>, bool)> {
        let mut slot = self.pool.lock().await;
        if let Some(s) = slot.as_ref()
            && !s.handle.is_closed()
        {
            return Ok((Arc::clone(s), true));
        }
        *slot = None;
        let fresh = Arc::new(self.dial().await?);
        *slot = Some(Arc::clone(&fresh));
        Ok((fresh, false))
    }

    async fn invalidate(&self, bad: &Arc<SharedSftp>) {
        let mut slot = self.pool.lock().await;
        if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, bad)) {
            *slot = None;
        }
    }

    async fn dial(&self) -> StorageResult<SharedSftp> {
        let addr = resolve_storage_host(PROVIDER_SFTP, &self.host, self.port).await?;
        let mismatch = Arc::new(Mutex::new(None));
        let handler = SftpHandler {
            verifier: self.host_key_verifier.clone(),
            mismatch: Arc::clone(&mismatch),
        };
        let conn = client::connect(Arc::clone(&self.config), addr, handler);
        let res = tokio::time::timeout(SFTP_CONNECT_TIMEOUT, conn)
            .await
            .map_err(|_| {
                StorageError::backend(
                    PROVIDER_SFTP,
                    format!("connect {}:{} timed out", self.host, self.port),
                )
            })?;
        let mut session = match res {
            Ok(s) => s,
            Err(e) => {
                if let Ok(mut g) = mismatch.lock()
                    && let Some(err) = g.take()
                {
                    return Err(err);
                }
                return Err(StorageError::backend(
                    PROVIDER_SFTP,
                    format!("ssh handshake {}:{}: {e}", self.host, self.port),
                ));
            }
        };
        let mut authed = false;
        if let Some(key) = &self.private_key {
            let alg = if key.algorithm().is_rsa() {
                session
                    .best_supported_rsa_hash()
                    .await
                    .berr(PROVIDER_SFTP, "negotiate rsa hash")?
                    .flatten()
            } else {
                None
            };
            let pk = PrivateKeyWithHashAlg::new(Arc::clone(key), alg);
            authed = session
                .authenticate_publickey(&self.username, pk)
                .await
                .map_err(|e| StorageError::Auth(format!("sftp key auth: {e}")))?
                .success();
        }
        if !authed && let Some(pw) = &self.password {
            authed = session
                .authenticate_password(&self.username, pw)
                .await
                .map_err(|e| StorageError::Auth(format!("sftp pw auth: {e}")))?
                .success();
        }
        ensure!(
            authed,
            StorageError::Auth(format!("sftp auth rejected for {:?}", self.username))
        );
        let ch = session
            .channel_open_session()
            .await
            .berr(PROVIDER_SFTP, "open ssh channel")?;
        ch.request_subsystem(true, "sftp")
            .await
            .berr(PROVIDER_SFTP, "request sftp subsystem")?;
        let sftp = SftpSession::new(ch.into_stream())
            .await
            .berr(PROVIDER_SFTP, "init sftp session")?;
        Ok(SharedSftp {
            handle: session,
            sftp,
        })
    }

    async fn open_tmp(
        &self,
        sftp: &SftpSession,
        remote: &str,
        tmp: &str,
    ) -> Result<russh_sftp::client::fs::File, SftpClientError> {
        let parent = remote_parent(remote);
        let cached = parent.is_none_or(|p| self.dirs.contains(p));
        match sftp.create(tmp).await {
            Ok(f) => {
                if !cached {
                    self.dirs.insert_parents(remote, true);
                }
                Ok(f)
            }
            Err(e)
                if parent.is_some()
                    && (is_no_such_file(&e)
                        || (!cached && matches!(e, SftpClientError::Status(_)))) =>
            {
                self.dirs.remove_parents(remote, true);
                for d in parent_dirs(remote, true) {
                    let _ = sftp.create_dir(&d).await;
                }
                let f = sftp.create(tmp).await?;
                self.dirs.insert_parents(remote, true);
                Ok(f)
            }
            Err(e) => Err(e),
        }
    }

    async fn put_via_temp<F, Fut>(&self, key: &str, write_fn: F) -> StorageResult<()>
    where
        F: FnOnce(russh_sftp::client::fs::File) -> Fut,
        Fut: std::future::Future<Output = StorageResult<russh_sftp::client::fs::File>>,
    {
        let remote = remote_path(&self.root_dir, key)?;
        let tmp = tmp_remote_path(&remote);
        let (sess, file) = sftp_op!(self, |sftp| self.open_tmp(sftp, &remote, &tmp).await);
        let f = file.serr("create", &tmp)?;
        let res: StorageResult<()> = async {
            let mut f = write_fn(f).await?;
            f.flush().await?;
            f.shutdown().await?;
            drop(f);
            let renamed = match sess.sftp.posix_rename(&tmp, &remote).await {
                Ok(ok) => ok,
                Err(e) if is_op_unsupported(&e) => false,
                Err(e) => return Err(e).serr("posix_rename", &remote),
            };
            if !renamed && let Err(err) = sess.sftp.rename(&tmp, &remote).await {
                if sess.sftp.remove_file(&remote).await.is_ok() {
                    sess.sftp
                        .rename(&tmp, &remote)
                        .await
                        .serr("rename", &remote)?;
                } else {
                    return Err(err).serr("rename", &remote);
                }
            }
            Ok(())
        }
        .await;
        if res.is_err() {
            let _ = sess.sftp.remove_file(&tmp).await;
            if sess.handle.is_closed() {
                self.invalidate(&sess).await;
            }
        }
        res
    }
}

struct SftpHandler {
    verifier: HostKeyVerifier,
    mismatch: Arc<Mutex<Option<StorageError>>>,
}

impl client::Handler for SftpHandler {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        server_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = server_key.public_key();
        match self.verifier.verify(&key) {
            Ok(()) => Ok(true),
            Err(err) => {
                if let Ok(mut g) = self.mismatch.lock() {
                    *g = Some(err);
                }
                Ok(false)
            }
        }
    }
}

#[async_trait]
impl StorageDriver for SftpDriver {
    storage_meta!(PROVIDER_SFTP);
    async fn put(&self, key: &str, data: Bytes, _ct: &str) -> StorageResult<()> {
        self.put_via_temp(key, |mut f| async move {
            f.write_all(&data).await?;
            Ok(f)
        })
        .await
    }
    async fn put_stream(
        &self,
        key: &str,
        mut s: ByteStream,
        _sz: Option<u64>,
        _ct: &str,
    ) -> StorageResult<()> {
        self.put_via_temp(key, |mut f| async move {
            while let Some(c) = s.try_next().await? {
                f.write_all(&c).await?;
            }
            Ok(f)
        })
        .await
    }
    async fn get(&self, key: &str) -> StorageResult<(ByteStream, ObjectInfo)> {
        let r = remote_path(&self.root_dir, key)?;
        let (sess, file) = sftp_op!(self, |sftp| sftp.open(&r).await);
        let file = file.serr("open", &r)?;
        let meta = file.metadata().await.serr("stat", &r)?;
        let info = meta_info(key, &r, meta.size, meta.mtime);
        let init = (file, sess, BytesMut::with_capacity(READ_CHUNK_SIZE));
        let stream =
            futures_util::stream::try_unfold(init, |(mut file, sess, mut buf)| async move {
                if buf.capacity() < READ_CHUNK_SIZE {
                    buf.reserve(READ_CHUNK_SIZE);
                }
                if file.read_buf(&mut buf).await.map_err(StorageError::Io)? == 0 {
                    Ok(None)
                } else {
                    Ok(Some((buf.split().freeze(), (file, sess, buf))))
                }
            });
        Ok((Box::pin(stream), info))
    }
    async fn stat(&self, key: &str) -> StorageResult<ObjectInfo> {
        let r = remote_path(&self.root_dir, key)?;
        let m = sftp_op!(self, |sftp| sftp.metadata(&r).await)
            .1
            .serr("stat", &r)?;
        Ok(meta_info(key, &r, m.size, m.mtime))
    }
    async fn delete(&self, key: &str) -> StorageResult<()> {
        let r = remote_path(&self.root_dir, key)?;
        match sftp_op!(self, |sftp| sftp.remove_file(&r).await).1 {
            Ok(()) => Ok(()),
            Err(e) if is_no_such_file(&e) => Ok(()),
            Err(e) => Err(e).serr("remove", &r),
        }
    }
    async fn list(
        &self,
        prefix: &str,
        token: Option<&str>,
        max_keys: usize,
    ) -> StorageResult<ListResult> {
        let (clean, dir_p, target) = prepare_dir_list(&self.root_dir, prefix, false)?;
        let entries = match sftp_op!(self, |sftp| sftp.read_dir(&target).await).1 {
            Ok(rd) => rd,
            Err(e) if is_no_such_file(&e) => return Ok(ListResult::default()),
            Err(e) => return Err(e).serr("read_dir", &target),
        };
        let objects = entries
            .into_iter()
            .filter_map(|e| {
                let name = e.file_name();
                if name == "."
                    || name == ".."
                    || name.starts_with(".omi-tmp-")
                    || e.file_type().is_dir()
                {
                    return None;
                }
                let key = if dir_p.is_empty() {
                    name
                } else {
                    format!("{dir_p}/{name}")
                };
                if !key.starts_with(clean) {
                    return None;
                }
                let m = e.metadata();
                Some(meta_info(&key, &key, m.size, m.mtime))
            })
            .collect();
        Ok(paginate_list(objects, token, max_keys))
    }
    async fn test_connection(&self) -> StorageResult<()> {
        sftp_op!(self, |sftp| sftp.metadata(&self.root_dir).await)
            .1
            .serr("stat root_dir", &self.root_dir)?;
        Ok(())
    }
}

fn meta_info(key: &str, ext: &str, size: Option<u64>, mtime: Option<u32>) -> ObjectInfo {
    let sz = size.unwrap_or(0);
    obj_info(
        key,
        sz,
        mime_from_ext(ext),
        file_etag(sz, i128::from(mtime.unwrap_or(0))),
    )
}
