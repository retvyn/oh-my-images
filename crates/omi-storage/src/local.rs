use std::fs::{File as StdFile, Metadata, OpenOptions as StdOpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::TryStreamExt;
use md5::{Digest, Md5};
use rand::TryRng;
use tokio::io::AsyncWriteExt;

use crate::error::{StorageError, StorageResult};
use crate::types::{
    ByteStream, CompletedPart, ListResult, MultipartUploader, ObjectInfo, PROVIDER_LOCAL,
    StorageDriver, StorageOptions, storage_meta,
};
use crate::util::*;

#[derive(Debug)]
struct LocalRoot {
    dir: PathBuf,
    canon: OnceLock<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct LocalDriver {
    root: Arc<LocalRoot>,
    url_prefix: String,
}

macro_rules! on_root {
    ($self:expr, $op:literal, |$r:ident| $body:expr) => {{
        let $r = Arc::clone(&$self.root);
        tokio::task::spawn_blocking(move || $body)
            .await
            .berr(PROVIDER_LOCAL, $op)?
    }};
}

fn parent_of(p: &Path) -> StorageResult<&Path> {
    p.parent()
        .ok_or_else(|| StorageError::backend(PROVIDER_LOCAL, "no parent"))
}

impl LocalRoot {
    fn cached_canon(&self) -> io::Result<&Path> {
        if let Some(c) = self.canon.get() {
            return Ok(c.as_path());
        }
        let c = std::fs::canonicalize(&self.dir)?;
        Ok(self.canon.get_or_init(|| c).as_path())
    }

    fn resolve(&self, clean: &str, must_exist: bool) -> StorageResult<(PathBuf, Option<Metadata>)> {
        let canon = match self.cached_canon() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                ensure!(!must_exist, StorageError::NotFound);
                return Ok((
                    clean.split('/').fold(self.dir.clone(), |p, s| p.join(s)),
                    None,
                ));
            }
            Err(e) => return Err(StorageError::Io(e)),
        };
        let (mut cur, mut segs, mut last) = (canon.to_path_buf(), clean.split('/'), None);
        while let Some(seg) = segs.next() {
            cur.push(seg);
            match std::fs::symlink_metadata(&cur) {
                Ok(m) if m.file_type().is_symlink() => {
                    let res = std::fs::canonicalize(&cur)
                        .map_err(|_| StorageError::InvalidKey("dangling symlink".into()))?;
                    bail_key!(res.starts_with(canon), "symlink escapes storage root");
                    (cur, last) = (res, None);
                }
                Ok(m) => last = Some(m),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    ensure!(!must_exist, StorageError::NotFound);
                    for r in segs {
                        cur.push(r);
                    }
                    last = None;
                    break;
                }
                Err(e) if must_exist && e.kind() == io::ErrorKind::NotADirectory => {
                    return Err(StorageError::NotFound);
                }
                Err(e) => return Err(StorageError::Io(e)),
            }
        }
        bail_key!(cur.starts_with(canon), "resolved path escapes storage root");
        Ok((cur, last))
    }

    fn ensure_target(&self, clean: &str) -> StorageResult<PathBuf> {
        if self.canon.get().is_none() {
            std::fs::create_dir_all(&self.dir)?;
        }
        let target = self.resolve(clean, false)?.0;
        let parent = parent_of(&target)?;
        if parent != self.dir {
            std::fs::create_dir_all(parent)?;
        }
        Ok(target)
    }

    fn open_checked(&self, key: &str, clean: &str) -> StorageResult<(StdFile, ObjectInfo)> {
        let file = StdFile::open(self.resolve(clean, true)?.0).map_err(map_io)?;
        let meta = file.metadata().map_err(map_io)?;
        ensure!(!meta.is_dir(), StorageError::NotFound);
        Ok((file, meta_to_info(key, clean, &meta)))
    }

    fn open_tmp_for(
        &self,
        clean: &str,
        prefix: &str,
    ) -> StorageResult<(StdFile, PathBuf, PathBuf)> {
        let open_tmp = |p: &Path| {
            let mut opts = StdOpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            opts.open(p)
        };
        let name = format!("{prefix}{}", unique_suffix());
        let mut target = self.resolve(clean, false)?.0;
        let mut tmp = parent_of(&target)?.join(&name);
        let file = match open_tmp(&tmp) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                target = self.ensure_target(clean)?;
                tmp = parent_of(&target)?.join(&name);
                open_tmp(&tmp)?
            }
            Err(e) => return Err(StorageError::Io(e)),
        };
        Ok((file, tmp, target))
    }

    fn atomic_write(&self, clean: &str, prefix: &str, data: &[u8]) -> StorageResult<()> {
        let (mut file, tmp, target) = self.open_tmp_for(clean, prefix)?;
        let res = write_and_finalize(&mut file, &tmp, &target, data, false).map(|_| ());
        if res.is_err() {
            std::fs::remove_file(&tmp).ok();
        }
        res
    }

    fn atomic_write_if_absent(
        &self,
        clean: &str,
        prefix: &str,
        data: &[u8],
    ) -> StorageResult<bool> {
        let (mut file, tmp, target) = self.open_tmp_for(clean, prefix)?;
        let res = write_and_finalize(&mut file, &tmp, &target, data, true);
        std::fs::remove_file(&tmp).ok();
        res
    }
}

