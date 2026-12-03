//! 把 plugins/*/plugin.toml 收进二进制（计划 4.2：一个插件一个目录，加一个功能 = 加一个目录）。
use std::fmt::Write;

fn main() {
    let mut dirs: Vec<_> = std::fs::read_dir("plugins").expect("没有 plugins/").flatten().map(|e| e.path()).filter(|p| p.join("plugin.toml").is_file()).collect();
    dirs.sort();
    let mut out = String::from("pub const MANIFESTS: &[&str] = &[\n");
    for d in &dirs {
        let p = std::fs::canonicalize(d.join("plugin.toml")).unwrap();
        writeln!(out, "    include_str!({:?}),", p.display().to_string()).unwrap();
        println!("cargo:rerun-if-changed={}", p.display());
    }
    out.push_str("];\n");
    println!("cargo:rerun-if-changed=plugins");
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("manifests.rs"), out).unwrap();
}
