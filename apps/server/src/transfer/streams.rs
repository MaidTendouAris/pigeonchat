use super::*;
use futures_util::TryStreamExt;
use tokio::io::AsyncRead;

type Reader = Box<dyn AsyncRead + Unpin + Send>;

// Only trust the native header from R2 over our own HTTPS connection.
// An ETag, user-defined metadata, or the sender's receipt is insufficient.
fn checked_headers(
    headers: &reqwest::header::HeaderMap,
    file: &Offer,
    partial: bool,
) -> Result<bool> {
    use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE};
    let Some(length) = headers.get(CONTENT_LENGTH) else {
        return Ok(false);
    };
    let size = if partial { 1 } else { file.size };
    ensure!(
        length.to_str().ok().and_then(|v| v.parse::<u64>().ok()) == Some(size),
        "R2 object length mismatch"
    );
    if partial {
        let Some(range) = headers.get(CONTENT_RANGE) else {
            return Ok(false);
        };
        ensure!(
            range.as_bytes() == format!("bytes 0-0/{}", file.size).as_bytes(),
            "Unexpected R2 byte range"
        );
    }
    let Some(checksum) = headers.get("x-amz-checksum-sha256") else {
        return Ok(false);
    };
    let expected = r2_checksum(&file.sha256).context("Invalid attachment checksum")?;
    ensure!(
        checksum.as_bytes() == expected.as_bytes(),
        "R2 checksum mismatch"
    );
    Ok(true)
}

#[cfg(test)]
#[test]
fn native_r2_proof_is_required_for_head_and_one_byte_range() {
    use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, HeaderMap};
    let file = Offer {
        id: Uuid::new_v4(),
        target: Target::Room(3),
        route: Route::Upload,
        name: "test.png".into(),
        size: 123,
        sha256: "00".repeat(32),
        caption: String::new(),
        width: None,
        height: None,
    };
    let checksum = r2_checksum(&file.sha256).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_LENGTH, "123".parse().unwrap());
    headers.insert("x-amz-meta-sha256", checksum.parse().unwrap());
    headers.insert("etag", checksum.parse().unwrap());
    assert!(!checked_headers(&headers, &file, false).unwrap());
    headers.insert("x-amz-checksum-sha256", checksum.parse().unwrap());
    assert!(checked_headers(&headers, &file, false).unwrap());
    headers.insert(CONTENT_LENGTH, "1".parse().unwrap());
    assert!(checked_headers(&headers, &file, false).is_err());
    assert!(!checked_headers(&headers, &file, true).unwrap());
    headers.insert(CONTENT_RANGE, "bytes 0-0/124".parse().unwrap());
    assert!(checked_headers(&headers, &file, true).is_err());
    headers.insert(CONTENT_RANGE, "bytes 0-0/123".parse().unwrap());
    assert!(checked_headers(&headers, &file, true).unwrap());
    headers.insert("x-amz-checksum-sha256", "wrong".parse().unwrap());
    assert!(checked_headers(&headers, &file, true).is_err());
    headers.insert(CONTENT_LENGTH, "123".parse().unwrap());
    assert!(checked_headers(&headers, &file, false).is_err());
}

async fn cloud_reader(url: &R2Url, size: u64) -> Result<Reader> {
    let response = r2::http()?
        .get(&url.0)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("R2 连接失败"))?;
    #[cfg(debug_assertions)]
    eprintln!(
        "R2 GET HTTP {}, expected {}, received {:?}",
        response.status().as_u16(),
        size,
        response.content_length()
    );
    ensure!(
        response.status() == reqwest::StatusCode::OK && response.content_length() == Some(size),
        "R2 对象不可用或长度不符"
    );
    let stream = response
        .bytes_stream()
        .map_err(|_| std::io::Error::other("R2 download interrupted"));
    Ok(Box::new(tokio_util::io::StreamReader::new(stream)))
}
use std::path::PathBuf;
use tokio::{
    fs::OpenOptions,
    io::{AsyncReadExt, AsyncWriteExt},
};

pub(super) struct Pipe {
    pub out: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    pub input: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
    pub quic: Option<quinn::Connection>,
    pub drain: Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>,
}
impl Pipe {
    pub async fn finish(&mut self) -> Result<()> {
        self.out.shutdown().await?;
        if let Some(drain) = self.drain.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), drain).await;
        }
        Ok(())
    }
}

