# TrendRadar 外置投递

在能收集公开新闻的独立进程同步 TrendRadar 导出的摘要 JSON。舰艇接收简报，网络请求由采集机发起。桥接脚本使用 Python 标准库，运行所需数据只有公开导出文件、收件箱地址和专门投递令牌。 [TrendRadar 项目](https://github.com/sansan0/TrendRadar)

将初始化 JSON 中的 HTTPS `vessel_url` 交给采集进程，并在末尾附上 `/v1/radar/inbox`。回环 HTTP 只用于本机测试。投递令牌由操作员单独配置，成员和设备的入舰令牌没有投递权限。 [舰艇部署说明](../company/README.md)

```sh
VESSEL_URL=https://vessel.example.org
python3 tools/trend_radar_worker/feeder.py --export /data/public-trend-brief.json \
  --inbox "${VESSEL_URL%/}/v1/radar/inbox"
```

由采集机的定时任务在导出完成后运行，服务环境注入 `VESSEL_RADAR_TOKEN`。导出采用顶层 `items` 数组、条目数组，或 `standalone_summaries[].items`。条目带 `title`、可选 `summary`、`url`、有时区的 `published_at`，也可使用导出的 `collected_at`。标题与摘要会去掉 HTML 和脚本、拒绝私密内容，链接仅保留公开 HTTPS 地址。独立收件箱再次校验，重复投递以来源和文章链接为键。失败返回非零退出码，定时任务可按原导出重试，舰艇保留最近成功存档。

用 `--private-fingerprints /data/fingerprints.json` 将舰艇同版本的已批准摘要交给采集进程。文件为最多 4096 个小写 SHA-256 的 JSON 数组。采集进程在截断和发包前核对原条目及其元数据。命中后整条丢弃。明文私仓名留在批准摘要的流程中，投递进程及舰艇接收摘要。

以 `python3 -B -m unittest discover -s tools/trend_radar_worker -v` 验证格式、拒绝项、本机 HTTP 投递与重定向行为。

## B 档独立验收

从 repo 根目录用已构建的 `vessel-intel` 和已有 Chromium 执行。所有状态只写临时数据盘。Linux 需 Landlock ABI 4 和系统 `libseccomp.so.2`，无需安装浏览器或改宿主防火墙。

```sh
: "${CARGO_TARGET_DIR:?请提供数据盘上的构建目录}"
: "${TMPDIR:?请提供数据盘上的临时目录}"
export PLAYWRIGHT_BROWSERS_PATH=/opt/ms-playwright
mkdir -p "$TMPDIR"
cargo build --release --locked --offline --manifest-path rust/vessel-intel/Cargo.toml
python3 -B tools/trend_radar_worker/test_b_tier_e2e.py \
  --binary "$CARGO_TARGET_DIR/release/vessel-intel" \
  --staging /var/lib/bridge-vessel-migrate-staging \
  --playwright /path/to/playwright/index.mjs \
  --temp "$TMPDIR"
```

Rust 进程仅能使用临时状态和所需运行库。内核测试拒绝合成私密文件、主动 TCP 连接和 UDP socket，之后由同一受限进程启动舰艇。回环投递入口把无凭证及错误令牌域都拒为 403。Rust 裸收件箱的现有契约为无凭证 401、经认证的 `bm_`/`bvl_` 写入 403。正式 TLS 入口应使用与试跑相同的 `brf_` 域门禁。隔离验收还覆盖终端读权限、Rust 对脏批次的原子拒绝、外置 feeder 整行丢弃、重复投递和 Chromium 项目舱风向显示。正式 systemd 专户及 nftables 部署另验。[Linux Landlock](https://docs.kernel.org/userspace-api/landlock.html)
