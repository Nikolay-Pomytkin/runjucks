---
title: Contributing
description: How to contribute to Runjucks — package managers, Rust layout, and full guide on GitHub.
---

The canonical contributor guide lives in the repository as **[CONTRIBUTING.md](https://github.com/Nikolay-Pomytkin/runjucks/blob/main/CONTRIBUTING.md)** (npm vs Bun, Node versions, Rust tests).

On this site:

- **[Rust API (rustdoc)](./rust/)** — browsing `runjucks_core` documentation and workspace layout.
- **[Package managers](./package-managers/)** — lockfiles and CI expectations.

Deep parity notes and file-level references are kept in the repo ([`ai_docs/NUNJUCKS_PARITY.md`](https://github.com/Nikolay-Pomytkin/runjucks/blob/main/ai_docs/NUNJUCKS_PARITY.md)) rather than in these docs.

After cloning the repo, use **Node.js** and **npm** as described in CONTRIBUTING.md; the documentation app in `docs/` requires **Node ≥ 22.12** (see `docs/package.json` `engines`).
