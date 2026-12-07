# TaskRescue

[English](README.md) | [简体中文](README.zh-CN.md)

TaskRescue 是一款使用 Rust 编写的 Windows 原生 Win32 急救任务管理器。它面向两个核心目标：一是在系统 CPU 或内存高负载时依然保持界面即时响应；二是回答传统任务管理器难以回答的工程问题——**某个后台进程究竟属于你的哪项工作，以及停止它会影响什么**。

---

## 核心设计原则

1. **高负载下保持即时响应**
   - 采用原生 Win32 与 GDI+ 双缓冲自绘窗口，不依赖 Electron、WebView2、XAML 或 COM/WMI 运行时。
   - 常驻系统托盘，空闲内存占用低，通过全局热键（`Ctrl+Shift+K`，冲突时回退至 `Ctrl+Alt+K`）快速唤起。
   - 单次 `NtQuerySystemInformation(SystemProcessInformation)` 系统调用即可复用缓冲区采集全量进程快照，避免采样阶段逐进程打开句柄。

2. **句柄级身份校验，防止误操作**
   - 所有进程均以 `(PID, CreationTime)` 二元组作为唯一实例标识，而非仅凭 PID。
   - 挂起、恢复与结束操作前，操作线程均在已打开句柄上通过 `GetProcessTimes` 复核创建时间，并调用 `IsProcessCritical` 校验关键系统进程状态；一旦目标已退出或 PID 被复用，立即拦截执行。
   - 支持 **锁定行序（`F`）**（数值实时刷新而行位置不跳动）、基于 `NtSuspendProcess` / `NtResumeProcess` 的 **挂起/恢复（`Ctrl+P`）** 可逆观察，以及带二次确认的 **结束进程树**。
   - 当前选中进程退出时保留为占位行，不会自动跳选到相邻进程造成误杀。

3. **本地进程归属与只读 AI 顾问**
   - 针对同名多实例进程（例如多个 `node.exe` 或 `python.exe`），在本地识别其工具角色（MCP 服务、开发服务器、语言服务、测试运行器、编译器、无头浏览器）、推断所属工作区、核验父进程存活状态、TCP 监听/活动连接及短期资源趋势。
   - 内置可折叠的 **AI 顾问** 抽屉（快捷键 `A`），基于 Windows 原生 `WinHTTP` 实现 OpenAI 兼容协议流式对话与工具调用，支持 DeepSeek、OpenAI、本地 Ollama 及自定义端点；未配置密钥或网络不可达时自动回退至本地只读摘要。
   - 界面保持克制简洁：底层诊断数据（PEB 命令行、TCP 连接、采样窗口与证据缺口）主要提供给 Agent 的只读工具分析，并在需要时通过「详情」折叠项按需展开，不向用户堆砌信息噪音。

4. **严格的隐私与执行边界**
   - 暴露给模型的工具全部为只读诊断接口。模型无法直接执行挂起或结束操作，只能针对本轮已观测到的 `(PID, CreationTime)` 提出操作建议，最终执行必须由用户手动确认。
   - 默认仅将解析后的角色标签、工作区名称、资源摘要与计数发送给远端模型；原始命令行、完整可执行路径及本机用户名路径默认留在本地。即使主动开启原始命令行共享，也会先行执行密钥、Token 与用户路径脱敏。
   - API Key 通过 Windows 凭据管理器（`CredWriteW` / `CredReadW`）加密存储，不落盘至明文配置文件。
   - 在「模型与隐私设置」中可直接点击「预览发送内容」，发起请求前即可审计完整出站 JSON。

5. **跟随系统语言的国际化支持**
   - 自动检测 Windows 系统界面语言（`GetUserDefaultUILanguage`），在简体中文（`zh-CN`）与英文（`en-US`）之间自动切换，同时支持 `--lang zh|en` 命令行显式覆盖。

---

## 架构概览

TaskRescue 采用五线程隔离架构，确保慢元数据查询、进程退出等待或模型网络请求均不会阻塞主界面：

| 线程 | 模块 | 职责 |
| --- | --- | --- |
| UI 主线程 | `src/ui.rs`、`src/ai_ui.rs`、`src/canvas.rs` | Win32 消息循环、双缓冲 GDI+ 绘制、命中测试、快捷键调度与虚拟化进程列表 |
| 采样线程 | `src/sampler.rs`、`src/nt_snapshot.rs` | 周期性调用 `NtQuerySystemInformation`，计算 CPU 与 I/O 差分速率并原子发布快照 |
| 操作线程 | `src/ops.rs` | 句柄级核验后的挂起、恢复、结束单进程与结束进程树，区分请求提交与确认退出 |
| 本地检视线程 | `src/inspect.rs`、`src/history.rs` | 按需读取目标进程 PEB 命令行/工作目录、文件版本信息、TCP 状态与工作区分组 |
| Agent 线程 | `src/agent.rs`、`src/tools.rs`、`src/privacy.rs` | 只读工具执行、`WinHTTP` SSE 流式请求、端点能力探测、请求取消与离线兜底 |

