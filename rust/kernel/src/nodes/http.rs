use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use bytes::{Bytes, BytesMut};
use http::{Request, Response};
use http_body::{Body as HttpBody, Frame};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, ReadBuf};

use super::install::{Install, base};
use super::{RpcError, problem};
use crate::Kernel;
use crate::plugins::Req;
use crate::py::{self, Fail, Res};

fn response(code: u16, kind: &str, len: u64, body: Body) -> Response<Body> {
    Response::builder().status(code).header("content-type", kind).header("content-length", len)
        .header("cache-control", "no-store").header("cache-control", "no-cache").body(body).unwrap()
}

fn json_response(code: u16, value: &Value) -> Response<Body> {
    let body = py::py_json(value);
    response(code, "application/json; charset=utf-8", body.len() as u64, Body::from(body))
}

pub(super) fn response_problem(code: u16, text: &str) -> Response<Body> {
    json_response(code, &problem(code, text).1)
}

const DOWNLOAD_CHUNK: usize = 256 << 10;

struct Download {
    file: tokio::fs::File,
    buf: BytesMut,
    chunk: usize,
}

impl Download {
    fn new(file: std::fs::File, len: u64) -> Self {
        let cap = len.min(DOWNLOAD_CHUNK as u64) as usize;
        let chunk = cap.max(1);
        let mut file = tokio::fs::File::from_std(file);
        file.set_max_buf_size(chunk);
        Self { file, buf: BytesMut::with_capacity(cap), chunk }
    }
}

impl HttpBody for Download {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        let want = this.chunk;
        if this.buf.capacity() < want {
            this.buf.reserve(want);
        }
        let spare = this.buf.spare_capacity_mut();
        let cap = spare.len().min(want);
        let mut buf = ReadBuf::uninit(&mut spare[..cap]);
        match Pin::new(&mut this.file).poll_read(cx, &mut buf) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Some(Err(e))),
            Poll::Ready(Ok(())) => {
                let n = buf.filled().len();
                if n == 0 { return Poll::Ready(None); }
                // SAFETY: `poll_read` initialized the first `n` bytes of `spare[..cap]`, and `this.buf` starts empty.
                unsafe { this.buf.set_len(n); }
                Poll::Ready(Some(Ok(Frame::data(this.buf.split().freeze()))))
            }
        }
    }
}

impl Kernel {
    pub(crate) async fn device(self: &Arc<Self>, ip: String, request: Request<Body>) -> Response<Body> {
        let n = self.nodes.as_ref().unwrap();
        let r = Req {
            ip, method: request.method().to_string(), target: request.uri().to_string(),
            path: request.uri().path().to_string(), query: request.uri().query().unwrap_or("").to_string(),
            headers: request.headers().clone(), members: None,
        };
        let action = match r.path.as_str() {
            "/v1/nodes/pair" => "配对",
            "/v1/nodes/connect" => "连接",
            _ => "接入",
        };
        if !n.near(&r.ip, self.gate.listed(&r.ip)) {
            return response_problem(403, &format!("{}{action}只收局域网 / Tailscale 里的地址", if action == "接入" { "" } else { "节点" }));
        }
        if action == "连接" {
            return tokio::task::block_in_place(|| n.upgrade(&r, request));
        }
        if action == "配对" {
            let len: usize = r.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
            if len > 4096 { return response_problem(413, "请求体不对"); }
            if len == 0 { return response_problem(400, "请求体不对"); }
            // 访客也能到这里：慢慢吐字节的请求不能一直占着连接，和成员接口的 read_body 一样限 10 秒。
            let body = tokio::time::timeout(std::time::Duration::from_secs(10), axum::body::to_bytes(request.into_body(), len))
                .await
                .ok()
                .and_then(Result::ok);
            let v = body.filter(|raw| raw.len() == len).and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
            let Some(v) = v.filter(Value::is_object) else { return response_problem(400, "请求体要是 JSON 对象"); };
            return match tokio::task::block_in_place(|| n.pair(&v, &r.ip, &base(r.header("host").unwrap_or("")))) {
                Ok((code, v)) => json_response(code, &v),
                Err(e) => {
                    eprintln!("节点配对：{}", e.text());
                    response_problem(500, "节点配对未保存")
                }
            };
        }
        match tokio::task::block_in_place(|| n.setup(&r)) {
            Install::Json(code, v) => json_response(code, &v),
            Install::Text(text) => response(200, "text/plain; charset=utf-8", text.len() as u64, Body::from(text)),
            Install::File(file, len, name) => {
                let kind = if name.ends_with(".ps1") || name.ends_with(".sh") { "text/plain; charset=utf-8" }
                    else { "application/octet-stream" };
                response(200, kind, len, Body::new(Download::new(file, len)))
            }
        }
    }

    pub(crate) fn nodes_view(&self) -> Value {
        let n = self.nodes.as_ref().unwrap();
        let mut v = n.view();
        if v["enabled"] == true {
            let mut endpoints = n.endpoints();
            if endpoints.is_empty() {
                endpoints = self.hub_addresses();
            }
            v["endpoint"] = json!(endpoints.first().and_then(|e| e["url"].as_str()).unwrap_or(""));
            v["endpoints"] = json!(endpoints);
        }
        v
    }

    pub(crate) async fn nodes_shell(&self, op: &str, b: &Value) -> Res<Value> {
        let n = self.nodes.as_ref().unwrap();
        let id = b["id"].as_str().unwrap_or("");
        match op {
            "nodes.view" => Ok(tokio::task::block_in_place(|| n.view())),
            "nodes.online" => Ok(json!(n.online(id))),
            "nodes.hello" => Ok(n.hello(id)),
            "nodes.invoke" => {
                let seconds = b["seconds"].as_u64().unwrap_or(60).min(3_600);
                let operation = b["operation"].as_str().unwrap_or("");
                match n.invoke(id, operation, &b["arguments"], seconds).await {
                    Ok(v) => Ok(json!({"result": v})),
                    Err(RpcError::Remote(e)) => Ok(json!({"remote": true, "error": e})),
                    Err(RpcError::Timeout(e)) => Err(Fail::other("TimeoutError", e)),
                    Err(RpcError::Closed(e)) => Err(Fail::other("ConnectionError", e)),
                }
            }
            _ => Err(Fail::value("没有这个内核方法")),
        }
    }
}
