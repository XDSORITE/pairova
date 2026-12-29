"""Draw the PNG, ICO and tray versions of pairova.svg. Needs Pillow."""
import os
from PIL import Image, ImageDraw, ImageChops
here = os.path.dirname(os.path.abspath(__file__))
S = 1024

def mask(box):
    k = S / 64
    m = Image.new("L", (S, S))
    ImageDraw.Draw(m).rounded_rectangle([box[0]*k, box[1]*k, box[2]*k-1, box[3]*k-1], 7*k, fill=255)
    return m

def logo():
    a, b = mask((5, 12, 47, 42)), mask((33, 20, 57, 56))
    im = Image.new("RGBA", (S, S))
    for m, c in ((a, "#2456e6"), (b, "#ffb31a"), (ImageChops.multiply(a, b), "#10233f")):
        im.paste(Image.new("RGBA", (S, S), c), (0, 0), m)
    return im

im = logo()
for n in (16, 32, 48, 64, 128, 256, 512):
    im.resize((n, n), Image.LANCZOS).save(f"{here}/pairova-{n}.png", optimize=True)
im.save(f"{here}/pairova.ico", sizes=[(n, n) for n in (16, 20, 24, 32, 48, 64, 256)])
r, g, b, a = im.resize((44, 44), Image.LANCZOS).split()
open(f"{here}/tray-44.argb", "wb").write(Image.merge("RGBA", (a, r, g, b)).tobytes())

# Microsoft Store version. Windows picks the closest size, and "unplated" ones get no background.
store = f"{here}/../packaging/windows/store/Assets"
os.makedirs(store, exist_ok=True)
def tile(name, n, fill):
    t, k = Image.new("RGBA", (n, n)), round(n * fill)
    t.paste(im.resize((k, k), Image.LANCZOS), ((n - k) // 2, (n - k) // 2))
    t.save(f"{store}/{name}.png", optimize=True)
for scale in (100, 200, 400):
    tile(f"StoreLogo.scale-{scale}", 50 * scale // 100, 1)
    tile(f"Square44x44Logo.scale-{scale}", 44 * scale // 100, 1)
    tile(f"Square150x150Logo.scale-{scale}", 150 * scale // 100, 0.6)
for n in (16, 24, 32, 48, 256):
    tile(f"Square44x44Logo.targetsize-{n}_altform-unplated", n, 1)
