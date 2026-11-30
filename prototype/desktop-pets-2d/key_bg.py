from PIL import Image
import numpy as np
import os

src_r = r"D:\mimo-workspace\VoiceKey\prototype\desktop-pets-2d\src\ragdoll-source.png"
src_m = r"D:\mimo-workspace\VoiceKey\prototype\desktop-pets-2d\src\malamute-source.png"
out_dir = r"D:\mimo-workspace\VoiceKey\prototype\desktop-pets-2d"
os.makedirs(out_dir, exist_ok=True)


def key_magenta(src, dst):
    im = Image.open(src).convert("RGBA")
    arr = np.array(im).astype(np.float32)
    r, g, b = arr[..., 0], arr[..., 1], arr[..., 2]

    # distance to pure magenta
    dist = np.sqrt((r - 255.0) ** 2 + (g - 0.0) ** 2 + (b - 255.0) ** 2)
    # magenta cast strength: how much r and b exceed g
    cast = (np.minimum(r, b) - g)

    alpha = np.full(r.shape, 255.0, dtype=np.float32)

    # hard background + painted pink shadow (still magenta-family)
    # shadow on magenta is pink: high cast, mid g
    alpha[dist < 140] = 0
    # soft halo / fringe
    band = (dist >= 140) & (dist < 230) & (cast > 40)
    alpha[band] = 255.0 * (dist[band] - 140.0) / 90.0

    # kill remaining pink shadow puddle under pet: low saturation body but strong cast
    shadowish = (cast > 55) & (g < 170) & (g > 20) & (dist < 280)
    alpha[shadowish] = np.minimum(alpha[shadowish], 0)

    arr[..., 3] = np.clip(alpha, 0, 255)

    # despill: pull magenta cast out of kept edge pixels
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

    # preview on dark
    bg = Image.new("RGBA", out.size, (18, 28, 36, 255))
    bg.alpha_composite(out)
    prev = dst.replace(".png", "-preview.png")
    bg.convert("RGB").save(prev)
    print("preview", prev)


key_magenta(src_r, os.path.join(out_dir, "ragdoll.png"))
key_magenta(src_m, os.path.join(out_dir, "malamute.png"))
print("done")
