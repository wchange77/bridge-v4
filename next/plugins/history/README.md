# 舰桥 · 对话库

把 `bridge-history/` 下的内容按相对路径打包成一个 `.cindy` 文件，根目录包含 `ghost.json`。在 Cindy v0.1.174 或以上的桌面端从文件安装并启用。插件只申请自己的作品库和用户打开的任务页上下文。没有 Node 工作进程、网络访问、浏览器控制或模型调用，三个操作的可见性均为 `app`。

## 使用

- 从侧栏「对话库」进入工作台。点击「保存对话」，选择来源，填写项目并粘贴整段对话或选文。标题可空，默认使用正文第一行。核对后点「确认保存」。
- 在任务里选中文字，从消息「更多」中选择「保存选文」。如果宿主还保留选区，确认页会预填选文。选区丢失时可重新选字后点「填入当前选区」，或直接粘贴。打开面板不会自动保存。
- 在对话库里按来源筛选，用空格组合多个搜索词。项目、来源、标题、正文均可匹配。点击结果查看原文，每页 20 条。正文按纯文本展示，保留代码和 Markdown 字符，不执行网页脚本。

## 本机存储与范围

使用 `cindy.library` 托管的插件独立 SQLite 数据库。用户明确保存的内容保留在当前插件作品库，停用后不丢失，卸载后仍由宿主管理。请勿粘贴密钥、登录信息或不宜保存的个人资料。没有历史抓取、自动同步与外部发送。单条正文上限 60,000 个 UTF-16 代码单元，超出时会阻止提交。去重按来源、项目和正文匹配，忽略首尾空白和换行格式，保留首个标题。

## 网页与消息接口

Cindy 的 `message.menu` 可以打开任务页。v0.1.174 的 `pluginUiSelection` 只从当前任务区返回选文，消息菜单本身不保证传递整条消息，也不包含浏览器网页选区。Gemini 等网页可先复制再粘贴。

如果要在内置浏览器里一键摘录，建议仅在网页右键菜单增加「保存选文」。由宿主在用户点击时检查当前网页来源、合法选区和已启用的插件，给同窗口的应用页提供一次性选区预览，确认后再写库。不要存储 Cookie、URL 参数、完整 DOM，或让插件取得整页读取权限。

## 复测

```sh
node --test test.cjs
node browser.test.cjs
```

使用 Node 22.13+。浏览器夹具需本地 Playwright 与 Chromium。夹具使用合成数据、真实 SQLite 和模拟宿主传输。另已使用 v0.1.174 的清单校验器和隔离 GhostManager 验证导入、启停、重新加载和卸载。模型、账号和真实对话未参与测试。

参考 [宿主持久化作品库](https://github.com/makecindy/cindy/blob/v0.1.174/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-files-and-library.md)、[插件页面与入口](https://github.com/makecindy/cindy/blob/v0.1.174/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-host-ui.md)。
