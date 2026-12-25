use super::*;
use reqwest::header::{CONTENT_RANGE, RANGE};
use tokio::io::{AsyncSeekExt, AsyncWriteExt, SeekFrom};

impl Session<'_> {
    pub(super) async fn relay(&self) -> Result<()> {
        self.owner.phase("正在切换到服务器中转");
        request(
            self.auth(self.client.post(self.url("/switch-relay")))
                .json(&json!({"reason":"客户端选择中转或无法建立直连"})),
        )
        .await?;
        let mut base = 0;
        for entry in &self.info.files {
            if !self.sending {
                self.owner.phase("等待发送方上传文件").update(base);
                loop {
                    let current = self.current().await?;
                    let remote = current
                        .files
                        .get(entry.idx)
                        .context("服务器文件清单不完整")?;
                    if remote.status == "uploaded" {
                        break;
                    }
                    sleep(Duration::from_secs(2)).await;
                }
            }
            let mut failures = 0;
            loop {
                let mut meter = self.owner.phase(if self.sending {
                    "服务器中转 · 上传中"
                } else {
                    "服务器中转 · 下载中"
                });
                meter.update(base);
                let result = if self.sending {
                    self.upload(entry, base, &mut meter).await
                } else {
                    self.download(entry, base, &mut meter).await
                };
                match result {
                    Ok(()) => break,
                    Err(e) if failures >= 3 => return Err(e),
                    Err(_) => {
                        self.owner.phase("连接中断，正在重试续传");
                        sleep(Duration::from_secs(1 << failures)).await;
                        failures += 1;
                    }
                }
            }
            base += entry.size;
        }
        Ok(())
    }

    fn download_url(&self, idx: usize) -> String {
        format!("{}/d/{}/{idx}", self.base, self.info.token)
    }

    async fn upload(&self, entry: &Entry, base: u64, meter: &mut Meter<'_>) -> Result<()> {
        // HEAD measures the server's actual file, independently of peer progress.
        let head = self
            .auth(self.client.head(self.download_url(entry.idx)))
            .send()
            .await
            .context("查询上传进度失败")?;
        ensure!(head.status().is_success(), "无法获取服务器文件大小");
        let mut offset: u64 = head
            .headers()
            .get("content-length")
            .context("缺少文件大小")?
            .to_str()?
            .parse()?;
        ensure!(offset <= entry.size, "服务器偏移量异常");
        meter.update(base + offset);
        let mut file = File::open(part(self.folder, entry.idx)).await?;
        file.seek(SeekFrom::Start(offset)).await?;
        let limit = self.info.relay_chunk_size.clamp(1, 4 * 1024 * 1024) as u64;
        while offset < entry.size {
            let len = limit.min(entry.size - offset);
            let mut chunk = vec![0; len as usize];
            file.read_exact(&mut chunk).await?;
            let body = request(
                self.auth(self.client.post(self.url("/chunk")))
                    .query(&[("idx", entry.idx as u64), ("offset", offset)])
                    .body(chunk),
            )
            .await?;
            ensure!(
                body["received"].as_u64() == Some(offset + len),
                "服务器未确认上传进度"
            );
            offset += len;
            meter.update(base + offset);
        }
        Ok(())
    }

    async fn download(&self, entry: &Entry, base: u64, meter: &mut Meter<'_>) -> Result<()> {
        let mut file = File::options()
            .append(true)
            .open(part(self.folder, entry.idx))
            .await?;
        let mut offset = file.metadata().await?.len();
        ensure!(offset <= entry.size, "本地文件大小异常");
        meter.update(base + offset);
        if offset == entry.size {
            return Ok(());
        }
        let mut response = self
            .auth(self.client.get(self.download_url(entry.idx)))
            .header(RANGE, format!("bytes={offset}-"))
            .send()
            .await
            .context("下载连接失败")?;
        let range = format!("bytes {offset}-{}/{}", entry.size - 1, entry.size);
        ensure!(
            (response.status() == 206
                && response
                    .headers()
                    .get(CONTENT_RANGE)
                    .is_some_and(|v| v == range.as_str()))
                || (offset == 0 && response.status() == 200),
            "服务器返回的续传范围不匹配"
        );
        while let Some(chunk) = response.chunk().await.context("下载中断")? {
            ensure!(
                chunk.len() as u64 <= entry.size - offset,
                "下载内容超过声明大小"
            );
            file.write_all(&chunk).await?;
            offset += chunk.len() as u64;
            meter.update(base + offset);
        }
        file.flush().await?;
        ensure!(offset == entry.size, "下载不完整");
        Ok(())
    }
}
