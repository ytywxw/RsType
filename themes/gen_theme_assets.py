#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""生成 RsType classicui 主题 9-slice 图片（@2x 物理像素，配合 Xft.dpi=192）。

用法: python3 themes/gen_theme_assets.py
生成:
  themes/rstype/{background,highlight,prev,next}.png
  themes/rstype-dark/{background,highlight,prev,next}.png
"""
from PIL import Image, ImageDraw, ImageFilter
from pathlib import Path

SS = 4  # 超采样倍数，抗锯齿
ROOT = Path(__file__).resolve().parent


def rounded_mask(w, h, radius, ss=SS):
    W, H, r = w * ss, h * ss, radius * ss
    img = Image.new("L", (W, H), 0)
    d = ImageDraw.Draw(img)
    d.rectangle([r, 0, W - r - 1, H - 1], fill=255)
    d.rectangle([0, r, W - 1, H - r - 1], fill=255)
    for cx, cy in [(r, r), (W - r - 1, r), (r, H - r - 1), (W - r - 1, H - r - 1)]:
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=255)
    return img


def make_background(path, card_rgb, border_rgb, shadow_alpha):
    size, ss = 104, SS
    S = size * ss
    inset, card, radius = 20, 64, 20
    # 阴影：卡片向下偏移 3px 的高斯模糊
    m = Image.new("L", (S, S), 0)
    m.paste(rounded_mask(card, card, radius), (inset * ss, (inset + 3) * ss))
    m = m.filter(ImageFilter.GaussianBlur(6 * ss))
    shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    shadow.putalpha(m.point(lambda v: int(v * shadow_alpha)))

    # 卡片本体
    body = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    solid = Image.new("RGBA", (card * ss, card * ss), card_rgb + (255,))
    body.paste(solid, (inset * ss, inset * ss), rounded_mask(card, card, radius))

    # 1.5px（物理 2px）浅色描边
    outer = rounded_mask(card, card, radius)
    bw = 2 * ss
    inner = rounded_mask(card - 4, card - 4, radius - 2)
    inner_full = Image.new("L", (S, S), 0)
    inner_full.paste(inner, ((inset + 2) * ss, (inset + 2) * ss))
    outer_full = Image.new("L", (S, S), 0)
    outer_full.paste(outer, (inset * ss, inset * ss))
    from PIL import ImageChops
    ring = ImageChops.subtract(outer_full, inner_full)
    border = Image.new("RGBA", (S, S), border_rgb + (255,))
    body.paste(border, (0, 0), ring)

    out = Image.alpha_composite(shadow, body)
    out = out.resize((size, size), Image.LANCZOS)
    out.save(path)


def make_highlight(path, rgb):
    size, ss = 40, SS
    S = size * ss
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    solid = Image.new("RGBA", (size * ss, size * ss), rgb + (255,))
    img.paste(solid, (0, 0), rounded_mask(size, size, 11))
    img = img.resize((size, size), Image.LANCZOS)
    img.save(path)


def make_arrow(path, rgb, left=False):
    size, ss = 28, SS
    S = size * ss
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    pts = [(10.5, 7.5), (18.5, 14.0), (10.5, 20.5)]
    if left:
        pts = [(size - x, y) for x, y in pts]
    pts = [(x * ss, y * ss) for x, y in pts]
    w = int(3.2 * ss)
    d.line(pts, fill=rgb + (255,), width=w, joint="curve")
    r = w // 2
    for x, y in (pts[0], pts[-1]):
        d.ellipse([x - r, y - r, x + r, y + r], fill=rgb + (255,))
    img = img.resize((size, size), Image.LANCZOS)
    img.save(path)


def main():
    light = ROOT / "rstype"
    dark = ROOT / "rstype-dark"
    light.mkdir(parents=True, exist_ok=True)
    dark.mkdir(parents=True, exist_ok=True)

    make_background(light / "background.png", (255, 255, 255), (229, 231, 235), 0.22)
    make_highlight(light / "highlight.png", (7, 193, 96))
    make_arrow(light / "prev.png", (168, 173, 181), left=True)
    make_arrow(light / "next.png", (168, 173, 181), left=False)

    make_background(dark / "background.png", (35, 36, 40), (58, 60, 65), 0.45)
    make_highlight(dark / "highlight.png", (7, 193, 96))
    make_arrow(dark / "prev.png", (154, 160, 166), left=True)
    make_arrow(dark / "next.png", (154, 160, 166), left=False)
    print("theme assets generated")


if __name__ == "__main__":
    main()
