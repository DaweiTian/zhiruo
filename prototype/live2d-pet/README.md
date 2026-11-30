# Live2D Desktop Pet Prototype

二次元 Live2D 桌面宠物原型。使用 Live2D 官方免费示例模型：白猫、黑猫、小狗。

## 预览

```bash
python -m http.server 8879 --bind 127.0.0.1 --directory .
# 打开 http://127.0.0.1:8879/
```

## 当前模型

| 键       | 名字                 | 描述                  |
| -------- | -------------------- | --------------------- |
| `tororo` | 山药泥 / Tororo      | 白猫 · 掏耳朵、舔爪子 |
| `hijiki` | 羊栖菜 / Hijiki      | 黑猫 · 黄眼睛         |
| `wanko`  | わんころもち / Wanko | 小狗 · 坐在红桶里     |

模型来自 Live2D Inc. 官方示例数据（免费下载，需遵守素材使用协议）。

## 已验证能力

- 待机呼吸 / 自发动作
- 动作组切换（戳、撩、摸、摇、跳）
- 鼠标视线跟随
- 点击触发反应

## 技术栈

- `vendor/live2dcubismcore.min.js` — Live2D Cubism Core
- `vendor/live2d-renderer.bundle.js` — live2d-renderer（支持 Cubism 5 模型）
- `index.html` 内含 Core API 兼容垫片（补 offscreens / blendModes / indices 等）

## 目录

```text
vendor/                    运行时（Cubism Core + live2d-renderer bundle）
models/tororo|hijiki|wanko  官方示例模型 runtime
models/haru                 之前的少女示例（可选）
downloads/                  原始 zip 与解压产物（不入库）
stubs/path.js               打包用的 path 垫片
bundle.js                   esbuild 打包脚本
```
