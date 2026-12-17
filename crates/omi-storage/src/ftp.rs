use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures_util::TryStreamExt;
use rustls::{ClientConfig, RootCertStore};
use suppaftp::tokio::{AsyncFtpStream, AsyncRustlsConnector, AsyncRustlsFtpStream};
use suppaftp::tokio_rustls::TlsConnector;
use suppaftp::types::FileType;
use suppaftp::{FtpError, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex as AsyncMutex;

use crate::error::{StorageError, StorageResult};
use crate::types::{
    ByteStream, ListResult, ObjectInfo, PROVIDER_FTP, StorageDriver, StorageOptions, storage_meta,
};
use crate::util::*;

const FTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const FTP_POOL_MAX: usize = 8;
const FTP_IDLE_TTL: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
struct FtpPool(Arc<AsyncMutex<Vec<(FtpConn, Instant)>>>);

impl FtpPool {
    async fn pop(&self) -> Option<FtpConn> {
        let mut g = self.0.lock().await;
        let now = Instant::now();
        while let Some((conn, at)) = g.pop() {
            if now.duration_since(at) < FTP_IDLE_TTL {
                return Some(conn);
            }
        }
        None
    }
    async fn push(&self, conn: FtpConn) {
        let mut g = self.0.lock().await;
        let now = Instant::now();
        if g.len() >= FTP_POOL_MAX {
            g.retain(|(_, at)| now.duration_since(*at) < FTP_IDLE_TTL);
        }
        if g.len() < FTP_POOL_MAX {
            g.push((conn, now));
        }
    }
}

#[derive(Clone)]
pub struct FtpDriver {
    host: String,
    port: u16,
    username: String,
    password: String,
    use_tls: bool,
    root_dir: String,
    url_prefix: String,
    pool: FtpPool,
    dirs: DirCache,
}

impl fmt::Debug for FtpDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FtpDriver")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("use_tls", &self.use_tls)
            .field("root_dir", &self.root_dir)
            .finish_non_exhaustive()
    }
}

enum FtpConn {
    Plain(AsyncFtpStream),
    Tls(AsyncRustlsFtpStream),
}

enum PutBody {
    Bytes(Bytes),
    Stream(ByteStream),
}

