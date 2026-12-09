# Mocie

Mocie 是一个用 Rust + [GPUI Kit](https://gpui-kit.com/) 写的 Jenkins 发布小工具。可以保存多个 Jenkins 用户（每个用户有独立的域名、用户名、API Token 和颜色），把常发布的 Job 绑定到某个用户，之后点一下就能触发 `buildWithParameters`，并在应用里看到排队、构建和最终结果。

## 功能

- 支持多个 Jenkins 用户，每个用户配置：
  - Jenkins 域名（必填，例如 `https://jenkins.example.com`）
  - Jenkins 用户名
  - 昵称（可选；列表优先显示昵称，留空回退到用户名）
  - API Token（只保存在本机配置文件）
  - 标识颜色
- 添加项目时必须选择所属用户；Job 地址的域名由所选用户决定。
- 添加项目时可直接粘贴浏览器里的完整 Job 地址，也可以只填路径或项目名：
  - `https://jenkins.example.com/view/team/job/my-app/`
  - `/view/team/job/my-app`
  - `my-app`
- 项目名称默认取 Job 名。
- 新建或编辑项目时可以「读取 Jenkins 参数」，按这个 Job 的实际定义生成字段：
  - Git Parameter（分支列表）
  - Choice Parameter（例如 `target_env`）
  - String / Password 参数
- 项目详情右侧可以直接选择分支和其他有选项的参数；修改会立即保存。
- 一键发布：POST `<用户域名><Job路径>/buildWithParameters`，提交该项目保存的所有参数，使用该用户的 Basic Auth；Jenkins 开启 CSRF 时会自动获取 crumb。没有参数的 Job 回退到 `RELEASE_ENV=<默认发布分支>`。
- 发布后每 2 秒轮询队列/构建状态，直到成功、失败或中止；同时用 `logText/progressiveText` 增量拉取控制台日志并在应用内实时显示，结束后保留在发布面板里。重启后点「查看日志」可拉取上次构建的完整日志。
- 上次构建结果保存在本地，重启后仍能看到。
- 左侧按用户筛选项目列表（最近发布/操作过的排在前面），右侧显示项目参数和发布按钮。
- 设置页可导出不含 Token 的配置 JSON 复制分享给同事；对方通过「导入配置」粘贴导入（自动合并去重）后，补上各自的 Token 即可使用。
- 项目表单可勾选「无参数发布」，保存后发布不带任何参数、直接使用 Jenkins 默认值构建。

## 运行

需要 Rust 1.100+ 和平台原生依赖，具体见 [GPUI Kit Installation](https://gpui-kit.com/docs/installation)。

```bash
cargo run
```

发布构建请使用：

```bash
cargo run --release
```

## 打包发布

推送 `v*` 格式的 tag（例如 `v0.1.0`）会触发 GitHub Actions 构建 macOS 双架构包（`aarch64-apple-darwin` 与 `x86_64-apple-darwin`），产物是仅 ad-hoc 签名、未公证的 `Mocie.app` 压缩包，并附到对应的 GitHub Release；也可在 Actions 页手动触发一次构建验证流程（只生成 artifact，不发 Release）。未公证应用首次打开时，请在 Finder 里右键选择「打开」；如果打开的是包内 `Contents/MacOS` 里的二进制文件，macOS 会用终端运行它，请双击 `Mocie.app` 本身启动。

## 配置位置

- macOS：`~/Library/Application Support/mocie/config.json`
- Linux：`~/.config/mocie/config.json`
- Windows：`%APPDATA%\mocie\config.json`

Token 以明文保存在该文件里，Unix 下文件权限会被设置为 `600`（仅当前用户可读写）。如果更在意 Token 安全，可以在 Jenkins 里使用权限最小、可随时撤销的 API Token。

## 获取 Jenkins API Token

在某个用户的设置里打开：

```
<用户域名>/user/<user-name>/configure
```

找到 **API Token**，点击 **Add new token**，复制生成的值，粘贴到 Mocie 对应用户的设置页。Token 获取提示只在添加/编辑用户时显示。

## 开发

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

URL 解析、多用户配置、旧配置迁移、触发/轮询逻辑都有测试；其中 Jenkins 相关测试使用本地 mock HTTP 服务，不依赖真实 Jenkins。

## 已知限制

- 控制台日志在应用内只保留最近约 512KB（完整日志以 Jenkins 为准，点「打开构建」查看）。
- 只读取 Jenkins 的 parameterDefinitions；如果 Job 用脚本动态生成参数，可能读不到完整选项。
- 用户颜色从内置调色板选择，暂不支持任意取色。
- 删除仍有项目的用户会被阻止，需要先删除或改绑项目。
- 不包含应用签名、公证和安装包制作。
