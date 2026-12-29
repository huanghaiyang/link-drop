"""生成 LinkDrop 应用图标：assets/icon.ico（多尺寸）与 assets/icon_256.rgba（CPUI 窗口图标）。

运行：python scripts/make_icon.py
依赖：Pillow
"""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
ASSETS.mkdir(exist_ok=True)

S = 1024


def lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3))


def make_background():
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    grad = Image.new("RGBA", (S, S))
    px = grad.load()
    c1 = (18, 34, 58)
    c2 = (7, 15, 30)
    for y in range(S):
        for x in range(S):
            t = min(1.0, max(0.0, (x * 0.35 + y * 0.65) / S))
            r, g, b = lerp(c1, c2, t)
            px[x, y] = (r, g, b, 255)
    mask = Image.new("L", (S, S), 0)
    mdraw = ImageDraw.Draw(mask)
    mdraw.rounded_rectangle((24, 24, S - 24, S - 24), radius=232, fill=255)
    # 顶部柔光
    glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    gdraw = ImageDraw.Draw(glow)
    gdraw.ellipse((120, -260, 900, 420), fill=(61, 220, 151, 70))
    glow = glow.filter(ImageFilter.GaussianBlur(140))
    img.paste(grad, (0, 0), mask)
    img.alpha_composite(Image.composite(glow, Image.new("RGBA", (S, S), (0, 0, 0, 0)), mask))
    # 细边框
    border = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    bdraw = ImageDraw.Draw(border)
    bdraw.rounded_rectangle((24, 24, S - 24, S - 24), radius=232, outline=(120, 170, 230, 60), width=6)
    img.alpha_composite(border)
    return img


def chain_ring(w, h, thickness, color, alpha_mask_shift=None):
    layer = Image.new("RGBA", (w + 8, h + 8), (0, 0, 0, 0))
    d = ImageDraw.Draw(layer)
    d.rounded_rectangle((4, 4, w + 4, h + 4), radius=(h) // 2, outline=color, width=thickness)
    return layer


def build_mark():
    """两枚相扣的环形链节 + 一点数据流箭头。"""
    layer = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    mint = (61, 220, 151, 255)
    blue = (116, 178, 255, 255)
    ring_w, ring_h, thick = 400, 250, 64

    ring_a = chain_ring(ring_w, ring_h, thick, mint)
    ring_b = chain_ring(ring_w, ring_h, thick, blue)

    # 让两枚链节沿 45° 方向错开，形成相扣的链
    angle = 42
    ra = ring_a.rotate(angle, resample=Image.BICUBIC, expand=True)
    rb = ring_b.rotate(angle, resample=Image.BICUBIC, expand=True)

    # 链节 A（左上，薄荷绿）
    ca = (S // 2 - 150, S // 2 - 118)
    layer.alpha_composite(ra, (int(ca[0] - ra.width / 2), int(ca[1] - ra.height / 2)))

    # 链节 B（右下，天蓝）：先整体铺上
    cb = (S // 2 + 128, S // 2 + 96)
    layer.alpha_composite(rb, (int(cb[0] - rb.width / 2), int(cb[1] - rb.height / 2)))

    # 交错效果：把链节 A 的上侧一段再盖回到 B 之上（模拟相扣）
    ra_cut = Image.new("RGBA", ra.size, (0, 0, 0, 0))
    ra_cut.paste(ra, (0, 0))
    cut_mask = Image.new("L", ra.size, 0)
    cd = ImageDraw.Draw(cut_mask)
    # 只保留 A 的右上部分（在与 B 相交的位置盖上去）
    w, h = ra.size
    cd.rectangle((int(w * 0.48), 0, w, int(h * 0.72)), fill=255)
    ra_cut.putalpha(Image.composite(ra.getchannel("A"), Image.new("L", ra.size, 0), cut_mask))
    layer.alpha_composite(ra_cut, (int(ca[0] - ra.width / 2), int(ca[1] - ra.height / 2)))

    # 中心一点高光：传输闪点
    dot = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    dd = ImageDraw.Draw(dot)
    cx, cy = S // 2 - 6, S // 2 - 6
    dd.ellipse((cx - 46, cy - 46, cx + 46, cy + 46), fill=(255, 255, 255, 235))
    dd.ellipse((cx - 22, cy - 22, cx + 22, cy + 22), fill=(61, 220, 151, 255))
    glow = dot.filter(ImageFilter.GaussianBlur(18))
    layer.alpha_composite(glow)
    layer.alpha_composite(dot)
    return layer


def main():
    icon = make_background()
    icon.alpha_composite(build_mark())
    icon.save(ASSETS / "icon_1024.png")

    # 多尺寸 ico
    sizes = [16, 24, 32, 48, 64, 128, 256]
    base = icon.resize((256, 256), Image.LANCZOS)
    base.save(ASSETS / "icon.ico", format="ICO", sizes=[(s, s) for s in sizes])
    base.save(ASSETS / "icon_256.png")

    # CPUI 窗口图标：256x256 原始 RGBA 字节
    rgba = base.convert("RGBA").tobytes()
    (ASSETS / "icon_256.rgba").write_bytes(rgba)
    assert len(rgba) == 256 * 256 * 4
    print("icon written:", (ASSETS / "icon.ico").stat().st_size, "bytes ico,", len(rgba), "bytes rgba")


if __name__ == "__main__":
    main()