macro_rules! on_ftp {
    ($conn:expr, |$c:ident| $body:expr) => {
        match $conn {
            FtpConn::Plain($c) => $body,
            FtpConn::Tls($c) => $body,
        }
    };
}
macro_rules! with_ftp {
    ($self:expr, |$c:ident| $body:expr) => {{
        let (mut conn, reused) = $self.acquire().await?;
        let res = on_ftp!(&mut conn, |$c| $body);
        match res {
            Err(ref e) if is_ftp_conn_broken(e) => {
                drop(conn);
                if reused {
                    let mut conn = $self.dial().await?;
                    let res2 = on_ftp!(&mut conn, |$c| $body);
                    if !matches!(res2, Err(ref e2) if is_ftp_conn_broken(e2)) {
                        $self.pool.push(conn).await;
                    }
                    res2
                } else {
                    res
                }
            }
            res => {
                $self.pool.push(conn).await;
                res
            }
        }
    }};
}
macro_rules! ftp_open_and_write {
    ($self:expr, $c:ident, $r:expr, $tmp:expr, $body:expr, $reused:expr, $retried:expr) => {{
        let parent = remote_parent($r);
        let cached = parent.is_none_or(|p| $self.dirs.contains(p));
        let opened = match $c.put_with_stream($tmp).await {
            Ok(ds) => {
                if !cached {
                    $self.dirs.insert_parents($r, true);
                }
                Ok(ds)
            }
            Err(e)
                if parent.is_some()
                    && (is_ftp_not_found(&e)
                        || (!cached && matches!(e, FtpError::UnexpectedResponse(_)))) =>
            {
                $self.dirs.remove_parents($r, true);
                for d in parent_dirs($r, true) {
                    let _ = $c.mkdir(&d).await;
                }
                match $c.put_with_stream($tmp).await {
                    Ok(ds) => {
                        $self.dirs.insert_parents($r, true);
                        Ok(ds)
                    }
                    Err(e2) => Err(e2),
                }
            }
            Err(e) => Err(e),
        };
        match opened {
            Err(e) if is_ftp_conn_broken(&e) && $reused && !$retried => PutStep::Retry,
            Err(e) => PutStep::Done(!is_ftp_conn_broken(&e), Err(e).ferr("stor", $r)),
            Ok(mut ds) => {
                let write_res: StorageResult<()> = async {
                    match $body.take() {
                        Some(PutBody::Bytes(data)) => ds.write_all(&data).await?,
                        Some(PutBody::Stream(mut stream)) => {
                            while let Some(chunk) = stream.try_next().await? {
                                ds.write_all(&chunk).await?;
                            }
                        }
                        None => {}
                    }
                    ds.flush().await?;
                    ds.finish().await.ferr("stor finalize", $r)?;
                    Ok(())
                }
                .await;
                if let Err(e) = write_res {
                    PutStep::Done(false, Err(e))
                } else {
                    match $c.rename($tmp, $r).await {
                        Ok(()) => PutStep::Done(true, Ok(())),
                        Err(e) => {
                            let _ = $c.rm($tmp).await;
                            PutStep::Done(false, Err(e).ferr("rename", $r))
                        }
                    }
                }
            }
        }
    }};
}
macro_rules! retr_stream {
    ($c:ident, $ctor:path, $r:expr, $pool:expr) => {
        match $c.retr_as_stream(&$r).await {
            Ok(ts) => {
                let init = (
                    Some(ts),
                    Some($ctor($c)),
                    $pool,
                    $r.clone(),
                    BytesMut::with_capacity(READ_CHUNK_SIZE),
                );
                let s = futures_util::stream::try_unfold(
                    init,
                    |(mut ts, mut conn, pool, r, mut buf)| async move {
                        let Some(mut cur) = ts.take() else {
                            return Ok(None);
                        };
                        if buf.capacity() < READ_CHUNK_SIZE {
                            buf.reserve(READ_CHUNK_SIZE);
                        }
                        match cur.read_buf(&mut buf).await {
                            Ok(0) => {
                                let fin = cur.finish().await;
                                if let Some(c) = conn.take()
                                    && !matches!(fin, Err(ref e) if is_ftp_conn_broken(e))
                                {
                                    pool.push(c).await;
                                }
                                fin.ferr("retr finalize", &r)?;
                                Ok(None)
                            }
                            Ok(_) => Ok(Some((
                                buf.split().freeze(),
                                (Some(cur), conn, pool, r, buf),
                            ))),
                            Err(e) => Err(StorageError::Io(e)),
                        }
                    },
                );
                Ok(Box::pin(s) as ByteStream)
            }
            Err(e) => Err(($ctor($c), e)),
        }
    };
}

enum PutStep {
    Retry,
    Done(bool, StorageResult<()>),
}

fn is_ftp_conn_broken(err: &FtpError) -> bool {
    matches!(
        err,
        FtpError::ConnectionError(_)
            | FtpError::SecureError(_)
            | FtpError::BadResponse
            | FtpError::DataConnectionAlreadyOpen
    )
}

fn is_ftp_not_found(err: &FtpError) -> bool {
    let FtpError::UnexpectedResponse(r) = err else {
        return false;
    };
    if r.status != Status::FileUnavailable {
        return false;
    }
    let msg = String::from_utf8_lossy(&r.body).to_ascii_lowercase();
    !["permission", "denied", "access", "quota", "read-only"]
        .iter()
        .any(|kw| msg.contains(kw))
}
trait FtpErr<T> {
    fn ferr(self, op: &str, path: &str) -> StorageResult<T>;
}
impl<T> FtpErr<T> for Result<T, FtpError> {
    fn ferr(self, op: &str, path: &str) -> StorageResult<T> {
        self.map_err(|e| {
            if is_ftp_not_found(&e) {
                StorageError::NotFound
            } else {
                StorageError::backend(PROVIDER_FTP, format!("{op} {path}: {e}"))
            }
        })
    }
}

