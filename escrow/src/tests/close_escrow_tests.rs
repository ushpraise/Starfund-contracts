use super::*;

fn initialized_client(env: &Env) -> (StarfundEscrowClient<'_>, Address, Address) {
    let (client, admin, sme) = setup(env);
    let sac = env.register_stellar_asset_contract_v2(Address::generate(env));
    let token = sac.address();
    let treasury = Address::generate(env);

    client.init(
        &admin,
        &String::from_str(env, "CLOSE-TEST"),
        &sme,
        &1_000i128,
        &100i64,
        &0u64,
        &token,
        &None,
        &treasury,
        &None,
        &None,
        &None,
        &None,
        &None,
        &None,
        &None,
        &None,
        &None,
        &None::<i64>,
        &None::<u32>,
    );

    (client, admin, token)
}

macro_rules! assert_close_error {
    ($result:expr, $expected:expr) => {
        match $result {
            Err(Err(InvokeError::Contract(code))) => {
                assert_eq!(code, $expected as u32);
            }
            other => panic!("expected close error {:?}, got {other:?}", $expected),
        }
    };
}

/// Asserts an `EscrowError` contract error code surfaced from a `try_*` result.
macro_rules! assert_escrow_error_code {
    ($result:expr, $expected:expr) => {
        match $result {
            Err(Err(InvokeError::Contract(code))) => {
                assert_eq!(code, $expected as u32);
            }
            other => panic!("expected escrow error {:?}, got {other:?}", $expected),
        }
    };
}

#[test]
fn close_escrow_stores_metadata_and_get_closure_metadata_returns_it() {
    let env = Env::default();
    let (client, admin, _) = initialized_client(&env);
    assert_eq!(client.get_closure_metadata(), None);

    let mut ledger = env.ledger().get();
    ledger.timestamp = 1_700_000_123;
    ledger.sequence_number = 1_234;
    env.ledger().set(ledger);

    client.close_escrow(&0u32);

    let expected = crate::CloseMetadata {
        admin,
        timestamp: 1_700_000_123,
        sequence: 1_234,
    };
    assert_eq!(client.get_closure_metadata(), Some(expected));
}

#[test]
fn close_escrow_rejects_an_uninitialized_escrow() {
    let env = Env::default();
    let client = deploy(&env);

    assert_close_error!(
        client.try_close_escrow(&0u32),
        crate::CloseError::NotInitialized
    );
}

#[test]
fn close_escrow_rejects_a_nonzero_token_balance() {
    let env = Env::default();
    let (client, _, token) = initialized_client(&env);
    let token_admin = StellarAssetClient::new(&env, &token);
    token_admin.mint(&client.address, &1i128);

    assert_close_error!(
        client.try_close_escrow(&0u32),
        crate::CloseError::ActiveBalance
    );
    assert_eq!(client.get_closure_metadata(), None);
}

#[test]
fn close_escrow_rejects_an_active_dispute() {
    let env = Env::default();
    let (client, admin, _) = initialized_client(&env);
    client.open_dispute(&admin);

    assert_close_error!(
        client.try_close_escrow(&0u32),
        crate::CloseError::ActiveDispute
    );
    assert_eq!(client.get_closure_metadata(), None);
}

#[test]
fn close_escrow_is_one_shot() {
    let env = Env::default();
    let (client, _, _) = initialized_client(&env);
    client.close_escrow(&0u32);
    let metadata = client.get_closure_metadata();
    assert!(metadata.is_some());

    assert_close_error!(
        client.try_close_escrow(&1u32),
        crate::CloseError::AlreadyClosed
    );
    assert_eq!(client.get_closure_metadata(), metadata);
}

#[test]
fn close_escrow_requires_admin_authorization() {
    let env = Env::default();
    let (client, _, _) = initialized_client(&env);
    env.mock_auths(&[]);

    assert!(client.try_close_escrow(&0u32).is_err());
    assert_eq!(client.get_closure_metadata(), None);
}

