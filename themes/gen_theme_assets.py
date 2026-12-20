#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""由 themes/palette.json 生成 RsType 主题资源（唯一配色来源）。

用法: /usr/bin/python3 themes/gen_theme_assets.py
生成:
  themes/<fcitx_theme>/      theme.conf + {background,highlight,prev,next}.png（@2x）
  themes/<fcitx_theme_1x>/   theme.conf + 半尺寸 PNG（1x/96dpi）
  addon/data/rstype.svg      应用图标（圆底由 icon_bg 派生轻渐变，字形取 icon_fg）

修改配色只需编辑 themes/palette.json，然后重新执行本脚本；
设置窗口（settings/rstype-settings.py）运行时直接读取同一份 palette.json。
"""
import json
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

SS = 4  # 超采样倍数，抗锯齿
ROOT = Path(__file__).resolve().parent
PALETTE_PATH = ROOT / "palette.json"
ICON_PATH = ROOT.parent / "addon" / "data" / "rstype.svg"

# 候选窗布局尺寸（颜色之外的外观常量，与配色分开维护）
THEME_CONF_TEMPLATE = """[Metadata]
Name={name}
Name[zh_CN]={name_zh}
Version=2
Author=RsType
Description={description}
Description[zh_CN]={description_zh}
ScaleWithDPI=True

[InputPanel]
NormalColor={candidate_text}
HighlightColor={candidate_highlight}
HighlightCandidateColor={candidate_highlight_text}
PageButtonAlignment=Center

[InputPanel/ContentMargin]
Left={content_margin}
Right={content_margin}
Top={content_margin}
Bottom={content_margin}

[InputPanel/ShadowMargin]
Left={shadow_margin}
Right={shadow_margin}
Top={shadow_margin}
Bottom={shadow_margin}

[InputPanel/TextMargin]
Left={text_margin}
Right={text_margin}
Top={text_margin}
Bottom={text_margin}

[InputPanel/Background]
Image=background.png
Color={candidate_bg}

[InputPanel/Background/Margin]
Left={bg_margin}
Right={bg_margin}
Top={bg_margin}
Bottom={bg_margin}

[InputPanel/Highlight]
Image=highlight.png
Color={candidate_highlight}

[InputPanel/Highlight/Margin]
Left={highlight_margin}
Right={highlight_margin}
Top={highlight_margin}
Bottom={highlight_margin}

[InputPanel/PrevPage]
Image=prev.png

[InputPanel/NextPage]
Image=next.png

[Menu/Background]
Color={candidate_bg}
BorderColor={candidate_border}
BorderWidth=1

[Menu/Background/Margin]
Left={menu_bg_margin}
Right={menu_bg_margin}
Top={menu_bg_margin}
Bottom={menu_bg_margin}

[Menu/ContentMargin]
Left={menu_content_margin}
Right={menu_content_margin}
Top={menu_content_margin}
Bottom={menu_content_margin}

[Menu/TextMargin]
Left={menu_text_margin_x}
Right={menu_text_margin_x}
Top={menu_text_margin_y}
Bottom={menu_text_margin_y}

[Menu/NormalColor]
Color={candidate_text}

