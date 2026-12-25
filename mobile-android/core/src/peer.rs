use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncSeekExt, AsyncWriteExt, SeekFrom},
    net::TcpStream,
    sync::mpsc,
    time::{interval, timeout},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use webrtc::{
    api::APIBuilder,
    data_channel::{
        RTCDataChannel, data_channel_message::DataChannelMessage,
        data_channel_state::RTCDataChannelState,
    },
    ice_transport::{ice_candidate::RTCIceCandidateInit, ice_server::RTCIceServer},
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        sdp::session_description::RTCSessionDescription,
    },
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Channel = Arc<RTCDataChannel>;
type Inbox = mpsc::Receiver<DataChannelMessage>;

async fn signal(ws: &mut Socket, data: Value) -> Result<()> {
    ws.send(Message::Text(
        json!({"type":"signal","data":data}).to_string().into(),
    ))
    .await?;
    Ok(())
}

async fn next(ws: &mut Socket) -> Result<Value> {
    loop {
        match ws.next().await.context("实时连接已关闭")?? {
            Message::Text(s) => return Ok(serde_json::from_str(&s)?),
            Message::Close(_) => bail!("实时连接已关闭"),
            _ => continue,
        }
    }
}

impl Session<'_> {
    pub(super) async fn direct(&self) -> Result<bool> {
        let role = if self.sending { "sender" } else { "receiver" };
        let mut url = Url::parse(&format!("{}/ws/{}", self.base, self.info.token))?;
        let _ = url.set_scheme(if url.scheme() == "https" { "wss" } else { "ws" });
        url.query_pairs_mut()
            .append_pair("role", role)
            .append_pair("key", &self.key);
        self.owner.phase(if self.sending {
            "等待对方输入取件码"
        } else {
            "等待发送方上线"
        });
        let mut ws = match timeout(Duration::from_secs(15), connect_async(url.as_str())).await {
            Ok(Ok((ws, _))) => ws,
            _ => return Ok(false),
        };
        let mut poll = interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                msg = next(&mut ws)=> match msg?["type"].as_str() {
                    Some("peer-present")=>break,
                    Some("p2p-failed")=>return Ok(false),
                    Some("replaced")=>bail!("传输已由另一台设备接管"),
                    _=>(),
                },
                _ = poll.tick()=> {
                    if self.current().await?.transport=="relay" {return Ok(false);}
                    ws.send(Message::Text(json!({"type":"ping"}).to_string().into())).await?;
                }
            }
        }
        if self.info.files.iter().all(|e| e.size <= u32::MAX as u64) {
            for attempt in 0..3 {
                self.owner.phase(if attempt == 0 {
                    "正在建立直连"
                } else {
                    "直连中断，正在重新连接"
                });
                let config = RTCConfiguration {
                    ice_servers: self
                        .info
                        .stun
                        .iter()
                        .map(|url| RTCIceServer {
                            urls: vec![url.clone()],
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                };
                let Ok(pc) = APIBuilder::new().build().new_peer_connection(config).await else {
                    break;
                };
                let result = self.attempt(&pc, &mut ws).await;
                let _ = pc.close().await;
                match result {
                    Ok(true) => return Ok(true),
                    Ok(false) => break,
                    Err(_) if attempt < 2 => {
                        if self.current().await?.transport == "relay" {
                            return Ok(false);
                        }
                        sleep(Duration::from_millis(900)).await;
                    }
                    Err(_) => break,
                }
            }
        }
        let _ = ws
            .send(Message::Text(
                json!({"type":"p2p-failed"}).to_string().into(),
            ))
            .await;
        Ok(false)
    }

    async fn attempt(&self, pc: &RTCPeerConnection, ws: &mut Socket) -> Result<bool> {
        let (ice_tx, mut ice_rx) = mpsc::channel(64);
        pc.on_ice_candidate(Box::new(move |candidate| {
            let tx = ice_tx.clone();
            Box::pin(async move {
                if let Some(c) = candidate.and_then(|c| c.to_json().ok()) {
                    let _ = tx.send(c).await;
                }
            })
        }));
        let (channel_tx, mut channel_rx) = mpsc::channel(2);
        let (tx, mut inbox) = mpsc::channel(64);
        if self.sending {
            for label in ["data", "ctrl"] {
                let ch = pc.create_data_channel(label, None).await?;
                attach(ch, channel_tx.clone(), tx.clone());
            }
            let offer = pc.create_offer(None).await?;
            pc.set_local_description(offer.clone()).await?;
            signal(ws, json!({"kind":"sdp","description":offer})).await?;
        } else {
            pc.on_data_channel(Box::new(move |ch| {
                attach(ch, channel_tx.clone(), tx.clone());
                Box::pin(async {})
            }));
        }
        let mut pending: Vec<RTCIceCandidateInit> = Vec::new();
        let mut remote = false;
        let mut data = None;
        let mut ctrl = None;
        let limit = sleep(Duration::from_millis(
            self.info.p2p_timeout_ms.clamp(1000, 60000),
        ));
        tokio::pin!(limit);
        while data.is_none() || ctrl.is_none() {
            tokio::select! {
                _=&mut limit=>bail!("直连超时"),
                Some(ch)=channel_rx.recv()=>match ch.label() {
                    "data"=>data=Some(ch),
                    "ctrl"=>ctrl=Some(ch),
                    _=>(),
                },
                Some(candidate)=ice_rx.recv()=>signal(ws,json!({"kind":"ice","candidate":candidate})).await?,
                message=next(ws)=>{
                    let msg=message?;
                    match msg["type"].as_str() {
                        Some("p2p-failed"|"replaced")=>return Ok(false),
                        Some("peer-left")=>bail!("对方已离线"),
                        Some("signal")=>{
                            let payload=&msg["data"];
                            match payload["kind"].as_str() {
                                Some("sdp")=>{
                                    let desc:RTCSessionDescription=serde_json::from_value(payload["description"].clone())?;
                                    pc.set_remote_description(desc).await?;
                                    remote=true;
                                    for candidate in pending.drain(..) {let _=pc.add_ice_candidate(candidate).await;}
                                    if !self.sending {
                                        let answer=pc.create_answer(None).await?;
                                        pc.set_local_description(answer.clone()).await?;
                                        signal(ws,json!({"kind":"sdp","description":answer})).await?;
                                    }
                                }
                                Some("ice")=>{
                                    let candidate=serde_json::from_value(payload["candidate"].clone())?;
                                    if remote {let _=pc.add_ice_candidate(candidate).await;}
                                    else if pending.len()<128 {pending.push(candidate);}
                                }
                                _=>(),
                            }
                        }
                        _=>(),
                    }
                }
            }
        }
        let channel = data.context("缺少数据通道")?;
        let transfer = async {
            if self.sending {
                self.send_files(&channel, &mut inbox).await
            } else {
                self.receive_files(&channel, &mut inbox).await
            }
        };
        tokio::pin!(transfer);
        let mut ping = interval(Duration::from_secs(20));
        loop {
            tokio::select! {
                result=&mut transfer=>return result.map(|_|true),
                _=ping.tick()=>ws.send(Message::Text(json!({"type":"ping"}).to_string().into())).await?,
                msg=next(ws)=>match msg?["type"].as_str() {
                    Some("p2p-failed")=>return Ok(false),
                    // Signaling can close before the last SCTP acknowledgement drains.
                    Some("peer-left") if !self.sending => {
                        return timeout(Duration::from_secs(5), &mut transfer).await?.map(|_| true);
                    }
                    Some("peer-left"|"replaced")=>bail!("连接中断"),
                    _=>(),
                }
            }
        }
    }

    async fn send_files(&self, ch: &Channel, inbox: &mut Inbox) -> Result<()> {
        let mut meter = self.owner.phase("直连发送中");
        let mut offsets = vec![0; self.info.files.len()];
        if let Ok(Some(msg)) = timeout(Duration::from_secs(3), inbox.recv()).await {
            let hello: Value = serde_json::from_slice(&msg.data)?;
            ensure!(hello["t"] == "hello", "直连握手失败");
            for file in hello["files"].as_array().context("缺少续传信息")? {
                let idx = file["idx"].as_u64().context("缺少文件编号")? as usize;
                let offset = file["received"].as_u64().context("缺少续传位置")?;
                ensure!(
                    idx < offsets.len() && offset <= self.info.files[idx].size,
                    "无效的续传位置"
                );
                offsets[idx] = offset;
            }
        }
        let mut base = 0;
        let mut outstanding = 0;
        for entry in &self.info.files {
            let mut offset = offsets[entry.idx];
            let mut file = File::open(part(self.folder, entry.idx)).await?;
            file.seek(SeekFrom::Start(offset)).await?;
            meter.update(base + offset);
            if offset < entry.size {
                outstanding += 1;
            }
            while offset < entry.size {
                timeout(Duration::from_secs(30), async {
                    while ch.buffered_amount().await > 4 * 1024 * 1024
                        && ch.ready_state() == RTCDataChannelState::Open
                    {
                        sleep(Duration::from_millis(8)).await;
                    }
                })
                .await?;
                let n = (entry.size - offset).min(self.info.p2p_chunk_size.clamp(1, 16384) as u64)
                    as usize;
                let mut buf = vec![0; n + 8];
                buf[..4].copy_from_slice(&(entry.idx as u32).to_le_bytes());
                buf[4..8].copy_from_slice(&(offset as u32).to_le_bytes());
                file.read_exact(&mut buf[8..]).await?;
                ch.send(&buf.into()).await?;
                offset += n as u64;
                meter.update(base + offset);
            }
            base += entry.size;
        }
        ch.send_text(r#"{"t":"all-done"}"#).await?;
        // Both the web receiver and this client send file-ok on data.
        while outstanding > 0 {
            let msg = timeout(Duration::from_secs(90), inbox.recv())
                .await?
                .context("接收确认中断")?;
            let ack: Value = serde_json::from_slice(&msg.data)?;
            let idx = ack["idx"].as_u64().context("无效的接收确认")? as usize;
            let entry = self.info.files.get(idx).context("文件编号无效")?;
            ensure!(
                ack["t"] == "file-ok" && ack["sha256"].as_str() == entry.sha256.as_deref(),
                "接收方校验失败"
            );
            if offsets[idx] < entry.size {
                offsets[idx] = entry.size;
                outstanding -= 1;
            }
        }
        drain(ch).await
    }

    async fn receive_files(&self, ch: &Channel, inbox: &mut Inbox) -> Result<()> {
        let mut meter = self.owner.phase("直连接收中");
        let mut files = Vec::new();
        let mut offsets = Vec::new();
        let mut hello = Vec::new();
        for entry in &self.info.files {
            let file = File::options()
                .append(true)
                .open(part(self.folder, entry.idx))
                .await?;
            let offset = file.metadata().await?.len();
            hello.push(json!({"idx":entry.idx,"received":offset}));
            files.push(file);
            offsets.push(offset);
        }
        let mut got = offsets.iter().sum::<u64>();
        meter.update(got);
        ch.send_text(json!({"t":"hello","files":hello}).to_string())
            .await?;
        loop {
            let msg = timeout(Duration::from_secs(35), inbox.recv())
                .await?
                .context("接收中断")?;
            if msg.is_string {
                let control: Value = serde_json::from_slice(&msg.data)?;
                if control["t"] == "all-done" {
                    break;
                }
                continue;
            }
            let (idx, offset, payload) = frame(&msg.data)?;
            let entry = self.info.files.get(idx).context("文件编号错误")?;
            ensure!(
                offset == offsets[idx] && offset + payload.len() as u64 <= entry.size,
                "分块位置异常"
            );
            files[idx].write_all(payload).await?;
            offsets[idx] += payload.len() as u64;
            got += payload.len() as u64;
            meter.update(got);
        }
        for (file, entry) in files.iter_mut().zip(&self.info.files) {
            file.flush().await?;
            ensure!(offsets[entry.idx] == entry.size, "文件接收不完整");
        }
        let mut verify = self.owner.phase("直连校验中");
        let mut receipts = Vec::new();
        for entry in &self.info.files {
            let hash = digest(self.folder, entry, &mut verify).await?;
            ensure!(entry.sha256.as_deref() == Some(&hash), "校验失败");
            if entry.size > 0 {
                receipts.push(json!({"t":"file-ok","idx":entry.idx,"sha256":hash}).to_string());
            }
        }
        // Once all files are verified locally, a peer closing its connection
        // after the last receipt must not cause a second download.
        for receipt in receipts {
            let _ = ch.send_text(receipt).await;
        }
        let _ = timeout(Duration::from_secs(2), drain(ch)).await;
        Ok(())
    }
}

fn frame(buf: &[u8]) -> Result<(usize, u64, &[u8])> {
    ensure!(buf.len() > 8, "无效的直连分块");
    let idx = u32::from_le_bytes(buf[..4].try_into()?) as usize;
    let offset = u32::from_le_bytes(buf[4..8].try_into()?) as u64;
    Ok((idx, offset, &buf[8..]))
}

fn attach(ch: Channel, open: mpsc::Sender<Channel>, tx: mpsc::Sender<DataChannelMessage>) {
    ch.on_message(Box::new(move |msg| {
        let tx = tx.clone();
        Box::pin(async move {
            let _ = tx.send(msg).await;
        })
    }));
    let weak = Arc::downgrade(&ch);
    ch.on_open(Box::new(move || {
        Box::pin(async move {
            if let Some(ch) = weak.upgrade() {
                let _ = open.send(ch).await;
            }
        })
    }));
}

async fn drain(ch: &Channel) -> Result<()> {
    timeout(Duration::from_secs(30), async {
        while ch.buffered_amount().await > 0 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

#[test]
fn web_frame_is_little_endian() {
    assert_eq!(
        frame(&[2, 0, 0, 0, 0, 0, 1, 0, 7, 9]).unwrap(),
        (2, 65536, &[7, 9][..])
    );
    assert!(frame(&[0; 8]).is_err());
}