impl LocalDriver {
    pub fn new(opts: StorageOptions) -> StorageResult<Self> {
        let raw_root = opts.root_dir.trim();
        bail_cfg!(
            !raw_root.bytes().any(|b| b < 0x20 || b == 0x7f),
            "storage/local: root_dir contains control bytes"
        );
        let url_prefix = validate_url_prefix(PROVIDER_LOCAL, &opts.url_prefix)?;
        let chosen = PathBuf::from(or_str(raw_root, "./data/uploads"));
        let dir = if chosen.is_absolute() {
            chosen
        } else {
            std::env::current_dir()?.join(chosen)
        };
        Ok(Self {
            root: Arc::new(LocalRoot {
                dir,
                canon: OnceLock::new(),
            }),
            url_prefix,
        })
    }
    pub fn root_dir(&self) -> &Path {
        &self.root.dir
    }
    pub fn local_path(&self, key: &str) -> StorageResult<PathBuf> {
        Ok(self.root.resolve(validate_clean_key(key)?, false)?.0)
    }
    pub async fn local_path_async(&self, key: &str) -> StorageResult<PathBuf> {
        let clean = validate_clean_key(key)?.to_owned();
        on_root!(self, "local_path", |r| Ok(r.resolve(&clean, false)?.0))
    }
    pub async fn put_local_file_move(&self, key: &str, src_path: &Path) -> StorageResult<()> {
        let (clean, src) = (validate_clean_key(key)?.to_owned(), src_path.to_path_buf());
        on_root!(self, "move", |r| {
            let mut target = r.resolve(&clean, false)?.0;
            chmod600(&src);
            match std::fs::rename(&src, &target) {
                Ok(()) => return StorageResult::Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if !src.exists() {
                        return Err(StorageError::Io(e));
                    }
                    target = r.ensure_target(&clean)?;
                    if std::fs::rename(&src, &target).is_ok() {
                        return Ok(());
                    }
                }
                Err(_) => {}
            }
            let tmp = parent_of(&target)?.join(format!(".omi-put-{}", unique_suffix()));
            let res: StorageResult<()> = (|| {
                std::fs::copy(&src, &tmp).berr(PROVIDER_LOCAL, "copy staged file")?;
                chmod600(&tmp);
                std::fs::rename(&tmp, &target)?;
                Ok(())
            })();
            if res.is_err() {
                std::fs::remove_file(&tmp).ok();
                return res;
            }
            std::fs::remove_file(&src).ok();
            Ok(())
        })
    }
    fn multipart_dir(&self, uid: &str) -> StorageResult<PathBuf> {
        let ok = !uid.is_empty()
            && uid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
        bail_key!(ok, "storage/local: invalid upload_id");
        Ok(self.root.dir.join(".multipart").join(uid))
    }
    async fn atomic_stream<F, Fut>(&self, key: &str, prefix: &str, write_fn: F) -> StorageResult<()>
    where
        F: FnOnce(tokio::fs::File) -> Fut,
        Fut: std::future::Future<Output = StorageResult<tokio::fs::File>>,
    {
        let clean = validate_clean_key(key)?.to_owned();
        let target = on_root!(self, "resolve", |r| r.ensure_target(&clean))?;
        let parent = parent_of(&target)?;
        let tmp = parent.join(format!("{prefix}{}", unique_suffix()));
        let res: StorageResult<()> = async {
            let mut opts = tokio::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            opts.mode(0o600);
            let f = opts.open(&tmp).await?;
            let mut f = write_fn(f).await?;
            f.flush().await?;
            drop(f);
            set_mode600_async(&tmp).await;
            tokio::fs::rename(&tmp, &target).await?;
            Ok(())
        }
        .await;
        if res.is_err() {
            tokio::fs::remove_file(&tmp).await.ok();
        }
        res
    }
}

