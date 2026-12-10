# Brand — Tender

Applied to the app: product name, page titles, topbar/login mark, favicons, link
preview. The invoice/UI chrome stays navy; paper is for marketing surfaces only.

## Why "Tender"

A receipt still prints `TENDER 20.00` under the amount you hand over. Tender is the
act of offering payment, and legal tender is what a merchant must accept. It is a
real payments word, it is a verb, and it is not another `-pay` / `-fi` string.

Line: **USDC invoices that close themselves.** It is literally what the product
does — the worker closes the invoice from a finalized transaction, so the merchant
never reconciles anything.

## The device

A tilted diamond seal, stamped over the corner of a document. The diamond is
already the app's mark (`◈`), so the stamp is continuity rather than a rebrand: the
same shape appears as the PAID seal on a settled invoice. Slight tilt (-8° to -12°)
so it reads as pressed by a hand, not drawn by a grid.

## Surfaces

- Paper `#F4F0E6` — marketing only. It is the one thing a crypto account in the
  timeline will not look like; the app itself stays on navy `#0B1220`.
- Ink `#12151A`, teal `#0E8F84` (the product's action colour), muted `#6E6A60`.
- Type: one geometric sans, heavy for the wordmark and headlines, regular for
  body. Tight tracking on the wordmark only.

## Assets

| File | Use |
| --- | --- |
| `avatar-400.png` | X avatar (survives the circular crop) |
| `x-banner-1500x500.png` | X header |
| `og-1200x630.png` | link previews (also the size X wants) |
| `make.py` | regenerates all three, no other deps than Pillow |

Handles to try, in order: `@tenderpay`, `@usetender`, `@tenderhq`.
Domain: `tender.app` is short and reads as a verb; `tenderpay.com` is the fallback.

## If you approve it

The rename touches six places, all copy:

1. `web/lib.js` — `PRODUCT` constant (drives every page title).
2. `web/views.js` — topbar brand text and the login hero.
3. `web/index.html` — `<title>`, `og:site_name`, `og:title`, `twitter:title`.
4. `web/og.png` — replaced by `brand/og-1200x630.png`.
5. `web/icon.svg` + `icon-32.png` / `apple-touch-icon.png` / `icon-512.png` —
   regenerated in the paper/ink palette (keeping the avatar's silhouette).
6. `README.md` heading and the grant doc, if the grant is submitted under the name.

## Names considered and dropped

- **Due** — cleanest semantic, but `due.com` is a payments company.
- **Duly** — "duly paid" is the right receipt language, but Duly Health owns the
  search results.
- **Rialto** — merchants settled at the Rialto; Rialto Markets and Rialto AI are
  taken in the adjacent space.
- **Quittance** — accurate and unused, but it needs a footnote to pronounce.

Tender carries the same idea with a common word, which is what makes it usable on
a timeline where nothing gets explained twice.