[Menu/HighlightCandidateColor]
Color={candidate_highlight}
"""

# 1x（96dpi）主题的边距约为 2x 版本的一半
MARGINS_2X = dict(
    content_margin=28,
    shadow_margin=20,
    text_margin=12,
    bg_margin=44,
    highlight_margin=12,
    menu_bg_margin=6,
    menu_content_margin=4,
    menu_text_margin_x=10,
    menu_text_margin_y=6,
)

ICON_TEMPLATE = """<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="{grad_from}"/>
      <stop offset="1" stop-color="{grad_to}"/>
    </linearGradient>
  </defs>
  <circle cx="64" cy="64" r="64" fill="url(#bg)"/>
  <path d="M32.29 34.51C32.33 34.97 32.43 35.43 32.55 35.78C32.68 36.14 32.83 36.39 33.02 36.62C33.2 36.86 33.42 37.06 33.66 37.24C33.9 37.41 34.16 37.55 34.44 37.66C34.72 37.77 35.01 37.83 35.3 37.87C35.6 37.91 35.9 37.91 36.42 37.92C36.95 37.92 37.7 37.92 38.47 37.92C39.25 37.92 40.05 37.92 40.85 37.92C41.65 37.92 42.45 37.92 43.25 37.92C44.05 37.92 44.85 37.92 45.65 37.92C46.45 37.92 47.25 37.92 48.05 37.92C48.85 37.92 49.65 37.92 50.45 37.92C51.25 37.92 52.05 37.92 52.85 37.92C53.65 37.92 54.45 37.92 55.25 37.92C56.05 37.92 56.85 37.92 57.65 37.92C58.45 37.92 59.25 37.92 60.05 37.92C60.85 37.92 61.65 37.92 62.44 37.93C63.23 37.94 64.01 37.97 64.76 38.01C65.51 38.06 66.22 38.13 66.94 38.24C67.66 38.34 68.38 38.48 69.07 38.65C69.77 38.81 70.44 39.01 71.09 39.24C71.74 39.48 72.37 39.74 72.97 40.04C73.57 40.34 74.15 40.67 74.7 41.05C75.25 41.42 75.78 41.83 76.25 42.27C76.73 42.7 77.17 43.16 77.57 43.65C77.96 44.14 78.32 44.66 78.65 45.2C78.97 45.75 79.25 46.31 79.49 46.91C79.73 47.5 79.93 48.12 80.1 48.75C80.26 49.39 80.39 50.04 80.47 50.71C80.56 51.38 80.61 52.06 80.62 52.75C80.63 53.44 80.6 54.14 80.54 54.82C80.47 55.51 80.37 56.19 80.22 56.84C80.08 57.5 79.89 58.14 79.67 58.76C79.44 59.37 79.17 59.96 78.87 60.53C78.56 61.09 78.22 61.62 77.84 62.13C77.46 62.63 77.05 63.11 76.6 63.55C76.15 63.99 75.66 64.4 75.15 64.78C74.63 65.16 74.09 65.51 73.51 65.82C72.93 66.14 72.33 66.42 71.7 66.67C71.08 66.92 70.43 67.14 69.77 67.32C69.1 67.51 68.42 67.66 67.72 67.78C67.03 67.91 66.32 68 65.59 68.07C64.87 68.14 64.14 68.18 63.41 68.2C62.68 68.22 61.94 68.23 61.18 68.23C60.41 68.23 59.61 68.23 58.81 68.23C58.01 68.23 57.21 68.23 56.41 68.23C55.61 68.23 54.81 68.23 54.01 68.23C53.21 68.23 52.41 68.23 51.61 68.23C50.81 68.23 50.01 68.23 49.21 68.23C48.41 68.23 47.61 68.23 46.81 68.23C46.01 68.23 45.21 68.23 44.41 68.23C43.61 68.23 42.81 68.23 42.01 68.23C41.21 68.23 40.41 68.23 39.61 68.23C38.81 68.23 38.01 68.23 37.21 68.25C36.41 68.26 35.61 68.3 35.08 68.37C34.54 68.44 34.26 68.55 34 68.7C33.74 68.84 33.5 69.02 33.29 69.23C33.08 69.43 32.89 69.67 32.74 69.92C32.59 70.18 32.48 70.46 32.4 70.74C32.32 71.03 32.28 71.32 32.26 71.71C32.24 72.1 32.24 72.59 32.24 73.23C32.24 73.87 32.24 74.67 32.24 75.47C32.24 76.27 32.24 77.07 32.28 77.62C32.31 78.16 32.36 78.46 32.46 78.74C32.56 79.02 32.69 79.29 32.85 79.53C33.02 79.78 33.22 80 33.44 80.19C33.67 80.39 33.92 80.55 34.19 80.68C34.45 80.81 34.74 80.9 35.03 80.96C35.32 81.01 35.62 81.03 36.08 81.07C36.55 81.11 37.18 81.17 37.83 81.27C38.48 81.37 39.15 81.51 39.83 81.68C40.52 81.85 41.23 82.05 41.92 82.27C42.62 82.5 43.31 82.74 44.01 83.01C44.71 83.28 45.42 83.57 46.12 83.87C46.81 84.18 47.49 84.49 48.17 84.82C48.86 85.16 49.54 85.51 50.21 85.87C50.89 86.23 51.56 86.61 52.22 87C52.88 87.39 53.53 87.79 54.16 88.21C54.8 88.62 55.41 89.05 56.02 89.49C56.63 89.93 57.22 90.39 57.81 90.86C58.4 91.34 58.99 91.83 59.59 92.32C60.19 92.81 60.79 93.31 61.41 93.8C62.02 94.28 62.64 94.77 63.26 95.23C63.87 95.7 64.49 96.15 65.12 96.59C65.75 97.03 66.38 97.46 67.03 97.88C67.67 98.29 68.32 98.7 68.99 99.08C69.65 99.47 70.32 99.84 70.99 100.19C71.66 100.54 72.34 100.87 73.02 101.18C73.7 101.49 74.39 101.79 75.09 102.06C75.78 102.34 76.49 102.59 77.2 102.83C77.91 103.06 78.63 103.28 79.35 103.48C80.08 103.67 80.81 103.85 81.54 104.01C82.27 104.17 83.01 104.3 83.75 104.42C84.49 104.54 85.23 104.64 85.99 104.72C86.74 104.8 87.51 104.86 88.26 104.9C89.02 104.95 89.77 104.97 90.48 104.92C91.19 104.86 91.87 104.73 92.33 104.57C92.78 104.41 93.01 104.22 93.21 104C93.41 103.79 93.58 103.54 93.71 103.27C93.84 103.01 93.92 102.72 93.97 102.43C94.02 102.13 94.03 101.84 94.03 101.34C94.04 100.84 94.04 100.14 94.04 99.39C94.04 98.64 94.04 97.84 94.04 97.04C94.04 96.24 94.03 95.44 94 94.89C93.96 94.35 93.89 94.05 93.78 93.78C93.67 93.51 93.51 93.25 93.32 93.02C93.14 92.79 92.91 92.59 92.67 92.43C92.42 92.27 92.15 92.14 91.87 92.06C91.58 91.98 91.29 91.94 90.88 91.89C90.48 91.85 89.96 91.8 89.37 91.71C88.78 91.62 88.11 91.49 87.41 91.32C86.71 91.16 85.99 90.97 85.27 90.76C84.55 90.55 83.83 90.32 83.11 90.08C82.4 89.84 81.68 89.58 80.96 89.3C80.25 89.02 79.54 88.73 78.84 88.43C78.15 88.13 77.47 87.81 76.79 87.47C76.11 87.14 75.43 86.78 74.78 86.41C74.13 86.03 73.51 85.65 72.91 85.24C72.31 84.84 71.73 84.41 71.2 83.96C70.66 83.51 70.17 83.04 69.84 82.68C69.51 82.32 69.35 82.07 69.28 81.81C69.22 81.55 69.26 81.26 69.41 81.06C69.56 80.85 69.83 80.72 70.1 80.63C70.38 80.54 70.68 80.49 71.2 80.4C71.71 80.3 72.45 80.16 73.18 79.99C73.91 79.83 74.64 79.64 75.35 79.43C76.06 79.22 76.76 79 77.44 78.74C78.13 78.49 78.81 78.22 79.48 77.92C80.15 77.62 80.81 77.29 81.45 76.94C82.09 76.59 82.72 76.22 83.33 75.82C83.94 75.43 84.52 75.01 85.08 74.57C85.65 74.13 86.2 73.67 86.72 73.18C87.24 72.69 87.75 72.18 88.23 71.65C88.71 71.12 89.17 70.57 89.6 70C90.03 69.43 90.43 68.84 90.81 68.23C91.19 67.62 91.55 67 91.87 66.36C92.2 65.73 92.49 65.07 92.77 64.4C93.04 63.73 93.29 63.04 93.51 62.35C93.72 61.66 93.91 60.97 94.08 60.26C94.24 59.56 94.38 58.84 94.49 58.11C94.6 57.39 94.69 56.66 94.75 55.93C94.82 55.2 94.85 54.47 94.87 53.73C94.88 52.99 94.87 52.24 94.84 51.5C94.81 50.76 94.75 50.03 94.67 49.3C94.58 48.57 94.48 47.85 94.34 47.13C94.21 46.41 94.05 45.69 93.86 44.98C93.67 44.27 93.45 43.57 93.21 42.89C92.97 42.21 92.7 41.54 92.41 40.89C92.11 40.24 91.79 39.6 91.44 38.97C91.09 38.35 90.72 37.74 90.32 37.15C89.91 36.55 89.48 35.98 89.03 35.43C88.58 34.87 88.1 34.34 87.6 33.83C87.1 33.32 86.57 32.83 86.03 32.36C85.49 31.9 84.92 31.46 84.33 31.03C83.75 30.61 83.13 30.21 82.51 29.84C81.89 29.46 81.26 29.12 80.62 28.79C79.97 28.47 79.3 28.17 78.62 27.89C77.94 27.61 77.26 27.36 76.56 27.13C75.86 26.9 75.16 26.69 74.45 26.5C73.73 26.31 73 26.14 72.26 26C71.53 25.85 70.79 25.72 70.05 25.62C69.3 25.51 68.56 25.43 67.81 25.36C67.07 25.29 66.32 25.24 65.56 25.21C64.8 25.17 64.04 25.16 63.26 25.15C62.49 25.14 61.7 25.14 60.91 25.14C60.12 25.14 59.32 25.14 58.52 25.14C57.72 25.14 56.92 25.14 56.12 25.14C55.32 25.14 54.52 25.14 53.72 25.14C52.92 25.14 52.12 25.14 51.32 25.14C50.52 25.14 49.72 25.14 48.92 25.14C48.12 25.14 47.32 25.14 46.52 25.14C45.72 25.14 44.92 25.14 44.12 25.14C43.32 25.14 42.52 25.14 41.72 25.14C40.92 25.14 40.12 25.14 39.32 25.14C38.52 25.14 37.72 25.14 36.92 25.17C36.12 25.2 35.33 25.26 34.8 25.36C34.27 25.46 34 25.59 33.76 25.76C33.51 25.92 33.29 26.12 33.09 26.34C32.9 26.57 32.74 26.82 32.61 27.09C32.48 27.35 32.39 27.64 32.33 27.93C32.28 28.22 32.26 28.52 32.25 28.99C32.24 29.45 32.24 30.09 32.24 30.8C32.24 31.52 32.24 32.32 32.24 32.95C32.24 33.59 32.24 34.05 32.29 34.51Z" fill="{fg}"/>
