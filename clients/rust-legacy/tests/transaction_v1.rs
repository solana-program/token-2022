use {
    solana_address::Address,
    solana_compute_budget_interface::ComputeBudgetInstruction,
    solana_hash::Hash,
    solana_keypair::Keypair,
    solana_message::{v1::Message as V1Message, VersionedMessage},
    solana_signer::Signer,
    solana_system_interface::instruction as system_instruction,
    spl_token_client::{
        client::{ProgramOfflineClient, ProgramRpcClientSendTransaction},
        token::{ComputeUnitLimit, Token, TokenError},
    },
    std::sync::Arc,
};

fn offline_token(payer: Arc<Keypair>) -> Token<ProgramRpcClientSendTransaction> {
    let client = Arc::new(ProgramOfflineClient::new(
        Hash::new_unique(),
        ProgramRpcClientSendTransaction,
    ));
    Token::new(
        client,
        &spl_token_2022_interface::id(),
        &Address::new_unique(),
        Some(0),
        payer,
    )
}

fn transfer(from: &Address, to: &Address) -> solana_instruction::Instruction {
    system_instruction::transfer(from, to, 1)
}

fn v1_message(transaction: &solana_transaction::versioned::VersionedTransaction) -> &V1Message {
    match &transaction.message {
        VersionedMessage::V1(message) => message,
        _ => panic!("expected a V1 message"),
    }
}

#[tokio::test]
async fn builds_configured_v1_message_with_payer_and_authority() {
    let payer = Arc::new(Keypair::new());
    let authority = Keypair::new();
    let recipient = Address::new_unique();
    let token = offline_token(payer.clone()).with_v1_transaction(250_000, 64 * 1024, Some(7_500));

    let transaction = token
        .build_transaction(&[transfer(&authority.pubkey(), &recipient)], &[&authority])
        .await
        .unwrap();

    let message = v1_message(&transaction);
    assert_eq!(message.config.compute_unit_limit, Some(250_000));
    assert_eq!(
        message.config.loaded_accounts_data_size_limit,
        Some(64 * 1024)
    );
    assert_eq!(message.config.priority_fee, Some(7_500));
    assert_eq!(message.account_keys[0], payer.pubkey());
    assert!(message.account_keys.contains(&authority.pubkey()));
    assert_eq!(message.instructions.len(), 1);
    assert_eq!(transaction.signatures.len(), 2);
    transaction.verify_and_hash_message().unwrap();
}

#[tokio::test]
async fn v1_counts_the_implicit_payer_as_a_memo_signer() {
    let payer = Arc::new(Keypair::new());
    let authority = Keypair::new();
    let instructions = [transfer(&authority.pubkey(), &Address::new_unique())];
    let token = offline_token(payer.clone());
    let signers = [&authority];

    token.with_memo("legacy", vec![payer.pubkey()]);
    assert!(matches!(
        token.build_transaction(&instructions, &signers).await,
        Err(TokenError::MissingMemoSigner)
    ));

    let token = token.with_v1_transaction(200_000, 32 * 1024, None);
    token.with_memo("missing", vec![payer.pubkey(), Address::new_unique()]);
    assert!(matches!(
        token.build_transaction(&instructions, &signers).await,
        Err(TokenError::MissingMemoSigner)
    ));

    token.with_memo("signed", vec![payer.pubkey(), authority.pubkey()]);
    let tx = token
        .build_transaction(&instructions, &signers)
        .await
        .unwrap();
    let message = v1_message(&tx);
    assert_eq!(message.instructions.len(), 2);
    assert_eq!(message.instructions[0].accounts, [0, 1]);
    tx.verify_and_hash_message().unwrap();
}

#[tokio::test]
async fn accepts_an_explicit_payer_signer() {
    let payer = Arc::new(Keypair::new());
    let authority = Keypair::new();
    let token = offline_token(payer.clone()).with_v1_transaction(200_000, 32 * 1024, None);

    let transaction = token
        .build_transaction(
            &[transfer(&authority.pubkey(), &Address::new_unique())],
            &[payer.as_ref(), &authority],
        )
        .await
        .unwrap();

    assert_eq!(v1_message(&transaction).config.priority_fee, None);
    assert_eq!(transaction.signatures.len(), 2);
    transaction.verify_and_hash_message().unwrap();
}

