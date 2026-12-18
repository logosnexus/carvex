#!/usr/bin/env python3
"""Provenance of the D-155 fixtures.

Usage: python3 make_d155.py OUT_DIR

The committed files were made with this script, numpy and Pillow. Encoder
output can differ between Pillow builds; the tests use the committed bytes.

- d155_baseline.jpg, d155_progressive.jpg: one smooth, photo-like 320x240
  picture saved as baseline and as progressive JPEG (quality 85).
- d155_other.jpg: a different picture of the same size, used as the data of
  another file between the fragments.
- d155_photo.png: a 160x120 picture saved as RGB PNG (level 6).
"""
import os, sys
import numpy as np
from PIL import Image


def picture(rng, w, h):
    y, x = np.mgrid[0:h, 0:w].astype(np.float32)
    img = np.zeros((h, w, 3), np.float32)
    for c in range(3):
        img[..., c] = rng.uniform(40, 200)
        for _ in range(4):
            fx, fy = rng.uniform(0.5, 4) / w, rng.uniform(0.5, 4) / h
            ph = rng.uniform(0, 6.28)
            img[..., c] += rng.uniform(10, 40) * np.sin(2 * np.pi * (fx * x + fy * y) + ph)
    for _ in range(rng.integers(3, 9)):
        cx, cy, r = rng.uniform(0, w), rng.uniform(0, h), rng.uniform(15, min(w, h) / 3)
        mask = np.exp(-(((x - cx) ** 2 + (y - cy) ** 2) / (2 * r * r)))
        img += mask[..., None] * rng.uniform(-60, 60, 3)
    for _ in range(rng.integers(2, 6)):
        x0, y0 = int(rng.uniform(0, w * 0.8)), int(rng.uniform(0, h * 0.8))
        x1, y1 = x0 + int(rng.uniform(20, w / 3)), y0 + int(rng.uniform(20, h / 3))
        img[y0:y1, x0:x1] = img[y0:y1, x0:x1] * 0.6 + rng.uniform(0, 255, 3) * 0.4
    img += rng.normal(0, 4, img.shape)
    return Image.fromarray(np.clip(img, 0, 255).astype(np.uint8), "RGB")


def main():
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    rng = np.random.default_rng(155)
    a = picture(rng, 320, 240)
    a.save(os.path.join(out, "d155_baseline.jpg"), "JPEG", quality=85)
    a.save(os.path.join(out, "d155_progressive.jpg"), "JPEG", quality=85, progressive=True)
    picture(rng, 320, 240).save(os.path.join(out, "d155_other.jpg"), "JPEG", quality=85)
    picture(rng, 160, 120).save(os.path.join(out, "d155_photo.png"), "PNG", compress_level=6)


if __name__ == "__main__":
    main()