</svg>
"""


def _mix_hex(color, other, ratio):
    """将 #RRGGBB 与另一颜色按 ratio 混合（0 取 color，1 取 other）。"""
    a = [int(color[i:i + 2], 16) for i in (1, 3, 5)]
    b = [int(other[i:i + 2], 16) for i in (1, 3, 5)]
    return "#" + "".join("%02X" % round(x + (y - x) * ratio) for x, y in zip(a, b))


def load_palette(path=PALETTE_PATH):
    """读取 palette.json 并展开主题内的 @token 引用。"""
    palette = json.loads(Path(path).read_text(encoding="utf-8"))
    themes = palette.get("themes", {})
    for theme in themes.values():
        colors = theme.get("colors", {})
        for key, value in list(colors.items()):
            seen = {key}
            while isinstance(value, str) and value.startswith("@"):
                ref = value[1:]
                if ref in seen or ref not in colors:
                    break
                seen.add(ref)
                value = colors[ref]
            colors[key] = value
    return palette


def hex_rgb(value):
    if isinstance(value, (list, tuple)):
        return tuple(int(v) for v in value[:3])
    text = str(value).strip().lstrip("#")
    if len(text) == 3:
        text = "".join(c * 2 for c in text)
    return tuple(int(text[i:i + 2], 16) for i in (0, 2, 4))


