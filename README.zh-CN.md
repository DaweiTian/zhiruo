<div align="center">
  <a href="https://github.com/DaweiTian/zhiruo">
    <img src="imgs/logo.png" alt="芷若 (Zhiruo) 标志" width="96" height="96">
  </a>

  <h1>芷若 Zhiruo</h1>

  <p><strong>面向 Windows 的隐私优先按键语音输入工具。</strong></p>

  <p>
    <em>言若有声，芷若知心。</em>
  </p>

  <p>
    按住快捷键说话，松开即可完成输入。芷若在本机完成语音识别，按需使用你自己的
    LLM 服务润色文本，并把结果写入当前获得焦点的应用。
  </p>

  <p>
    <a href="README.md">English</a>
    · <a href="https://buildwithais.github.io/voicekey/zh/">项目网站</a>
    · <a href="https://github.com/DaweiTian/zhiruo/releases/latest">下载</a>
    · <a href="https://github.com/DaweiTian/zhiruo/issues">问题反馈</a>
  </p>

  <p>
    <a href="https://github.com/DaweiTian/zhiruo/actions/workflows/ci.yml"><img src="https://github.com/DaweiTian/zhiruo/actions/workflows/ci.yml/badge.svg" alt="CI 状态"></a>
    <a href="https://github.com/DaweiTian/zhiruo/releases/latest"><img src="https://img.shields.io/github/v/release/DaweiTian/zhiruo" alt="最新版本"></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/DaweiTian/zhiruo" alt="MIT 许可证"></a>
    <img src="https://img.shields.io/badge/platform-Windows-2f363d" alt="支持平台">
  </p>
</div>

> [!NOTE]
> 芷若仍在积极开发中，目前仅提供 Windows 版本；macOS 与 Linux 支持在规划中，就绪后会在
> 本页同步更新。发布安装包尚未进行商业代码签名，因此安装时可能会看到 Windows SmartScreen
> 的安全提示。

## 为什么选择芷若

芷若让语音输入融入现有桌面工作流。它在后台运行，仅在按住录音快捷键时采集声音，
并把最终文本直接粘贴到光标所在位置。

- **自带云端 ASR** — 自选任意 OpenAI 兼容服务商（MiMo、通义千问 DashScope、豆包 Ark、
  OpenAI），Base URL、模型与 API Key 均由自己配置。
- **流式输出** — 转写文本随模型生成实时显示在 HUD 中，并带模型原生标点。
- **可选文本润色** — 使用自己的 API Key 连接 OpenAI、DeepSeek、OpenRouter 或自定义
  OpenAI-compatible 服务。
- **原位翻译** — 通过独立快捷键翻译当前选中文本，并在原应用中直接替换。
- **快速剪贴板面板** — 鼠标侧键随手呼出剪贴板历史与常用词，内置搜索、图文双载荷条目、敏感内容
  过滤、长文本 3.5 cm 自动折叠与展开/收起（滚轮自动收起），搭配柔和淡入淡出动效、极细滚动条与
  无闪烁页签切换。
- **桌面原生工作流** — 支持全局快捷键、麦克风选择、状态 HUD、开机自启、更新检查和焦点
  应用文本注入。
- **本地历史记录** — 可搜索、复制、查看和删除最近的输入记录；数据在本机最多保留 90 天。
- **中英文界面** — 可在设置中随时切换应用语言。

## 工作原理

```text
按住 PTT 录音快捷键
        ↓
采集麦克风音频
        ↓
把音频发送到用户配置的云端识别服务，返回转写文本
        ↓
按需使用用户配置的 LLM 服务润色或翻译最终文本
        ↓
把结果注入当前应用，并保存到本地历史记录
```

Tauri Rust 主进程（`src-tauri/`）统一管理录音会话、快捷键、凭据、历史记录、统计、更新和
文本注入。云端识别支持多种方言（MiMo / 通义千问 / 豆包 / OpenAI 兼容接口，可在设置中切换）。

### 识别

转写请求发往**设置 → 语音识别**中配置的云端 ASR 端点。选择服务商预设（或选择**自定义**）
并填写 Base URL、模型和 API Key；请求格式会按服务商的*方言*自动选择。响应为流式返回，
模型仍在生成时部分文本就会显示在 HUD 中，并在流式不可用时回退到非流式调用。端点留空时
会回退到文本润色中已配置的 MiMo 连接。早期版本曾提供可下载的本地模型（SenseVoice /
X-ASR）；该本地链路已在 0.5.11 移除。

| 预设                  | Base URL                                            | 请求方言          |
| --------------------- | --------------------------------------------------- | ----------------- |
| MiMo（默认）          | `https://api.xiaomimimo.com/v1`                     | chat_asr_data_url |
| 通义千问（DashScope） | `https://dashscope.aliyuncs.com/compatible-mode/v1` | chat_asr_data_url |
| 豆包（Ark）           | `https://ark.cn-beijing.volces.com/api/v3`          | chat_openai_audio |
| 通用 OpenAI           | `https://api.openai.com/v1`                         | chat_openai_audio |

