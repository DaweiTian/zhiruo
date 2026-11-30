from PIL import Image
import numpy as np
import os

base = r"D:\mimo-workspace\VoiceKey\prototype\desktop-pets-2d"
src_dir = os.path.join(base, "src")
out_dir = base

# (source filename in src/, output name in root)
JOBS = [
    ("ragdoll-source.png", "ragdoll.png"),
    ("ragdoll-sleep-source.png", "ragdoll-sleep.png"),
    ("ragdoll-jump-source.png", "ragdoll-jump.png"),
    ("ragdoll-stretch-source.png", "ragdoll-stretch.png"),
    ("malamute-source.png", "malamute.png"),
    ("malamute-sleep-source.png", "malamute-sleep.png"),
    ("malamute-jump-source.png", "malamute-jump.png"),
    ("malamute-stretch-source.png", "malamute-stretch.png"),
]


def key_magenta(src, dst):
    im = Image.open(src).convert("RGBA")
    arr = np.array(im).astype(np.float32)
    r, g, b = arr[..., 0], arr[..., 1], arr[..., 2]

    dist = np.sqrt((r - 255.0) ** 2 + (g - 0.0) ** 2 + (b - 255.0) ** 2)
    cast = np.minimum(r, b) - g

    alpha = np.full(r.shape, 255.0, dtype=np.float32)
    alpha[dist < 140] = 0
    band = (dist >= 140) & (dist < 230) & (cast > 40)
    alpha[band] = 255.0 * (dist[band] - 140.0) / 90.0

    shadowish = (cast > 55) & (g < 170) & (g > 20) & (dist < 280)
    alpha[shadowish] = 0

    arr[..., 3] = np.clip(alpha, 0, 255)

    keep = arr[..., 3] > 0
    excess = np.clip(cast, 0, 255)
    arr[..., 0] = np.where(keep & (excess > 20), np.maximum(0, r - excess * 0.35), r)
    arr[..., 2] = np.where(keep & (excess > 20), np.maximum(0, b - excess * 0.35), b)
    arr[..., 1] = np.where(keep & (excess > 20), np.minimum(255, g + excess * 0.45), g)

    out = Image.fromarray(np.clip(arr, 0, 255).astype(np.uint8), "RGBA")
    bbox = out.getbbox()
    if bbox:
        out = out.crop(bbox)
    out.save(dst)
    print(dst, out.size)


for src_name, out_name in JOBS:
    src = os.path.join(src_dir, src_name)
    if not os.path.exists(src):
        print("MISSING", src)
        continue
    key_magenta(src, os.path.join(out_dir, out_name))

print("done")
