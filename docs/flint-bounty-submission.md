# Flint Bounty — "Why Flint Beats Building Your Own Prop AMM" (Submission Kit)

Based on the live listing:
- URL: https://superteam.fun/earn/listing/post-why-flint-beats-building-your-own-prop-amm
- Prize: **1,500 USDC total** — 1st 750 / 2nd 500 / 3rd 250
- Deadline: **Monday, Sept 7, 2026** · Global · Open
- Type: **Content bounty** (not software). Deliverable is a single **X post / thread / video**.
- Submission asked via the listing (Your TG), post must be **live at time of submission**, must **tag `@flint_trade_`** and link **https://flint.trade/**.

## Judging criteria (optimize for these in order of weight)
1. **Conversion** — would a maker actually click through to Flint?
2. **Accuracy** — are Flint's product details correct and well-represented?
3. **Creativity** — original angle/hook/format.
4. **Clarity** — is the message understandable?

## Required scope (all three MUST appear)
1. Difficulties of building a prop AMM from scratch on Solana + how Flint solves them
2. Advantages of a **multi-maker** prop AMM
3. User-friendly features that make makers' lives easier

---

## How ZeroClaw Solana Plugins integrates into the submission

The submission lives on X, so there is **no code integration**. Our project's role is
**voice, credibility, and framing**:

- We pitch ourselves as *"we build Solana infrastructure from scratch"* — authentic
  because this repo literally hand-rolls Solana RPC, mint decoding, and tx assembly
  (`core/src/rpc.rs`, `mint.rs`, `tx.rs`) without `solana-sdk`, which is genuinely painful.
- That lived experience makes the "building a prop AMM from scratch is expensive" argument
  land as fact, not marketing → boosts **Accuracy** and **Creativity**.
- Our custody/risk discipline (risk-gated, fail-closed, propose-don't-sign) maps cleanly onto
  Flint's "verifiable on-chain + maker risk controls" → a sharp, credible comparison.

**Do NOT** push this repo as a product inside the post — it would hurt **Conversion**.
It is a *frame/interlocutor*, never the call-to-action.

---

## Recommended angle

> "I ship Solana tooling from zero. That's exactly why I'd use Flint instead of building a
> prop AMM myself." — a first-person builder thread that proves the cost, then funnels to Flint.

One post/thread covers all three scope items and all four judging criteria.
Below is a ready-to-post thread. Verify every number against Flint's live docs before posting.

---

## 📋 Ready-to-post thread (draft)

> **Post them all in order. Tag `@flint_trade_` in every frame. Link `https://flint.trade/` in frame 3 + 5.**

**1/6**
We build Solana infra from zero. RPC, mint decoding, tx assembly — hand-rolled, because
watching it not land is a rite of passage. ☠️
So when I tell you a prop AMM is one of the most expensive things you can build from scratch
on Solana, I'm not guessing. I've paid that tuition.
Why Flint is the better bet:

**2/6 — why "from scratch" is a trap for makers**
A real prop AMM eats your team before it makes you money:
• keeping quotes fresh (gas + priority fees per refresh)
• transaction landing & retries
• matching-engine correctness & state
• risk vs latency tradeoffs on every quote
Engineers stop writing alpha and start babysitting infrastructure. By the time it lands,
the chain moved.

**3/6 — Flint runs the boring, deadly parts**
"Plug-and-quote spot infra for Solana." You plug in your quoting logic → Flint handles
the rest:
→ gas & priority fees abstracted
→ quote refreshes are cheap (update a fair price + offsets, not full order state)
→ hosted transaction landing + fill reporting
You go back to writing quoting logic, not infra. → https://flint.trade/

**4/6 — the multi-maker edge**
Flint is a **multi-maker** prop AMM with **pro-rata fills**. Makers quote side-by-side and
split flow by ratio.
Sharper price still earns priority — but one latency hiccup no longer shuts you out.
More makers → deeper books → more flow → everyone on the book wins. Single-maker books
can't offer that.

**5/6 — features that make a maker's life easy**
• Per-market controls + isolated **USDC-quoted mini-books**, so a bad pair doesn't sink you
• Synthetic cross on demand: JTO/SOL = JTO/USDC ÷ SOL/USDC
• Pre-integrated meta-aggregators — Jupiter + DFlow + Titan live, OKX DEX on the way
• Matching runs **on-chain**, so fills & allocation are verifiable, not hidden
• A maker console to watch inventory drift, spread distribution, quote behavior
Start here → https://flint.trade/

**6/6**
Solana is where the flow is — #1 DEX chain by volume, and its aggregators route more flow
than any venue on-chain.
You can spend a year and a team building the plumbing. Or plug into Flint and ship alpha today.
The infra is a solved problem. Your edge should be your quoting, not your garbage collection.
Check the dashboard → https://flint.trade/ · @flint_trade_

---

## ✅ Submission checklist
- [ ] Posted and **live** on X
- [ ] **Tag `@flint_trade_`** in the post (every frame is safest)
- [ ] Link to **https://flint.trade/** included
- [ ] English
- [ ] All 3 scope points present (cost of building / multi-maker edge / ease-of-life features)
- [ ] All figures re-verified against flint.trade, app.flint.trade docs, and their X
- [ ] Submit via listing; provide TG when asked
- [ ] Keep a screenshot + URL of the live post for the submission record

## Sources
- Flint site: https://flint.trade/ ("Plug-and-quote spot infra for Solana"; gas/fees abstracted;
  multi-maker pro-rata fills; synthetic cross; Jupiter/DFlow/Titan live, OKX DEX in progress;
  $47.25B DEX vol-30d, $1.36T aggregator vol all-time, $3.74B RWA — DefiLlama · rwa.xyz)
- Flint app: https://app.flint.trade
- Flint on X: https://x.com/flint_trade_
- Cofounders: @Josh_E_Wa (Joshua Watts) & @thedavidgorski
