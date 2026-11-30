from PIL import Image
import os

d = r"D:\mimo-workspace\VoiceKey\prototype\desktop-pets-2d"
for name in ("ragdoll.png", "malamute.png"):
    im = Image.open(os.path.join(d, name)).convert("RGBA")
    bg = Image.new("RGBA", im.size, (18, 28, 36, 255))
    bg.alpha_composite(im)
    out = os.path.join(d, name.replace(".png", "-preview.png"))
    bg.convert("RGB").save(out)
    print(out, im.size)
