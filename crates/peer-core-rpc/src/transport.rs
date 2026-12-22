use crate::protocol::MAX_FRAME_BYTES;
use peer_runtime::CancellationToken;
use serde_json::Value;
use std::{io, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinHandle,
};

const BYTE_BUDGET: usize = 16 * 1024 * 1024;
const PRIORITY_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const WRITER_CHANNEL_CAPACITY: usize = 512;
const PRIORITY_WRITER_CHANNEL_CAPACITY: usize = 128;
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) struct BoundedLineReader<R> {
    inner: BufReader<R>,
}

impl<R: AsyncRead + Unpin> BoundedLineReader<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            inner: BufReader::with_capacity(8192, reader),
        }
    }

    /// Reads one `\n`-terminated frame up to `MAX_FRAME_BYTES` (excluding `\n`).
    /// Returns `Ok(None)` on clean EOF at a frame boundary or cancellation.
    pub(crate) async fn next_line(
        &mut self,
        shutdown: &CancellationToken,
    ) -> io::Result<Option<Vec<u8>>> {
        let mut line = Vec::new();
        loop {
            if shutdown.is_cancelled() {
                return Ok(None);
            }
            let buf = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return Ok(None),
                chunk = self.inner.fill_buf() => chunk?,
            };
            if buf.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Incomplete JSON-RPC input frame",
                ));
            }
            if let Some(newline_pos) = buf.iter().position(|b| *b == b'\n') {
                if line.len() + newline_pos > MAX_FRAME_BYTES {
                    let consume_len = newline_pos + 1;
                    self.inner.consume(consume_len);
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "JSON-RPC input frame too large",
                    ));
                }
                line.extend_from_slice(&buf[..newline_pos]);
                self.inner.consume(newline_pos + 1);
                if line.ends_with(b"\r") {
                    line.pop();
                }
                return Ok(Some(line));
            }
            let chunk_len = buf.len();
            if line.len() + chunk_len > MAX_FRAME_BYTES {
                self.inner.consume(chunk_len);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "JSON-RPC input frame too large",
                ));
            }
            line.extend_from_slice(buf);
            self.inner.consume(chunk_len);
        }
    }
}

const SEGMENT: usize = 64 * 1024;
enum Frame {
    Shared(std::sync::Arc<Vec<u8>>),
    Segmented(Vec<Vec<u8>>),
}
impl Frame {
    fn chunks(&self) -> &[Vec<u8>] {
        match self {
            Self::Shared(v) => std::slice::from_ref(v.as_ref()),
            Self::Segmented(v) => v,
        }
    }
    fn len(&self) -> usize {
        self.chunks().iter().map(Vec::len).sum()
    }
}
#[derive(Default)]
struct Encoder {
    parts: Vec<Vec<u8>>,
    len: usize,
}
impl io::Write for Encoder {
    fn write(&mut self, mut bytes: &[u8]) -> io::Result<usize> {
        let count = bytes.len();
        if count > MAX_FRAME_BYTES - self.len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSON-RPC output frame too large",
            ));
        }
        self.len += count;
        while !bytes.is_empty() {
            if self.parts.last().is_none_or(|v| v.len() == SEGMENT) {
                self.parts.push(Vec::new());
            }
            let current = self.parts.last_mut().expect("segment created");
            let take = bytes.len().min(SEGMENT - current.len());
            current.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
        }
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Encoder {
    fn frame(mut self, message: &Value) -> io::Result<Frame> {
        serde_json::to_writer(&mut self, message)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        self.parts.last_mut().expect("JSON is nonempty").push(b'\n');
        Ok(Frame::Segmented(self.parts))
    }
}
enum WriterMsg {
    Frame(Frame, tokio::sync::OwnedSemaphorePermit),
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WritePriority {
    Normal,
    Control,
}

#[derive(Clone)]
pub(crate) struct FrameWriter {
    encoding: [std::sync::Arc<tokio::sync::Mutex<()>>; 2],
    budget: std::sync::Arc<tokio::sync::Semaphore>,
    budget_cap: usize,
    priority_budget: std::sync::Arc<tokio::sync::Semaphore>,
    priority_budget_cap: usize,
    tx: mpsc::Sender<WriterMsg>,
    priority_tx: mpsc::Sender<WriterMsg>,
}

pub(crate) struct FrameWriterHandle {
    writer: FrameWriter,
    task: JoinHandle<io::Result<()>>,
}

// Cancelling a connection must also cancel its writer, even while a socket
// is stalled. Dropping a Tokio JoinHandle by itself would detach the task.
impl Drop for FrameWriterHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FrameWriterHandle {
    pub(crate) fn spawn<W: AsyncWrite + Unpin + Send + 'static>(writer: W) -> Self {
        Self::spawn_with_limits(
            writer,
            WRITER_CHANNEL_CAPACITY,
            PRIORITY_WRITER_CHANNEL_CAPACITY,
            BYTE_BUDGET,
            PRIORITY_BYTE_BUDGET,
        )
    }