完整模块说明与设计不变量请参阅 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

---

## 快捷键

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl+Shift+K` | 全局热键唤起或置顶 TaskRescue |
| `A` | 展开或收起 AI 顾问抽屉 |
| `W` | 切换工作区分组视图 |
| `Tab` | 切换完整监视模式与极速悬浮（Spotlight HUD）模式 |
| `?` | 在极速悬浮模式下展开或收起快速归属说明 |
| `Ctrl+F` | 聚焦进程名 / 工作区 / PID 过滤框 |
| `F` | 锁定或解锁行序（数值持续刷新） |
| `Ctrl+P` | 挂起或恢复当前选中进程 |
| `Delete` | 打开当前选中进程的核验结束确认框 |
| `Shift+Delete` | 打开当前选中进程的进程树结束确认框 |
| `Up` / `Down` / `PgUp` / `PgDn` | 移动进程列表选行 |
| `F5` | 立即请求刷新系统快照 |
| `Esc` | 清空搜索词、关闭弹窗或隐藏至系统托盘 |
| `Ctrl+Q` | 彻底退出 TaskRescue（自动恢复本次会话挂起的进程） |

---

## 命令行参数

```text
taskrescue.exe [OPTIONS]

选项:
  --tray                     启动后直接隐藏至系统托盘
  --hud                      以极速悬浮（Spotlight HUD）模式启动
  --ai                       启动时默认展开 AI 顾问抽屉
  --workspace                启动时默认进入工作区分组视图
  --dark                     强制使用深色主题
  --light                    强制使用浅色主题
  --lang <zh|en>             覆盖系统语言检测（强制中文或英文界面）
  --stall-sampler-ms <MS>    启动时注入一次性采样停顿，用于验证界面响应隔离性

系统集成命令（无界面执行后立即退出）:
  --install-autostart        写入 HKCU 开机自启（--tray 静默驻留托盘，无需管理员权限）
  --uninstall-autostart      取消 HKCU 开机自启
  --replace-taskmgr          通过 IFEO 接管系统 taskmgr.exe 入口（需管理员权限）
  --restore-taskmgr          移除 IFEO 重定向，恢复系统原版任务管理器（需管理员权限）
  --exe <PATH>               可选，为 --install-autostart / --replace-taskmgr 指定目标 exe 路径
```

## Windows 系统集成

以下两项功能均可在托盘图标右键菜单中勾选开关，也可通过命令行配置：

- **开机自启（静默驻留托盘）**：写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\TaskRescue` 为 `"<exe>" --tray`，无需管理员权限。
- **接管系统「任务管理器」入口**：采用与 Microsoft Sysinternals Process Explorer 相同的官方 IFEO 机制（`HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe` 下的 `Debugger` 值）。开启后，右键任务栏空白处点击「任务管理器」或按下 `Ctrl+Shift+Esc` 将直接瞬时唤起后台驻留的 TaskRescue 实例；取消勾选即可完整清除注册表项并恢复系统原版任务管理器。仅在切换此项时触发一次 UAC 管理员授权，软件平时仍以普通权限运行。

---

## 从源码构建

### 环境要求

- Windows 10 或 Windows 11（`x86_64`）
- Rust 稳定版工具链（Edition 2024）
- Windows 资源编译器：
  - MSVC 工具链：`rc.exe`（随 Windows SDK 提供；若缺失则自动回退至内嵌清单链接参数）
  - GNU/MinGW 工具链：确保 `windres` 位于 `PATH` 中

### 构建与验证

```powershell
# 代码格式与静态检查
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings

# 运行单元测试与实机 Windows 集成验证测试
cargo test --release -- --nocapture

# 构建优化后的发布版本
cargo build --release
```

编译产物位于 `target/release/taskrescue.exe`。

---

## 权限边界与局限说明

TaskRescue 默认以普通用户权限（`asInvoker`）运行，启动不触发 UAC 弹窗：

- **同权限用户进程**：可完整读取映像路径、PEB 命令行、工作目录与 TCP 端口，并执行挂起、恢复或终止。
- **高权限或受保护进程**（如管理员服务、PPL 安全进程或内核核心组件）：仍可在 NT 快照中观测其 CPU、内存与 I/O 占用，但扩展元数据读取与控制操作会如实提示权限受限或被本地策略拦截。
- **会话活跃度边界**：本地归属模块可以识别工具角色（例如 MCP 服务）与工作区，但基于标准输入输出（stdio）通信且无 TCP 端口的服务仍可能被编辑器或 Agent 会话使用。TaskRescue 会明确提示核对会话，而非武断判定“可安全结束”。

---

## 许可证

本项目基于 [MIT License](LICENSE) 开源。
