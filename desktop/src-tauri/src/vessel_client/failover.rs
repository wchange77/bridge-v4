use super::origin;
use reqwest::{Client, ClientBuilder, StatusCode, Url};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_GAP: Duration = Duration::from_millis(250);
const FAILBACK_DELAY: Duration = Duration::from_secs(30);
const PEER_VALIDITY: Duration = Duration::from_secs(15);

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fallback {
    pub endpoint: String,
    /// SHA-256 of the owner's TLS leaf DER, or the raw 32-byte WireGuard peer key.
    pub peer_sha256: String,
}

enum Peer {
    Tls,
    #[cfg(target_os = "linux")]
    WireGuard(std::net::Ipv4Addr, [u8; 32]),
}

#[derive(Default)]
struct Selection {
    switched_at: Option<Instant>,
    verified_until: Option<Instant>,
}

pub(super) struct Failover {
    url: Url,
    client: Client,
    peer: Peer,
    selection: parking_lot::Mutex<Selection>,
}

pub(super) fn client_builder() -> ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
}

impl Failover {
    pub(super) fn new(config: &Fallback, primary: &Url) -> Result<Self, String> {
        let url = origin(&config.endpoint)?;
        if &url == primary {
            return Err("备用舰艇地址必须与主地址不同".into());
        }
        let pin = hex::decode(&config.peer_sha256)
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .ok_or("备用舰艇需要机主登记的 SHA-256 指纹")?;
        let builder = client_builder()
            .connect_timeout(PROBE_TIMEOUT)
            .pool_max_idle_per_host(0);
        let (peer, builder) = match (url.scheme(), url.host()) {
            ("https", _) => (Peer::Tls, builder.use_preconfigured_tls(pinned_tls(pin))),
            #[cfg(target_os = "linux")]
            ("http", _) if wireguard_ip(&url).is_some() => (
                Peer::WireGuard(wireguard_ip(&url).expect("checked IP"), pin),
                builder.interface("tailscale0"),
            ),
            _ => return Err("备用舰艇只接受 HTTPS 或已核验的 WireGuard 节点地址".into()),
        };
        let client = builder.build().map_err(|_| "备用舰艇传输不可用")?;
        Ok(Self {
            url,
            client,
            peer,
            selection: Default::default(),
        })
    }

    pub(super) fn route<'a>(
        &'a self,
        primary: &'a Client,
        url: &'a Url,
    ) -> Option<(&'a Client, &'a Url)> {
        let selection = self.selection.lock();
        if selection.switched_at.is_none() {
            return Some((primary, url));
        }
        // Stale verification never authorizes a new request on the backup.
        selection
            .verified_until
            .filter(|until| Instant::now() < *until)
            .map(|_| (&self.client, &self.url))
    }

    // Called before pairing and by the one session worker, independently of writes.
    pub(super) async fn refresh(&self, primary: &Client, url: &Url) {
        let switched_at = self.selection.lock().switched_at;
        let reachable = probe(primary, url).await.is_ok();
        if let Some(at) = switched_at {
            if reachable && at.elapsed() >= FAILBACK_DELAY {
                *self.selection.lock() = Selection::default();
                return;
            }
        } else {
            if reachable {
                return;
            }
            tokio::time::sleep(PROBE_GAP).await;
            if probe(primary, url).await.is_ok() {
                return;
            }
        }
        let identity_ok = match probe(&self.client, &self.url).await {
            Ok(status)
                if status.is_success()
                    || matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) =>
            {
                match &self.peer {
                    Peer::Tls => true, // The certificate is pinned in the TLS handshake.
                    #[cfg(target_os = "linux")]
                    Peer::WireGuard(ip, pin) => crate::net::pinned_tailscale_peer(*ip, pin).await,
                }
            }
            _ => false,
        };
        let mut selection = self.selection.lock();
        if identity_ok {
            let now = Instant::now();
            selection.switched_at.get_or_insert(now);
            selection.verified_until = Some(now + PEER_VALIDITY);
        } else if switched_at.is_some() && reachable {
            *selection = Selection::default();
        } else {
            selection.verified_until = None;
        }
    }
}

#[cfg(target_os = "linux")]
fn wireguard_ip(url: &Url) -> Option<std::net::Ipv4Addr> {
    url.host_str()?
        .parse::<std::net::Ipv4Addr>()
        .ok()
        .filter(|ip| {
            let [first, second, ..] = ip.octets();
            first == 100 && (64..128).contains(&second)
        })
}

async fn probe(client: &Client, origin: &Url) -> Result<StatusCode, reqwest::Error> {
    let url = origin.join("/api/health").expect("validated vessel origin");
    client
        .get(url)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await
        .map(|r| r.status())
}

#[derive(Debug)]
struct PinnedCertificate {
    pin: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
}

