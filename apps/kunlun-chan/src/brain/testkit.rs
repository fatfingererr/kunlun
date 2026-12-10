//! Helpers of the tests of this module: a small HTTP server on this computer that answers with
//! what a closure says and records what it was asked.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// One request the server took.
#[derive(Debug, Clone)]
pub struct Seen {
    /// The method
    pub method: String,
    /// The path
    pub path: String,
    /// The headers
    pub headers: Vec<(String, String)>,
    /// The body
    pub body: String,
}

impl Seen {
    /// The value of a header.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// What the server answers: status, content type, body.
pub type Answer = (u16, &'static str, String);

/// What the server sends back.
pub enum Reply {
    /// A whole answer
    Whole(Answer),
    /// A server-sent-events body that goes out in the given pieces, a moment apart, so that the
    /// client reads them as separate chunks
    Pieces(Vec<Vec<u8>>),
}

/// Serves `handler` on a port of this computer. Returns the port, the requests seen so far and the
/// task that serves.
pub async fn serve_http(
    handler: impl Fn(&Seen) -> Answer + Send + Sync + 'static,
) -> (u16, Arc<Mutex<Vec<Seen>>>, tokio::task::JoinHandle<()>) {
    serve_reply(move |seen| Reply::Whole(handler(seen))).await
}

/// Serves an event stream that goes out in `pieces` to every request.
pub async fn serve_http_chunks(pieces: Vec<Vec<u8>>) -> (u16, Arc<Mutex<Vec<Seen>>>, tokio::task::JoinHandle<()>) {
    serve_reply(move |_| Reply::Pieces(pieces.clone())).await
}

async fn serve_reply(
    handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static,
) -> (u16, Arc<Mutex<Vec<Seen>>>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);
    let log = seen.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let handler = handler.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let (head_end, length) = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (end, length);
                    }
                };
                while buf.len() < head_end + 4 + length {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.lines();
                let mut first = lines.next().unwrap_or_default().split_whitespace();
                let method = first.next().unwrap_or_default().to_string();
                let path = first.next().unwrap_or_default().to_string();
                let headers = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                    .collect();
                let body = String::from_utf8_lossy(&buf[head_end + 4..head_end + 4 + length]).into_owned();
                let seen = Seen {
                    method,
                    path,
                    headers,
                    body,
                };
                let reply = handler(&seen);
                if let Ok(mut l) = log.lock() {
                    l.push(seen);
                }
                match reply {
                    Reply::Whole((status, content_type, answer)) => {
                        let reply = format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                            answer.len()
                        );
                        let _ = sock.write_all(reply.as_bytes()).await;
                    }
                    Reply::Pieces(pieces) => {
                        let total: usize = pieces.iter().map(Vec::len).sum();
                        let head = format!(
                            "HTTP/1.1 200 X\r\nContent-Type: text/event-stream\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(head.as_bytes()).await;
                        for piece in pieces {
                            let _ = sock.write_all(&piece).await;
                            let _ = sock.flush().await;
                            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                        }
                    }
                }
                let _ = sock.shutdown().await;
            });
        }
    });
    (port, seen, task)
}