def rounded_mask(w, h, radius, ss=SS):
    W, H, r = w * ss, h * ss, radius * ss
    img = Image.new("L", (W, H), 0)
    d = ImageDraw.Draw(img)
    d.rectangle([r, 0, W - r - 1, H - 1], fill=255)
    d.rectangle([0, r, W - 1, H - r - 1], fill=255)
    for cx, cy in [(r, r), (W - r - 1, r), (r, H - r - 1), (W - r - 1, H - r - 1)]:
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=255)
    return img


def make_background(card_rgb, border_rgb, shadow_alpha):
    """圆角卡片九宫格背景（@2x 素材，104x104）。"""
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
    inner = rounded_mask(card - 4, card - 4, radius - 2)
    inner_full = Image.new("L", (S, S), 0)
    inner_full.paste(inner, ((inset + 2) * ss, (inset + 2) * ss))
    outer_full = Image.new("L", (S, S), 0)
    outer_full.paste(outer, (inset * ss, inset * ss))
    ring = ImageChops.subtract(outer_full, inner_full)
    border = Image.new("RGBA", (S, S), border_rgb + (255,))
    body.paste(border, (0, 0), ring)

    return Image.alpha_composite(shadow, body).resize((size, size), Image.LANCZOS)


def make_highlight(rgb):
    """强调色圆角胶囊（@2x 素材，40x40）。"""
    size, ss = 40, SS
    img = Image.new("RGBA", (size * ss, size * ss), (0, 0, 0, 0))
    solid = Image.new("RGBA", (size * ss, size * ss), rgb + (255,))
    img.paste(solid, (0, 0), rounded_mask(size, size, 11))
    return img.resize((size, size), Image.LANCZOS)