impl FtpDriver {
    pub fn new(opts: StorageOptions) -> StorageResult<Self> {
        let (host, username, port) = parse_host_user_port(&opts, 21, PROVIDER_FTP)?;
        bail_cfg!(
            !opts.password.bytes().any(|b| b < 0x20 || b == 0x7f),
            "storage/ftp: password contains control bytes"
        );
        let root_dir = validate_root_dir(PROVIDER_FTP, &opts.root_dir)?;
        let url_prefix = validate_url_prefix(PROVIDER_FTP, &opts.url_prefix)?;
        Ok(Self {
            host,
            port,
            username,
            password: opts.password,
            use_tls: opts.use_tls,
            root_dir,
            url_prefix,
            pool: FtpPool::default(),
            dirs: DirCache::default(),
        })
    }

    async fn acquire(&self) -> StorageResult<(FtpConn, bool)> {
        if let Some(conn) = self.pool.pop().await {
            Ok((conn, true))
        } else {
            Ok((self.dial().await?, false))
        }
    }

    async fn put_via_temp(&self, key: &str, body: PutBody) -> StorageResult<()> {
        let r = remote_path(&self.root_dir, key)?;
        let tmp = tmp_remote_path(&r);
        let mut body = Some(body);
        let (mut conn, reused) = self.acquire().await?;
        let mut retried = false;
        loop {
            let step = on_ftp!(&mut conn, |c| {
                ftp_open_and_write!(self, c, &r, &tmp, body, reused, retried)
            });
            match step {
                PutStep::Retry => {
                    drop(conn);
                    conn = self.dial().await?;
                    retried = true;
                }
                PutStep::Done(keep, res) => {
                    if keep {
                        self.pool.push(conn).await;
                    }
                    return res;
                }
            }
        }
    }

    async fn dial(&self) -> StorageResult<FtpConn> {
        let sa = resolve_storage_host(PROVIDER_FTP, &self.host, self.port).await?;
        let addr = sa.to_string();
        let mut conn = if self.use_tls {
            let s = dial_timeout(&addr, AsyncRustlsFtpStream::connect(&addr)).await?;
            let connector = AsyncRustlsConnector::from(TlsConnector::from(cached_tls_config()?));
            FtpConn::Tls(
                s.into_secure(connector, &self.host)
                    .await
                    .berr(PROVIDER_FTP, "explicit tls")?,
            )
        } else {
            FtpConn::Plain(dial_timeout(&addr, AsyncFtpStream::connect(&addr)).await?)
        };
        on_ftp!(&mut conn, |c| c.login(&self.username, &self.password).await)
            .map_err(|e| StorageError::Auth(format!("ftp login failed: {e}")))?;
        let _ = on_ftp!(&mut conn, |c| c.transfer_type(FileType::Binary).await);
        Ok(conn)
    }
}

async fn dial_timeout<T, E: std::fmt::Display>(
    addr: &str,
    fut: impl std::future::Future<Output = Result<T, E>>,
) -> StorageResult<T> {
    tokio::time::timeout(FTP_CONNECT_TIMEOUT, fut)
        .await
        .map_err(|_| StorageError::backend(PROVIDER_FTP, format!("dial {addr} timed out")))?
        .berr(PROVIDER_FTP, &format!("dial {addr}"))
}