三种请求方言（仅**自定义**时可选）：

- `chat_asr_data_url` —— 音频以 `data:` URL 放入 `input_audio.data`，语种放在顶层
  `asr_options`。MiMo（`mimo-v2.5-asr`）与 Qwen3-ASR-Flash。
- `chat_openai_audio` —— 原始 base64 加 `format:"wav"` 与转写指令。OpenAI 音频对话模型与
  豆包 Ark 音频理解模型（Ark 需要控制台中的模型）。
- `openai_transcribe` —— multipart `POST {base}/audio/transcriptions`，非流式。仅限 OpenAI
  及兼容网关。

豆包的独立语音端点（openspeech flash，独立 `X-Api-*` 鉴权）尚未接入。

## 安装

请从 [GitHub Releases](https://github.com/DaweiTian/zhiruo/releases/latest) 下载最新版本。

| 平台        | 安装包             | 说明                                       |
| ----------- | ------------------ | ------------------------------------------ |
| Windows x64 | 安装程序（`.exe`） | 安装包未签名，SmartScreen 可能会显示提示。 |

macOS 与 Linux 安装包尚未提供，支持在规划中；功能就绪后本页会同步更新。

### 首次使用

1. 打开**设置**并选择麦克风。
2. 配置云端识别服务——选择服务商预设或自定义 Base URL、模型与 API Key（也可复用文本润色
   中已配置的 MiMo Key）。
3. 如需文本润色和翻译，配置自己的 LLM 服务。
4. 把光标放在任意输入框中，按住录音快捷键说话，松开后等待文本写入。

默认录音快捷键是 `Control+Shift+Space`。所有快捷键都可以在设置中修改。

### Windows

如果出现 SmartScreen 提示，请选择**更多信息**，确认安装包来自本仓库的 Releases 页面，
再选择**仍要运行**。

## 隐私与数据流

语音识别、文本润色和翻译都会调用用户配置的云端服务，本机不做模型推理。各自的范围如下：

- **语音识别**会把录音上传到已配置的云端 ASR 端点，并返回转写文本。
- **文本润色**只会把最终识别文本发送给已配置的 LLM 服务，不会发送原始音频。
- **翻译**会把当前选中的文本发送给该服务，并用返回结果替换选区。
- **历史记录**保存在应用的本地用户数据目录。
- **API Key** 由 Tauri Rust 主进程管理，不会写入应用日志。

保持文本润色和翻译关闭，可以让联网范围仅限语音识别。

## 从源码运行

### 环境要求

- [Node.js 20](https://nodejs.org/) 与 npm
- [Rust](https://www.rust-lang.org/tools/install)（`src-tauri/` 的 Tauri 主进程用 Cargo 构建）
- [Tauri v2 平台前置依赖](https://v2.tauri.app/start/prerequisites/)：Windows 需 WebView2
  运行时（Windows 11 自带）

### 开发环境

```bash
git clone https://github.com/DaweiTian/zhiruo.git
cd voicekey
npm ci
npm run dev
```

常用命令：

```bash
npm run quality       # ESLint、格式检查、类型检查和测试
npm run type-check    # 仅运行 TypeScript 类型检查
npm test              # 运行单元测试
npm run build         # 生产构建与当前平台安装包
```

构建产物写入 `src-tauri/target/release/bundle/`；发版安装包按项目约定交付到仓库根
`dist/`。项目网站是 `website/` 下独立的 Astro 项目，可使用根目录中的 `website:*` npm
脚本进行开发和构建。

## 项目结构

```text
src-tauri/    Tauri 2（Rust）主进程：录音、ASR、快捷键、LLM、历史、统计、
              注入、托盘、更新（见 src-tauri/README.md）
src/          React 渲染层（Vite）：组件、页面、HUD 窗口、共享类型
website/      Astro 项目网站，部署在 Cloudflare Workers Static Assets
public/       桌面渲染层使用的运行时资源
```

各目录内的 README 提供了更详细的职责地图。追踪运行时或界面改动时，可以先阅读
[`src-tauri/README.md`](src-tauri/README.md) 和 [`src/README.md`](src/README.md)。

## 参与贡献

欢迎提交贡献。发起 Pull Request 前，请：

1. 先搜索[现有 Issues](https://github.com/DaweiTian/zhiruo/issues)，或为缺陷和建议创建范围
   清晰的新 Issue。
2. 把系统权限操作保留在 Tauri Rust 主进程（`src-tauri/`），并在该边界校验渲染层传入的
   invoke 数据。
3. 当行为或模块职责发生实质变化时，同步更新对应目录的 README。
4. 运行 `npm run quality`，并在 PR 中说明已经验证的平台或运行链路。
5. 使用 [Conventional Commits](https://www.conventionalcommits.org/) 风格的提交信息。

请勿在 Issue 或日志中包含 API Key、转写正文或原始录音。

## 开源协议

芷若使用 [MIT License](LICENSE) 开源。
