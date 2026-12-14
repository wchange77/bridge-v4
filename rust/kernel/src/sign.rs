//! 内核和原版之间的签名（HMAC-SHA256，密钥每次启动随机，经环境变量 BRIDGE_KERNEL_KEY 交给原版）。

use hmac::{Hmac, Mac};
use sha2::Sha256;

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn now_f64() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

pub fn hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize]);
        out.push(LUT[(b & 0x0f) as usize]);
    }
    String::from_utf8(out).expect("hex ascii")
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// `hmac(key, "a|b|c")` 的十六进制，和 server.py 的 kernel_sig 一样。
pub fn hex_hmac(key: &[u8], parts: &[&str]) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac 收任意长度的密钥");
    m.update(parts.join("|").as_bytes());
    hex(&m.finalize().into_bytes())
}

/// 常数时间比较两个十六进制签名。
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 从当前系统的安全随机源取字节，失败时禁止回退到可预测的值。
pub fn random(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).expect("系统安全随机源不可用");
    buf
}

#[test]
fn os_random_bytes_have_requested_length_and_change() {
    assert!(random(0).is_empty());
    let a = random(32);
    assert!(a.len() == 32 && a != random(32));
}
