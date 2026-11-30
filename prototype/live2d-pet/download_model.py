import os
import urllib.request

BASE = "https://cdn.jsdelivr.net/gh/guansss/pixi-live2d-display@master/test/assets/haru"
OUT = r"D:\mimo-workspace\VoiceKey\prototype\live2d-pet\models\haru"

FILES = [
    "haru_greeter_t03.moc3",
    "haru_greeter_t03.physics3.json",
    "haru_greeter_t03.pose3.json",
    "haru_greeter_t03.cdi3.json",
    "haru_greeter_t03.2048/texture_00.png",
    "haru_greeter_t03.2048/texture_01.png",
    "expressions/F01.exp3.json",
    "expressions/F02.exp3.json",
    "expressions/F03.exp3.json",
    "expressions/F04.exp3.json",
    "expressions/F05.exp3.json",
    "expressions/F06.exp3.json",
    "expressions/F07.exp3.json",
    "expressions/F08.exp3.json",
    "motion/haru_g_idle.motion3.json",
    "motion/haru_g_m07.motion3.json",
    "motion/haru_g_m15.motion3.json",
    "motion/haru_g_m14.motion3.json",
    "motion/haru_g_m05.motion3.json",
]


def main():
    ok = fail = 0
    for f in FILES:
        dest = os.path.join(OUT, f.replace("/", os.sep))
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        url = f"{BASE}/{f}"
        try:
            urllib.request.urlretrieve(url, dest)
            size = os.path.getsize(dest)
            print(f"OK  {f}  {size}")
            ok += 1
        except Exception as e:
            print(f"FAIL {f}: {e}")
            fail += 1
    print(f"done ok={ok} fail={fail}")


if __name__ == "__main__":
    main()
