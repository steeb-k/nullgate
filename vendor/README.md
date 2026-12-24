# Vendored, patched dependencies

One crates.io crate is vendored here and patched in place, wired in through
`[patch.crates-io]` in the workspace `Cargo.toml`.

**Every patch site is marked with a literal `NULLGATE PATCH` comment:**

```bash
grep -rn "NULLGATE PATCH" vendor/
```

| Crate | Version | Hunks | Upstream status |
|-------|---------|-------|-----------------|
| `iroh-docs` | 0.101.0 | 1 | unfixed on `main` (2026-12-23) |

(`vendor/wintun/` is unrelated: it is fetched at package time and never committed.)

## iroh-docs 0.101.0: every outgoing sync reported as failed on iroh 1.7 (1 hunk)

**Why:** `connect_and_sync` and `handle_connection` (`src/net.rs`) end a sync by
calling `read_to_end(0)` on the receive stream, to wait for the peer to finish.
Since noq 1.7 (iroh 1.7), that call returns `ReadError::ClosedStream` for a
stream that has already been read to its end; before, it returned an empty read.
The dialing side's `run_alice` always reads to the end, so every outgoing sync
came back as `Failed to close connection: closed stream` after its data had been
exchanged and stored. The live engine logs that as `sync failed` and skips the
two things it does after a good sync: registering the peer as useful for the
document, and broadcasting a sync report to its neighbors.

Nullgate 0.9.0 logged this about four times a minute with two peers online.

**The patch:** a `drain_finished` helper used at both call sites. It treats
`ClosedStream` from that final read as success and passes every other error on.
SEED Sync carries the same hunk in its own vendored `iroh-docs`.

## Re-vendoring checklist

The tree is the crates.io tarball unpacked verbatim, then patched. There is no
git history to merge against, so a bump is a re-apply.

1. Read the patch site on upstream `main` first. **If it is fixed, delete
   `vendor/iroh-docs` and the `[patch.crates-io]` entry** instead of carrying a
   dead patch.
2. Download and unpack the new version:
   ```bash
   curl -sL https://static.crates.io/crates/iroh-docs/iroh-docs-<VER>.crate | tar xz
   ```
3. Replace the tree and re-apply the hunk.
4. Check the result is stock plus the hunk and nothing else:
   ```bash
   diff -rq iroh-docs-<VER> vendor/iroh-docs
   ```
5. Update the version in the table above. `[patch.crates-io]` is ignored without
   an error when the patched version no longer matches what the workspace asks
   for, so confirm `Cargo.lock` shows `iroh-docs` with no `source` line.
6. `cargo tree -d`: a single `iroh-base` must resolve.