def make_arrow(rgb, left=False):
    """翻页箭头（@2x 素材，28x28）。"""
    size, ss = 28, SS
    img = Image.new("RGBA", (size * ss, size * ss), (0, 0, 0, 0))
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
    return img.resize((size, size), Image.LANCZOS)


def save_with_1x(image, path_2x, path_1x):
    """保存 2x 素材，并生成同配色的 1x/96dpi 半尺寸素材。"""
    image.save(path_2x)
    half = (max(1, image.width // 2), max(1, image.height // 2))
    image.resize(half, Image.LANCZOS).save(path_1x)


def write_theme(theme):
    """为单个主题生成 2x 与 1x 的 theme.conf、PNG 素材。"""
    colors = theme["colors"]
    theme_dir = ROOT / theme["fcitx_theme"]
    theme_dir_1x = ROOT / theme["fcitx_theme_1x"]
    theme_dir.mkdir(parents=True, exist_ok=True)
    theme_dir_1x.mkdir(parents=True, exist_ok=True)

    bg_rgb = hex_rgb(colors["candidate_bg"])
    border_rgb = hex_rgb(colors["candidate_border"])
    highlight_rgb = hex_rgb(colors["candidate_highlight"])
    arrow_rgb = hex_rgb(colors["candidate_arrow"])
    shadow_alpha = float(colors["candidate_shadow_alpha"])

    # 2x / @2x 主题
    (theme_dir / "theme.conf").write_text(THEME_CONF_TEMPLATE.format(
        name=theme["name"],
        name_zh=theme["name_zh"],
        description=theme["description"],
        description_zh=theme["description_zh"],
        candidate_text=colors["candidate_text"],
        candidate_highlight=colors["candidate_highlight"],
        candidate_highlight_text=colors["candidate_highlight_text"],
        candidate_bg=colors["candidate_bg"],
        candidate_border=colors["candidate_border"],
        **MARGINS_2X,
    ), encoding="utf-8")
    save_with_1x(make_background(bg_rgb, border_rgb, shadow_alpha),
                 theme_dir / "background.png", theme_dir_1x / "background.png")
    save_with_1x(make_highlight(highlight_rgb),
                 theme_dir / "highlight.png", theme_dir_1x / "highlight.png")
    save_with_1x(make_arrow(arrow_rgb, left=True),
                 theme_dir / "prev.png", theme_dir_1x / "prev.png")
    save_with_1x(make_arrow(arrow_rgb, left=False),
                 theme_dir / "next.png", theme_dir_1x / "next.png")

    # 1x / 96dpi 主题：同一套配色与几何按半尺寸生成
    margins_1x = {k: max(1, v // 2) for k, v in MARGINS_2X.items()}
    (theme_dir_1x / "theme.conf").write_text(THEME_CONF_TEMPLATE.format(
        name=theme["name_1x"],
        name_zh=theme["name_1x_zh"],
        description=theme["description_1x"],
        description_zh=theme["description_1x_zh"],
        candidate_text=colors["candidate_text"],
        candidate_highlight=colors["candidate_highlight"],
        candidate_highlight_text=colors["candidate_highlight_text"],
        candidate_bg=colors["candidate_bg"],
        candidate_border=colors["candidate_border"],
        **margins_1x,
    ), encoding="utf-8")


def write_icon(palette):
    """应用图标跟随默认主题的强调色（圆底由 icon_bg 派生轻渐变）。"""
    themes = palette.get("themes", {})
    default_theme = palette.get("default_theme", "light")
    theme = themes.get(default_theme) or next(iter(themes.values()))
    colors = theme["colors"]
    bg = colors["icon_bg"]
    ICON_PATH.parent.mkdir(parents=True, exist_ok=True)
    ICON_PATH.write_text(
        ICON_TEMPLATE.format(
            grad_from=_mix_hex(bg, "#FFFFFF", 0.17),
            grad_to=_mix_hex(bg, "#000000", 0.09),
            fg=colors["icon_fg"],
        ),
        encoding="utf-8",
    )


def main():
    palette = load_palette()
    for theme in palette.get("themes", {}).values():
        if "fcitx_theme" not in theme:
            continue
        write_theme(theme)
    write_icon(palette)
    print("theme assets generated from palette.json")


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:  # 方便调用时定位 palette.json 配置问题
        print(f"生成主题资源失败: {exc}", file=sys.stderr)
        raise
