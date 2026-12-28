# Decisions, and what might change

> **Note for the `refactor` branch (`0.2.0-preview`):** Items marked below describe the `0.1.0` design and do not currently apply on this branch. See [REFACTOR.md](REFACTOR.md).

**Sharing models with other people comes next.** *(Not in `0.2.0-preview`; the `bobs-ledger`/`bobs-net` stubs were removed on this branch.)* Each member's computer has its own key, and a signed list of members says who may take part. Only models on your own hardware can be shared, never a subscription or a paid API. Another member's model will work like your own: it says what to do, and your computer does it, in the sandbox. Its owner can see everything it's sent, so projects will start as private.

**Tailscale first, NetBird if this becomes a business.** Tailscale's free plan is for non-commercial use. If any of this is used for paid work between people, move to [NetBird](https://netbird.io) (open source, and you can host all of it) or a paid Tailscale plan.

**Whole steps are shared out, not pieces of a model.** Splitting one model over several computers is possible, but it's slower than a machine that can hold the model, and much slower over the internet.

**The lead only writes a plan.** *(Does not hold on `0.2.0-preview`: the lead writes `task.txt` files and runs `bobs <agent> <job>` directly.)* bobs checks it and runs it. That's what lets any model lead a job.

**Few outside libraries.** Those there are come with the repo, so building works offline. *(Holds on `0.2.0-preview`: only `serde_json` and `libc`.)*

What's missing today is in the [Rust README](../rust/README.md#not-there-yet).
