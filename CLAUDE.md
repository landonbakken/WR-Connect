# WR-Connect

A personal remote desktop in Rust. It is not a used product yet, so speed of development matters more than polish. Open work is in TODO.md, the plan in docs/PLAN.md.

## How to work here

These are the owner's decisions of 2026-12-27. Follow them in every session, and tell agents about them.

- **Tests: only the basics.** For each feature, test that it works once from end to end, plus malformed input and what protects the host key or passwords. No tests of rare cases, random long runs, exact wording or things another test already covers. A bug that slips through is fixed in the next update.
- **The exception is the way updates reach the host:** the keeper, `crates/update`, the installer and the release command. A mistake there cannot be fixed by another update, so test those well.
- **When a test fails by chance,** fix its cause or delete it. Do not add retries.
- **GitHub:** the install test runs by itself only for the installer and the updater. Do not add workflows. Start it by hand (all sets) after large changes there.
- **Releases:** few and larger. Before one, run `cargo test --workspace`, because `publish` leaves the client out.
- **Agents:** one for each feature. Parallel agents and extra reviews only for updates and security, or when the owner asks.
- **Tokens:** read only the parts of files that are needed. Keep docs, comments and replies short and simple. Do not write down what the code already shows.
- **Try it early:** stop for a try-out by the owner on the real computers rather than adding simulated tests.

The repo is public: no personal details, local paths or PC models in it.