    pub(crate) fn spawn_with_limits<W: AsyncWrite + Unpin + Send + 'static>(
        mut writer: W,
        normal_capacity: usize,
        priority_capacity: usize,
        normal_byte_budget: usize,
        priority_byte_budget: usize,
    ) -> Self {
        let (tx, mut rx) = mpsc::channel::<WriterMsg>(normal_capacity.max(1));
        let (priority_tx, mut priority_rx) = mpsc::channel::<WriterMsg>(priority_capacity.max(1));
        let task = tokio::spawn(async move {
            let mut priority_open = true;
            let mut normal_open = true;
            while priority_open || normal_open {
                let next_msg = if priority_open {
                    match priority_rx.try_recv() {
                        Ok(msg) => Some(msg),
                        Err(mpsc::error::TryRecvError::Empty) => {
                            if normal_open {
                                tokio::select! {
                                    biased;
                                    p = priority_rx.recv() => {
                                        if p.is_none() {
                                            priority_open = false;
                                            continue;
                                        }
                                        p
                                    }
                                    n = rx.recv() => {
                                        if n.is_none() {
                                            normal_open = false;
                                            continue;
                                        }
                                        n
                                    }
                                }
                            } else {
                                match priority_rx.recv().await {
                                    Some(msg) => Some(msg),
                                    None => {
                                        priority_open = false;
                                        continue;
                                    }
                                }
                            }
                        }
                        Err(mpsc::error::TryRecvError::Disconnected) => {
                            priority_open = false;
                            continue;
                        }
                    }
                } else {
                    match rx.recv().await {
                        Some(msg) => Some(msg),
                        None => {
                            normal_open = false;
                            continue;
                        }
                    }
                };

                let Some(msg) = next_msg else {
                    break;
                };
                match msg {
                    WriterMsg::Frame(frame, _permit) => {
                        let write_res = tokio::time::timeout(WRITE_TIMEOUT, async {
                            for part in frame.chunks() {
                                writer.write_all(part).await?;
                            }
                            writer.flush().await
                        })
                        .await
                        .unwrap_or_else(|_| {
                            Err(io::Error::new(io::ErrorKind::TimedOut, "write timeout"))
                        });
                        write_res?;
                    }
                    WriterMsg::Close => break,
                }
            }
            tokio::time::timeout(WRITE_TIMEOUT, writer.flush())
                .await
                .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "flush timeout")))
        });
        let normal_cap = normal_byte_budget.max(1);
        let priority_cap = priority_byte_budget.max(1);
        Self {
            writer: FrameWriter {
                encoding: Default::default(),
                tx,
                priority_tx,
                budget: std::sync::Arc::new(tokio::sync::Semaphore::new(normal_cap)),
                budget_cap: normal_cap,
                priority_budget: std::sync::Arc::new(tokio::sync::Semaphore::new(priority_cap)),
                priority_budget_cap: priority_cap,
            },
            task,
        }
    }

    pub(crate) fn writer(&self) -> FrameWriter {
        self.writer.clone()
    }

    pub(crate) async fn finish(mut self) -> io::Result<()> {
        if tokio::time::timeout(WRITE_TIMEOUT, self.writer.tx.send(WriterMsg::Close))
            .await
            .is_err()
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match (&mut self.task).await {
            Ok(result) => result,
            Err(join_err) => Err(io::Error::other(format!("writer task failed: {join_err}"))),
        }
    }
}

pub(crate) fn encode_frame(message: &Value) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(message)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "JSON-RPC output frame too large",
        ));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