#[async_trait]
impl StorageDriver for LocalDriver {
    storage_meta!(PROVIDER_LOCAL, multipart, local);
    async fn put(&self, key: &str, data: Bytes, _ct: &str) -> StorageResult<()> {
        let clean = validate_clean_key(key)?.to_owned();
        on_root!(self, "put", |r| r.atomic_write(&clean, ".omi-put-", &data))
    }
    async fn put_if_absent(&self, key: &str, data: Bytes, _ct: &str) -> StorageResult<bool> {
        let clean = validate_clean_key(key)?.to_owned();
        on_root!(self, "put_if_absent", |r| {
            r.atomic_write_if_absent(&clean, ".omi-put-", &data)
        })
    }
    async fn put_stream(
        &self,
        key: &str,
        mut s: ByteStream,
        _sz: Option<u64>,
        _ct: &str,
    ) -> StorageResult<()> {
        self.atomic_stream(key, ".omi-put-", |mut f| async move {
            while let Some(c) = s.try_next().await? {
                f.write_all(&c).await?;
            }
            Ok(f)
        })
        .await
    }
    async fn get(&self, key: &str) -> StorageResult<(ByteStream, ObjectInfo)> {
        let (ks, clean) = (key.to_owned(), validate_clean_key(key)?.to_owned());
        let (f, info) = on_root!(self, "open", |r| r.open_checked(&ks, &clean))?;
        Ok((stream_async_read(tokio::fs::File::from_std(f)), info))
    }
    async fn get_bytes(&self, key: &str) -> StorageResult<(Bytes, ObjectInfo)> {
        let (ks, clean) = (key.to_owned(), validate_clean_key(key)?.to_owned());
        on_root!(self, "read", |r| {
            let (mut f, info) = r.open_checked(&ks, &clean)?;
            let mut buf = Vec::with_capacity(info.size.min(64 << 20) as usize);
            f.read_to_end(&mut buf).map_err(map_io)?;
            Ok((Bytes::from(buf), info))
        })
    }
    async fn stat(&self, key: &str) -> StorageResult<ObjectInfo> {
        let (ks, clean) = (key.to_owned(), validate_clean_key(key)?.to_owned());
        on_root!(self, "stat", |r| {
            let (p, m) = r.resolve(&clean, true)?;
            let meta = match m {
                Some(m) => m,
                None => std::fs::metadata(&p).map_err(map_io)?,
            };
            ensure!(!meta.is_dir(), StorageError::NotFound);
            Ok(meta_to_info(&ks, &clean, &meta))
        })
    }
    async fn delete(&self, key: &str) -> StorageResult<()> {
        let clean = validate_clean_key(key)?.to_owned();
        on_root!(self, "delete", |r| {
            let path = r.resolve(&clean, false)?.0;
            ignore_nf(std::fs::remove_file(path))
        })
    }
    async fn list(
        &self,
        prefix: &str,
        token: Option<&str>,
        max_keys: usize,
    ) -> StorageResult<ListResult> {
        validate_list_prefix(prefix)?;
        let (pref, tok) = (prefix.to_owned(), token.map(str::to_owned));
        on_root!(self, "list", |r| {
            let canon = match r.cached_canon() {
                Ok(c) => c,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(ListResult::default()),
                Err(e) => return Err(StorageError::Io(e)),
            };
            let mut entries = Vec::new();
            collect_entries(canon, "", &pref, &mut entries)?;
            Ok(paginate_list(entries, tok.as_deref(), max_keys))
        })
    }
    async fn test_connection(&self) -> StorageResult<()> {
        on_root!(self, "probe", |r| {
            std::fs::create_dir_all(&r.dir)?;
            let probe = r.dir.join(format!(".omi-probe-{}", unique_suffix()));
            let mut popts = StdOpenOptions::new();
            popts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                popts.mode(0o600);
            }
            popts.open(&probe).berr(PROVIDER_LOCAL, "not writable")?;
            std::fs::remove_file(&probe).ok();
            Ok(())
        })
    }
}