#[test]
fn close_escrow_rejects_a_stale_admin_nonce() {
    let env = Env::default();
    let (client, _, _) = initialized_client(&env);

    // Advance the admin nonce with an unrelated admin action so that a nonce
    // captured for an earlier (prepared) close authorization is now stale.
    client.set_legal_hold(&true, &0u32);
    client.set_legal_hold(&false, &1u32);
    assert_eq!(client.get_admin_nonce(), 2);

    // Stale (old) nonce: replay of a prepared close signature must fail.
    assert_escrow_error_code!(
        client.try_close_escrow(&0u32),
        EscrowError::AdminNonceMismatch
    );
    // A nonce already consumed by a prior admin action must also fail.
    assert_escrow_error_code!(
        client.try_close_escrow(&1u32),
        EscrowError::AdminNonceMismatch
    );
    // Future (out-of-sequence) nonce must fail too.
    assert_escrow_error_code!(
        client.try_close_escrow(&5u32),
        EscrowError::AdminNonceMismatch
    );

    // Nothing was finalized by any rejected attempt.
    assert_eq!(client.get_closure_metadata(), None);
    assert_eq!(client.get_admin_nonce(), 2);

    // The current nonce closes the escrow and advances the counter.
    client.close_escrow(&2u32);
    assert!(client.get_closure_metadata().is_some());
    assert_eq!(client.get_admin_nonce(), 3);

    // A replay of the successful close signature (same nonce) cannot close again:
    // it fails either on the nonce gate or the one-shot closure guard.
    assert!(client.try_close_escrow(&2u32).is_err());
}

#[test]
fn close_escrow_rejected_attempt_does_not_burn_the_admin_nonce() {
    let env = Env::default();
    let (client, _, token) = initialized_client(&env);
    let token_admin = StellarAssetClient::new(&env, &token);
    token_admin.mint(&client.address, &1i128);

    // A close blocked by an active balance must not consume the nonce...
    assert_close_error!(
        client.try_close_escrow(&0u32),
        crate::CloseError::ActiveBalance
    );
    assert_eq!(client.get_admin_nonce(), 0);

    // ...so the same nonce remains valid once the blocker is resolved.
    token_admin.burn(&client.address, &1i128);
    client.close_escrow(&0u32);
    assert!(client.get_closure_metadata().is_some());
    assert_eq!(client.get_admin_nonce(), 1);
}

#[test]
fn close_escrow_is_blocked_while_a_legal_hold_is_active() {
    let env = Env::default();
    let (client, _, _) = initialized_client(&env);

    client.set_legal_hold(&true, &0u32);
    assert!(client.get_legal_hold());

    // Irreversible finalization must be blocked by the compliance hold before
    // any closure state is written, exactly like `settle`.
    assert_escrow_error_code!(
        client.try_close_escrow(&1u32),
        EscrowError::LegalHoldBlocksSettlement
    );
    assert_eq!(client.get_closure_metadata(), None);

    // Clearing the hold (consuming another nonce) re-enables closure.
    client.set_legal_hold(&false, &2u32);
    client.close_escrow(&3u32);
    assert!(client.get_closure_metadata().is_some());
}

#[test]
fn close_escrow_is_blocked_while_an_operational_pause_is_active() {
    let env = Env::default();
    let (client, _, _) = initialized_client(&env);

    // A settlement-scoped pause blocks the settlement/close family, mirroring `settle`.
    client.set_paused(&true, &PauseScope::Settlement, &PauseReason::Incident, &0u32);
    assert!(client.is_paused());

    assert_escrow_error_code!(
        client.try_close_escrow(&1u32),
        EscrowError::PausedBlocksSettlement
    );
    assert_eq!(client.get_closure_metadata(), None);

    // A global pause blocks closure as well.
    client.set_paused(&false, &PauseScope::Settlement, &PauseReason::Incident, &1u32);
    client.set_paused(&true, &PauseScope::All, &PauseReason::Incident, &2u32);
    assert_escrow_error_code!(
        client.try_close_escrow(&3u32),
        EscrowError::PausedBlocksSettlement
    );
    assert_eq!(client.get_closure_metadata(), None);

    // Clearing the pause re-enables closure with the current nonce.
    client.set_paused(&false, &PauseScope::All, &PauseReason::Incident, &3u32);
    client.close_escrow(&4u32);
    assert!(client.get_closure_metadata().is_some());
}

#[test]
fn close_escrow_blocked_under_hold_or_pause_does_not_burn_the_admin_nonce() {
    let env = Env::default();
    let (client, _, _) = initialized_client(&env);

    client.set_legal_hold(&true, &0u32);
    assert_escrow_error_code!(
        client.try_close_escrow(&1u32),
        EscrowError::LegalHoldBlocksSettlement
    );

    client.set_paused(&true, &PauseScope::Settlement, &PauseReason::Incident, &1u32);
    assert_escrow_error_code!(
        client.try_close_escrow(&2u32),
        EscrowError::PausedBlocksSettlement
    );

    // Gates that reject before the nonce consumption leave the counter untouched.
    assert_eq!(client.get_admin_nonce(), 2);
    assert_eq!(client.get_closure_metadata(), None);
}
