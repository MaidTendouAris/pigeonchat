use super::*;
use std::path::PathBuf;
use tokio::{
    fs::OpenOptions,
    io::{AsyncReadExt, AsyncWriteExt},
};

pub(super) struct Pipe {
    pub out: quinn::SendStream,
    pub input: quinn::RecvStream,
}
pub(super) struct Transfer {
    pub meter: budget::Meter,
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
    async fn copy(&mut self) -> Result<()> {
        let size = self.file.size;
        let relay = self.up.is_some() && self.down.is_some();
        let mut local = None;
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
            let (tx, rx) = oneshot::channel();
            self.tx
                .try_send(Input::Credit(
                    self.ticket,
                    (size - offset).min(CHUNK as u64) as usize,
                    tx,
                ))
                .map_err(|_| anyhow::anyhow!("调度繁忙，稍后续传"))?;
            let n = rx.await.context("传输已撤销")?;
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
                    local.as_mut().unwrap().read_exact(chunk).await?;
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
                ensure!(
                    up.input.read_chunk(1, true).await?.is_none(),
                    "发送长度超出声明"
                );
            }
            if !relay {
                ensure!(
                    matches_hash(hash, &self.file.sha256),
                    "SHA-256 校验失败，请重新发送"
                );
            }
            if let Some(down) = &mut self.down {
                down.out.finish()?;
                ensure!(down.input.read_u8().await? == 1, "下载未确认");
                if let Some(up) = &mut self.up {
                    up.out.write_u8(1).await?;
                    up.out.finish()?;
                }
            } else {
                let mut f = local.take().unwrap();
                f.flush().await?;
                f.sync_data().await?;
            }
            Ok(())
        })
        .await
    }
}
