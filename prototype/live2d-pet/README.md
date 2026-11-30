# Live2D Desktop Pet Prototype

二次元 Live2D 桌面宠物原型。用 Cubism Web 运行时加载官方示例模型「Haru」，验证会呼吸、眼神跟随、点触互动的动态效果。

## 预览

```bash
python -m http.server 8879 --bind 127.0.0.1 --directory .
# 打开 http://127.0.0.1:8879/
```

## 技术栈

- `vendor/live2dcubismcore.min.js` — Live2D Cubism Core（官方运行时）
- `vendor/pixi.min.js` + `vendor/cubism4.min.js` — PixiJS 6 + pixi-live2d-display
- `models/haru/` — Live2D 官方示例模型 Haru（Cubism 4，.moc3）

依赖已内置到 `vendor/`，无需 `npm install` 即可预览。

## 已验证能力

- 待机呼吸 / 自发动作
- 表情切换（默认 / 开心 / 害羞 / 发呆 / 惊讶）
- 动作组（Idle / Tap）
- 鼠标视线跟随
- 点击脸部/身体触发反应

## 接入说明

- 正式版可换成定制 Live2D 模型（布偶猫娘、小动物角色等），运行时不变。
- 模型制作需 Live2D Cubism Editor（美术绑定），或采购/开源模型。
- 可把此画布搬进 Tauri 透明置顶窗口，用会话事件驱动表情与动作。

## 目录

```text
vendor/live2dcubismcore.min.js   Cubism Core
models/haru/                     示例模型（model3.json + moc3 + 贴图 + 动作 + 表情）
download_model.py                模型资源拉取脚本
index.html                       预览页
```
