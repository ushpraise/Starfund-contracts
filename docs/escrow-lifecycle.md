# Escrow Lifecycle — State Machine Reference

This document describes the `InvoiceEscrow.status` state machine, valid transitions,
forbidden regressions, and interaction rules between `withdraw` vs `settle` paths.

---

## Status values

| Value | Name | Meaning |
|-------|------|---------|
| `0` | `open` | Escrow is initialized; funding is active |
| `1` | `funded` | At least one investor reached or exceeded the funding target |
| `2` | `settled` | SME has finalized settlement after legal/financial review |
| `3` | `withdrawn` | SME has withdrawn liquidity (pull model, off-chain settlement) |
| `4` | `cancelled` | Admin cancelled the escrow before it was funded; investors may reclaim principal via `refund()` |

---

## State diagram

```text
  unfund(investor, amount) [investor]
  (partial or full; status stays 0)
         │
         ▼
                ┌─────────────┐
                │   (init)    │
                │  status = 0 │◄────┐
                │    open      │     │
                └──────┬──────┘─────┘
                       │
         ┌─────────────┼──────────────────────┐
         │             │                      │
         │ fund(amount >= funding_target)      │ cancel_funding() [admin]
         ▼             │                      ▼
  ┌─────────────┐      │               ┌─────────────┐
  │  funded     │      │               │  cancelled  │
  │ status = 1  │      │               │  status = 4 │
  └──────┬──────┘      │               └──────┬──────┘
         │             │                      │
  ┌──────┼──────┐      │ (more funding        │ refund(investor) [investor]
  │      │      │      │  if target not met)  │ → returns InvestorContribution
  ▼      ▼      │      │                      ▼
┌────┐ ┌────┐   │      │               (principal returned)
│ 2  │ │ 3  │   └──────┘
│set │ │wd  │
└────┘ └────┘
(terminal)  (terminal)
```

## Token Custody during Funding

To ensure custody is real and on-chain token balances reconcile with `funded_amount`, the contract performs atomic token transfers during funding:

1. **Atomic Transfer:** Every successful call to `fund()`, `fund_with_commitment()`, or `fund_batch()` atomically pulls the specified token amount from the investor's balance to the escrow contract (`env.current_contract_address()`).
2. **Balance-Delta Verification:** The transfer utilizes `external_calls::transfer_funding_token_inbound_with_balance_checks` to read pre/post balances of the investor and the escrow contract. It asserts that:
   - The investor's balance decreased by exactly `amount`.
   - The contract's balance increased by exactly `amount`.
   - Any mismatch or insufficient balance reverts the entire transaction, ensuring no double-credit or state mutation on failure.
3. **Reconciliation Invariant:** The contract's token balance always matches or exceeds `funded_amount` (reclaimed using `refund()` or settled/withdrawn). This ensures that the terminal dust sweep math `balance - sweep_amt >= funded_amount - distributed_principal` remains sound and protected.

---

## Batch funding (`fund_batch`)

`fund_batch(entries: Vec<(Address, i128)>)` processes multiple investor contributions in a single call,
reducing transaction overhead for primary issuance workflows.

**Semantics:**
- Each entry `(investor_address, amount)` is processed sequentially
- Per-investor `require_auth()` is called for each entry
- All existing [`fund()`](funding-invariants.md) invariants (allowlist, caps, min contribution, overflow guards)
  are enforced per entry
