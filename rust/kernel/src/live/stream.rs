use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use bytes::Bytes;
use http::Response;
use http_body::{Body as HttpBody, Frame};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

use crate::Kernel;
use crate::plugins::Req;

use super::Live;

struct Client {
    live: Arc<Live>,
    rx: mpsc::Receiver<Bytes>,
}

impl Drop for Client {
    fn drop(&mut self) {
        let mut st = self.live.st.lock().unwrap();
        st.clients -= 1;
        st.left_at = self.live.now();
    }
}

impl HttpBody for Client {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.get_mut().rx.poll_recv(cx).map(|b| b.map(|data| Ok(Frame::data(data))))
    }
}

pub(super) fn response(body: Body) -> Response<Body> {
    Response::builder().status(200)
        .header("Content-Type", "text/event-stream; charset=utf-8")
        .header("Cache-Control", "no-store").header("X-Accel-Buffering", "no")
        .body(body).unwrap()
}

async fn filter_frame(tx: &mpsc::Sender<Bytes>, frame: impl Future<Output = Option<String>>) -> Option<String> {
    tokio::select! {
        biased;
        _ = tx.closed() => None,
        value = tokio::time::timeout(Duration::from_secs(30), frame) => value.ok().flatten(),
    }
}

impl Live {
    pub(crate) fn stream_for(self: &Arc<Self>, k: Arc<Kernel>, req: Req) -> Response<Body> {
        let suite = k.registry.suite("live").unwrap().to_string();
        let Some(generation) = k.suites.generation(&suite) else {
            return crate::suite_not_found(&req.method, &req.target, &req.headers, k.gzip_min);
        };
        let req = Arc::new(req);
        let owner = k.clone();
        self.stream(move |v| {
            let (k, req) = (k.clone(), req.clone());
            async move {
                let who = k.visibility_subject(&req).await.ok()?;
                k.audit(&req, &who).await.ok()?;
                let shown = k.filter.ask(&json!({"op": "vis", "obj": v.to_string(), "who": who})).await.ok()?;
                shown["body"].as_str().map(str::to_string)
            }
        }, async move {
            owner.suites.wait_disabled(&suite, generation).await;
        })
    }

    pub(super) fn stream<F, Fut>(self: &Arc<Self>, mut filter: F, stop: impl Future<Output = ()> + Send + 'static) -> Response<Body>
    where F: FnMut(Value) -> Fut + Send + 'static, Fut: Future<Output = Option<String>> + Send {
        self.st.lock().unwrap().clients += 1;
        let live = self.clone();
        let (tx, rx) = mpsc::channel(1);
        let mut changes = self.change.subscribe();
        let push = async move {
            let snap = live.snapshot();
            let mut last = snap["seq"].as_u64().unwrap_or(0);
            let Some(shown) = filter_frame(&tx, filter(snap)).await else { return };
            let frame = format!("retry: 5000\nevent: snap\ndata: {shown}\n\n");
            let write = |b| tx.send_timeout(b, Duration::from_secs(30));
            if write(Bytes::from(frame)).await.is_err() { return; }
            let mut sent = Instant::now();
            loop {
                let changed = tokio::select! {
                    biased;
                    _ = tx.closed() => break,
                    _ = changes.wait_for(|&seq| seq > last) => true,
                    _ = sleep_until(sent + Duration::from_secs(15)) => false,
                };
                let frame = if changed {
                    tokio::select! {
                        _ = tx.closed() => break,
                        _ = sleep_until(sent + Duration::from_secs(2)) => {}
                    }
                    let delta = live.delta(last);
                    last = delta["seq"].as_u64().unwrap_or(last);
                    let Some(shown) = filter_frame(&tx, filter(delta)).await else { break };
                    Bytes::from(format!("event: delta\ndata: {shown}\n\n"))
                } else {
                    Bytes::from_static(b": ping\n\n")
                };
                if write(frame).await.is_err() { break; }
                sent = Instant::now();
            }
        };
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = stop => {}
                _ = push => {}
            }
        });
        response(Body::new(Client { live: self.clone(), rx }))
    }
}
