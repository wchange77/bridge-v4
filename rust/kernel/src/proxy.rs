//! 没搬的路由转给 Python 原版（`server.py --behind-kernel`）。
//!
//! 原版是 `BaseHTTPRequestHandler`（HTTP/1.0，回完就断开），所以这里每个请求开一条到原版的 TCP，
//! 照原样写请求头、换掉来源地址（签名的 `X-Bridge-Client`，ADR-002、ADR-030），再把响应原样往回流：
//! 普通响应、SSE（读到原版断开为止，一块一块往回送）、WebSocket（101 之后两边直接对接）。

use axum::body::Body;
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
use http_body::{Body as HttpBody, Frame};
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;

use crate::sign;

/// 请求体最多收这么多再转（原版自己的上限是 2 MB，超了它回 413；分块传的才需要先收齐）。
const COLLECT_MAX: usize = (2 << 20) + 1;
const HOP: [&str; 6] = ["connection", "keep-alive", "proxy-connection", "transfer-encoding", "te", "trailer"];

pub struct Upstream {
    pub addr: SocketAddr,
    pub key: Vec<u8>,
}

fn is_upgrade(h: &HeaderMap) -> bool {
    h.contains_key(http::header::UPGRADE)
        && h.get_all(http::header::CONNECTION).iter().any(|v| v.to_str().is_ok_and(|s| s.to_ascii_lowercase().contains("upgrade")))
}

pub fn text(code: u16, msg: &str) -> Response<Body> {
    Response::builder()
        .status(code)
        .header("content-type", "text/plain; charset=utf-8")
        .header("content-length", msg.len().to_string())
        .body(Body::from(msg.to_string()))
        .unwrap()
}

