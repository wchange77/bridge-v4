use serde_json::{Value, json};
use sha2::Sha256;

use crate::sign;

pub(super) const MIN_PASSWORD: usize = 10;

fn param(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn derive(pw: &str, salt: &[u8], rec: &Value) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    match rec["algo"].as_str()? {
        "scrypt" => {
            let n = param(&rec["n"])?;
            let (r, p) = (param(&rec["r"])?, param(&rec["p"])?);
            // The Python/OpenSSL default caps scrypt memory at 32 MiB.
            if n < 2 || !n.is_power_of_two() || n.checked_add(p)?.checked_add(2)?.checked_mul(r)?.checked_mul(128)? > 32 << 20 {
                return None;
            }
            let params = scrypt::Params::new(n.trailing_zeros() as u8, r.try_into().ok()?, p.try_into().ok()?, 32).ok()?;
            scrypt::scrypt(pw.as_bytes(), salt, &params, &mut out).ok()?;
        }
        "pbkdf2_sha256" => {
            let rounds = param(&rec["iter"])?.try_into().ok()?;
            if rounds == 0 { return None; }
            pbkdf2::pbkdf2_hmac::<Sha256>(pw.as_bytes(), salt, rounds, &mut out);
        }
        _ => return None,
    }
    Some(out)
}

pub(super) fn hash(pw: &str) -> Value {
    let salt = sign::random(16);
    let mut rec = json!({"algo": "scrypt", "n": 16384, "r": 8, "p": 1, "salt": sign::hex(&salt)});
    rec["hash"] = json!(sign::hex(&derive(pw, &salt, &rec).expect("valid scrypt parameters")));
    rec
}

pub(super) fn matches(pw: &str, rec: &Value) -> bool {
    let Some(salt) = rec["salt"].as_str().and_then(sign::unhex) else { return false };
    let Some(want) = rec["hash"].as_str() else { return false };
    derive(pw, &salt, rec).is_some_and(|got| sign::same(want, &sign::hex(&got)))
}

pub(super) fn dummy(pw: &str) {
    let salt = [0; 16];
    let rec = json!({"algo": "scrypt", "n": 16384, "r": 8, "p": 1});
    let _ = std::hint::black_box(derive(pw, &salt, &rec));
}
