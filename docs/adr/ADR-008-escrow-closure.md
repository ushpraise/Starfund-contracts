# ADR-008: Escrow Closure Finalization

**Status:** Accepted  
**Date:** 2026-12-20  
**Refs:** [`escrow/src/lib.rs`](../../escrow/src/lib.rs) — `close_escrow`, `get_closure_metadata`, `CloseError`, `CloseMetadata`, `CloseFinalizedEvt`, `DisputeClosedEvt`, `CLOSED_KEY`, `CLOSE_METADATA_KEY`

---

## Context

Terminal lifecycle states (`settled`, `withdrawn`, `cancelled`) indicate that primary issuance and payout/refund paths have completed, but they do not by themselves guarantee that the contract holds zero funding-token balance or that no dispute remains open. Integrators and indexers need an explicit, one-shot terminal finalization step that records closure metadata and emits an authoritative on-chain event once all obligations are cleared.

## Decision

Introduce `close_escrow()` as a separate, one-shot admin finalization entrypoint rather than adding another numeric `InvoiceEscrow.status` variant:

1. **One-shot instance flag & metadata:** Closure sets `CLOSED_KEY` (`"EscrowClosed"`) and stores `CloseMetadata { admin, timestamp, sequence }` under `CLOSE_METADATA_KEY` (`"CloseMetadata"`), readable via `get_closure_metadata()`.
2. **Strict preconditions:** `close_escrow()` requires no operational pause blocking the `Settlement` entrypoint family and no active compliance hold (the same guards as `settle()`), plus admin authorization, initialized escrow and funding-token state, no prior closure, a zero funding-token balance on the contract address, no active dispute (`is_dispute_active() == false`), and a matching `expected_nonce` consumed atomically with the closure writes for replay protection.
3. **Reserved `CloseError` 500-series:** Because Soroban exposes all contract errors through a single `u32` code space, `CloseError` uses codes `500–504` (`NotAuthorized`, `NotInitialized`, `AlreadyClosed`, `ActiveBalance`, `ActiveDispute`) so closure failures never collide with `EscrowError` codes.
4. **Dedicated audit events:** `close_escrow()` emits `CloseFinalizedEvt` (`name = close`, carrying `CloseMetadata`). Resolving an active dispute prior to closure via `close_dispute()` or `set_dispute_active(false)` emits `DisputeClosedEvt` (`name = disp_cl`, carrying `DisputeRecord`).

## Consequences

- Existing `InvoiceEscrow.status` values (`0–4`) and their state-machine invariants remain unchanged and backwards-compatible for existing indexers.
- Indexers can distinguish between operational completion (`settled`/`withdrawn`/`cancelled`) and zero-balance, dispute-free finalization (`CloseFinalizedEvt`).
- `close_escrow()` is irreversible; once closed, subsequent calls fail deterministically with `CloseError::AlreadyClosed` (`502`).
- Closure is gated by the operational pause (`EscrowError::PausedBlocksSettlement`, `211`), the compliance legal hold (`EscrowError::LegalHoldBlocksSettlement`, `120`), and the admin nonce (`EscrowError::AdminNonceMismatch`, `257`) — the pause/hold gates run before authorization and never consume a nonce on rejection, and the nonce gate runs after every other precondition so only a successful close advances the counter.

## Rejected alternatives

- **Adding `status = 5` to `InvoiceEscrow.status`:** Would require updating every status-guard match arm and could break off-chain consumers expecting `0–4`.
- **Reusing `EscrowError` codes:** Risks code collisions or renumbering existing error constants in the shared Soroban `u32` error space.