pub async fn forward(up: &Upstream, ip: &str, mut req: Request<Body>) -> Response<Body> {
    let upgrade = is_upgrade(req.headers());
    let on_upgrade = upgrade.then(|| hyper::upgrade::on(&mut req));
    let (parts, body) = req.into_parts();
    let target = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let method = parts.method.as_str().to_string();

    // 请求头：照原样，去掉逐跳的（升级请求留着 Connection / Upgrade），去掉外面送来的 X-Bridge-Client，补上签名的那个
    let mut head = format!("{method} {target} HTTP/1.1\r\n").into_bytes();
    let chunked = parts.headers.contains_key(http::header::TRANSFER_ENCODING);
    for (k, v) in parts.headers.iter() {
        let name = k.as_str();
        if name == "x-bridge-client" || (HOP.contains(&name) && !(upgrade && name == "connection")) || (chunked && name == "content-length") {
            continue;
        }
        head.extend_from_slice(name.as_bytes());
        head.extend_from_slice(b": ");
        head.extend_from_slice(v.as_bytes());
        head.extend_from_slice(b"\r\n");
    }
    let ts = sign::now().to_string();
    let sig = sign::hex_hmac(&up.key, &[ip, &ts, &method, &target]);
    head.extend_from_slice(format!("x-bridge-client: {ip} {ts} {sig}\r\n").as_bytes());
    if !upgrade {
        head.extend_from_slice(b"connection: close\r\n");
    }

    let conn = match TcpStream::connect(up.addr).await {
        Ok(c) => c,
        Err(e) => return text(502, &format!("舰桥内核连不上后端：{e}")),
    };
    let _ = conn.set_nodelay(true);

    let (mut rd, mut wr) = conn.into_split();
    let writer = if chunked {   // 分块传来的：收齐了再按 Content-Length 发（原版不认分块）
        let data = match collect(body, COLLECT_MAX).await {
            Ok(d) => d,
            Err(e) => return text(400, &format!("请求体读不完：{e}")),
        };
        head.extend_from_slice(format!("content-length: {}\r\n\r\n", data.len()).as_bytes());
        if wr.write_all(&head).await.is_err() || wr.write_all(&data).await.is_err() {
            return text(502, "舰桥内核写不进后端");
        }
        None
    } else {
        head.extend_from_slice(b"\r\n");
        if wr.write_all(&head).await.is_err() {
            return text(502, "舰桥内核写不进后端");
        }
        // 正文另起一个任务边收边转：原版可能不等正文就先回（比如请求体超了上限回 413），这边照样读它的响应
        Some(tokio::spawn(async move {
            let mut body = body;
            while let Some(frame) = body.frame().await {
                match frame {
                    Ok(f) => {
                        if let Ok(d) = f.into_data() {
                            if wr.write_all(&d).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            wr
        }))
    };

    // 响应头
    let mut buf = Vec::with_capacity(8192);
    let end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if buf.len() > 256 << 10 {
            return text(502, "后端的响应头太长");
        }
        let mut chunk = [0u8; 8192];
        let n = match tokio::io::AsyncReadExt::read(&mut rd, &mut chunk).await {
            Ok(0) | Err(_) => return text(502, "后端没回响应就断开了"),
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
    };
    let rest = Bytes::copy_from_slice(&buf[end + 4..]);
    let head_text = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head_text.split("\r\n");
    let status = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse::<u16>().ok()).unwrap_or(502);
    let mut headers = HeaderMap::new();
    let mut length: Option<u64> = None;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        if k == "content-length" {
            length = v.parse().ok();
        }
        if HOP.contains(&k.as_str()) && !(status == 101 && k == "connection") {
            continue;
        }
        if let (Ok(n), Ok(val)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            headers.append(n, val);
        }
    }

    if status == 101 {
        if let Some(on_upgrade) = on_upgrade {
            tokio::spawn(async move {
                let Some(Ok(wr)) = (match writer { Some(w) => Some(w.await), None => None }) else { return };
                let Ok(mut conn) = rd.reunite(wr) else { return };
                if let Ok(up) = on_upgrade.await {
                    let mut io = TokioIo::new(up);
                    if !rest.is_empty() && io.write_all(&rest).await.is_err() {
                        return;
                    }
                    let _ = tokio::io::copy_bidirectional(&mut io, &mut conn).await;
                }
            });
        }
        let mut resp = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS).body(Body::empty()).unwrap();
        *resp.headers_mut() = headers;
        return resp;
    }

    // HEAD、204、304 没有正文（头里的 Content-Length 照留：HEAD 说的是 GET 会回多大）
    let body = if method == "HEAD" || status == 204 || status == 304 || status < 200 {
        Body::empty()
    } else {
        Body::new(Stream { first: (!rest.is_empty()).then_some(rest), conn: Some(rd), left: length, writer })
    };
    let mut resp = Response::builder().status(status).body(body).unwrap();
    *resp.headers_mut() = headers;
    resp
}

async fn collect(body: Body, max: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut body = body;
    while let Some(frame) = body.frame().await {
        let f = frame.map_err(|e| e.to_string())?;
        if let Ok(d) = f.into_data() {
            out.extend_from_slice(&d);
            if out.len() > max {
                break;
            }
        }
    }
    Ok(out)
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

/// 后端响应的正文：先给已经读到的那段，再从连接上读到断开（或者读够 Content-Length）。
struct Stream {
    first: Option<Bytes>,
    conn: Option<tokio::net::tcp::OwnedReadHalf>,
    left: Option<u64>,
    /// 还在往原版写请求体的任务：正文读完或者被丢下时一起结束
    writer: Option<tokio::task::JoinHandle<tokio::net::tcp::OwnedWriteHalf>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(w) = self.writer.take() {
            w.abort();
        }
    }
}

impl HttpBody for Stream {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        let this = &mut *self;
        if let Some(b) = this.first.take() {
            let b = match this.left {
                Some(l) if (b.len() as u64) > l => b.slice(..l as usize),
                _ => b,
            };
            if let Some(l) = this.left.as_mut() {
                *l -= b.len() as u64;
            }
            return Poll::Ready(Some(Ok(Frame::data(b))));
        }
        if this.left == Some(0) {
            this.conn = None;
            return Poll::Ready(None);
        }
        let Some(conn) = this.conn.as_mut() else { return Poll::Ready(None) };
        let mut raw = [0u8; 16384];
        let mut rb = ReadBuf::new(&mut raw);
        match Pin::new(conn).poll_read(cx, &mut rb) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => {
                this.conn = None;
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(Ok(())) => {
                let got = rb.filled();
                if got.is_empty() {
                    this.conn = None;
                    return Poll::Ready(None);
                }
                let mut b = Bytes::copy_from_slice(got);
                if let Some(l) = this.left.as_mut() {
                    if (b.len() as u64) > *l {
                        b = b.slice(..*l as usize);
                    }
                    *l -= b.len() as u64;
                }
                Poll::Ready(Some(Ok(Frame::data(b))))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.first.is_none() && (self.conn.is_none() || self.left == Some(0))
    }

    fn size_hint(&self) -> http_body::SizeHint {
        match self.left {
            Some(l) => http_body::SizeHint::with_exact(l),
            None => http_body::SizeHint::default(),
        }
    }
}
