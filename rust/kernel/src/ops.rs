//! Small operator commands used by the launcher and deployment checks.
mod text_scan;

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{git_gate::prompt_password, members::store::write_private, py, sign};

type Result<T> = std::result::Result<T, String>;

pub(crate) fn run(args: &[String]) -> Result<()> {
    match args {
        [cmd, config] if cmd == "port" => {
            let json = py::load_json(Path::new(config)).unwrap_or(Value::Null);
            let port = json["port"].as_u64().filter(|n| (1..=65535).contains(n)).unwrap_or(8790);
            println!("{port}");
        }
        [cmd, rest @ ..] if cmd == "version" && rest.len() <= 1 => {
            let obj = input_json()?;
            let version = obj["version"].as_str().filter(|v| valid_version(v)).ok_or("版本号无效")?;
            if rest.first().is_some_and(|want| !want.starts_with(version)) { return Err("版本号不符".into()); }
            println!("{version}");
        }
        [cmd] if cmd == "busy" => println!("{}", busy(&input_json()?)?),
        [cmd] if cmd == "summary" => {
            let mut raw = Vec::new();
            io::stdin().take(1 << 20).read_to_end(&mut raw).map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&raw);
            let recent = text.lines().rev().map(|s| s.trim_matches([' ', '\t', '─', '│', '┌', '┐', '└', '┘']))
                .filter(|s| !s.is_empty()).take(3).collect::<Vec<_>>();
            let words = recent.into_iter().rev().flat_map(str::split_whitespace).collect::<Vec<_>>().join(" ");
            println!("{}", py::cut(&words, 300));
        }
        [cmd, file, bad, good, state, why] if cmd == "note" => {
            let text = py::py_json(&json!({"at": sign::now_f64(), "bad": bad, "good": good, "state": state, "why": why}));
            write_private(Path::new(file), &text).map_err(|e| e.to_string())?;
        }
        [cmd, rest @ ..] if cmd == "set-password" => set_password(rest)?,
        [cmd, rest @ ..] if cmd == "text-scan" => text_scan::run(rest)?,
        [cmd, rest @ ..] if cmd == "init-vessel" => {
            #[cfg(unix)]
            crate::vessel::init::run(rest)?;
            #[cfg(not(unix))]
            {
                let _ = rest;
                return Err("init-vessel 需要支持 Unix 0700/0600 权限的文件系统".into());
            }
        }
        [cmd, flag, state] if cmd == "clean-public-key" && flag == "--state" => {
            let key = crate::vessel::clean_auth::ManifestSigner::read_public_key(Path::new(state))
                .map_err(|e| format!("读不了舰艇清理公钥：{e}"))?;
            println!("{key}");
        }
        [cmd, rest @ ..] if cmd == "make-icon" => {
            let (app, extras) = app_arg(rest)?;
            if !extras.is_empty() { return Err("用 bridge ops make-icon [--app DIR]".into()); }
            let path = app.join("static/icon.ico");
            let data = icon().map_err(|e| e.to_string())?;
            std::fs::write(&path, &data).map_err(|e| e.to_string())?;
            println!("{} {} bytes", path.display(), data.len());
        }
        [help] if matches!(help.as_str(), "-h" | "--help") => {
            println!("bridge ops <port|version|busy|summary|note|set-password|text-scan|make-icon|clean-public-key|init-vessel>");
        }
        _ => return Err("不认识的运维命令。用 bridge ops --help 查看用法".into()),
    }
    Ok(())
}

fn input_json() -> Result<Value> {
    const MAX: u64 = 65_536;
    let mut raw = Vec::new();
    io::stdin().take(MAX + 1).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() as u64 > MAX { return Err("状态响应太大".into()); }
    serde_json::from_slice(&raw).map_err(|_| "状态响应不是合法的 JSON".into())
}

