#!/usr/bin/env python3
"""Brand proposal assets for the Solana USDC invoicing product.

Concept: "Tender" — the word printed on a receipt where you hand money over.
The device is a stamp: a tilted diamond seal, reused as the PAID mark in the
product. Marketing surfaces are warm paper; the app stays dark navy.

Run: python3 make.py  (writes into ./out)
"""
import os
from PIL import Image, ImageDraw, ImageFont

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)))
WEB = os.path.normpath(os.path.join(OUT, "..", "web"))
PAPER = (244, 240, 230)
INK = (18, 21, 26)
TEAL = (14, 143, 132)
MUTED = (110, 106, 96)
BOLD = "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"
REG = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
MONO = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"


def font(path, size):
    return ImageFont.truetype(path, size)


def tracked(draw, xy, text, f, fill, tracking=0.0):
    """Draw text with letter tracking (px). Returns the end x."""
    x, y = xy
    for ch in text:
        draw.text((x, y), ch, font=f, fill=fill)
        x += draw.textlength(ch, font=f) + tracking
    return x - tracking


def tracked_width(draw, text, f, tracking=0.0):
    total = sum(draw.textlength(c, font=f) for c in text) + tracking * (len(text) - 1)
    return total


def stamp(img, cx, cy, size, ink=INK, accent=TEAL, tilt=-9, alpha=255, style="outline", label=None):
    """Tilted diamond seal. style=outline draws ink ring + accent core.

    With `label`, the whole seal (ring + word) is drawn on one layer, rotated
    together and composited, so it reads as a stamped mark rather than a shape
    with text dropped near it.
    """
    s = int(size * 4)
    tile = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(tile)
    c = s / 2
    r = s * 0.46
    pts = [(c, c - r), (c + r, c), (c, c + r), (c - r, c)]
    if style == "outline":
        d.polygon(pts, outline=ink + (alpha,), width=max(3, int(s * 0.052)))
        if label:
            f = font(BOLD, int(size * 0.30))
            f = ImageFont.truetype(BOLD, int(r * 0.62))
            w = d.textlength(label, font=f)
            d.text((c - w / 2, c - r * 0.36), label, font=f, fill=accent + (alpha,))
        else:
            ir = r * 0.33
            d.polygon([(c, c - ir), (c + ir, c), (c, c + ir), (c - ir, c)], fill=accent + (alpha,))
    else:
        d.polygon(pts, fill=accent + (alpha,))
    tile = tile.rotate(tilt, resample=Image.BICUBIC, expand=False)
    tile = tile.resize((int(size), int(size)), Image.LANCZOS)
    img.alpha_composite(tile, (int(cx - size / 2), int(cy - size / 2)))


def paper_bg(w, h, color=PAPER):
    return Image.new("RGBA", (w, h), color + (255,))


def avatar():
    S = 400
    img = paper_bg(S, S)
    stamp(img, S / 2, S / 2, 220, tilt=-8)
    img.convert("RGB").save(f"{OUT}/avatar-400.png", optimize=True)


