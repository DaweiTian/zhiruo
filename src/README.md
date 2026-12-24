# src/

渲染进程目录，负责 React UI 与前端逻辑。

## 目录结构

- `components/` - 应用组件与 UI 组件库，包含后台 `AudioRecorder`、HUD、会话胶囊
  `SessionHUD`、选区快捷动作圆环面板 `Hub`、独立选区结果浮窗 `ResultPopup` 等。
- `pages/` - 路由页面：`Home`、`Settings`、`History`（语音识别历史）与 `ActionHistoryPage`（翻译 / 润色 / 解释说明历史）。
- `layouts/` - 布局组件（`MainLayout` 含首页、设置与四类历史侧边栏导航）。
- `lib/` - 工具函数，含 `hub-geometry.ts`（hub 扇形几何纯函数）、`history-utils.ts`（历史保留天数归一、路由与筛选排序）、`result-popup-state.ts`（结果浮窗载荷清洗与代际合并）与
  `tauri-api.ts`（`window.electronAPI` invoke / 事件桥）。

## 入口与全局

- `App.tsx` - 窗口 label 路由入口；按窗口类型渲染后台录音组件、HUD、会话胶囊、
  选区快捷动作 hub、独立选区结果浮窗或主界面（支持 `/history`、`/history/translate`、`/history/polish`、`/history/explain`）。
- `main.tsx` - React 启动入口与渲染进程 i18n 初始化。
- `index.css` - Tailwind 基础样式与主题变量。
- `global.d.ts` - `window.electronAPI` 类型声明。
- `vite-env.d.ts` - Vite 环境类型声明。
