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
const WRITER_CHANNEL_CAPACITY: usize = 512;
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

enum WriterMsg {
    Frame(std::sync::Arc<Vec<u8>>, tokio::sync::OwnedSemaphorePermit),
    Close,
}

#[derive(Clone)]
pub(crate) struct FrameWriter {
    budget: std::sync::Arc<tokio::sync::Semaphore>,
    tx: mpsc::Sender<WriterMsg>,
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
    pub(crate) fn spawn<W: AsyncWrite + Unpin + Send + 'static>(mut writer: W) -> Self {
        let (tx, mut rx) = mpsc::channel::<WriterMsg>(WRITER_CHANNEL_CAPACITY);
        let task = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    WriterMsg::Frame(frame, _permit) => {
                        let write_res = tokio::time::timeout(WRITE_TIMEOUT, async {
                            writer.write_all(&frame).await?;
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
        Self {
            writer: FrameWriter {
                tx,
                budget: std::sync::Arc::new(tokio::sync::Semaphore::new(BYTE_BUDGET)),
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
        if bytes.len() > MAX_FRAME_BYTES + 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // A legal oversized frame owns the entire connection until flush completes.
        let permit = tokio::select! {
            _ = self.closed() => return Err(io::ErrorKind::BrokenPipe.into()),
            result = self.budget.clone().acquire_many_owned(bytes.len().min(BYTE_BUDGET) as u32) => {
                result.map_err(|_|io::ErrorKind::BrokenPipe)?
            }
        };
        self.tx
            .send(WriterMsg::Frame(bytes, permit))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "JSON-RPC output closed"))
    }

    pub(crate) async fn send_value(&self, message: &Value) -> io::Result<()> {
        let bytes = encode_frame(message)?;
        self.send_preencoded(bytes.into()).await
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
