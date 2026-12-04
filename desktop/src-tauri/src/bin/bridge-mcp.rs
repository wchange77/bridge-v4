//! 舰桥的工具的小程序：Codex（或别的 MCP 客户端）起它，它把调用转给本机的舰桥。
//! 装好的舰桥用主程序带 `--card-tools` 起同一段代码；这个单独的程序给开发和测试用。

fn main() {
    std::process::exit(bridge_v4_desktop::card_tools::run_stdio());
}
