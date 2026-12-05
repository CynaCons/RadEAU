"""Recolor the RadEAU logo: wooden raft, dark red wave, near-black R.

The logo is a raster illustration (black ink, white highlights, transparent
background). design/radeau-logo-ink.png keeps that ink master; this script
splits it into three parts and paints each:

- R: the bowl (the ink component top right, separate from everything else)
  plus the leg (bottom right). Near-black.
- Raft: a hand-traced polygon around the raft. Ink becomes dark brown, the
  transparent gaps inside the raft are filled with wood, highlights go pale.
- Wave: everything else (the curl and the ring it forms). Dark red, with pale
  foam highlights.

Anti-aliased edges are kept: each pixel's lightness picks a point between
its part's ink and highlight colors, and its alpha is kept.

Outputs app-icon.png (1024, Tauri icon source) and src/assets/radeau-mark.png
(512, in-app mark). Then regenerate the icon set:
    npx tauri icon app-icon.png -o src-tauri/icons

Run: python scripts/recolor-logo.py   (needs pillow, numpy, scipy)
"""

import sys

import numpy as np
from PIL import Image, ImageDraw
from scipy import ndimage as ndi

SRC = "design/radeau-logo-ink.png"

# (ink, highlight) per part
R_INK, R_HI = (20, 16, 18), (248, 249, 250)
WAVE_INK, WAVE_HI = (138, 22, 30), (246, 222, 222)
WOOD_INK, WOOD_HI = (74, 43, 22), (236, 196, 138)
WOOD_FILL = (184, 122, 66)
# Rim around the R, in px at 1024 (0 = none), and its color.
R_OUTLINE = int(sys.argv[sys.argv.index("--r-outline") + 1]) if "--r-outline" in sys.argv else 0
R_RIM = (226, 230, 233)

# Raft outline, traced on the 1024 px master.
RAFT = [(165, 650), (300, 580), (430, 505), (540, 440), (690, 400), (860, 400),
        (950, 455), (965, 520), (900, 560), (990, 670), (985, 720), (950, 750),
        (860, 700), (760, 730), (640, 790), (530, 850), (460, 830), (170, 720)]


def poly_mask(points, size):
    m = Image.new("L", size, 0)
    ImageDraw.Draw(m).polygon(points, fill=1)
    return np.array(m).astype(bool)


def main():
    img = np.array(Image.open(SRC).convert("RGBA")).astype(np.float64)
    h, w = img.shape[:2]
    alpha = img[..., 3]
    light = img[..., :3].mean(-1) / 255.0
    opaque = alpha > 128
    ink = opaque & (light < 0.5)

    raft_poly = poly_mask(RAFT, (w, h))
    # Raft silhouette: its ink closed over small gaps, holes filled, kept in the outline.
    raft = ndi.binary_closing(opaque & raft_poly, iterations=8)
    raft = ndi.binary_fill_holes(raft) & raft_poly
    raft_zone = ndi.binary_dilation(raft, iterations=2) & raft_poly

    # R bowl: the largest ink component outside the raft that does not touch the
    # left half (the wave+ring component does).
    lab, n = ndi.label(ndi.binary_erosion(ink & ~raft_poly, iterations=4))
    bowl = np.zeros_like(ink)
    for i in range(1, n + 1):
        comp = lab == i
        ys, xs = np.nonzero(comp)
        if xs.min() > w * 0.38 and ys.max() < h * 0.6 and comp.sum() > 20000:
            bowl |= comp
    bowl = ndi.binary_dilation(bowl, iterations=8) & opaque
    yy, xx = np.mgrid[0:h, 0:w]
    leg = (yy > 600) & (xx > 654 + (yy - 826) * 0.78)
    r_part = (bowl | leg) & ~raft_zone

    def paint(ink_c, hi_c):
        ink_c, hi_c = np.array(ink_c, float), np.array(hi_c, float)
        return ink_c + (hi_c - ink_c) * light[..., None]

    rgb = paint(WAVE_INK, WAVE_HI)
    rgb[r_part] = paint(R_INK, R_HI)[r_part]
    wood = paint(WOOD_INK, WOOD_HI)
    rgb[raft_zone] = wood[raft_zone]

    out = np.dstack([rgb, alpha])
    # Wood under the raft: composite the recolored ink over the wood fill.
    a = (alpha / 255.0)[..., None]
    under = np.array(WOOD_FILL, float)
    out[raft, :3] = (rgb * a + under * (1 - a))[raft]
    out[raft, 3] = 255

    if R_OUTLINE:
        # Light rim around the R so it stays visible on the dark app bar.
        r_solid = r_part & (alpha > 128)
        rim = ndi.binary_dilation(r_solid, iterations=R_OUTLINE) & ~raft_zone & ~ndi.binary_dilation(raft, iterations=R_OUTLINE)
        rim &= ~(opaque & ~r_part)
        under = np.zeros_like(out)
        under[rim] = (*R_RIM, 255)
        a = (out[..., 3] / 255.0)[..., None]
        merged = out[..., :3] * a + under[..., :3] * (1 - a)
        out[rim, :3] = merged[rim]
        out[rim, 3] = np.maximum(out[rim, 3], 255)

    res = Image.fromarray(np.clip(out, 0, 255).round().astype(np.uint8), "RGBA")
    res.save("app-icon.png")
    res.resize((512, 512), Image.LANCZOS).save("src/assets/radeau-mark.png")
    print("app-icon.png + src/assets/radeau-mark.png written")


if __name__ == "__main__":
    main()