impl FrameWriter {
    pub(crate) async fn closed(&self) {
        self.tx.closed().await;
    }

    pub(crate) async fn send_preencoded(&self, bytes: std::sync::Arc<Vec<u8>>) -> io::Result<()> {
        self.send_preencoded_with_priority(bytes, WritePriority::Normal, None)
            .await
    }

    pub(crate) async fn send_preencoded_with_priority(
        &self,
        bytes: std::sync::Arc<Vec<u8>>,
        priority: WritePriority,
        enqueue_timeout: Option<Duration>,
    ) -> io::Result<()> {
        self.enqueue(Frame::Shared(bytes), priority, enqueue_timeout)
            .await
    }
    async fn enqueue(
        &self,
        bytes: Frame,
        priority: WritePriority,
        enqueue_timeout: Option<Duration>,
    ) -> io::Result<()> {
        if bytes.len() > MAX_FRAME_BYTES + 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let (tx, budget, budget_cap, lane_label) = match priority {
            WritePriority::Normal => (&self.tx, &self.budget, self.budget_cap, "normal"),
            WritePriority::Control => (
                &self.priority_tx,
                &self.priority_budget,
                self.priority_budget_cap,
                "control",
            ),
        };
        let requested = bytes.len().min(budget_cap) as u32;
        let enqueue = async {
            let permit = tokio::select! {
                _ = self.closed() => return Err(io::ErrorKind::BrokenPipe.into()),
                result = budget.clone().acquire_many_owned(requested) => {
                    result.map_err(|_| io::ErrorKind::BrokenPipe)?
                }
            };
            tx.send(WriterMsg::Frame(bytes, permit))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "JSON-RPC output closed"))
        };
        match enqueue_timeout {
            Some(limit) => tokio::time::timeout(limit, enqueue)
                .await
                .unwrap_or_else(|_| {
                    Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        format!(
                            "outbound {lane_label} write queue full (backpressure after {}ms)",
                            limit.as_millis()
                        ),
                    ))
                }),
            None => enqueue.await,
        }
    }

    pub(crate) async fn send_value(&self, message: &Value) -> io::Result<()> {
        self.send_value_with_priority(message, WritePriority::Normal, None)
            .await
    }

    pub(crate) async fn send_value_with_priority(
        &self,
        message: &Value,
        priority: WritePriority,
        enqueue_timeout: Option<Duration>,
    ) -> io::Result<()> {
        let send = async {
            // At most one not-yet-budgeted frame per lane. Control never waits on normal encoding.
            let _guard = self.encoding[priority as usize].lock().await;
            self.enqueue(Encoder::default().frame(message)?, priority, None)
                .await
        };
        match enqueue_timeout {
            Some(limit) => tokio::time::timeout(limit, send).await.unwrap_or_else(|_| {
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "outbound write queue full",
                ))
            }),
            None => send.await,
        }
    }
}

#[tokio::test]
async fn oversized_frame_is_exclusive_and_connection_local() {
    let (sink, read) = tokio::io::duplex(32);
    let slow = FrameWriterHandle::spawn(sink);
    let w = slow.writer();
    w.send_preencoded(vec![0; MAX_FRAME_BYTES + 1].into())
        .await
        .unwrap();
    assert_eq!(w.budget.available_permits(), 0);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), w.send_value(&Value::Null))
            .await
            .is_err()
    );
    let fast = FrameWriterHandle::spawn(tokio::io::sink());
    fast.writer().send_value(&Value::Null).await.unwrap();
    fast.finish().await.unwrap();
    drop(read);
    assert!(slow.finish().await.is_err());
    assert_eq!(w.budget.available_permits(), BYTE_BUDGET);
}

#[tokio::test]
async fn cancelling_connection_releases_queued_and_inflight_frames() {
    let (sink, _reader) = tokio::io::duplex(1);
    let handle = FrameWriterHandle::spawn(sink);
    let writer = handle.writer();
    for _ in 0..2 {
        writer
            .send_preencoded(vec![0; BYTE_BUDGET / 2].into())
            .await
            .unwrap();
    }
    tokio::task::yield_now().await;
    assert_eq!(writer.budget.available_permits(), 0);
    drop(handle);
    writer.closed().await;
    assert_eq!(writer.budget.available_permits(), BYTE_BUDGET);
}