fn pinned_tls(pin: [u8; 32]) -> rustls::ClientConfig {
    let provider = rustls::crypto::ring::default_provider();
    let verifier = PinnedCertificate {
        pin,
        algorithms: provider.signature_verification_algorithms,
    };
    // The owner pins the leaf; TLS still verifies possession of its private key.
    let mut config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
        .with_safe_default_protocol_versions()
        .expect("ring provides the required TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(verifier))
        .with_no_client_auth();
    config.resumption = rustls::client::Resumption::disabled();
    config
}

impl ServerCertVerifier for PinnedCertificate {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let hash = ring::digest::digest(&ring::digest::SHA256, cert.as_ref());
        if bool::from(hash.as_ref().ct_eq(&self.pin)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, sig, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, sig, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use tokio::net::TcpListener;

    #[test]
    fn rejects_plain_lan_and_checks_the_pinned_leaf() {
        let url = |scheme, host: &str| format!("{scheme}://{host}");
        let primary = origin(&url("https", "bridge.example")).unwrap();
        let config = Fallback {
            endpoint: url("http", &format!("{}:8080", std::net::Ipv4Addr::new(172, 19, 42, 5))),
            peer_sha256: "a1".repeat(32),
        };
        assert!(Failover::new(&config, &primary).is_err());

        let cert = CertificateDer::from(b"fixture leaf".as_slice());
        let digest = ring::digest::digest(&ring::digest::SHA256, cert.as_ref());
        let verifier = PinnedCertificate {
            pin: digest.as_ref().try_into().unwrap(),
            algorithms: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        };
        let name = ServerName::try_from("bridge.example").unwrap();
        assert!(
            verifier
                .verify_server_cert(&cert, &[], &name, &[], UnixTime::now())
                .is_ok()
        );
        let other = CertificateDer::from(b"other leaf".as_slice());
        assert!(
            verifier
                .verify_server_cert(&other, &[], &name, &[], UnixTime::now())
                .is_err()
        );
    }

    #[tokio::test]
    async fn slow_and_revoked_primary_stays_selected_then_switches_only_to_a_reachable_peer() {
        let primary = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let primary_url = origin(&format!("http://{}", primary.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            let app = Router::new().route(
                "/api/health",
                get(|headers: axum::http::HeaderMap| async move {
                    assert!(!headers.contains_key("authorization"));
                    tokio::time::sleep(Duration::from_millis(380)).await;
                    StatusCode::UNAUTHORIZED
                }),
            );
            axum::serve(primary, app).await.unwrap();
        });
        let alternate = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let alternate_url = origin(&format!("http://{}", alternate.local_addr().unwrap())).unwrap();
        let backup_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let alternate_server = tokio::spawn({
            let backup_ready = backup_ready.clone();
            async move {
                let app = Router::new().route(
                    "/api/health",
                    get(move || {
                        let ready = backup_ready.load(std::sync::atomic::Ordering::Relaxed);
                        async move {
                            if ready {
                                StatusCode::OK
                            } else {
                                StatusCode::SERVICE_UNAVAILABLE
                            }
                        }
                    }),
                );
                axum::serve(alternate, app).await.unwrap();
            }
        });
        let failover = Failover {
            url: alternate_url,
            client: client_builder().build().unwrap(),
            peer: Peer::Tls, // Exercise selection; pinning is tested separately.
            selection: Default::default(),
        };
        let client = client_builder().pool_max_idle_per_host(0).build().unwrap();
        failover.refresh(&client, &primary_url).await;
        assert!(failover.route(&client, &primary_url).unwrap().1 == &primary_url);
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        backup_ready.store(false, std::sync::atomic::Ordering::Relaxed);
        failover.refresh(&client, &primary_url).await;
        assert!(failover.route(&client, &primary_url).unwrap().1 == &primary_url);

        backup_ready.store(true, std::sync::atomic::Ordering::Relaxed);
        failover.refresh(&client, &primary_url).await;
        assert!(failover.route(&client, &primary_url).unwrap().1 == &failover.url);

        let primary_server =
            TcpListener::bind(primary_url.socket_addrs(|| None).unwrap().as_slice())
                .await
                .unwrap();
        let restarted = tokio::spawn(async move {
            let app = Router::new().route("/api/health", get(|| async { StatusCode::FORBIDDEN }));
            axum::serve(primary_server, app).await.unwrap();
        });
        failover.refresh(&client, &primary_url).await;
        assert!(failover.route(&client, &primary_url).unwrap().1 == &failover.url);
        failover.selection.lock().switched_at = Some(Instant::now() - FAILBACK_DELAY);
        failover.refresh(&client, &primary_url).await;
        assert!(failover.route(&client, &primary_url).unwrap().1 == &primary_url);
        alternate_server.abort();
        restarted.abort();
    }

    #[tokio::test]
    async fn recovered_primary_takes_over_when_backup_verification_fails_during_cooldown() {
        let health = async |status: StatusCode| {
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let url = origin(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            let app = Router::new().route("/api/health", get(move || async move { status }));
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (url, server)
        };
        let (primary_url, primary) = health(StatusCode::OK).await;
        let (backup_url, backup) = health(StatusCode::SERVICE_UNAVAILABLE).await;
        let client = client_builder().build().unwrap();
        let now = Instant::now();
        let failover = Failover {
            url: backup_url,
            client: client_builder().build().unwrap(),
            peer: Peer::Tls, // Exercise selection; pinning is tested separately.
            selection: parking_lot::Mutex::new(Selection {
                switched_at: Some(now),
                verified_until: Some(now + PEER_VALIDITY),
            }),
        };
        assert_eq!(failover.route(&client, &primary_url).unwrap().1, &failover.url);
        failover.refresh(&client, &primary_url).await;
        assert_eq!(failover.route(&client, &primary_url).map(|(_, url)| url), Some(&primary_url));
        backup.abort();
        primary.abort();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn pinned_https_failover_delivers_one_write_and_keeps_the_409_gate() {
        use rustls::pki_types::PrivatePkcs8KeyDer;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            process::Command,
        };

        let files = tempfile::tempdir().unwrap();
        let openssl = |args: &[&str]| {
            let mut command = Command::new("openssl");
            command.current_dir(files.path()).args(args);
            command
        };
        let (status, _) = crate::process::capture(
            &mut openssl(&[
                "req",
                "-x509",
                "-newkey",
                "ed25519",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=bridge-test",
                "-keyout",
                "server.pem",
                "-outform",
                "DER",
                "-out",
                "leaf.der",
            ]),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        assert!(status.success());
        let (status, key) = crate::process::capture(
            &mut openssl(&[
                "pkcs8",
                "-topk8",
                "-nocrypt",
                "-in",
                "server.pem",
                "-outform",
                "DER",
            ]),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        assert!(status.success());
        let leaf = std::fs::read(files.path().join("leaf.der")).unwrap();
        let pin = ring::digest::digest(&ring::digest::SHA256, &leaf);
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(leaf)],
            PrivatePkcs8KeyDer::from(key).into(),
        )
        .unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(Arc::new(server));

        let primary = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let endpoint = format!("http://{}", primary.local_addr().unwrap());
        drop(primary);
        let backup = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("https://{}", backup.local_addr().unwrap());
        let writes = Arc::new(AtomicUsize::new(0));
        let rejected = Arc::new(AtomicUsize::new(0));
        let worker = tokio::spawn({
            let writes = writes.clone();
            let rejected = rejected.clone();
            async move {
                while let Ok((stream, _)) = backup.accept().await {
                    let Ok(mut stream) = tls.accept(stream).await else {
                        rejected.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") && request.len() < 4096 {
                        request.push(stream.read_u8().await.unwrap());
                    }
                    let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
                    let (status, body) = if request.starts_with("get /api/health ") {
                        assert!(!request.contains("authorization:"));
                        ("200 OK", "{}")
                    } else if request.starts_with("get /v1/projects/demo/link?after=17&wait=0 ") {
                        assert!(request.contains("authorization: bearer "));
                        ("403 Forbidden", "{}")
                    } else {
                        assert!(request.starts_with("post /v1/projects/demo/cards "));
                        assert!(request.contains("authorization: bearer "));
                        writes.fetch_add(1, Ordering::Relaxed);
                        (
                            "409 Conflict",
                            r#"{"needs_confirm":true,"risk_flags":["fixture"]}"#,
                        )
                    };
                    stream.write_all(format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len(),
                    ).as_bytes()).await.unwrap();
                    let _ = stream.shutdown().await;
                }
            }
        });
        let make_client = || {
            crate::vessel_client::VesselClient::new(&endpoint, format!("bvl_{}", "z".repeat(43)))
                .unwrap()
        };
        let mut wrong = make_client();
        wrong
            .configure_failover(&Fallback {
                endpoint: url.clone(),
                peer_sha256: "00".repeat(32),
            })
            .unwrap();
        wrong.refresh_failover().await;
        let request = wrong
            .device(reqwest::Method::GET, "/api/vessel/link/whoami")
            .build()
            .unwrap();
        assert_eq!(request.url().origin(), origin(&endpoint).unwrap().origin());
        assert_eq!(writes.load(Ordering::Relaxed), 0);

        let mut client = make_client();
        client
            .configure_failover(&Fallback {
                endpoint: url,
                peer_sha256: hex::encode(pin.as_ref()),
            })
            .unwrap();
        client.refresh_failover().await;
        let err = client
            .create_card("demo", "检查导出", None, None, "req-0000-demo")
            .await
            .err()
            .expect("server should require confirmation");
        assert!(
            err.contains("HTTP 409") && err.contains("人工确认"),
            "{err}"
        );
        assert!(matches!(
            client.poll_with_status("demo", 17, 0).await,
            Err(crate::vessel_client::LinkError::Forbidden(_))
        ));
        assert_eq!(rejected.load(Ordering::Relaxed), 1);
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        worker.abort();
    }
}