#[tokio::test]
async fn rejects_zero_limits_and_legacy_compute_settings() {
    let payer = Arc::new(Keypair::new());
    let recipient = Address::new_unique();
    let instruction = transfer(&payer.pubkey(), &recipient);

    for (compute, loaded) in [(0, 1), (1, 0)] {
        let token = offline_token(payer.clone()).with_v1_transaction(compute, loaded, None);
        assert!(token
            .build_transaction(std::slice::from_ref(&instruction), &[payer.as_ref()])
            .await
            .is_err());
    }

    let token = offline_token(payer.clone())
        .with_compute_unit_limit(ComputeUnitLimit::Static(200_000))
        .with_v1_transaction(200_000, 32 * 1024, None);
    assert!(token
        .build_transaction(std::slice::from_ref(&instruction), &[payer.as_ref()])
        .await
        .is_err());

    let token = offline_token(payer.clone())
        .with_compute_unit_price(1)
        .with_v1_transaction(200_000, 32 * 1024, None);
    assert!(token
        .build_transaction(&[instruction], &[payer.as_ref()])
        .await
        .is_err());
}

#[tokio::test]
async fn rejects_missing_instruction_signer_and_durable_nonce() {
    let payer = Arc::new(Keypair::new());
    let authority = Keypair::new();
    let recipient = Address::new_unique();
    let instruction = transfer(&authority.pubkey(), &recipient);

    let token = offline_token(payer.clone()).with_v1_transaction(200_000, 32 * 1024, None);
    assert!(token
        .build_transaction(std::slice::from_ref(&instruction), &[payer.as_ref()])
        .await
        .is_err());

    let nonce_authority = Arc::new(Keypair::new());
    let token = offline_token(payer).with_nonce(
        &Address::new_unique(),
        nonce_authority,
        &Hash::new_unique(),
    );
    let token = token.with_v1_transaction(200_000, 32 * 1024, None);
    assert!(token
        .build_transaction(&[instruction], &[&authority])
        .await
        .is_err());
}

#[tokio::test]
async fn v1_accepts_large_instructions_within_the_transaction_limit() {
    let payer = Arc::new(Keypair::new());
    let token = offline_token(payer.clone()).with_v1_transaction(200_000, 32 * 1024, None);
    let mut ix = transfer(&payer.pubkey(), &Address::new_unique());
    ix.data.resize(2_000, 0);
    let tx = token
        .build_transaction(std::slice::from_ref(&ix), &[payer.as_ref()])
        .await
        .unwrap();
    let remaining = solana_message::v1::MAX_TRANSACTION_SIZE
        .checked_sub(tx.message.serialize().len())
        .unwrap()
        .checked_sub(solana_message::v1::SIGNATURE_SIZE)
        .unwrap();
    ix.data.extend(vec![0; remaining]);
    let at_limit = token
        .build_transaction(std::slice::from_ref(&ix), &[payer.as_ref()])
        .await
        .unwrap();
    assert_eq!(
        at_limit
            .message
            .serialize()
            .len()
            .checked_add(solana_message::v1::SIGNATURE_SIZE),
        Some(solana_message::v1::MAX_TRANSACTION_SIZE)
    );
    ix.data.push(0);
    assert!(token
        .build_transaction(&[ix], &[payer.as_ref()])
        .await
        .is_err());
}

#[tokio::test]
async fn compute_budget_instructions_are_only_accepted_on_the_legacy_path() {
    let payer = Arc::new(Keypair::new());
    let token = offline_token(payer.clone());
    let instructions = [
        ComputeBudgetInstruction::set_compute_unit_price(5),
        transfer(&payer.pubkey(), &Address::new_unique()),
    ];
    let legacy = token
        .build_transaction(&instructions, &[payer.as_ref()])
        .await
        .unwrap();
    assert!(matches!(legacy.message, VersionedMessage::Legacy(_)));
    assert!(token
        .with_v1_transaction(200_000, 32 * 1024, None)
        .build_transaction(&instructions, &[payer.as_ref()])
        .await
        .is_err());
}
