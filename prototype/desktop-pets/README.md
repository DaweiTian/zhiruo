# Desktop Pets Prototype

3D 桌面宠物形象原型（Three.js 程序化建模，无外部模型资源）。

## 预览

```bash
# 在本目录启动静态服务
python -m http.server 8877 --bind 127.0.0.1 --directory .
# 打开 http://127.0.0.1:8877/
```

## 当前形象

| 键         | 名字 | 描述                             |
| ---------- | ---- | -------------------------------- |
| `ragdoll`  | 米米 | 布偶猫 · 蓝眼睛 · 重点色         |
| `malamute` | 雪球 | 阿拉斯加 · 黑白双层毛 · 舌头微吐 |

## 互动状态

`idle` / `listening`（竖耳朵、歪头）/ `typing`（踏爪、快摇尾）/ `happy`（蹦跳转圈）。

## 接入说明

- 单文件 `index.html`，three.js 走本地 `node_modules/three`。
- 后续可把宠物画布搬进 Tauri 透明置顶窗口，用现有会话事件驱动 `setState()`。
- 程序化网格只适合原型；正式版建议换成 GLB 模型 + 骨骼动画。