- One `EscrowFunded` event is emitted per entry
- If any entry fails its invariants, the call returns an error **without corrupting prior entries**
  (Soroban's transaction atomicity ensures consistent state)

**Capacity:**
- Batch size must be `> 0` and `<= MAX_FUND_BATCH` (50 entries)
- Empty batch panics with `EscrowError::FundingBatchEmpty`
- Oversized batch panics with `EscrowError::FundingBatchTooLarge`
- Every investor address must be unique within the batch; a repeated address panics with
  `EscrowError::FundingBatchDuplicateInvestor` (code 84). The entire batch is rejected
  atomically before any state mutation.

**Funded-target snapshot:**
- If any entry causes the escrow to transition to **funded** (status `0 → 1`),
  `FundingCloseSnapshot` is recorded exactly once at the crossing entry
- Remaining entries continue to be processed even after the transition
- The snapshot's `total_principal` reflects `funded_amount` at the exact entry that crossed
  the threshold, not the final batch total

**Example:**
```rust
let entries = vec![
    (investor_a, 30_000i128),
    (investor_b, 55_000i128), // crosses funding_target = 80_000 → snapshot written here
    (investor_c, 10_000i128), // processed post-transition; contribution recorded
];
let result = fund_batch(entries); // All three processed; status = 1
```

**Test coverage** (see `escrow/src/tests/funding.rs`):

| Scenario | Test |
|----------|------|
| N-entry batch == N sequential `fund` calls (funded_amount, contributions, UniqueFunderCount) | `test_fund_batch_equivalence_funded_amount_contributions_and_unique_count` |
| Equivalence holds when batch crosses target | `test_fund_batch_equivalence_when_batch_crosses_target` |
| Snapshot written once, immutable, crossing-entry total captured | `test_fund_batch_mid_batch_transition_snapshot_written_exactly_once` |
| First entry crosses target; snapshot immutable | `test_fund_batch_first_entry_crosses_target_snapshot_immutable` |
| Snapshot captures correct ledger timestamp/sequence | `test_fund_batch_snapshot_captures_ledger_time` |
| Entries after funded transition are processed | `test_fund_batch_entries_after_transition_are_processed` |
| `FundingBatchEmpty` typed error | `test_fund_batch_empty_yields_typed_error` |
| `FundingBatchTooLarge` typed error | `test_fund_batch_too_large_yields_typed_error` |
| Exactly MAX_FUND_BATCH (50) entries succeeds | `test_fund_batch_exactly_max_batch_size_succeeds_and_counts_all_investors` |
| Zero-amount entry → `FundingAmountNotPositive` | `test_fund_batch_zero_amount_entry_yields_typed_error` |
| Below min-contribution floor → `FundingBelowMinContribution` | `test_fund_batch_below_min_contribution_floor_yields_typed_error` |
| Per-investor cap enforced per entry | `test_fund_batch_per_investor_cap_enforced_per_entry_typed_error` |
| Same investor twice accumulates; cap still enforced | `test_fund_batch_same_investor_accumulates_and_cap_enforced` |
| Max unique investors cap enforced inside batch | `test_fund_batch_unique_investor_cap_enforced_inside_batch` |
| Legal hold blocks batch | `test_fund_batch_blocked_by_legal_hold` |
| Allowlist gate blocks non-allowlisted entry | `test_fund_batch_blocked_by_allowlist_gate` |
| All allowlisted entries succeed | `test_fund_batch_succeeds_when_all_entries_allowlisted` |
| Batch rejected when escrow already funded | `test_fund_batch_rejected_after_escrow_already_funded` |
| Unique count increments once per address | `test_fund_batch_unique_count_incremented_once_per_investor` |
| Sequential batches don't double-count existing investors | `test_fund_batch_sequential_batches_unique_count_does_not_double_count` |
| Over-funding single entry | `test_fund_batch_overfunding_single_entry` |
| Over-funding across two entries; snapshot correct | `test_fund_batch_overfunding_across_two_entries_snapshot_correct` |
| Per-investor `require_auth` recorded for each entry | `test_fund_batch_investor_auth_recorded_for_each_entry` |
| Event count == entry count | `test_fund_batch_event_count_matches_entry_count` |
| Adjacent duplicate → `FundingBatchDuplicateInvestor` (code 84) | `test_fund_batch_rejects_adjacent_duplicate` |
| Non-adjacent duplicate → `FundingBatchDuplicateInvestor` (code 84) | `test_fund_batch_rejects_non_adjacent_duplicate` |
| Single-element batch (no duplicates possible) succeeds | `test_fund_batch_single_element_succeeds` |
| All-unique batch succeeds | `test_fund_batch_all_unique_succeeds` |
| MAX_FUND_BATCH (50) unique entries succeed | `test_fund_batch_max_unique_batch_succeeds` |
| Duplicate batch leaves no partial state | `test_fund_batch_duplicate_leaves_no_partial_state` |

---

## Valid transitions

| From | To | Trigger | Auth required |
|------|----|---------|--------------|
| `0` (open) | `1` (funded) | `fund()`, `fund_with_commitment()`, or `fund_batch()` when `funded_amount >= funding_target` | Investor auth (per-investor for batch) |
| `0` (open) | `4` (cancelled) | `cancel_funding()` | Admin auth; legal hold must be inactive |
| `0` (open) | `0` (open) | `unfund(investor, amount)` | Investor auth; legal hold must be inactive | Partial unfund: `funded_amount` decreases, status stays 0. Full unfund (contribution → 0): `UniqueFunderCount` decrements, status stays 0 |
| `1` (funded) | `2` (settled) | `settle()` | SME auth; legal hold must be inactive; if `maturity > 0`, ledger timestamp must be >= maturity |
| `1` (funded) | `3` (withdrawn) | `withdraw()` | SME auth; legal hold must be inactive |

---

## Forbidden transitions (must panic)

| From | To | Reason |
|------|----|--------|
| `0` (open) | `1` (funded) | Must reach funding target first |
| `0` (open) | `2` (settled) | Escrow must be funded first |
| `0` (open) | `3` (withdrawn) | Escrow must be funded first |
| `1` (funded) | `0` (open) | Status never regresses |
| `1` (funded) | `4` (cancelled) | `cancel_funding` only allowed in Open state |
| `2` (settled) | any | Status never regresses from terminal |
| `3` (withdrawn) | any | Status never regresses from terminal |
| `4` (cancelled) | any | Status never regresses from terminal |

---

## Mutual exclusivity: `withdraw` vs `settle`

`withdraw` and `settle` are **mutually exclusive** terminal paths. Both require:
- `status == 1` (funded)
- No active legal hold
- SME authentication

Once one path is taken, the other is unreachable:
- After `withdraw()` → status is `3`; `settle()` panics
- After `settle()` → status is `2`; `withdraw()` panics

---

## Investor refund path (status 4 — cancelled)

When an escrow is cancelled before reaching its funding target, investors may recover
their principal:

1. Admin calls `cancel_funding()` — transitions `status 0 → 4`. Blocked by legal hold.
   **Only status 0 (open) is cancellable**; funded (1), settled (2), withdrawn (3), and
   already-cancelled (4) escrows reject with `CancelFundingNotOpen` (code 141). See
   [`escrow/src/tests/integration_status_guards.rs`](../escrow/src/tests/integration_status_guards.rs) for the status-guard transition tests.
2. Each investor calls `refund(investor)` — transfers exactly `DataKey::InvestorContribution`
   back to the investor via `external_calls::transfer_funding_token_with_balance_checks`.
3. `InvestorContribution` is zeroed after transfer (checks-effects-interactions pattern).
4. `DataKey::DistributedPrincipal` is incremented by the refunded amount. This feeds the `sweep_terminal_dust` liability floor.
5. `DataKey::InvestorRefunded` is set to `true` — `is_investor_refunded()` returns `true`.
6. A second `refund()` call panics with `"no contribution to refund"` (contribution is 0).

### Invariants

- Total refunded ≤ `funded_amount` (each investor can only reclaim their own contribution).
- No double-refund: contribution is zeroed before the token transfer.
- Balance-delta checks enforced by `external_calls` wrapper (SEP-41 conservation).
- `refund()` is blocked in all states except `4` (cancelled).

### Events emitted

| Event | When |
|-------|------|
| `FundingCancelled` | `cancel_funding()` succeeds |
| `InvestorRefundedEvt` | `refund()` succeeds |

---

## Investor unfund path (status 0 — open)

While an escrow is open, investors may reduce or fully exit their principal position
without requiring admin cancellation:

1. Investor calls `unfund(investor, amount)` — decrements `DataKey::InvestorContribution`
   and `InvoiceEscrow::funded_amount` by `amount`.
2. If contribution reaches zero: `DataKey::InvestorContribution` entry is zeroed,
   `DataKey::UniqueFunderCount` is decremented (floor: 0).
3. Status remains 0 (open) in all cases — `unfund` never transitions status.
4. Tokens are returned to the investor via `external_calls::transfer_funding_token_with_balance_checks`
   (SEP-41 balance-delta invariants enforced).
5. `EscrowUnfunded` is emitted with the investor, amount, remaining contribution,
   new `funded_amount`, and ledger timestamp.

### Invariants

- Investor can only unfund their own contribution; no third-party unfunding.
- `unfund` is blocked while a legal hold is active (`UnfundLegalHoldActive`, code 222).
- `unfund` is blocked in any state other than open (0) (`UnfundEscrowNotOpen`, code 220).
- `amount` must be ≤ `DataKey::InvestorContribution[investor]` (`OverWithdrawal`, code 221).
- `funded_amount` never goes negative (checked arithmetic).
- `UniqueFunderCount` never goes negative (saturating_sub).

### Events emitted

| Event | When |
|-------|------|
| `EscrowUnfunded` | `unfund()` succeeds |

---

## SME auth vs admin role

| Function | Role |
|----------|------|
| `settle()` | SME |
| `withdraw()` | SME |
| `cancel_funding()` | Admin only |
| `set_legal_hold()` | Admin only |
| `update_maturity()` | Admin only |
| `update_funding_deadline()` | Admin only |
| `propose_admin()` | Admin only |
| `accept_admin()` | Pending admin only |

The SME role represents the off-chain settlement policy authority. The admin role
handles on-chain configuration and compliance controls.

---

## Legal hold interaction

Legal hold blocks all risk-bearing operations regardless of status:

| Function | Blocked by legal hold |
|----------|----------------------|
| `cancel_funding()` | Yes |
| `claim_investor_payout()` | Yes |
| `fund()` | Yes |
| `settle()` | Yes |
| `sweep_terminal_dust()` | Yes |
| `unfund()` | Yes |
| `withdraw()` | Yes |

Once legal hold is cleared, normal state transitions resume.

---

## Maturity gate

When `maturity > 0`:
- `settle()` requires `env.ledger().timestamp() >= escrow.maturity`
- When `maturity == 0`: `settle()` succeeds immediately (no time gate)

`withdraw()` does **not** check maturity; it is a pull model for SME liquidity.

## Funding deadline update

`extend_funding_deadline(new_deadline: u64)` allows the admin to **push the funding deadline forward**
while the escrow is **open** (status == 0). Shortening or clearing the deadline is not supported by
this entrypoint.

| Status | `extend_funding_deadline` result |
|--------|----------------------------------|
| 0 — Open | ✅ Allowed when `new_deadline > current` and `< maturity` (when maturity configured) |
| 1 — Funded | ❌ `FundingDeadlineUpdateNotOpen` |
| 2 — Settled | ❌ `FundingDeadlineUpdateNotOpen` |
| 3 — Withdrawn | ❌ `FundingDeadlineUpdateNotOpen` |
| 4 — Cancelled | ❌ `FundingDeadlineUpdateNotOpen` |

**Validation rules:**
- A funding deadline must already be configured (`FundingDeadlineNotSet` otherwise).
- `new_deadline` must be strictly greater than the stored deadline (`FundingDeadlineNotExtended`).
- When `maturity > 0`, `new_deadline` must be strictly less than maturity (`FundingDeadlineBeyondMaturity`).

**Events:** `FundingDeadlineExtended` carries `invoice_id`, `old_deadline`, and `new_deadline`.


---

## Terminal states and dust sweep

`sweep_terminal_dust()` is permitted in all three terminal states:

| Status | Terminal | Dust sweep allowed |
|--------|----------|--------------------|
| `2` (settled) | Yes | Yes |
| `3` (withdrawn) | Yes | Yes |
| `4` (cancelled) | Yes | Yes |

This allows the treasury to recover any rounding residue left after all investors
have been refunded.

---

## Escrow closure (`close_escrow`)

After all balance and dispute obligations have settled, the admin can permanently
finalize the escrow by calling `close_escrow()`. Unlike `InvoiceEscrow.status`
transitions (`2`, `3`, `4`), closure is tracked as a one-shot instance storage flag
(`EscrowClosed`) paired with `CloseMetadata` (readable via `get_closure_metadata()`).

### Preconditions

1. **Not paused:** No operational pause may block the `Settlement` entrypoint family
   (`EscrowError::PausedBlocksSettlement`, code `211`). This is the same pause gate `settle()`
   uses, so incident response freezes closure together with settlement.
2. **No legal hold:** No compliance hold may be active
   (`EscrowError::LegalHoldBlocksSettlement`, code `120`). Closure is irreversible finalization,
   so it is blocked by the hold exactly like `settle()`, `withdraw()`, and investor claims.
3. **Admin authorization:** Only the configured `InvoiceEscrow.admin` may call `close_escrow()`.
4. **Fresh admin nonce:** `expected_nonce` must equal the current `DataKey::AdminNonce`
   (`EscrowError::AdminNonceMismatch`, code `257`, on stale, duplicate, or future values). The
   nonce is consumed atomically with the closure writes, so a prepared close signature cannot
   be replayed after any other admin action advanced the counter, and a rejected close never
   burns a nonce.
5. **Initialized:** Both `DataKey::Escrow` and `DataKey::FundingToken` must exist.
6. **Not already closed:** `EscrowClosed` must not already be set (one-shot).
7. **Zero token balance:** The contract's funding-token balance must be `0`.
8. **No active dispute:** `is_dispute_active()` must be `false`. Active disputes must first be
   resolved via `close_dispute()` (or `set_dispute_active(false)`), which emits `DisputeClosedEvt`.

### Effects

- Sets the one-shot `EscrowClosed` flag in instance storage.
- Stores `CloseMetadata { admin, timestamp, sequence }` under `CloseMetadata` (queried via `get_closure_metadata()`).
- Emits [`CloseFinalizedEvt`](EVENT_SCHEMA.md#closefinalizedevt) with topic `name = close` and `metadata`.

### `CloseError` (500-series)

`CloseError` uses the reserved `500–504` range in Soroban's shared `u32` contract error space:

| Code | Variant | Meaning |
|------|---------|---------|
| `500` | `NotAuthorized` | Caller is not the configured admin |
| `501` | `NotInitialized` | Escrow or funding token is not initialized |
| `502` | `AlreadyClosed` | Escrow has already been closed |
| `503` | `ActiveBalance` | Escrow still holds a non-zero funding-token balance |
| `504` | `ActiveDispute` | Escrow has an active dispute |

### Events

| Event | `name` topic | Trigger |
|-------|--------------|---------|
| [`CloseFinalizedEvt`](EVENT_SCHEMA.md#closefinalizedevt) | `close` | `close_escrow()` succeeds |
| [`DisputeClosedEvt`](EVENT_SCHEMA.md#disputeclosedevt) | `disp_cl` | `close_dispute()` or `set_dispute_active(false)` resolves an active dispute |

See [ADR-008: Escrow Closure Finalization](adr/ADR-008-escrow-closure.md) for the design rationale.

---

## Security notes

- **Out of scope:** Non-standard token economics (rebasing, fee-on-transfer).
  See `escrow/src/external_calls.rs` and `docs/ESCROW_TOKEN_INTEGRATION_CHECKLIST.md`.
- **funded_amount** is a non-decreasing i128. Overflow is checked via `checked_add`.
- **Snapshot immutability:** `FundingCloseSnapshot` is written once at the
  `0 → 1` transition and must remain readable after `settle()` or `withdraw()`.
- **Refund double-spend prevention:** `InvestorContribution` is zeroed before the
  token transfer; a second `refund()` call finds contribution `0` and panics.

---

## Additional Lifecycle, Governance & Batch Entrypoints

### `close_escrow`

**Signature:** `pub fn close_escrow(env: Env, expected_nonce: u32)`

Finalizes the escrow after all balance and dispute obligations have settled. Blocked while an
operational pause blocks the `Settlement` family or a compliance hold is active, and protected
against replayed admin signatures by the admin nonce.

Finalizes the escrow after all balance and dispute obligations have settled.

### `set_dispute_active`

**Signature:** `pub fn set_dispute_active(env: Env, active: bool)`

Opens or resolves a dispute through the canonical dispute lifecycle.

### `activate_fee_schedule`

**Signature:** `pub fn activate_fee_schedule(env: Env) -> bool`

Promotes a pending schedule to active when its activation ledger is reached.

### `rebind_registry_ref`

**Signature:** `pub fn rebind_registry_ref(env: Env, registry: Option<Address>, expected_nonce: u32)`

Admin-only: rebind the off-chain registry hint stored under [`DataKey::RegistryRef`].

### `clear_registry_ref`

**Signature:** `pub fn clear_registry_ref(env: Env, expected_nonce: u32)`

Admin-only: clear the off-chain registry hint.

### `rotate_beneficiary`

**Signature:** `pub fn rotate_beneficiary( env: Env, new_sme_address: Address, expected_nonce: u32, ) -> InvoiceEscrow`

Returns `true` when `settle` would succeed without a legal-hold or maturity error:

### `rotate_payer`

**Signature:** `pub fn rotate_payer(env: Env, new_payer: Address, expected_nonce: u32) -> InvoiceEscrow`

Rotate the payer address that must authorize funding.

### `open_dispute`

**Signature:** `pub fn open_dispute(env: Env, caller: Address, expected_nonce: u32)`

Admin-only dispute freeze: record an active dispute while evidence is pending.

### `close_dispute`

**Signature:** `pub fn close_dispute(env: Env, caller: Address, resolved: bool, expected_nonce: u32)`

Admin-only dispute resolution: close the dispute while preserving the original record.

### `bind_primary_attestation_hash`

**Signature:** `pub fn bind_primary_attestation_hash(env: Env, digest: BytesN<32>)`

Bind a **primary** 32-byte digest (e.g. SHA-256 of an IPFS CID or document bundle). **Single-set:**

### `append_attestation_digest`

**Signature:** `pub fn append_attestation_digest(env: Env, digest: BytesN<32>)`

Append a digest to a bounded on-chain log (see [`MAX_ATTESTATION_APPEND_ENTRIES`]) for **versioned**

### `clear_sme_collateral_commitment`

**Signature:** `pub fn clear_sme_collateral_commitment(env: Env)`

Retire the recorded SME collateral pledge.

### `revoke_attestation_digest`

**Signature:** `pub fn revoke_attestation_digest(env: Env, index: u32)`

Contract entrypoint.

### `revoke_attestation_digests`

**Signature:** `pub fn revoke_attestation_digests(env: Env, indices: Vec<u32>)`

Atomically revoke multiple attestation-digest indices in a single call.

### `unrevoke_attestation_digest`

**Signature:** `pub fn unrevoke_attestation_digest(env: Env, index: u32)`

Clears the revocation marker for a previously revoked append-log entry.

### `unrevoke_attestation_digests`

**Signature:** `pub fn unrevoke_attestation_digests(env: Env, indices: Vec<u32>)`

Atomically unrevoke multiple attestation-digest indices in a single call.

### `batch_record_collateral`

**Signature:** `pub fn batch_record_collateral( env: Env, items: Vec<(Symbol, i128)>, ) -> SmeCollateralCommitment`

Batch variant of [`StarfundEscrow::record_sme_collateral_commitment`].

### `set_paused`

**Signature:** `pub fn set_paused(env: Env, active: bool, scope: PauseScope, reason: PauseReason)`

Set or clear the lightweight **operational pause**, carrying a typed [`PauseScope`]

### `set_pause_max_duration`

**Signature:** `pub fn set_pause_max_duration(env: Env, new_duration_secs: u64) -> u64`

Set the maximum duration (seconds) [`DataKey::Paused`] may remain active before the

### `set_pause_rate_limit`

**Signature:** `pub fn set_pause_rate_limit(env: Env, max_toggles: u32, window_secs: u64) -> (u32, u64)`

Set the pause-toggle rate limit: at most `max_toggles` calls to

### `set_allowlist_active`

**Signature:** `pub fn set_allowlist_active(env: Env, active: bool, expected_nonce: u32)`

Enable or disable the investor allowlist gate.

### `set_investor_allowlisted`

**Signature:** `pub fn set_investor_allowlisted( env: Env, investor: Address, allowed: bool, expected_nonce: u32, )`

Set whether a specific investor address is allowlisted.

### `set_investors_allowlisted`

**Signature:** `pub fn set_investors_allowlisted( env: Env, investors: Vec<Address>, allowed: bool, expected_nonce: u32, )`

Batch add or remove investors from the allowlist.

### `set_allowlist_limit`

**Signature:** `pub fn set_allowlist_limit(env: Env, limit: u32)`

Contract entrypoint.

### `clear_legal_hold`

**Signature:** `pub fn clear_legal_hold(env: Env, expected_nonce: u32)`

Convenience alias for [`StarfundEscrow::set_legal_hold`] with `active = false`.

### `update_funding_target`

**Signature:** `pub fn update_funding_target(env: Env, new_target: i128, expected_nonce: u32) -> InvoiceEscrow`

Contract entrypoint.

### `raise_max_unique_investors`

**Signature:** `pub fn raise_max_unique_investors(env: Env, new_cap: u32, expected_nonce: u32) -> u32`

Raise the maximum unique investor cap while the escrow is still open.

### `raise_min_contribution_floor`

**Signature:** `pub fn raise_min_contribution_floor(env: Env, new_floor: i128) -> i128`

Raise the minimum contribution floor while the escrow is still open.

### `lower_min_contribution_floor`

**Signature:** `pub fn lower_min_contribution_floor(env: Env, new_floor: i128, expected_nonce: u32) -> i128`

Lower the minimum contribution floor while the escrow is still open.

### `raise_max_per_investor`

**Signature:** `pub fn raise_max_per_investor(env: Env, new_cap: i128) -> i128`

Raises the per-investor contribution cap.

### `lower_max_per_investor`

**Signature:** `pub fn lower_max_per_investor(env: Env, new_cap: i128) -> i128`

Lowers the configured per-investor contribution cap while the escrow is open.

### `migrate`

**Signature:** `pub fn migrate(env: Env, from_version: u32, expected_nonce: u32) -> u32`

Validate the stored schema version and apply a migration if one is implemented.

### `upgrade`

**Signature:** `pub fn upgrade(env: Env, new_wasm_hash: BytesN<32>, expected_nonce: u32)`

Replaces the deployed WASM bytecode for this contract instance while preserving all

### `partial_settle`

**Signature:** `pub fn partial_settle(env: Env, caller: Address) -> InvoiceEscrow`

Closes funding early for an under-funded invoice, transitioning the escrow to a settleable state.

### `settle_batch`

**Signature:** `pub fn settle_batch(env: Env, escrows: Vec<Address>) -> Vec<SettlementBatchOutcome>`

Batch settle entrypoint: settle multiple escrows in a single call.

### `update_yield_bps`

**Signature:** `pub fn update_yield_bps(env: Env, new_yield_bps: i64) -> InvoiceEscrow`

Admin-only setter for the base yield rate in basis points.

### `update_maturity_max_horizon`

**Signature:** `pub fn update_maturity_max_horizon(env: Env, new_horizon: u64) -> u64`

Contract entrypoint.

### `raise_maturity_max_horizon`

**Signature:** `pub fn raise_maturity_max_horizon(env: Env, new_horizon: u64, expected_nonce: u32) -> u64`

Monotonically **raise** the maturity-max-horizon ceiling ΓÇö a forward-only governance lever.

### `lower_maturity_max_horizon`

**Signature:** `pub fn lower_maturity_max_horizon(env: Env, new_horizon: u64) -> u64`

Lowers the maturity-max-horizon ceiling without invalidating the escrow's current maturity.

### `set_storage_limit`

**Signature:** `pub fn set_storage_limit(env: Env, limit: u32, expected_nonce: u32) -> u32`

Set the storage TTL extension horizon used by [`StarfundEscrow::bump_ttl`]

### `bump_ttl`

**Signature:** `pub fn bump_ttl(env: Env, allowlisted: Vec<Address>)`

Contract entrypoint.

### `batch_bump_ttl`

**Signature:** `pub fn batch_bump_ttl(env: Env, keys: Vec<DataKey>)`

Extend TTL for a bounded set of storage keys in one admin-authenticated call.

### `transfer_admin`

**Signature:** `pub fn transfer_admin(env: Env, new_admin: Address, expected_nonce: u32) -> InvoiceEscrow`

Deprecated shim for the former one-step admin transfer API.

### `recover_admin`

**Signature:** `pub fn recover_admin(env: Env, reason: String, expected_nonce: u32) -> Address`

Recover from an abandoned admin-transfer proposal after its timelock has elapsed.

### `propose_payer_recovery`

**Signature:** `pub fn propose_payer_recovery( env: Env, new_payer: Address, validity_window_secs: Option<u64>, ) -> Address`

Propose a new payer address via emergency recovery -- step 1 of a two-step payer handover.

### `accept_payer_recovery`

**Signature:** `pub fn accept_payer_recovery(env: Env) -> InvoiceEscrow`

Accept a pending payer recovery proposal -- step 2 of a two-step payer handover.

### `cancel_pending_payer`

**Signature:** `pub fn cancel_pending_payer(env: Env)`

Cancel a pending payer recovery proposal -- admin-only abort.

### `refund_batch`

**Signature:** `pub fn refund_batch(env: Env, investors: Vec<Address>)`

Batch refund entrypoint: refund multiple investors in a single call.

### `unfund_batch`

**Signature:** `pub fn unfund_batch(env: Env, entries: Vec<(Address, i128)>) -> InvoiceEscrow`

Batch unfund entrypoint: return principal for multiple investors in one atomic call.

### `register_callback`

**Signature:** `pub fn register_callback(env: Env, origin: Address, phase: u32) -> u64`

Register a pending cross-contract callback with an authorized origin contract and expected phase.

### `execute_callback`

**Signature:** `pub fn execute_callback(env: Env, nonce: u64, origin: Address, phase: u32) -> CallbackContext`

Execute and consume a registered cross-contract callback.

### `cancel_callback`

**Signature:** `pub fn cancel_callback(env: Env, origin: Address, phase: u32) -> u64`

Cancel a pending callback registration (admin-only retirement of obsolete callbacks).
