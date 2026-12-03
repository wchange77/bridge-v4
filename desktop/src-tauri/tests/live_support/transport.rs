use axum::{Json, Router, extract::Request, response::IntoResponse};
use blake2::{Blake2b512, Digest};
use bridge_v4_desktop::brain::local_client;
use reqwest::{Method, header};
use ring::signature::Ed25519KeyPair;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};

pub struct Relay {
    pub url: String,
    server: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.server.abort();
    }
}

// The pinned upstream build has claim/receipt but leaves the manifest unsigned.
pub async fn signed_clean_cards(upstream: &str, signer: Arc<Ed25519KeyPair>) -> Relay {
    let base = upstream.to_owned();
    let http = local_client(Duration::from_secs(6)).unwrap();
    let server = Router::new().fallback(move |incoming: Request| {
        let (request, body) = incoming.into_parts();
        let url = format!("{base}{}", request.uri);
        let mut outbound = http.request(request.method, url);
        let signer = signer.clone();
        for name in [
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::HeaderName::from_static("x-bridge"),
        ] {
            if let Some(value) = request.headers.get(&name) {
                outbound = outbound.header(name, value);
            }
        }
        async move {
            let body = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
            let reply = outbound.body(body).send().await.unwrap();
            let status = reply.status();
            if !status.is_success() {
                return status.into_response();
            }
            let mut value: Value = reply.json().await.unwrap();
            if request.uri.path() == "/api/vessel/clean/cards" {
                for card in value["cards"].as_array_mut().unwrap() {
                    let document = card["manifest_json"].as_str().unwrap();
                    let digest = hex::encode(Blake2b512::digest(document.as_bytes()));
                    assert_eq!(card["blake2b"], digest);
                    let message = format!("vessel-clean-manifest-v1\n{digest}\n");
                    card["manifest_signature"] =
                        hex::encode(signer.sign(message.as_bytes())).into();
                }
            }
            (status, Json(value)).into_response()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    Relay {
        url,
        server: tokio::spawn(async move { axum::serve(listener, server).await.unwrap() }),
    }
}

pub async fn lose_first_return(upstream: &str, route: String, token: &str) -> Relay {
    let address = format!("{upstream}{route}");
    let token = token.to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let http = local_client(Duration::from_secs(6)).unwrap();
        let mut first = None;
        for loss in [true, false] {
            let (socket, _) = listener.accept().await.unwrap();
            let mut request = BufReader::new(socket);
            let bytes = read_return(&mut request, &route, &token).await;
            if !loss {
                assert_eq!(
                    first.as_ref(),
                    Some(&bytes),
                    "PoW replay must use identical JSON bytes"
                );
            }
            let response = http
                .request(Method::POST, &address)
                .bearer_auth(&token)
                .header("X-Bridge", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(bytes.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                200,
                "native vessel must commit the return"
            );
            let payload = response.bytes().await.unwrap();
            if loss {
                first = Some(bytes);
                // The native handler completed before the desktop connection is dropped.
                continue;
            }
            let mut socket = request.into_inner();
            socket.write_all(format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            ).as_bytes()).await.unwrap();
            socket.write_all(&payload).await.unwrap();
        }
    });
    Relay { url, server }
}

async fn read_return(
    request: &mut BufReader<tokio::net::TcpStream>,
    route: &str,
    token: &str,
) -> Vec<u8> {
    let mut line = String::new();
    request.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim_end(), format!("POST {route} HTTP/1.1"));
    let mut length = 0usize;
    let (mut authenticated, mut bridge) = (false, false);
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => authenticated = value.trim().strip_prefix("Bearer ") == Some(token),
            "x-bridge" => bridge = value.trim() == "1",
            _ => {}
        }
    }
    assert!(authenticated && bridge && (1..8192).contains(&length));
    let mut body = vec![0; length];
    request.read_exact(&mut body).await.unwrap();
    body
}
