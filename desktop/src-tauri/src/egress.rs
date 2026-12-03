use crate::brain::read_json;
use serde::{Deserialize, Serialize};
use std::{net::IpAddr, time::Duration};

pub const PROBE_PERIOD: Duration = Duration::from_secs(15);
pub const LEASE: Duration = Duration::from_secs(12);
pub const PROBE_URL: &str = "https://api.ip.sb/geoip";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Egress {
    pub ip: IpAddr,
    pub asn: u32,
}

impl Egress {
    pub fn validate(self) -> Result<Self, String> {
        let public = match self.ip {
            IpAddr::V4(ip) => {
                let [a, b, ..] = ip.octets();
                !(ip.is_private()
                    || ip.is_loopback()
                    || ip.is_link_local()
                    || ip.is_multicast()
                    || ip.is_unspecified()
                    || ip.is_broadcast()
                    || ip.is_documentation()
                    || a == 0
                    || a >= 240
                    || (a == 100 && (64..128).contains(&b))
                    || (a == 198 && (18..20).contains(&b)))
            }
            IpAddr::V6(ip) => {
                ip.segments()[0] & 0xe000 == 0x2000 && ip.segments()[..2] != [0x2001, 0x0db8]
            }
        };
        if !public || self.asn == 0 {
            return Err("请输入有效公网 IP 与 ASN".into());
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Breaker {
    LinkLost,
    Changed,
}

impl Breaker {
    pub fn message(self) -> &'static str {
        match self {
            Self::LinkLost => "固定出口或代理无法核验",
            Self::Changed => "出口 IP 或 ASN 偏离固定基线",
        }
    }
}

pub fn verify(baseline: Egress, seen: Option<Egress>) -> Result<(), Breaker> {
    match seen.and_then(|e| e.validate().ok()) {
        None => Err(Breaker::LinkLost),
        Some(current) if current != baseline => Err(Breaker::Changed),
        Some(_) => Ok(()),
    }
}

#[derive(Deserialize)]
struct Sample {
    ip: IpAddr,
    asn: u32,
}

pub fn decode(buf: &[u8]) -> Option<Egress> {
    let sample: Sample = serde_json::from_slice(buf).ok()?;
    Egress {
        ip: sample.ip,
        asn: sample.asn,
    }
    .validate()
    .ok()
}

pub async fn from_proxy(client: &reqwest::Client) -> Option<Egress> {
    from_proxy_url(client, PROBE_URL).await
}

pub(crate) async fn from_proxy_url(client: &reqwest::Client, url: &str) -> Option<Egress> {
    let response = client.get(url).send().await.ok()?;
    let sample: Sample = read_json(response, 8192).await?;
    Egress {
        ip: sample.ip,
        asn: sample.asn,
    }
    .validate()
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn baseline() -> Egress {
        Egress {
            ip: "8.8.4.4".parse().unwrap(),
            asn: 15169,
        }
    }

    #[test]
    fn both_ip_and_asn_must_match_and_loss_trips() {
        let expected = baseline();
        assert_eq!(verify(expected, Some(expected)), Ok(()));
        assert_eq!(
            verify(expected, Some(Egress { asn: 9, ..expected })),
            Err(Breaker::Changed)
        );
        assert_eq!(
            verify(
                expected,
                Some(Egress {
                    ip: "1.1.1.1".parse().unwrap(),
                    ..expected
                })
            ),
            Err(Breaker::Changed)
        );
        assert_eq!(verify(expected, None), Err(Breaker::LinkLost));
        assert!(decode(br#"{"ip":"127.0.0.1","asn":15169}"#).is_none());
        assert!(decode(br#"{"ip":"8.8.4.4"}"#).is_none());
    }

    #[test]
    fn egress_validates_public_ipv4_ipv6_and_trips_on_every_drift_and_jitter_boundary() {
        // Non-public IPv4 addresses must be rejected
        for non_public_v4 in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.254",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            let candidate = Egress {
                ip: non_public_v4.parse().unwrap(),
                asn: 15169,
            };
            assert!(
                candidate.validate().is_err(),
                "expected non-public v4 rejected: {non_public_v4}"
            );
            assert_eq!(
                verify(baseline(), Some(candidate)),
                Err(Breaker::LinkLost),
                "invalid observed IP must trip LinkLost: {non_public_v4}"
            );
        }

        // Valid public IPv4 boundaries adjacent to reserved blocks
        for public_v4 in [
            "1.1.1.1",
            "8.8.4.4",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "198.17.255.255",
            "198.20.0.1",
        ] {
            assert!(
                Egress {
                    ip: public_v4.parse().unwrap(),
                    asn: 13335,
                }
                .validate()
                .is_ok(),
                "expected public v4 accepted: {public_v4}"
            );
        }

        // Non-global IPv6 addresses must be rejected
        for non_global_v6 in [
            "::",
            "::1",
            "fe80::1",
            "fc00::1",
            "fd00::1234",
            "ff02::1",
            "2001:db8::1",
            "::ffff:8.8.4.4",
        ] {
            assert!(
                Egress {
                    ip: non_global_v6.parse().unwrap(),
                    asn: 15169,
                }
                .validate()
                .is_err(),
                "expected non-global v6 rejected: {non_global_v6}"
            );
        }

        // Valid global IPv6 and dual-stack v4 <-> v6 drift detection
        let v6_baseline = Egress {
            ip: "2606:4700:4700::1111".parse().unwrap(),
            asn: 13335,
        };
        assert!(v6_baseline.validate().is_ok());
        assert_eq!(verify(v6_baseline, Some(v6_baseline)), Ok(()));
        assert_eq!(verify(baseline(), Some(v6_baseline)), Err(Breaker::Changed));
        assert_eq!(verify(v6_baseline, Some(baseline())), Err(Breaker::Changed));

        // ASN == 0 rejected as invalid / LinkLost
        let zero_asn = Egress {
            asn: 0,
            ..baseline()
        };
        assert!(zero_asn.validate().is_err());
        assert_eq!(verify(baseline(), Some(zero_asn)), Err(Breaker::LinkLost));

        // Decode accepts extra geoip metadata fields and rejects malformed/invalid payloads
        assert_eq!(
            decode(br#"{"ip":"8.8.4.4","asn":15169,"isp":"Google LLC","country":"US"}"#),
            Some(baseline())
        );
        for bad_json in [
            &b""[..],
            b"{}",
            b"not-json",
            br#"{"ip":"8.8.4.4","asn":0}"#,
            br#"{"ip":"8.8.4.4","asn":"15169"}"#,
            br#"{"ip":"8.8.4.4","asn":-1}"#,
            br#"{"ip":"10.0.0.10","asn":15169}"#,
            br#"{"ip":"2001:db8::1","asn":15169}"#,
        ] {
            assert!(
                decode(bad_json).is_none(),
                "expected decode None for {:?}",
                String::from_utf8_lossy(bad_json)
            );
        }

        // Egress struct itself denies unknown fields
        assert!(
            serde_json::from_slice::<Egress>(br#"{"ip":"8.8.4.4","asn":15169,"extra":1}"#).is_err()
        );
    }

    #[tokio::test]
    async fn from_proxy_url_handles_valid_geoip_redirects_oversized_and_jitter() {
        use axum::{
            Router,
            http::{StatusCode, header},
            response::IntoResponse,
            routing::get,
        };

        let app = Router::new()
            .route(
                "/ok",
                get(|| async { r#"{"ip":"8.8.4.4","asn":15169,"organization":"Google"}"# }),
            )
            .route(
                "/drift",
                get(|| async { r#"{"ip":"1.1.1.1","asn":13335}"# }),
            )
            .route(
                "/private",
                get(|| async { r#"{"ip":"10.0.0.2","asn":64512}"# }),
            )
            .route(
                "/redirect",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/ok")]) }),
            )
            .route(
                "/oversized",
                get(|| async {
                    let pad = "a".repeat(9000);
                    format!(r#"{{"ip":"8.8.4.4","asn":15169,"pad":"{pad}"}}"#)
                }),
            )
            .route(
                "/error",
                get(|| async { StatusCode::SERVICE_UNAVAILABLE.into_response() }),
            )
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    r#"{"ip":"8.8.4.4","asn":15169}"#
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = crate::brain::local_client(Duration::from_millis(250)).unwrap();

        let base = format!("http://{addr}");
        let ok = from_proxy_url(&client, &format!("{base}/ok")).await;
        assert_eq!(ok, Some(baseline()));
        assert_eq!(verify(baseline(), ok), Ok(()));

        let drifted = from_proxy_url(&client, &format!("{base}/drift")).await;
        assert_eq!(verify(baseline(), drifted), Err(Breaker::Changed));

        for fail_path in ["/private", "/redirect", "/oversized", "/error", "/slow"] {
            let observed = from_proxy_url(&client, &format!("{base}{fail_path}")).await;
            assert_eq!(
                observed, None,
                "expected None for failing probe route {fail_path}"
            );
            assert_eq!(verify(baseline(), observed), Err(Breaker::LinkLost));
        }
        task.abort();
    }
}