def banner():
    W, H = 1500, 500
    img = paper_bg(W, H)
    d = ImageDraw.Draw(img)
    ink_d = ImageDraw.Draw(img)

    stamp(img, 150, 130, 84, tilt=-8)
    tracked(d, (208, 96), "Tender", font(BOLD, 62), INK, tracking=-1.6)
    d.text((208, 176), "USDC invoices that close themselves.", font=font(REG, 25), fill=MUTED)

    tracked(d, (96, 258), "Exact amount.", font(BOLD, 44), INK, tracking=-0.8)
    tracked(d, (96, 312), "One link. 30 minutes.", font(BOLD, 44), INK, tracking=-0.8)
    tracked(d, (96, 366), "Settled proof, on-chain.", font(BOLD, 44), INK, tracking=-0.8)
    d.text((96, 436), "tender.app  ·  @tenderpay  ·  non-custodial, built on Solana Pay", font=font(REG, 20), fill=MUTED)

    # right: the product object, an invoice that got stamped
    card = Image.new("RGBA", (500, 340), (0, 0, 0, 0))
    cd = ImageDraw.Draw(card)
    cd.rounded_rectangle((0, 0, 499, 339), radius=26, fill=INK + (255,))
    cd.text((40, 34), "ACME STORE · INVOICE 1042", font=font(BOLD, 17), fill=(150, 160, 172))
    cd.text((40, 76), "25.50", font=font(BOLD, 96), fill=(240, 244, 248))
    cd.text((40, 196), "USDC", font=font(BOLD, 26), fill=TEAL)
    cd.text((40, 246), "7xKX…gAsU · mainnet", font=font(MONO, 19), fill=(140, 150, 162))
    cd.rounded_rectangle((40, 288, 212, 320), radius=16, outline=(60, 70, 82), width=2)
    cd.text((58, 294), "30 min window", font=font(REG, 16), fill=(170, 180, 192))
    tilted = card.rotate(0)
    img.alpha_composite(tilted, (930, 92))
    # seal over the card corner: the product's own paid state, as the mark
    stamp(img, 1352, 138, 180, ink=(240, 244, 248), accent=TEAL, tilt=-12, label="PAID")
    img.convert("RGB").save(f"{OUT}/x-banner-1500x500.png", optimize=True)


def og():
    W, H = 1200, 630
    img = paper_bg(W, H)
    d = ImageDraw.Draw(img)
    stamp(img, 128, 118, 92, tilt=-8)
    tracked(d, (188, 84), "Tender", font(BOLD, 54), INK, tracking=-1.4)
    d.text((188, 152), "USDC invoicing on Solana", font=font(REG, 24), fill=MUTED)

    tracked(d, (96, 266), "Invoices that", font(BOLD, 74), INK, tracking=-2.0)
    tracked(d, (96, 350), "close themselves.", font(BOLD, 74), TEAL, tracking=-2.0)
    d.text((96, 462), "A 30-minute exact-amount link. Payment verified from a finalized", font=font(REG, 25), fill=MUTED)
    d.text((96, 496), "Solana transaction by a separate worker. No custody, no reconciliation.", font=font(REG, 25), fill=MUTED)
    d.rounded_rectangle((96, 548, 322, 592), radius=22, outline=(18, 21, 26, 60), width=2)
    d.text((116, 560), "non-custodial", font=font(REG, 20), fill=INK)
    img.convert("RGB").save(f"{OUT}/og-1200x630.png", optimize=True)


def web_out():
    """The app's own icons: same mark, so the tab and the avatar are one identity."""
    for size, name in ((512, "icon-512.png"), (180, "apple-touch-icon.png"), (32, "icon-32.png")):
        tile = Image.new("RGBA", (size, size), PAPER + (255,))
        stamp(tile, size / 2, size / 2, size * 0.62, tilt=-8)
        tile.convert("RGB").save(f"{WEB}/{name}", optimize=True)
    svg = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" role="img" aria-label="Tender">
  <rect width="64" height="64" rx="14" fill="#F4F0E6"/>
  <g transform="rotate(-8 32 32)">
    <path d="M32 12 52 32 32 52 12 32Z" fill="none" stroke="#12151A" stroke-width="4"/>
    <path d="M32 26.5 37.5 32 32 37.5 26.5 32Z" fill="#0E8F84"/>
  </g>
</svg>
"""
    with open(f"{WEB}/icon.svg", "w", encoding="utf-8") as fh:
        fh.write(svg)
    # The link preview is the marketing card, not the app shell.
    with open(f"{OUT}/og-1200x630.png", "rb") as src, open(f"{WEB}/og.png", "wb") as dst:
        dst.write(src.read())


if __name__ == "__main__":
    avatar()
    banner()
    og()
    web_out()
    print("wrote avatar, banner, og, plus web favicons and web/og.png")
