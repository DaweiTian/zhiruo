# Desktop Pets Prototype (2D)

2D 插画版桌面宠物形象原型。相比 3D 程序化建模路线，插画更接近真实品种气质。

## 预览

```bash
python -m http.server 8878 --bind 127.0.0.1 --directory .
# 打开 http://127.0.0.1:8878/
```

## 当前形象

| 键         | 名字 | 描述                             |
| ---------- | ---- | -------------------------------- |
| `ragdoll`  | 米米 | 布偶猫 · 蓝眼睛 · 海豹重点色     |
| `malamute` | 雪球 | 阿拉斯加 · 黑白双层毛 · 蓬尾吐舌 |

## 互动状态

`idle` 轻轻起伏 · `listening` 歪头 + 声波条 · `typing` 小幅点头 · `happy` 蹦跳冒爱心。

## 资源说明

- `ragdoll.png` / `malamute.png`：透明底立绘，由 `src/` 插画源图经 `key_bg.py` 程序化去背得到。
- `src/ragdoll-source.png` / `src/malamute-source.png`：品红底插画源图，便于重新抠图。
- `preview_bg.py`：把透明立绘合成到深色底，做边缘效果检查（预览图不入库）。

## 接入说明

- 单文件 `index.html` + 两张 PNG，无运行时依赖。
- 后续可把宠物层搬进 Tauri 透明置顶窗口，用会话事件驱动 `setState()`。
- 若要更细腻动作，可为每只宠物补 2–3 套表情/姿势帧做序列切换。