#[async_trait]
impl MultipartUploader for LocalDriver {
    async fn initiate_multipart(&self, key: &str, _ct: &str) -> StorageResult<String> {
        let clean = validate_clean_key(key)?.to_owned();
        let mut b = [0u8; 16];
        rand::rngs::SysRng
            .try_fill_bytes(&mut b)
            .map_err(|e| StorageError::backend(PROVIDER_LOCAL, format!("rng: {e}")))?;
        let id = hex::encode(b);
        let mp_dir = self.multipart_dir(&id)?;
        on_root!(self, "init_multipart", |r| {
            std::fs::create_dir_all(&mp_dir)?;
            let _ = r.resolve(&clean, false)?;
            StorageResult::Ok(())
        })?;
        Ok(id)
    }
    async fn upload_part(
        &self,
        _k: &str,
        uid: &str,
        pn: u32,
        data: Bytes,
    ) -> StorageResult<String> {
        bail_cfg!(pn > 0, "storage/local: part_num must be positive");
        let dir = self.multipart_dir(uid)?;
        tokio::task::spawn_blocking(move || -> StorageResult<String> {
            let target = dir.join(format!("part_{pn:06}"));
            let tmp = dir.join(format!(".part_{pn:06}.{}.tmp", unique_suffix()));
            let mut popts = StdOpenOptions::new();
            popts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                popts.mode(0o600);
            }
            let mut file = popts.open(&tmp)?;
            let res = write_and_finalize(&mut file, &tmp, &target, &data, false);
            if let Err(e) = res {
                std::fs::remove_file(&tmp).ok();
                return Err(e);
            }
            Ok(hex::encode(Md5::digest(&data)))
        })
        .await
        .berr(PROVIDER_LOCAL, "upload_part")?
    }
    async fn complete_multipart(
        &self,
        key: &str,
        uid: &str,
        parts: &[CompletedPart],
    ) -> StorageResult<()> {
        let (clean, dir, sorted) = (
            validate_clean_key(key)?.to_owned(),
            self.multipart_dir(uid)?,
            sort_parts(parts),
        );
        on_root!(self, "complete_multipart", |r| {
            let (mut dst, tmp, target) = r.open_tmp_for(&clean, ".omi-mp-")?;
            let res: StorageResult<()> = (|| {
                for p in &sorted {
                    let path = dir.join(format!("part_{:06}", p.part_number));
                    let mut src = StdFile::open(&path)
                        .berr(PROVIDER_LOCAL, &format!("open part {}", p.part_number))?;
                    io::copy(&mut src, &mut dst)?;
                }
                chmod600(&tmp);
                drop(dst);
                std::fs::rename(&tmp, &target)?;
                Ok(())
            })();
            if res.is_err() {
                std::fs::remove_file(&tmp).ok();
                return res;
            }
            std::fs::remove_dir_all(&dir).ok();
            Ok(())
        })
    }
    async fn abort_multipart(&self, _key: &str, uid: &str) -> StorageResult<()> {
        ignore_nf(tokio::fs::remove_dir_all(self.multipart_dir(uid)?).await)
    }
}

fn write_and_finalize(
    file: &mut StdFile,
    tmp: &Path,
    target: &Path,
    data: &[u8],
    if_absent: bool,
) -> StorageResult<bool> {
    file.write_all(data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .ok();
    }
    file.flush()?;
    if if_absent {
        match std::fs::hard_link(tmp, target) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                if target.exists() {
                    Ok(false)
                } else {
                    std::fs::rename(tmp, target)?;
                    Ok(true)
                }
            }
            Err(e) => Err(StorageError::Io(e)),
        }
    } else {
        std::fs::rename(tmp, target)?;
        Ok(true)
    }
}

fn collect_entries(
    dir: &Path,
    rel_prefix: &str,
    pref: &str,
    out: &mut Vec<ObjectInfo>,
) -> StorageResult<()> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(StorageError::Io(e)),
    };
    for er in rd {
        let e = er?;
        let ft = e.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let name = e.file_name();
        let Some(ns) = name.to_str() else { continue };
        if ns == ".multipart"
            || ns.starts_with(".omi-put-")
            || ns.starts_with(".omi-mp-")
            || ns.starts_with(".omi-probe-")
        {
            continue;
        }
        let key = if rel_prefix.is_empty() {
            ns.to_owned()
        } else {
            format!("{rel_prefix}/{ns}")
        };
        if ft.is_dir() {
            if pref.is_empty() || key.starts_with(pref) || pref.starts_with(&key) {
                collect_entries(&e.path(), &key, pref, out)?;
            }
        } else if ft.is_file() && key.starts_with(pref) {
            out.push(meta_to_info(&key, &key, &e.metadata()?));
        }
    }
    Ok(())
}

fn meta_to_info(key: &str, clean: &str, meta: &Metadata) -> ObjectInfo {
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i128);
    obj_info(
        key,
        meta.len(),
        mime_from_ext(clean),
        file_etag(meta.len(), nanos),
    )
}
fn map_io(e: io::Error) -> StorageError {
    if e.kind() == io::ErrorKind::NotFound {
        StorageError::NotFound
    } else {
        StorageError::Io(e)
    }
}
fn ignore_nf(res: io::Result<()>) -> StorageResult<()> {
    match res {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StorageError::Io(e)),
    }
}
fn chmod600(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).ok();
    }
    #[cfg(not(unix))]
    let _ = p;
}
async fn set_mode600_async(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
            .await
            .ok();
    }
    #[cfg(not(unix))]
    let _ = p;
}