#[async_trait]
impl StorageDriver for FtpDriver {
    storage_meta!(PROVIDER_FTP);
    async fn put(&self, key: &str, data: Bytes, _ct: &str) -> StorageResult<()> {
        self.put_via_temp(key, PutBody::Bytes(data)).await
    }
    async fn put_stream(
        &self,
        key: &str,
        stream: ByteStream,
        _size: Option<u64>,
        _ct: &str,
    ) -> StorageResult<()> {
        self.put_via_temp(key, PutBody::Stream(stream)).await
    }
    async fn get(&self, key: &str) -> StorageResult<(ByteStream, ObjectInfo)> {
        let r = remote_path(&self.root_dir, key)?;
        let info = obj_info(key, 0, mime_from_ext(&r), "");
        let (mut conn, reused) = self.acquire().await?;
        let mut retried = false;
        loop {
            let pool = self.pool.clone();
            let res: Result<ByteStream, (FtpConn, FtpError)> = match conn {
                FtpConn::Plain(mut c) => retr_stream!(c, FtpConn::Plain, r, pool),
                FtpConn::Tls(mut c) => retr_stream!(c, FtpConn::Tls, r, pool),
            };
            match res {
                Ok(stream) => return Ok((stream, info)),
                Err((c, e)) if is_ftp_conn_broken(&e) && reused && !retried => {
                    drop(c);
                    conn = self.dial().await?;
                    retried = true;
                }
                Err((c, e)) => {
                    if !is_ftp_conn_broken(&e) {
                        self.pool.push(c).await;
                    }
                    return Err(e).ferr("retr", &r);
                }
            }
        }
    }
    async fn stat(&self, key: &str) -> StorageResult<ObjectInfo> {
        let r = remote_path(&self.root_dir, key)?;
        let sz = with_ftp!(self, |c| c.size(&r).await).ferr("stat", &r)? as u64;
        Ok(obj_info(key, sz, mime_from_ext(&r), ""))
    }
    async fn delete(&self, key: &str) -> StorageResult<()> {
        let r = remote_path(&self.root_dir, key)?;
        match with_ftp!(self, |c| c.rm(&r).await) {
            Ok(()) => Ok(()),
            Err(e) if is_ftp_not_found(&e) => Ok(()),
            Err(e) => Err(e).ferr("delete", &r),
        }
    }
    async fn list(
        &self,
        prefix: &str,
        token: Option<&str>,
        max_keys: usize,
    ) -> StorageResult<ListResult> {
        let (clean, dir_p, target) = prepare_dir_list(&self.root_dir, prefix, false)?;
        let raw = match with_ftp!(self, |c| c.nlst(Some(&target)).await) {
            Ok(v) => v,
            Err(e) if is_ftp_not_found(&e) => Vec::new(),
            Err(e) => return Err(e).ferr("nlst", &target),
        };
        let objects = raw
            .into_iter()
            .filter_map(|e| {
                let t = e.trim();
                let base = t.rsplit('/').next().unwrap_or(t);
                if t.is_empty() || t == "." || t == ".." || base.starts_with(".omi-tmp-") {
                    return None;
                }
                let key = normalize_ftp_key(&self.root_dir, dir_p, t);
                (!key.is_empty() && key.starts_with(clean)).then(|| {
                    let ct = mime_from_ext(&key);
                    obj_info(key, 0, ct, "")
                })
            })
            .collect();
        Ok(paginate_list(objects, token, max_keys))
    }
    async fn test_connection(&self) -> StorageResult<()> {
        with_ftp!(self, |c| c.noop().await).berr(PROVIDER_FTP, "noop")
    }
}

fn cached_tls_config() -> StorageResult<Arc<ClientConfig>> {
    static TLS: OnceLock<std::result::Result<Arc<ClientConfig>, String>> = OnceLock::new();
    TLS.get_or_init(|| {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[expect(
            deprecated,
            reason = "rustls 0.23.48 deprecated ring for lack of PQ; tracked for rustls 0.24"
        )]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map(|b| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
            .map_err(|e| format!("rustls protocol config: {e}"))
    })
    .clone()
    .map_err(|m| StorageError::backend(PROVIDER_FTP, m))
}

fn normalize_ftp_key(root: &str, dir_p: &str, entry: &str) -> String {
    if entry.starts_with('/') {
        let rest = if root != "/" {
            entry.strip_prefix(root).unwrap_or(entry)
        } else {
            entry
        };
        rest.trim_matches('/').to_owned()
    } else if dir_p.is_empty() {
        entry.trim_matches('/').to_owned()
    } else {
        format!("{dir_p}/{}", entry.trim_matches('/'))
    }
}