fn valid_version(v: &str) -> bool {
    (7..=40).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn busy(obj: &Value) -> Result<String> {
    let rows = obj["busy"].as_array().filter(|a| obj["ok"] == true && a.len() <= 128).ok_or("忙碌状态无效")?;
    let items: Option<Vec<_>> = rows.iter().map(|s| s.as_str().filter(|s| !py::strip(s).is_empty() && s.chars().count() <= 1024)).collect();
    Ok(items.ok_or("忙碌项无效")?.join("；"))
}

pub(super) fn app_arg(args: &[String]) -> Result<(PathBuf, Vec<&str>)> {
    let mut app = PathBuf::from(".");
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--app" { app = PathBuf::from(it.next().ok_or("--app 后面要跟目录")?); }
        else { rest.push(a.as_str()); }
    }
    Ok((app, rest))
}

fn set_password(args: &[String]) -> Result<()> {
    let (app, rest) = app_arg(args)?;
    if !rest.is_empty() && rest != ["--clear"] { return Err("用 bridge ops set-password [--app DIR] [--clear]".into()); }
    let path = app.join("config.json");
    let mut obj = match std::fs::read(&path) {
        Ok(raw) => serde_json::from_slice::<Value>(&raw).map_err(|_| "config.json 不是合法的 JSON")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e.to_string()),
    };
    let cfg = obj.as_object_mut().ok_or("config.json 要是对象")?;
    let message = if rest == ["--clear"] {
        cfg.shift_remove("password_sha256");
        "已去掉口令"
    } else {
        let pw = prompt_password("新口令（至少 8 个字符）：").map_err(|e| e.to_string())?;
        if pw.chars().count() < 8 { return Err("口令太短，至少 8 个字符".into()); }
        if prompt_password("再输一遍：").map_err(|e| e.to_string())? != pw { return Err("两次输入不一样，没有改".into()); }
        cfg.insert("password_sha256".into(), json!(sign::hex(&Sha256::digest(pw.as_bytes()))));
        "口令已写入 config.json"
    };
    write_private(&path, &(py::py_pretty(&obj, false) + "\n")).map_err(|e| e.to_string())?;
    println!("{message}。重启服务后生效（ubuntu：systemctl --user restart bridge）。");
    Ok(())
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(data);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

fn png(n: usize) -> io::Result<Vec<u8>> {
    let border = ((n as f64 * 0.16).round_ties_even() as usize).max(1);
    let gap = ((n as f64 * 0.09).round_ties_even() as usize).max(1);
    let cell = (n - border * 2 - gap) / 2;
    let mut raw = Vec::with_capacity(n * (1 + n * 4));
    for y in 0..n {
        raw.push(0);
        for x in 0..n {
            let q = |i| {
                let start = border + (cell + gap);
                if (border..border + cell).contains(&i) { Some(false) }
                else if (start..start + cell).contains(&i) { Some(true) }
                else { None }
            };
            let px = match (q(x), q(y)) {
                (Some(true), Some(true)) => [0xe0, 0xa6, 0x4a, 255],
                (Some(_), Some(_)) => [0xee, 0xf1, 0xf0, 255],
                _ => [0x1e, 0x6b, 0x74, 255],
            };
            raw.extend_from_slice(&px);
        }
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend_from_slice(&(n as u32).to_be_bytes());
    head.extend_from_slice(&(n as u32).to_be_bytes());
    head.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut png, b"IHDR", &head);
    let mut zip = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    zip.write_all(&raw)?;
    png_chunk(&mut png, b"IDAT", &zip.finish()?);
    png_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

fn icon() -> io::Result<Vec<u8>> {
    let mut out = vec![0, 0, 1, 0, 4, 0];
    let mut body = Vec::new();
    for n in [16, 32, 48, 256] {
        let data = png(n)?;
        out.extend_from_slice(&[n as u8, n as u8, 0, 0, 1, 0, 32, 0]);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(70 + body.len() as u32).to_le_bytes());
        body.extend_from_slice(&data);
    }
    out.extend(body);
    Ok(out)
}

#[test]
fn deployment_rejects_uncertain_busy_state() {
    assert_eq!(busy(&json!({"ok": true, "busy": ["执行中", "暂停"]})).unwrap(), "执行中；暂停");
    for invalid in [json!({}), json!({"ok": false, "busy": []}), json!({"ok": true, "busy": [" "]}), json!({"ok": true, "busy": {"work": 1}})] {
        assert!(busy(&invalid).is_err());
    }
}