// Direct fallback exchanges only the two observed ports, never the file.
// Both endpoints use their own UDP socket, distinct from the call.
pub(super) async fn rendezvous(mut a: Pipe, mut b: Pipe) {
    let (Some(sender), Some(receiver)) = (&a.quic, &b.quic) else {
        return;
    };
    let ports = (
        sender.remote_address().port(),
        receiver.remote_address().port(),
    );
    let _ = tokio::try_join!(a.out.write_u16(ports.1), b.out.write_u16(ports.0));
    let _ = tokio::join!(a.finish(), b.finish());
}
pub(super) struct Transfer {
    pub meter: budget::Meter,
    pub cloud: Option<r2::Fetch>,
    pub remote_only: bool,
    pub min_free: u64,
    pub tx: mpsc::SyncSender<Input>,
    pub ticket: Uuid,
    pub file: Offer,
    pub up: Option<Pipe>,
    pub down: Option<Pipe>,
    pub path: Option<PathBuf>,
}
async fn bounded<T>(f: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(60), f)
        .await
        .context("文件流空闲超时，请重试")?
}
impl Transfer {
    pub async fn run(mut self) {
        let result = self.copy().await;
        let result = result.map_err(|e| {
            if e.downcast_ref::<std::io::Error>().is_some() {
                anyhow::anyhow!("文件读写或连接中断，请检查磁盘和网络")
            } else {
                e
            }
        });
        let mut end = Input::Finished(self.ticket, result);
        while let Err(mpsc::TrySendError::Full(pending)) = self.tx.try_send(end) {
            end = pending;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    async fn credit(&mut self, remaining: u64) -> Result<usize> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .try_send(Input::Credit(
                self.ticket,
                remaining.min(CHUNK as u64) as usize,
                tx,
            ))
            .map_err(|_| anyhow::anyhow!("调度繁忙，稍后续传"))?;
        rx.await.context("传输已撤销")
    }

    async fn verify_remote(&mut self, cloud: &r2::Fetch) -> Result<()> {
        let size = self.file.size;
        if !cloud.keep_local
            && let Some((head, probe)) = &cloud.probes
        {
            let client = r2::http()
                .map_err(|_| anyhow::anyhow!("Could not initialize HTTPS for R2 verification"))?;
            let mut requests = vec![(client.head(&head.0), reqwest::StatusCode::OK)];
            if size > 0 {
                requests.push((
                    client
                        .get(&probe.0)
                        .header(reqwest::header::RANGE, "bytes=0-0")
                        .header("x-amz-checksum-mode", "ENABLED"),
                    reqwest::StatusCode::PARTIAL_CONTENT,
                ));
            }
            for (request, status) in requests {
                let Ok(response) = request.timeout(Duration::from_secs(10)).send().await else {
                    continue;
                };
                ensure!(
                    response.status() != reqwest::StatusCode::NOT_FOUND,
                    "R2 object not found"
                );
                if response.status() == status
                    && checked_headers(
                        response.headers(),
                        &self.file,
                        status == reqwest::StatusCode::PARTIAL_CONTENT,
                    )?
                {
                    return Ok(());
                }
            }
        }
        // Older uploaders, local copies and stores without a checksum still
        // pass through the voice-aware reader and full digest verification.
        let mut reader = cloud_reader(&cloud.url, size).await.map_err(|_| {
            anyhow::anyhow!("Could not open the expected R2 object for verification")
        })?;
        let mut local = if cloud.keep_local {
            let src = self.path.as_ref().context("Attachment record expired")?;
            let temp =
                tempfile::NamedTempFile::new_in(src.parent().context("Invalid attachment path")?)?;
            let (file, path) = temp.into_parts();
            Some((tokio::fs::File::from_std(file), path))
        } else {
            None
        };
        let mut remaining = size;
        let mut hash = hasher();
        let mut buf = vec![0; CHUNK];
        while remaining > 0 {
            let n = self
                .credit(remaining)
                .await
                .map_err(|_| anyhow::anyhow!("Transfer credit unavailable"))?;
            reader.read_exact(&mut buf[..n]).await?;
            self.meter[0].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
            hash.update(&buf[..n]);
            if let Some((file, _)) = &mut local {
                file.write_all(&buf[..n]).await?;
            }
            remaining -= n as u64;
        }
        ensure!(
            reader.read(&mut [0; 1]).await? == 0 && matches_hash(hash, &self.file.sha256),
            "R2 checksum mismatch"
        );
        if let Some((mut file, temp)) = local {
            file.flush().await?;
            file.sync_data().await?;
            drop(file);
            temp.persist_noclobber(self.path.as_ref().unwrap())?;
        }
        Ok(())
    }

    async fn copy(&mut self) -> Result<()> {
        let size = self.file.size;
        let relay = self.up.is_some() && self.down.is_some();
        let mut local = None;
        let mut remote: Option<Reader> = None;
        if self.up.is_some() && !relay {
            if let Some(cloud) = self.cloud.take()
                && let Ok(()) = self.verify_remote(&cloud).await.inspect_err(|error| {
                    eprintln!(
                        "R2 verification failed ({}). Falling back to local transfer.",
                        crate::console::diagnostic(error)
                    )
                })
            {
                let up = self.up.as_mut().unwrap();
                bounded(async {
                    up.out.write_u64(size).await?;
                    up.out.write_all(&hex::decode(&self.file.sha256)?).await?;
                    ensure!(up.input.read(&mut [0; 1]).await? == 0, "发送长度超出声明");
                    up.out.write_u8(1).await?;
                    up.finish().await
                })
                .await?;
                cloud
                    .verified
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                return Ok(());
            }
            let path = self.path.as_ref().context("附件记录已失效")?;
            let written = regular(path).unwrap_or(0);
            ensure!(
                free_space(path.parent().context("附件路径异常")?)?
                    >= self.min_free + size.saturating_sub(written),
                "服务器磁盘安全余量不足，请稍后重试"
            );
        }
        // Relay never enters the filesystem branch. Even prefixes travel only
        // between the two authorized streams, and no payload goes to the actor.
        let mut hash = hasher();
        let mut offset = bounded(async {
            if relay {
                ensure!(self.path.is_none(), "中转不能使用磁盘");
                let down = self.down.as_mut().unwrap();
                let up = self.up.as_mut().unwrap();
                let (offset, sum) = read_prefix(&mut down.input, size).await?;
                up.out.write_u64(offset).await?;
                up.out.write_all(&sum).await?;
                return Ok(offset);
            }
            // The receiver cannot reach R2 directly. Proxy a cloud-only file
            // over the original metered connection without caching its body.
            if self.remote_only {
                let cloud = self.cloud.as_ref().context("R2 已停用，附件没有本地副本")?;
                let down = self.down.as_mut().context("附件记录已失效")?;
                let (n, sum) = read_prefix(&mut down.input, size).await?;
                let mut reader = cloud_reader(&cloud.url, size).await?;
                hash = prefix(&mut reader, n).await?;
                ensure!(
                    hash.clone().finish().as_ref() == sum,
                    "已收部分校验失败，请换新路径下载"
                );
                remote = Some(reader);
                return Ok(n);
            }
            let path = self.path.as_ref().context("附件记录已失效")?;
            let upload = self.up.is_some();
            let mut opts = OpenOptions::new();
            opts.read(true).write(upload);
            match tokio::fs::symlink_metadata(path).await {
                Ok(m) => ensure!(m.is_file() && m.len() <= size, "附件文件类型或长度无效"),
                Err(e) if upload && e.kind() == std::io::ErrorKind::NotFound => {
                    opts.create_new(true);
                }
                _ => bail!("留存文件缺失或不可读"),
            }
            let mut f = opts.open(path).await.context("无法访问服务器留存目录")?;
            let offset = if let Some(up) = &mut self.up {
                let n = f.metadata().await?.len();
                hash = prefix(&mut f, n).await?;
                send_prefix(&mut up.out, n, &hash).await?;
                n
            } else {
                let down = self.down.as_mut().unwrap();
                let (n, sum) = read_prefix(&mut down.input, size).await?;
                hash = prefix(&mut f, n).await?;
                ensure!(
                    hash.clone().finish().as_ref() == sum,
                    "已收部分校验失败，请换新路径下载"
                );
                n
            };
            local = Some(f);
            Ok(offset)
        })
        .await?;
        let mut buf = vec![0; CHUNK];
        while offset < size {
            let n = self.credit(size - offset).await?;
            bounded(async {
                let chunk = &mut buf[..n];
                if let Some(up) = &mut self.up {
                    up.out.write_u32(n as u32).await?;
                    up.input
                        .read_exact(chunk)
                        .await
                        .context("发送方中断，断点已保留")?;
                    self.meter[0].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                } else {
                    if let Some(reader) = &mut remote {
                        reader.read_exact(chunk).await?;
                    } else {
                        local.as_mut().unwrap().read_exact(chunk).await?;
                    }
                }
                if !relay {
                    hash.update(chunk);
                }
                if let Some(down) = &mut self.down {
                    down.out.write_all(chunk).await?;
                    self.meter[1].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                } else {
                    local
                        .as_mut()
                        .unwrap()
                        .write_all(chunk)
                        .await
                        .context("服务器磁盘不足或不可写")?;
                }
                Ok(())
            })
            .await?;
            offset += n as u64;
        }
        bounded(async {
            if let Some(up) = &mut self.up {
                ensure!(up.input.read(&mut [0; 1]).await? == 0, "发送长度超出声明");
            }
            if !relay {
                ensure!(
                    matches_hash(hash, &self.file.sha256),
                    "SHA-256 校验失败，请重新发送"
                );
            }
            if let Some(down) = &mut self.down {
                down.finish().await?;
                ensure!(down.input.read_u8().await? == 1, "下载未确认");
            } else {
                let mut f = local.take().unwrap();
                f.flush().await?;
                f.sync_data().await?;
            }
            if let Some(up) = &mut self.up {
                up.out.write_u8(1).await?;
                up.finish().await?;
            }
            Ok(())
        })
        .await
    }
}
