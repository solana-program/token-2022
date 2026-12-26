#![allow(clippy::arithmetic_side_effects)]
use {
    libtest_mimic::{Arguments, Trial},
    solana_cli_output::OutputFormat,
    solana_commitment_config::CommitmentConfig,
    solana_hash::Hash,
    solana_keypair::write_keypair_file,
    solana_keypair::Keypair,
    solana_program_option::COption,
    solana_program_pack::Pack,
    solana_pubkey::Pubkey,
    solana_rpc_client::nonblocking::rpc_client::RpcClient,
    solana_rpc_client_api::request::{RpcRequest, TokenAccountsFilter},
    solana_sdk_ids::bpf_loader_upgradeable,
    solana_signer::EncodableKey,
    solana_signer::Signer,
    solana_system_interface::{instruction as system_instruction, program as system_program},
    solana_test_validator::{TestValidator, TestValidatorGenesis, UpgradeableProgramInfo},
    solana_transaction::Transaction,
    solana_zk_sdk::{
        encryption::{
            auth_encryption::AeKey,
            derivation::{derive_confidential_keys_from_signature, STANDARD_DERIVATION_MESSAGE},
            elgamal::ElGamalKeypair,
        },
        zk_elgamal_proof_program::build_pubkey_validity_proof_data,
    },
    solana_zk_sdk_pod::encryption::{
        auth_encryption::PodAeCiphertext,
        elgamal::{PodElGamalCiphertext, PodElGamalPubkey},
    },
    spl_associated_token_account_interface::address::get_associated_token_address_with_program_id,
    spl_token_2022_interface::{
        extension::{
            confidential_mint_burn::ConfidentialMintBurn,
            confidential_transfer::{ConfidentialTransferAccount, ConfidentialTransferMint},
            confidential_transfer_fee::{
                ConfidentialTransferFeeAmount, ConfidentialTransferFeeConfig,
            },
            cpi_guard::CpiGuard,
            default_account_state::DefaultAccountState,
            group_member_pointer::GroupMemberPointer,
            group_pointer::GroupPointer,
            interest_bearing_mint::InterestBearingConfig,
            memo_transfer::MemoTransfer,
            metadata_pointer::MetadataPointer,
            non_transferable::NonTransferable,
            pausable::PausableConfig,
            permissioned_burn::PermissionedBurnConfig,
            scaled_ui_amount::ScaledUiAmountConfig,
            transfer_fee::{TransferFeeAmount, TransferFeeConfig},
            transfer_hook::TransferHook,
            BaseStateWithExtensions, ExtensionType, StateWithExtensionsOwned,
        },
        instruction::create_native_mint,
        state::{Account, AccountState, Mint, Multisig},
    },
    spl_token_cli::{
        clap_app::*,
        command::{process_command, CommandResult},
        config::Config,
    },
    spl_token_client::{
        client::{
            ProgramClient, ProgramClientResult, ProgramOfflineClient, ProgramRpcClient,
            ProgramRpcClientSendTransaction, RpcClientResponse,
        },
        token::{ComputeUnitLimit, Token},
    },
    spl_token_confidential_transfer_proof_extraction::instruction::ProofLocation,
    spl_token_group_interface::state::{TokenGroup, TokenGroupMember},
    spl_token_metadata_interface::state::TokenMetadata,
    std::{
        ffi::{OsStr, OsString},
        path::PathBuf,
        str::FromStr,
        sync::{Arc, Mutex},
    },
    tempfile::NamedTempFile,
};

#[path = "command/offline_confidential.rs"]
mod offline_confidential;
use offline_confidential::{
    offline_confidential_apply_pending_burn, offline_confidential_controls,
    offline_confidential_fee_controls,
};

macro_rules! async_trial {
    ($test_func:ident, $test_validator:ident, $payer:ident) => {{
        let local_test_validator = $test_validator.clone();
        let local_payer = $payer.clone();
        Trial::test(stringify!($test_func), move || {
            std::thread::Builder::new()
                .name(stringify!($test_func).to_string())
                .stack_size(3 * 1024 * 1024)
                .spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap()
                        .block_on(async {
                            $test_func(local_test_validator.as_ref(), local_payer.as_ref()).await
                        });
                })
                .unwrap()
                .join()
                .unwrap();
            Ok(())
        })
    }};
}

#[tokio::main]
async fn main() {
    let args = Arguments::from_args();
    let (test_validator, payer) = new_validator_for_test().await;
    let test_validator = Arc::new(test_validator);
    let payer = Arc::new(payer);

    // setup the native mint to be used by other tests
    do_create_native_mint(&test_validator.get_async_rpc_client(), payer.as_ref()).await;

    // the GC test requires its own whole environment
    let (gc_test_validator, gc_payer) = new_validator_for_test().await;
    let gc_test_validator = Arc::new(gc_test_validator);
    let gc_payer = Arc::new(gc_payer);

    // maybe come up with a way to do this through a some macro tag on the function?
    let tests = vec![
        async_trial!(create_token_default, test_validator, payer),
        async_trial!(create_token_2022, test_validator, payer),
        async_trial!(create_token_interest_bearing, test_validator, payer),
        async_trial!(set_interest_rate, test_validator, payer),
        async_trial!(supply, test_validator, payer),
        async_trial!(create_account_default, test_validator, payer),
        async_trial!(account_info, test_validator, payer),
        async_trial!(balance, test_validator, payer),
        async_trial!(mint, test_validator, payer),
        async_trial!(balance_after_mint, test_validator, payer),
        async_trial!(balance_after_mint_with_owner, test_validator, payer),
        async_trial!(accounts, test_validator, payer),
        async_trial!(accounts_with_owner, test_validator, payer),
        async_trial!(wrapped_sol, test_validator, payer),
        async_trial!(transfer, test_validator, payer),
        async_trial!(transfer_fund_recipient, test_validator, payer),
        async_trial!(transfer_non_standard_recipient, test_validator, payer),
        async_trial!(allow_non_system_account_recipient, test_validator, payer),
        async_trial!(close_account, test_validator, payer),
        async_trial!(disable_mint_authority, test_validator, payer),
        async_trial!(set_owner, test_validator, payer),
        async_trial!(transfer_with_account_delegate, test_validator, payer),
        async_trial!(burn, test_validator, payer),
        async_trial!(burn_with_account_delegate, test_validator, payer),
        async_trial!(burn_with_permanent_delegate, test_validator, payer),
        async_trial!(transfer_with_permanent_delegate, test_validator, payer),
        async_trial!(close_mint, test_validator, payer),
        async_trial!(required_transfer_memos, test_validator, payer),
        async_trial!(cpi_guard, test_validator, payer),
        async_trial!(immutable_accounts, test_validator, payer),
        async_trial!(non_transferable, test_validator, payer),
        async_trial!(default_account_state, test_validator, payer),
        async_trial!(transfer_fee, test_validator, payer),
        async_trial!(transfer_fee_basis_point, test_validator, payer),
        async_trial!(confidential_transfer, test_validator, payer),
        async_trial!(confidential_transfer_all, test_validator, payer),
        async_trial!(confidential_query_ui_conversions, test_validator, payer),
        async_trial!(
            configure_confidential_transfer_partial_failure,
            test_validator,
            payer
        ),
        async_trial!(
            configure_confidential_transfer_with_registry,
            test_validator,
            payer
        ),
        async_trial!(approve_confidential_transfer_account, test_validator, payer),
        async_trial!(empty_confidential_transfer_account, test_validator, payer),
        async_trial!(multisig_transfer, test_validator, payer),
        async_trial!(offline_multisig_transfer_with_nonce, test_validator, payer),
        async_trial!(
            withdraw_excess_lamports_from_multisig,
            test_validator,
            payer
        ),
        async_trial!(withdraw_excess_lamports_from_mint, test_validator, payer),
        async_trial!(withdraw_excess_lamports_from_account, test_validator, payer),
        async_trial!(metadata_pointer, test_validator, payer),
        async_trial!(group_pointer, test_validator, payer),
        async_trial!(group_member_pointer, test_validator, payer),
        async_trial!(transfer_hook, test_validator, payer),
        async_trial!(transfer_hook_with_transfer_fee, test_validator, payer),
        async_trial!(metadata, test_validator, payer),
        async_trial!(group, test_validator, payer),
        async_trial!(confidential_transfer_with_fee, test_validator, payer),
        async_trial!(withdraw_withheld_confidential_tokens, test_validator, payer),
        async_trial!(
            withdraw_withheld_confidential_tokens_custom_keys,
            test_validator,
            payer
        ),
        async_trial!(confidential_fee_harvesting, test_validator, payer),
        async_trial!(offline_confidential_controls, test_validator, payer),
        async_trial!(offline_confidential_fee_controls, test_validator, payer),
        async_trial!(
            offline_confidential_apply_pending_burn,
            test_validator,
            payer
        ),
        async_trial!(compute_budget, test_validator, payer),
        async_trial!(scaled_ui_amount, test_validator, payer),
        async_trial!(pause, test_validator, payer),
        async_trial!(multisig_pause, test_validator, payer),
        async_trial!(permissioned_burn, test_validator, payer),
        async_trial!(confidential_mint_burn, test_validator, payer),
        async_trial!(confidential_custom_keys, test_validator, payer),
        async_trial!(
            confidential_mint_burn_update_decryptable_supply_cli,
            test_validator,
            payer
        ),
        async_trial!(
            confidential_mint_burn_rotate_supply_elgamal_pubkey,
            test_validator,
            payer
        ),
        async_trial!(
            confidential_mint_burn_rotate_supply_elgamal_pubkey_wrong_key,
            test_validator,
            payer
        ),
        async_trial!(
            confidential_mint_burn_rotate_supply_elgamal_pubkey_pending_burn,
            test_validator,
            payer
        ),
        async_trial!(
            confidential_mint_burn_rotate_supply_elgamal_pubkey_never_minted,
            test_validator,
            payer
        ),
        // GC messes with every other test, so have it on its own test validator
        async_trial!(gc, gc_test_validator, gc_payer),
    ];

    libtest_mimic::run(&args, tests).exit();
}

fn clone_keypair(keypair: &Keypair) -> Keypair {
    Keypair::new_from_array(*keypair.secret_bytes())
}

const TEST_DECIMALS: u8 = 9;

/// Derives the standard confidential keys for `signer`.
///
/// Equivalent to `solana_zk_sdk::encryption::derivation::derive_confidential_keys`,
/// which takes a `solana-signer` `v4` signer, while the signers here are still `v3`.
fn derive_confidential_keys(
    signer: &dyn Signer,
) -> Result<(ElGamalKeypair, AeKey), Box<dyn std::error::Error>> {
    let signature = signer.try_sign_message(STANDARD_DERIVATION_MESSAGE)?;
    derive_confidential_keys_from_signature(&signature).map_err(Into::into)
}

fn write_confidential_key_files(
    elgamal_keypair: &ElGamalKeypair,
    aes_key: &AeKey,
) -> (NamedTempFile, NamedTempFile) {
    let elgamal_keypair_file = NamedTempFile::new().unwrap();
    elgamal_keypair
        .write_json_file(elgamal_keypair_file.path())
        .unwrap();
    let aes_key_file = NamedTempFile::new().unwrap();
    aes_key.write_to_file(aes_key_file.path()).unwrap();
    (elgamal_keypair_file, aes_key_file)
}

const CONFIDENTIAL_MINT_OR_BURN_TRANSACTIONS: &[&str] = &[
    "create equality proof context",
    "create ciphertext validity proof context",
    "create range proof record",
    "create range proof context",
    "close equality proof context",
    "close ciphertext validity proof context",
    "close range proof context",
    "close range proof record",
];

const CONFIDENTIAL_WITHDRAW_TRANSACTIONS: &[&str] = &[
    "create equality proof context",
    "create range proof record",
    "create range proof context",
    "confidential withdraw",
    "close equality proof context",
    "close range proof context",
    "close range proof record",
];

async fn new_validator_for_test() -> (TestValidator, Keypair) {
    solana_logger::setup();
    let mut test_validator_genesis = TestValidatorGenesis::default_for_tests();
    test_validator_genesis.add_upgradeable_programs_with_path(&[
        UpgradeableProgramInfo {
            program_id: spl_token_2022_interface::id(),
            loader: bpf_loader_upgradeable::id(),
            program_path: PathBuf::from("../../target/deploy/spl_token_2022.so"),
            upgrade_authority: Pubkey::new_unique(),
        },
        UpgradeableProgramInfo {
            program_id: spl_memo_interface::v4::id(),
            loader: bpf_loader_upgradeable::id(),
            program_path: PathBuf::from("../rust-legacy/tests/fixtures/spl_memo.so"),
            upgrade_authority: Pubkey::new_unique(),
        },
        UpgradeableProgramInfo {
            program_id: spl_record::id(),
            loader: bpf_loader_upgradeable::id(),
            program_path: PathBuf::from("../rust-legacy/tests/fixtures/spl_record.so"),
            upgrade_authority: Pubkey::new_unique(),
        },
        UpgradeableProgramInfo {
            program_id: spl_elgamal_registry_interface::id(),
            loader: bpf_loader_upgradeable::id(),
            program_path: PathBuf::from("../../target/deploy/spl_elgamal_registry.so"),
            upgrade_authority: Pubkey::new_unique(),
        },
    ]);
    test_validator_genesis.start_async().await
}

fn test_config_with_default_signer<'a>(
    test_validator: &TestValidator,
    payer: &Keypair,
    program_id: &Pubkey,
) -> Config<'a> {
    let rpc_client = Arc::new(test_validator.get_async_rpc_client());
    let program_client: Arc<dyn ProgramClient<ProgramRpcClientSendTransaction> + Send + Sync> =
        Arc::new(ProgramRpcClient::new(
            rpc_client.clone(),
            ProgramRpcClientSendTransaction,
        ));
    Config {
        rpc_client,
        program_client,
        output_format: OutputFormat::JsonCompact,
        fee_payer: Some(Arc::new(clone_keypair(payer))),
        default_signer: Some(Arc::new(clone_keypair(payer))),
        nonce_account: None,
        nonce_authority: None,
        nonce_blockhash: None,
        sign_only: false,
        dump_transaction_message: false,
        multisigner_pubkeys: vec![],
        program_id: *program_id,
        restrict_to_program_id: true,
        compute_unit_price: None,
        compute_unit_limit: ComputeUnitLimit::Simulated,
    }
}

// Spawned `spl-token` processes default to `confirmed` commitment, while the
// test validator client uses `processed`, so they may not see fresh state.
fn processed_cli_config_file() -> NamedTempFile {
    let file = NamedTempFile::new().unwrap();
    solana_cli_config::Config {
        commitment: "processed".to_string(),
        ..solana_cli_config::Config::default()
    }
    .save(file.path().to_str().unwrap())
    .unwrap();
    file
}

fn mock_account_info_response(
    address: &Pubkey,
    account: &solana_account::Account,
) -> serde_json::Value {
    serde_json::json!({
        "context": { "slot": 1 },
        "value": solana_account_decoder::encode_ui_account(
            address,
            account,
            solana_account_decoder::UiAccountEncoding::Base64,
            None,
            None,
        ),
    })
}

fn test_config_without_default_signer<'a>(
    test_validator: &TestValidator,
    program_id: &Pubkey,
) -> Config<'a> {
    let rpc_client = Arc::new(test_validator.get_async_rpc_client());
    let program_client: Arc<dyn ProgramClient<ProgramRpcClientSendTransaction> + Send + Sync> =
        Arc::new(ProgramRpcClient::new(
            rpc_client.clone(),
            ProgramRpcClientSendTransaction,
        ));
    Config {
        rpc_client,
        program_client,
        output_format: OutputFormat::JsonCompact,
        fee_payer: None,
        default_signer: None,
        nonce_account: None,
        nonce_authority: None,
        nonce_blockhash: None,
        sign_only: false,
        dump_transaction_message: false,
        multisigner_pubkeys: vec![],
        program_id: *program_id,
        restrict_to_program_id: true,
        compute_unit_price: None,
        compute_unit_limit: ComputeUnitLimit::Simulated,
    }
}

async fn create_nonce(config: &Config<'_>, authority: &Keypair) -> Pubkey {
    let nonce = Keypair::new();

    let nonce_rent = config
        .rpc_client
        .get_minimum_balance_for_rent_exemption(solana_nonce::state::State::size())
        .await
        .unwrap();
    let instr = system_instruction::create_nonce_account(
        &authority.pubkey(),
        &nonce.pubkey(),
        &authority.pubkey(), // Make the fee payer the nonce account authority
        nonce_rent,
    );

    let blockhash = config.rpc_client.get_latest_blockhash().await.unwrap();
    let tx = Transaction::new_signed_with_payer(
        &instr,
        Some(&authority.pubkey()),
        &[&nonce, authority],
        blockhash,
    );

    config
        .rpc_client
        .send_and_confirm_transaction(&tx)
        .await
        .unwrap();
    nonce.pubkey()
}

async fn do_create_native_mint(rpc_client: &RpcClient, payer: &Keypair) {
    let native_mint = spl_token_2022_interface::native_mint::id();
    if rpc_client.get_account(&native_mint).await.is_err() {
        let transaction = Transaction::new_signed_with_payer(
            &[create_native_mint(&spl_token_2022_interface::id(), &payer.pubkey()).unwrap()],
            Some(&payer.pubkey()),
            &[payer],
            rpc_client.get_latest_blockhash().await.unwrap(),
        );
        rpc_client
            .send_and_confirm_transaction(&transaction)
            .await
            .unwrap();
    }
}

async fn create_token(config: &Config<'_>, payer: &Keypair) -> Pubkey {
    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    token.pubkey()
}

async fn create_interest_bearing_token(
    config: &Config<'_>,
    payer: &Keypair,
    rate_bps: i16,
) -> Pubkey {
    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--interest-rate",
            &rate_bps.to_string(),
        ],
    )
    .await
    .unwrap();
    token.pubkey()
}

async fn create_auxiliary_account(config: &Config<'_>, payer: &Keypair, mint: Pubkey) -> Pubkey {
    let auxiliary = Keypair::new();
    let auxiliary_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&auxiliary, &auxiliary_keypair_file).unwrap();
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::CreateAccount.into(),
            &mint.to_string(),
            auxiliary_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    auxiliary.pubkey()
}

async fn create_associated_account(
    config: &Config<'_>,
    payer: &Keypair,
    mint: &Pubkey,
    owner: &Pubkey,
) -> Pubkey {
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::CreateAccount.into(),
            &mint.to_string(),
            "--owner",
            &owner.to_string(),
        ],
    )
    .await
    .unwrap();
    get_associated_token_address_with_program_id(owner, mint, &config.program_id)
}

async fn mint_tokens(
    config: &Config<'_>,
    payer: &Keypair,
    mint: Pubkey,
    ui_amount: f64,
    recipient: Pubkey,
) -> CommandResult {
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &mint.to_string(),
            &ui_amount.to_string(),
            &recipient.to_string(),
        ],
    )
    .await
}

async fn run_transfer_test(config: &Config<'_>, payer: &Keypair) {
    let token = create_token(config, payer).await;
    let source = create_associated_account(config, payer, &token, &payer.pubkey()).await;
    let destination = create_auxiliary_account(config, payer, token).await;
    let ui_amount = 100.0;
    mint_tokens(config, payer, token, ui_amount, source)
        .await
        .unwrap();
    let result = process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &token.to_string(),
            "10",
            &destination.to_string(),
        ],
    )
    .await;
    result.unwrap();

    let account = config.rpc_client.get_account(&source).await.unwrap();
    let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let amount = spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS);
    assert_eq!(token_account.base.amount, amount);
    let account = config.rpc_client.get_account(&destination).await.unwrap();
    let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let amount = spl_token_2022::ui_amount_to_amount(10.0, TEST_DECIMALS);
    assert_eq!(token_account.base.amount, amount);
}

/// Runs `spl-token display --decrypt` on a token account and returns the
/// decrypted (pending, available) confidential balances as UI amounts
async fn decrypted_confidential_balances(
    config: &Config<'_>,
    payer: &Keypair,
    account: &Pubkey,
) -> (f64, f64) {
    let result = process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::Display.into(),
            &account.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    let balances = &value["decryptedConfidentialBalances"];
    (
        balances["pendingBalance"]["uiAmount"].as_f64().unwrap(),
        balances["availableBalance"]["uiAmount"].as_f64().unwrap(),
    )
}

async fn process_test_command<I, T>(config: &Config<'_>, payer: &Keypair, args: I) -> CommandResult
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let default_decimals = format!("{}", spl_token_2022_interface::native_mint::DECIMALS);
    let minimum_signers_help = minimum_signers_help_string();
    let multisig_member_help = multisig_member_help_string();

    let app_matches = app(
        &default_decimals,
        &minimum_signers_help,
        &multisig_member_help,
    )
    .get_matches_from(args);
    let (sub_command, matches) = app_matches.subcommand().unwrap();
    let sub_command = CommandName::from_str(sub_command).unwrap();

    let wallet_manager = None;
    let bulk_signers: Vec<Arc<dyn Signer>> = vec![Arc::new(clone_keypair(payer))];
    process_command(&sub_command, matches, config, wallet_manager, bulk_signers).await
}

async fn exec_test_cmd<T: AsRef<OsStr>>(config: &Config<'_>, args: &[T]) -> CommandResult {
    let default_decimals = format!("{}", spl_token_2022_interface::native_mint::DECIMALS);
    let minimum_signers_help = minimum_signers_help_string();
    let multisig_member_help = multisig_member_help_string();

    let app_matches = app(
        &default_decimals,
        &minimum_signers_help,
        &multisig_member_help,
    )
    .get_matches_from(args);
    let (sub_command, matches) = app_matches.subcommand().unwrap();
    let sub_command = CommandName::from_str(sub_command).unwrap();

    let mut wallet_manager = None;
    let mut bulk_signers: Vec<Arc<dyn Signer>> = Vec::new();
    let mut multisigner_ids = Vec::new();

    let config = Config::new_with_clients_and_ws_url(
        matches,
        &mut wallet_manager,
        &mut bulk_signers,
        &mut multisigner_ids,
        config.rpc_client.clone(),
        config.program_client.clone(),
    )
    .await;

    process_command(&sub_command, matches, &config, wallet_manager, bulk_signers).await
}

fn get_output_transaction_names(output: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(output).unwrap();
    value["signatures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|signature| signature["transaction"].as_str().unwrap().to_string())
        .collect()
}

fn assert_output_has_transactions(output: &str, expected_transactions: &[&str]) {
    let transaction_names = get_output_transaction_names(output);
    for expected_transaction in expected_transactions {
        assert!(
            transaction_names.iter().any(|transaction_name| {
                transaction_name == expected_transaction
                    || transaction_name.starts_with(&format!("{expected_transaction} "))
            }),
            "missing transaction `{expected_transaction}` in {transaction_names:?}"
        );
    }
}

/// Program client that records the transactions it sends
struct RecordingProgramClient {
    inner: Arc<dyn ProgramClient<ProgramRpcClientSendTransaction> + Send + Sync>,
    sent: Mutex<Vec<Transaction>>,
}

#[async_trait::async_trait]
impl ProgramClient<ProgramRpcClientSendTransaction> for RecordingProgramClient {
    async fn get_minimum_balance_for_rent_exemption(
        &self,
        data_len: usize,
    ) -> ProgramClientResult<u64> {
        self.inner
            .get_minimum_balance_for_rent_exemption(data_len)
            .await
    }

    async fn get_latest_blockhash(&self) -> ProgramClientResult<Hash> {
        self.inner.get_latest_blockhash().await
    }

    async fn send_transaction(
        &self,
        transaction: &Transaction,
    ) -> ProgramClientResult<RpcClientResponse> {
        self.sent.lock().unwrap().push(transaction.clone());
        self.inner.send_transaction(transaction).await
    }

    async fn get_account(
        &self,
        address: Pubkey,
    ) -> ProgramClientResult<Option<solana_account::Account>> {
        self.inner.get_account(address).await
    }

    async fn simulate_transaction(
        &self,
        transaction: &Transaction,
    ) -> ProgramClientResult<RpcClientResponse> {
        self.inner.simulate_transaction(transaction).await
    }
}

/// Runs `args` with `--with-memo` and asserts that only the transaction
/// reported by the command carries the memo. Burns and mints cannot rely on
/// recipients that require memos, so this checks the sent transactions.
async fn process_memo_test_command(config: &Config<'_>, payer: &Keypair, args: &[&str]) {
    let memo = "invoice-123";
    let client = Arc::new(RecordingProgramClient {
        inner: config.program_client.clone(),
        sent: Mutex::default(),
    });
    let mut recording_config = config.clone();
    recording_config.program_client = client.clone();

    let payer_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &payer_file).unwrap();
    let cli_config_file = NamedTempFile::new().unwrap();
    let cli_config_path = cli_config_file.path().to_str().unwrap();
    solana_cli_config::Config {
        keypair_path: payer_file.path().to_str().unwrap().to_string(),
        ..solana_cli_config::Config::default()
    }
    .save(cli_config_path)
    .unwrap();
    let args: Vec<_> = args
        .iter()
        .copied()
        .chain([
            "--config",
            cli_config_path,
            "--program-2022",
            "--output",
            "json-compact",
            "--with-memo",
            memo,
        ])
        .collect();
    let output = exec_test_cmd(&recording_config, &args).await.unwrap();
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    let reported_signature = reported_memo_signature(&value);

    let sent = client.sent.lock().unwrap();
    let memo_signatures = sent
        .iter()
        .filter(|transaction| {
            let message = &transaction.message;
            message.instructions.iter().any(|instruction| {
                message.account_keys[instruction.program_id_index as usize]
                    == spl_memo_interface::v4::id()
                    && instruction.data == memo.as_bytes()
            })
        })
        .map(|transaction| transaction.signatures[0].to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        memo_signatures,
        [reported_signature.as_str()],
        "the memo must be only on the reported transaction, out of {} sent",
        sent.len()
    );
}

/// Single-transaction commands report `signature`. Confidential mint and burn
/// report a labeled list; the memo is on the main mint or burn transaction.
fn reported_memo_signature(value: &serde_json::Value) -> String {
    if let Some(signature) = value["signature"].as_str() {
        return signature.to_string();
    }
    value["signatures"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| {
            matches!(
                item["transaction"].as_str(),
                Some("confidential mint" | "confidential burn")
            )
        })
        .and_then(|item| item["signature"].as_str())
        .unwrap_or_else(|| panic!("missing reported mint or burn signature in {value}"))
        .to_string()
}

async fn create_token_default(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let result = process_test_command(
            &config,
            payer,
            &["spl-token", CommandName::CreateToken.into()],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
        let account = config.rpc_client.get_account(&mint).await.unwrap();
        assert_eq!(account.owner, *program_id);
    }
}

async fn create_token_2022(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let mut wallet_manager = None;
    let mut bulk_signers: Vec<Arc<dyn Signer>> = Vec::new();
    let mut multisigner_ids = Vec::new();

    let args = &[
        "spl-token",
        CommandName::CreateToken.into(),
        "--program-2022",
    ];

    let default_decimals = format!("{}", spl_token_2022_interface::native_mint::DECIMALS);
    let minimum_signers_help = minimum_signers_help_string();
    let multisig_member_help = multisig_member_help_string();

    let app_matches = app(
        &default_decimals,
        &minimum_signers_help,
        &multisig_member_help,
    )
    .get_matches_from(args);
    let (_, matches) = app_matches.subcommand().unwrap();

    let config = Config::new_with_clients_and_ws_url(
        matches,
        &mut wallet_manager,
        &mut bulk_signers,
        &mut multisigner_ids,
        config.rpc_client.clone(),
        config.program_client.clone(),
    )
    .await;

    assert_eq!(config.program_id, spl_token_2022_interface::ID);
}

async fn create_token_interest_bearing(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let rate_bps: i16 = 100;
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--interest-rate",
            &rate_bps.to_string(),
        ],
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_account = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_account
        .get_extension::<InterestBearingConfig>()
        .unwrap();
    assert_eq!(account.owner, spl_token_2022_interface::id());
    assert_eq!(i16::from(extension.current_rate), rate_bps);
    assert_eq!(
        Option::<Pubkey>::from(extension.rate_authority),
        Some(payer.pubkey())
    );
}

async fn set_interest_rate(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let initial_rate: i16 = 100;
    let new_rate: i16 = 300;
    let token = create_interest_bearing_token(&config, payer, initial_rate).await;
    let account = config.rpc_client.get_account(&token).await.unwrap();
    let mint_account = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_account
        .get_extension::<InterestBearingConfig>()
        .unwrap();
    assert_eq!(account.owner, spl_token_2022_interface::id());
    assert_eq!(i16::from(extension.current_rate), initial_rate);

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::SetInterestRate.into(),
            &token.to_string(),
            &new_rate.to_string(),
        ],
    )
    .await;
    let _value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
    let account = config.rpc_client.get_account(&token).await.unwrap();
    let mint_account = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_account
        .get_extension::<InterestBearingConfig>()
        .unwrap();
    assert_eq!(i16::from(extension.current_rate), new_rate);
}

async fn supply(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let result = process_test_command(
            &config,
            payer,
            &["spl-token", CommandName::Supply.into(), &token.to_string()],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        assert_eq!(value["amount"], "0");
        assert_eq!(value["uiAmountString"], "0");
    }
}

async fn create_account_default(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::CreateAccount.into(),
                &token.to_string(),
            ],
        )
        .await;
        result.unwrap();
    }
}

async fn account_info(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let _account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::AccountInfo.into(),
                &token.to_string(),
            ],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        let account = get_associated_token_address_with_program_id(
            &payer.pubkey(),
            &token,
            &config.program_id,
        );
        assert_eq!(value["address"], account.to_string());
        assert_eq!(value["mint"], token.to_string());
        assert_eq!(value["isAssociated"], true);
        assert_eq!(value["isNative"], false);
        assert_eq!(value["owner"], payer.pubkey().to_string());
        assert_eq!(value["state"], "initialized");
    }
}

async fn balance(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let _account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let result = process_test_command(
            &config,
            payer,
            &["spl-token", CommandName::Balance.into(), &token.to_string()],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        assert_eq!(value["amount"], "0");
        assert_eq!(value["uiAmountString"], "0");
    }
}

async fn mint(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let mut amount = 0;

        // mint via implicit owner
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Mint.into(),
                &token.to_string(),
                "1",
            ],
        )
        .await
        .unwrap();
        amount += spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS);

        let account_data = config.rpc_client.get_account(&account).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account_data.data).unwrap();
        assert_eq!(token_account.base.amount, amount);
        assert_eq!(token_account.base.mint, token);
        assert_eq!(token_account.base.owner, payer.pubkey());

        // mint via explicit recipient
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Mint.into(),
                &token.to_string(),
                "1",
                &account.to_string(),
            ],
        )
        .await
        .unwrap();
        amount += spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS);

        let account_data = config.rpc_client.get_account(&account).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account_data.data).unwrap();
        assert_eq!(token_account.base.amount, amount);
        assert_eq!(token_account.base.mint, token);
        assert_eq!(token_account.base.owner, payer.pubkey());

        // mint via explicit owner
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Mint.into(),
                &token.to_string(),
                "1",
                "--recipient-owner",
                &payer.pubkey().to_string(),
            ],
        )
        .await
        .unwrap();
        amount += spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS);

        let account_data = config.rpc_client.get_account(&account).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account_data.data).unwrap();
        assert_eq!(token_account.base.amount, amount);
        assert_eq!(token_account.base.mint, token);
        assert_eq!(token_account.base.owner, payer.pubkey());
    }
}

async fn balance_after_mint(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, account)
            .await
            .unwrap();
        let result = process_test_command(
            &config,
            payer,
            &["spl-token", CommandName::Balance.into(), &token.to_string()],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(ui_amount, TEST_DECIMALS);
        assert_eq!(value["amount"], format!("{}", amount));
        assert_eq!(value["uiAmountString"], format!("{}", ui_amount));
    }
}

async fn balance_after_mint_with_owner(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, account)
            .await
            .unwrap();
        let config = test_config_without_default_signer(test_validator, program_id);
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Balance.into(),
                &token.to_string(),
                "--owner",
                &payer.pubkey().to_string(),
            ],
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(ui_amount, TEST_DECIMALS);
        assert_eq!(value["amount"], format!("{}", amount));
        assert_eq!(value["uiAmountString"], format!("{}", ui_amount));
    }
}

async fn accounts(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token1 = create_token(&config, payer).await;
        let _account1 = create_associated_account(&config, payer, &token1, &payer.pubkey()).await;
        let token2 = create_token(&config, payer).await;
        let _account2 = create_associated_account(&config, payer, &token2, &payer.pubkey()).await;
        let token3 = create_token(&config, payer).await;
        let result =
            process_test_command(&config, payer, &["spl-token", CommandName::Accounts.into()])
                .await
                .unwrap();
        assert!(result.contains(&token1.to_string()));
        assert!(result.contains(&token2.to_string()));
        assert!(!result.contains(&token3.to_string()));
    }
}

async fn accounts_with_owner(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token1 = create_token(&config, payer).await;
        let _account1 = create_associated_account(&config, payer, &token1, &payer.pubkey()).await;
        let token2 = create_token(&config, payer).await;
        let _account2 = create_associated_account(&config, payer, &token2, &payer.pubkey()).await;
        let token3 = create_token(&config, payer).await;
        let config = test_config_without_default_signer(test_validator, program_id);
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Accounts.into(),
                "--owner",
                &payer.pubkey().to_string(),
            ],
        )
        .await
        .unwrap();
        assert!(result.contains(&token1.to_string()));
        assert!(result.contains(&token2.to_string()));
        assert!(!result.contains(&token3.to_string()));
    }
}

async fn wrapped_sol(test_validator: &TestValidator, payer: &Keypair) {
    // the tests use the same ata so they can't run together
    unwrap_sol(test_validator, payer).await;
    multisig_unwrap_sol(test_validator, payer).await;
    wrap_unwrap_sol(test_validator, payer).await;
}

async fn unwrap_sol(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = &spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, program_id);
    let native_mint = *Token::new_native(
        config.program_client.clone(),
        program_id,
        config.fee_payer().unwrap().clone(),
    )
    .get_address();

    process_test_command(
        &config,
        payer,
        &["spl-token", CommandName::Wrap.into(), "10.0"],
    )
    .await
    .unwrap();

    let funded_amount = spl_token_2022::ui_amount_to_amount(10.0, TEST_DECIMALS);

    let wrapped_address = get_associated_token_address_with_program_id(
        &payer.pubkey(),
        &native_mint,
        &config.program_id,
    );
    let new_address = Pubkey::new_unique();

    // unwrap fails to unfunded recipient without flag
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UnwrapSol.into(),
            "5.0",
            &new_address.to_string(),
            "--from",
            &wrapped_address.to_string(),
        ],
    )
    .await
    .unwrap_err();

    // with unfunded flag, unwrap goes through
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UnwrapSol.into(),
            "5.0",
            &new_address.to_string(),
            "--from",
            &wrapped_address.to_string(),
            "--allow-unfunded-recipient",
        ],
    )
    .await
    .unwrap();

    let amount = spl_token_2022::ui_amount_to_amount(5.0, TEST_DECIMALS);

    let account_space =
        ExtensionType::try_calculate_account_len::<Account>(&[ExtensionType::ImmutableOwner])
            .unwrap();
    let rent_exempt_lamports = config
        .rpc_client
        .get_minimum_balance_for_rent_exemption(account_space)
        .await
        .unwrap();

    let balance = config.rpc_client.get_balance(&new_address).await.unwrap();
    assert_eq!(balance, amount);

    let wrapped_account = config
        .rpc_client
        .get_account(&wrapped_address)
        .await
        .unwrap();
    let wrapped_token_account =
        StateWithExtensionsOwned::<Account>::unpack(wrapped_account.data).unwrap();
    assert_eq!(wrapped_account.lamports, funded_amount - amount);
    assert_eq!(
        wrapped_token_account.base.amount,
        (funded_amount - amount) - rent_exempt_lamports
    );

    process_test_command(
        &config,
        payer,
        &["spl-token", CommandName::UnwrapSol.into(), "ALL"],
    )
    .await
    .unwrap();

    let wrapped_account = config
        .rpc_client
        .get_account(&wrapped_address)
        .await
        .unwrap();
    let wrapped_token_account =
        StateWithExtensionsOwned::<Account>::unpack(wrapped_account.data).unwrap();
    assert_eq!(wrapped_account.lamports, rent_exempt_lamports);
    assert_eq!(wrapped_token_account.base.amount, 0);

    // close the native account
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Close.into(),
            "--address",
            &wrapped_address.to_string(),
            "--recipient",
            &payer.pubkey().to_string(),
        ],
    )
    .await
    .unwrap();
}

async fn multisig_unwrap_sol(test_validator: &TestValidator, payer: &Keypair) {
    let m = 3;
    let n = 5u8;

    let (multisig_members, multisig_paths): (Vec<_>, Vec<_>) =
        std::iter::once(clone_keypair(payer))
            .chain(std::iter::repeat_with(Keypair::new).take((n - 2) as usize))
            .map(|s| {
                let keypair_file = NamedTempFile::new().unwrap();
                write_keypair_file(&s, &keypair_file).unwrap();
                (s.pubkey(), keypair_file)
            })
            .unzip();
    let program_id = &spl_token_2022_interface::id();

    let config = test_config_with_default_signer(test_validator, payer, program_id);
    let native_mint = *Token::new_native(
        config.program_client.clone(),
        program_id,
        config.fee_payer().unwrap().clone(),
    )
    .get_address();

    let multisig = Arc::new(Keypair::new());
    let multisig_pubkey = multisig.pubkey();

    process_test_command(
        &config,
        payer,
        &["spl-token", CommandName::Wrap.into(), "10.0"],
    )
    .await
    .unwrap();

    let payer_wrapped_address = get_associated_token_address_with_program_id(
        &payer.pubkey(),
        &native_mint,
        &config.program_id,
    );

    let multisig_wrapped_address = get_associated_token_address_with_program_id(
        &multisig_pubkey,
        &native_mint,
        &config.program_id,
    );

    let new_address = Pubkey::new_unique();

    // we have to do this before we create the multisig or the transfer would fail
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            "--fund-recipient",
            "--allow-unfunded-recipient",
            &native_mint.to_string(),
            "9.5",
            &multisig_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let funded_amount = spl_token_2022::ui_amount_to_amount(9.5, TEST_DECIMALS);

    let multisig_members = std::iter::once(multisig_pubkey)
        .chain(multisig_members.iter().cloned())
        .collect::<Vec<_>>();
    let multisig_path = NamedTempFile::new().unwrap();
    write_keypair_file(&multisig, &multisig_path).unwrap();
    let multisig_paths = std::iter::once(&multisig_path)
        .chain(multisig_paths.iter())
        .collect::<Vec<_>>();

    let multisig_strings = multisig_members
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>();
    process_test_command(
        &config,
        payer,
        [
            "spl-token",
            CommandName::CreateMultisig.into(),
            "--address-keypair",
            multisig_path.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
            &m.to_string(),
        ]
        .into_iter()
        .chain(multisig_strings.iter().map(|p| p.as_str())),
    )
    .await
    .unwrap();

    let account = config
        .rpc_client
        .get_account(&multisig_pubkey)
        .await
        .unwrap();
    let multisig = Multisig::unpack(&account.data).unwrap();
    assert_eq!(multisig.m, m);
    assert_eq!(multisig.n, n);

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::UnwrapSol.into(),
            "5",
            &new_address.to_string(),
            "--allow-unfunded-recipient",
            "--multisig-signer",
            multisig_paths[0].path().to_str().unwrap(),
            "--multisig-signer",
            multisig_paths[1].path().to_str().unwrap(),
            "--multisig-signer",
            multisig_paths[2].path().to_str().unwrap(),
            "--owner",
            &multisig_pubkey.to_string(),
            "--program-2022",
            "--fee-payer",
            multisig_paths[1].path().to_str().unwrap(), // Set the `payer` to the fee payer
        ],
    )
    .await
    .unwrap();

    let amount = spl_token_2022::ui_amount_to_amount(5.0, TEST_DECIMALS);

    let account_space =
        ExtensionType::try_calculate_account_len::<Account>(&[ExtensionType::ImmutableOwner])
            .unwrap();
    let rent_exempt_lamports = config
        .rpc_client
        .get_minimum_balance_for_rent_exemption(account_space)
        .await
        .unwrap();
    let new_account_balance = config.rpc_client.get_balance(&new_address).await.unwrap();
    assert_eq!(new_account_balance, amount);
    let wrapped_account = config
        .rpc_client
        .get_account(&multisig_wrapped_address)
        .await
        .unwrap();
    let wrapped_token_account =
        StateWithExtensionsOwned::<Account>::unpack(wrapped_account.data).unwrap();
    assert_eq!(
        wrapped_account.lamports,
        funded_amount + rent_exempt_lamports - amount
    );
    assert_eq!(wrapped_token_account.base.amount, funded_amount - amount);

    // close the native account
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Unwrap.into(),
            &payer_wrapped_address.to_string(),
        ],
    )
    .await
    .unwrap();
}

async fn wrap_unwrap_sol(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let native_mint = *Token::new_native(
            config.program_client.clone(),
            program_id,
            config.fee_payer().unwrap().clone(),
        )
        .get_address();
        let _result = process_test_command(
            &config,
            payer,
            &["spl-token", CommandName::Wrap.into(), "0.5"],
        )
        .await
        .unwrap();
        let wrapped_address = get_associated_token_address_with_program_id(
            &payer.pubkey(),
            &native_mint,
            &config.program_id,
        );
        let account = config
            .rpc_client
            .get_account(&wrapped_address)
            .await
            .unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        assert_eq!(token_account.base.mint, native_mint);
        assert_eq!(token_account.base.owner, payer.pubkey());
        assert!(token_account.base.is_native());
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Unwrap.into(),
                &wrapped_address.to_string(),
            ],
        )
        .await;
        result.unwrap();
        config
            .rpc_client
            .get_account(&wrapped_address)
            .await
            .unwrap_err();

        // now use `close` to close it
        let token = create_token(&config, payer).await;
        let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let _result = process_test_command(
            &config,
            payer,
            &["spl-token", CommandName::Wrap.into(), "10.0"],
        )
        .await
        .unwrap();

        let recipient =
            get_associated_token_address_with_program_id(&payer.pubkey(), &native_mint, program_id);
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Close.into(),
                "--address",
                &source.to_string(),
                "--recipient",
                &recipient.to_string(),
            ],
        )
        .await;
        result.unwrap();

        let ui_account = config
            .rpc_client
            .get_token_account(&recipient)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ui_account.token_amount.amount, "10000000000");
    }
}

async fn transfer(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        run_transfer_test(&config, payer).await;
    }
}

async fn transfer_fund_recipient(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let recipient = Keypair::new().pubkey().to_string();
        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, source)
            .await
            .unwrap();
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Transfer.into(),
                "--fund-recipient",
                "--allow-unfunded-recipient",
                &token.to_string(),
                "10",
                &recipient,
            ],
        )
        .await;
        result.unwrap();

        let account = config.rpc_client.get_account(&source).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        assert_eq!(
            token_account.base.amount,
            spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS)
        );
    }
}

async fn transfer_non_standard_recipient(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        for other_program_id in VALID_TOKEN_PROGRAM_IDS
            .iter()
            .filter(|id| *id != program_id)
        {
            let mut config =
                test_config_with_default_signer(test_validator, payer, other_program_id);
            let wrong_program_token = create_token(&config, payer).await;
            let wrong_program_account =
                create_associated_account(&config, payer, &wrong_program_token, &payer.pubkey())
                    .await;
            config.program_id = *program_id;
            let config = config;

            let token = create_token(&config, payer).await;
            let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
            let recipient = Keypair::new().pubkey();
            let recipient_token_account = get_associated_token_address_with_program_id(
                &recipient,
                &token,
                &config.program_id,
            );
            let system_token_account = get_associated_token_address_with_program_id(
                &system_program::id(),
                &token,
                &config.program_id,
            );
            let amount = 100;
            mint_tokens(&config, payer, token, amount as f64, source)
                .await
                .unwrap();

            // transfer fails to unfunded recipient without flag
            process_test_command(
                &config,
                payer,
                &[
                    "spl-token",
                    CommandName::Transfer.into(),
                    "--fund-recipient",
                    &token.to_string(),
                    "1",
                    &recipient.to_string(),
                ],
            )
            .await
            .unwrap_err();

            // with unfunded flag, transfer goes through
            process_test_command(
                &config,
                payer,
                &[
                    "spl-token",
                    CommandName::Transfer.into(),
                    "--fund-recipient",
                    "--allow-unfunded-recipient",
                    &token.to_string(),
                    "1",
                    &recipient.to_string(),
                ],
            )
            .await
            .unwrap();
            let account = config
                .rpc_client
                .get_account(&recipient_token_account)
                .await
                .unwrap();
            let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
            assert_eq!(
                token_account.base.amount,
                spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS)
            );

            // transfer fails to non-system recipient without flag
            process_test_command(
                &config,
                payer,
                &[
                    "spl-token",
                    CommandName::Transfer.into(),
                    "--fund-recipient",
                    &token.to_string(),
                    "1",
                    &system_program::id().to_string(),
                ],
            )
            .await
            .unwrap_err();

            // with non-system flag, transfer goes through
            process_test_command(
                &config,
                payer,
                &[
                    "spl-token",
                    CommandName::Transfer.into(),
                    "--fund-recipient",
                    "--allow-non-system-account-recipient",
                    &token.to_string(),
                    "1",
                    &system_program::id().to_string(),
                ],
            )
            .await
            .unwrap();
            let account = config
                .rpc_client
                .get_account(&system_token_account)
                .await
                .unwrap();
            let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
            assert_eq!(
                token_account.base.amount,
                spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS)
            );

            // transfer to same-program non-account fails
            process_test_command(
                &config,
                payer,
                &[
                    "spl-token",
                    CommandName::Transfer.into(),
                    "--fund-recipient",
                    "--allow-non-system-account-recipient",
                    "--allow-unfunded-recipient",
                    &token.to_string(),
                    "1",
                    &token.to_string(),
                ],
            )
            .await
            .unwrap_err();

            // transfer to other-program account fails
            process_test_command(
                &config,
                payer,
                &[
                    "spl-token",
                    CommandName::Transfer.into(),
                    "--fund-recipient",
                    "--allow-non-system-account-recipient",
                    "--allow-unfunded-recipient",
                    &token.to_string(),
                    "1",
                    &wrong_program_account.to_string(),
                ],
            )
            .await
            .unwrap_err();
        }
    }
}

async fn allow_non_system_account_recipient(test_validator: &TestValidator, payer: &Keypair) {
    let config = test_config_with_default_signer(test_validator, payer, &spl_token_interface::id());

    let token = create_token(&config, payer).await;
    let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
    let recipient = Keypair::new().pubkey().to_string();
    let ui_amount = 100.0;
    mint_tokens(&config, payer, token, ui_amount, source)
        .await
        .unwrap();
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            "--fund-recipient",
            "--allow-non-system-account-recipient",
            "--allow-unfunded-recipient",
            &token.to_string(),
            "10",
            &recipient,
        ],
    )
    .await;
    result.unwrap();

    let ui_account = config
        .rpc_client
        .get_token_account(&source)
        .await
        .unwrap()
        .unwrap();
    let amount = spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS);
    assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
}

async fn close_account(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);

        let native_mint = Token::new_native(
            config.program_client.clone(),
            program_id,
            config.fee_payer().unwrap().clone(),
        );
        let recipient_owner = Pubkey::new_unique();
        native_mint
            .get_or_create_associated_account_info(&recipient_owner)
            .await
            .unwrap();

        let token = create_token(&config, payer).await;

        let system_recipient = Keypair::new().pubkey();
        let wsol_recipient = native_mint.get_associated_token_address(&recipient_owner);

        for recipient in [system_recipient, wsol_recipient] {
            let base_balance = config
                .rpc_client
                .get_account(&recipient)
                .await
                .map(|account| account.lamports)
                .unwrap_or(0);

            let source = create_auxiliary_account(&config, payer, token).await;
            let token_rent_amount = config
                .rpc_client
                .get_account(&source)
                .await
                .unwrap()
                .lamports;

            process_test_command(
                &config,
                payer,
                &[
                    "spl-token",
                    CommandName::Close.into(),
                    "--address",
                    &source.to_string(),
                    "--recipient",
                    &recipient.to_string(),
                ],
            )
            .await
            .unwrap();

            let recipient_data = config.rpc_client.get_account(&recipient).await.unwrap();

            assert_eq!(recipient_data.lamports, base_balance + token_rent_amount);
            if recipient == wsol_recipient {
                let recipient_account =
                    StateWithExtensionsOwned::<Account>::unpack(recipient_data.data).unwrap();
                assert_eq!(recipient_account.base.amount, token_rent_amount);
            }
        }
    }
}

async fn disable_mint_authority(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Authorize.into(),
                &token.to_string(),
                "mint",
                "--disable",
            ],
        )
        .await;
        result.unwrap();

        let account = config.rpc_client.get_account(&token).await.unwrap();
        let mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
        assert_eq!(mint.base.mint_authority, COption::None);
    }
}

async fn gc(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let mut config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let _account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let _aux1 = create_auxiliary_account(&config, payer, token).await;
        let _aux2 = create_auxiliary_account(&config, payer, token).await;
        let _aux3 = create_auxiliary_account(&config, payer, token).await;
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Accounts.into(),
                &token.to_string(),
            ],
        )
        .await
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(
            value["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|x| x["mint"] == token.to_string())
                .count(),
            4
        );
        config.output_format = OutputFormat::Display; // fixup eventually?
        let _result = process_test_command(&config, payer, &["spl-token", CommandName::Gc.into()])
            .await
            .unwrap();
        config.output_format = OutputFormat::JsonCompact;
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Accounts.into(),
                &token.to_string(),
            ],
        )
        .await
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(
            value["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|x| x["mint"] == token.to_string())
                .count(),
            1
        );

        config.output_format = OutputFormat::Display;

        // test implicit transfer
        let token = create_token(&config, payer).await;
        let ata = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let aux = create_auxiliary_account(&config, payer, token).await;
        mint_tokens(&config, payer, token, 1.0, ata).await.unwrap();
        mint_tokens(&config, payer, token, 1.0, aux).await.unwrap();

        process_test_command(&config, payer, &["spl-token", CommandName::Gc.into()])
            .await
            .unwrap();

        let ui_ata = config
            .rpc_client
            .get_token_account(&ata)
            .await
            .unwrap()
            .unwrap();

        // aux is gone and its tokens are in ata
        let amount = spl_token_2022::ui_amount_to_amount(2.0, TEST_DECIMALS);
        assert_eq!(ui_ata.token_amount.amount, format!("{amount}"));
        config.rpc_client.get_account(&aux).await.unwrap_err();

        // test ata closure
        let token = create_token(&config, payer).await;
        let ata = create_associated_account(&config, payer, &token, &payer.pubkey()).await;

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Gc.into(),
                "--close-empty-associated-accounts",
            ],
        )
        .await
        .unwrap();

        // ata is gone
        config.rpc_client.get_account(&ata).await.unwrap_err();

        // test a tricky corner case of both
        let token = create_token(&config, payer).await;
        let ata = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let aux = create_auxiliary_account(&config, payer, token).await;
        mint_tokens(&config, payer, token, 1.0, aux).await.unwrap();

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Gc.into(),
                "--close-empty-associated-accounts",
            ],
        )
        .await
        .unwrap();

        let ui_ata = config
            .rpc_client
            .get_token_account(&ata)
            .await
            .unwrap()
            .unwrap();

        // aux is gone and its tokens are in ata, and ata has not been closed
        let amount = spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS);
        assert_eq!(ui_ata.token_amount.amount, format!("{amount}"));
        config.rpc_client.get_account(&aux).await.unwrap_err();

        // test that balance moves off an uncloseable account
        let token = create_token(&config, payer).await;
        let ata = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let aux = create_auxiliary_account(&config, payer, token).await;
        let close_authority = Keypair::new().pubkey();
        mint_tokens(&config, payer, token, 1.0, aux).await.unwrap();

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Authorize.into(),
                &aux.to_string(),
                "close",
                &close_authority.to_string(),
            ],
        )
        .await
        .unwrap();

        process_test_command(&config, payer, &["spl-token", CommandName::Gc.into()])
            .await
            .unwrap();

        let ui_ata = config
            .rpc_client
            .get_token_account(&ata)
            .await
            .unwrap()
            .unwrap();

        // aux tokens are now in ata
        let amount = spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS);
        assert_eq!(ui_ata.token_amount.amount, format!("{amount}"));
    }
}

async fn set_owner(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let aux = create_auxiliary_account(&config, payer, token).await;
        let aux_string = aux.to_string();
        let _result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Authorize.into(),
                &aux_string,
                "owner",
                &aux_string,
            ],
        )
        .await
        .unwrap();
        let account = config.rpc_client.get_account(&aux).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        assert_eq!(token_account.base.mint, token);
        assert_eq!(token_account.base.owner, aux);
    }
}

async fn transfer_with_account_delegate(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);

        let token = create_token(&config, payer).await;
        let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let destination = create_auxiliary_account(&config, payer, token).await;
        let delegate = Keypair::new();

        let delegate_keypair_file = NamedTempFile::new().unwrap();
        write_keypair_file(&delegate, &delegate_keypair_file).unwrap();
        let fee_payer_keypair_file = NamedTempFile::new().unwrap();
        write_keypair_file(payer, &fee_payer_keypair_file).unwrap();

        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, source)
            .await
            .unwrap();

        let ui_account = config
            .rpc_client
            .get_token_account(&source)
            .await
            .unwrap()
            .unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(100.0, TEST_DECIMALS);
        assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
        assert_eq!(ui_account.delegate, None);
        assert_eq!(ui_account.delegated_amount, None);
        let ui_account = config
            .rpc_client
            .get_token_account(&destination)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ui_account.token_amount.amount, "0");

        exec_test_cmd(
            &config,
            &[
                "spl-token",
                CommandName::Approve.into(),
                &source.to_string(),
                "10",
                &delegate.pubkey().to_string(),
                "--owner",
                fee_payer_keypair_file.path().to_str().unwrap(),
                "--fee-payer",
                fee_payer_keypair_file.path().to_str().unwrap(),
                "--program-id",
                &program_id.to_string(),
            ],
        )
        .await
        .unwrap();

        let ui_account = config
            .rpc_client
            .get_token_account(&source)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ui_account.delegate.unwrap(), delegate.pubkey().to_string());
        let amount = spl_token_2022::ui_amount_to_amount(10.0, TEST_DECIMALS);
        assert_eq!(
            ui_account.delegated_amount.unwrap().amount,
            format!("{amount}")
        );

        let result = exec_test_cmd(
            &config,
            &[
                "spl-token",
                CommandName::Transfer.into(),
                &token.to_string(),
                "10",
                &destination.to_string(),
                "--from",
                &source.to_string(),
                "--owner",
                delegate_keypair_file.path().to_str().unwrap(),
                "--fee-payer",
                fee_payer_keypair_file.path().to_str().unwrap(),
                "--program-id",
                &program_id.to_string(),
            ],
        )
        .await;
        result.unwrap();

        let ui_account = config
            .rpc_client
            .get_token_account(&source)
            .await
            .unwrap()
            .unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS);
        assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
        assert_eq!(ui_account.delegate, None);
        assert_eq!(ui_account.delegated_amount, None);
        let ui_account = config
            .rpc_client
            .get_token_account(&destination)
            .await
            .unwrap()
            .unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(10.0, TEST_DECIMALS);
        assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
    }
}

async fn burn(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let mut config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, source)
            .await
            .unwrap();

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Burn.into(),
                &source.to_string(),
                "10",
            ],
        )
        .await
        .unwrap();

        let account = config.rpc_client.get_account(&source).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS);
        assert_eq!(token_account.base.amount, amount);

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Burn.into(),
                &source.to_string(),
                "10",
                "--mint-address",
                &token.to_string(),
                "--mint-decimals",
                &format!("{}", TEST_DECIMALS),
            ],
        )
        .await
        .unwrap();

        let account = config.rpc_client.get_account(&source).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(80.0, TEST_DECIMALS);
        assert_eq!(token_account.base.amount, amount);

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Burn.into(),
                &source.to_string(),
                "ALL",
            ],
        )
        .await
        .unwrap();

        let account = config.rpc_client.get_account(&source).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(0.0, TEST_DECIMALS);
        assert_eq!(token_account.base.amount, amount);

        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Burn.into(),
                &source.to_string(),
                "10",
            ],
        )
        .await;
        assert!(result.is_err());

        // Use of the ALL keyword not supported with offline signing
        config.sign_only = true;
        let result = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Burn.into(),
                &source.to_string(),
                "ALL",
            ],
        )
        .await;
        assert!(result.is_err_and(|err| err.to_string().contains("ALL")));
    }
}

async fn burn_with_account_delegate(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);

        let token = create_token(&config, payer).await;
        let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
        let delegate = Keypair::new();

        let delegate_keypair_file = NamedTempFile::new().unwrap();
        write_keypair_file(&delegate, &delegate_keypair_file).unwrap();
        let fee_payer_keypair_file = NamedTempFile::new().unwrap();
        write_keypair_file(payer, &fee_payer_keypair_file).unwrap();

        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, source)
            .await
            .unwrap();

        let ui_account = config
            .rpc_client
            .get_token_account(&source)
            .await
            .unwrap()
            .unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(100.0, TEST_DECIMALS);
        assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
        assert_eq!(ui_account.delegate, None);
        assert_eq!(ui_account.delegated_amount, None);

        exec_test_cmd(
            &config,
            &[
                "spl-token",
                CommandName::Approve.into(),
                &source.to_string(),
                "10",
                &delegate.pubkey().to_string(),
                "--owner",
                fee_payer_keypair_file.path().to_str().unwrap(),
                "--fee-payer",
                fee_payer_keypair_file.path().to_str().unwrap(),
                "--program-id",
                &program_id.to_string(),
                "--mint-address",
                &token.to_string(),
                "--mint-decimals",
                &format!("{}", TEST_DECIMALS),
            ],
        )
        .await
        .unwrap();

        let ui_account = config
            .rpc_client
            .get_token_account(&source)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ui_account.delegate.unwrap(), delegate.pubkey().to_string());
        let amount = spl_token_2022::ui_amount_to_amount(10.0, TEST_DECIMALS);
        assert_eq!(
            ui_account.delegated_amount.unwrap().amount,
            format!("{amount}")
        );

        let result = exec_test_cmd(
            &config,
            &[
                "spl-token",
                CommandName::Burn.into(),
                &source.to_string(),
                "10",
                "--owner",
                delegate_keypair_file.path().to_str().unwrap(),
                "--fee-payer",
                fee_payer_keypair_file.path().to_str().unwrap(),
                "--program-id",
                &program_id.to_string(),
            ],
        )
        .await;
        result.unwrap();

        let ui_account = config
            .rpc_client
            .get_token_account(&source)
            .await
            .unwrap()
            .unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS);
        assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
        assert_eq!(ui_account.delegate, None);
        assert_eq!(ui_account.delegated_amount, None);
    }
}

async fn burn_with_permanent_delegate(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-permanent-delegate",
        ],
    )
    .await
    .unwrap();

    let permanent_delegate_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &permanent_delegate_keypair_file).unwrap();

    let unknown_owner = Keypair::new();
    let source =
        create_associated_account(&config, &unknown_owner, &token, &unknown_owner.pubkey()).await;
    let ui_amount = 100.0;

    mint_tokens(&config, payer, token, ui_amount, source)
        .await
        .unwrap();

    let ui_account = config
        .rpc_client
        .get_token_account(&source)
        .await
        .unwrap()
        .unwrap();

    let amount = spl_token_2022::ui_amount_to_amount(100.0, TEST_DECIMALS);
    assert_eq!(ui_account.token_amount.amount, format!("{amount}"));

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &source.to_string(),
            "10",
            "--owner",
            permanent_delegate_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let ui_account = config
        .rpc_client
        .get_token_account(&source)
        .await
        .unwrap()
        .unwrap();

    let amount = spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS);
    assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
}

async fn transfer_with_permanent_delegate(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-permanent-delegate",
        ],
    )
    .await
    .unwrap();

    let unknown_owner = Keypair::new();
    let source =
        create_associated_account(&config, &unknown_owner, &token, &unknown_owner.pubkey()).await;
    let destination = create_associated_account(&config, payer, &token, &payer.pubkey()).await;

    let permanent_delegate_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &permanent_delegate_keypair_file).unwrap();

    let ui_amount = 100.0;
    mint_tokens(&config, payer, token, ui_amount, source)
        .await
        .unwrap();

    let ui_account = config
        .rpc_client
        .get_token_account(&source)
        .await
        .unwrap()
        .unwrap();

    let amount = spl_token_2022::ui_amount_to_amount(100.0, TEST_DECIMALS);
    assert_eq!(ui_account.token_amount.amount, format!("{amount}"));

    let ui_account = config
        .rpc_client
        .get_token_account(&destination)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(ui_account.token_amount.amount, "0");

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &token.to_string(),
            "50",
            &destination.to_string(),
            "--from",
            &source.to_string(),
            "--owner",
            permanent_delegate_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let ui_account = config
        .rpc_client
        .get_token_account(&destination)
        .await
        .unwrap()
        .unwrap();

    let amount = spl_token_2022::ui_amount_to_amount(50.0, TEST_DECIMALS);
    assert_eq!(ui_account.token_amount.amount, format!("{amount}"));

    let ui_account = config
        .rpc_client
        .get_token_account(&source)
        .await
        .unwrap()
        .unwrap();

    let amount = spl_token_2022::ui_amount_to_amount(50.0, TEST_DECIMALS);
    assert_eq!(ui_account.token_amount.amount, format!("{amount}"));
}

async fn close_mint(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_pubkey = token.pubkey();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-close",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data);
    assert!(test_mint.is_ok());

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CloseMint.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await;
    assert!(account.is_err());
}

async fn required_transfer_memos(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let token = create_token(&config, payer).await;
    let destination_account = create_auxiliary_account(&config, payer, token).await;
    let token_account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;

    mint_tokens(&config, payer, token, 100.0, token_account)
        .await
        .unwrap();

    // enable works
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EnableRequiredTransferMemos.into(),
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();

    let extensions = StateWithExtensionsOwned::<Account>::unpack(
        config
            .rpc_client
            .get_account(&destination_account)
            .await
            .unwrap()
            .data,
    )
    .unwrap();
    let memo_transfer = extensions.get_extension::<MemoTransfer>().unwrap();
    let enabled: bool = memo_transfer.require_incoming_transfer_memos.into();
    assert!(enabled);

    // transfer requires a memo
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            "--from",
            &token_account.to_string(),
            &token.to_string(),
            "1",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap_err();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            "--from",
            &token_account.to_string(),
            // malicious compliance
            "--with-memo",
            "memo",
            &token.to_string(),
            "1",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();
    let account_data = config
        .rpc_client
        .get_account(&destination_account)
        .await
        .unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account_data.data).unwrap();
    assert_eq!(
        account_state.base.amount,
        spl_token_2022::ui_amount_to_amount(1.0, TEST_DECIMALS)
    );

    // disable works
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DisableRequiredTransferMemos.into(),
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();
    let extensions = StateWithExtensionsOwned::<Account>::unpack(
        config
            .rpc_client
            .get_account(&destination_account)
            .await
            .unwrap()
            .data,
    )
    .unwrap();
    let memo_transfer = extensions.get_extension::<MemoTransfer>().unwrap();
    let enabled: bool = memo_transfer.require_incoming_transfer_memos.into();
    assert!(!enabled);
}

async fn cpi_guard(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let token = create_token(&config, payer).await;
    let token_account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;

    // enable works
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EnableCpiGuard.into(),
            &token_account.to_string(),
        ],
    )
    .await
    .unwrap();
    let extensions = StateWithExtensionsOwned::<Account>::unpack(
        config
            .rpc_client
            .get_account(&token_account)
            .await
            .unwrap()
            .data,
    )
    .unwrap();
    let cpi_guard = extensions.get_extension::<CpiGuard>().unwrap();
    let enabled: bool = cpi_guard.lock_cpi.into();
    assert!(enabled);

    // disable works
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DisableCpiGuard.into(),
            &token_account.to_string(),
        ],
    )
    .await
    .unwrap();
    let extensions = StateWithExtensionsOwned::<Account>::unpack(
        config
            .rpc_client
            .get_account(&token_account)
            .await
            .unwrap()
            .data,
    )
    .unwrap();
    let cpi_guard = extensions.get_extension::<CpiGuard>().unwrap();
    let enabled: bool = cpi_guard.lock_cpi.into();
    assert!(!enabled);
}

async fn immutable_accounts(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let token = create_token(&config, payer).await;
    let new_owner = Keypair::new().pubkey();
    let native_mint = *Token::new_native(
        config.program_client.clone(),
        &program_id,
        config.fee_payer().unwrap().clone(),
    )
    .get_address();

    // cannot reassign an ata
    let account = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &account.to_string(),
            "owner",
            &new_owner.to_string(),
        ],
    )
    .await;
    result.unwrap_err();

    // immutable works for create-account
    let aux_account = Keypair::new();
    let aux_pubkey = aux_account.pubkey();
    let aux_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&aux_account, &aux_keypair_file).unwrap();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateAccount.into(),
            &token.to_string(),
            aux_keypair_file.path().to_str().unwrap(),
            "--immutable",
        ],
    )
    .await
    .unwrap();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &aux_pubkey.to_string(),
            "owner",
            &new_owner.to_string(),
        ],
    )
    .await;
    result.unwrap_err();

    // immutable works for wrap
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Wrap.into(),
            "--create-aux-account",
            "--immutable",
            "0.5",
        ],
    )
    .await
    .unwrap();

    let accounts = config
        .rpc_client
        .get_token_accounts_by_owner(&payer.pubkey(), TokenAccountsFilter::Mint(native_mint))
        .await
        .unwrap();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &accounts[0].pubkey,
            "owner",
            &new_owner.to_string(),
        ],
    )
    .await;
    result.unwrap_err();
}

async fn non_transferable(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-non-transferable",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    assert!(test_mint.get_extension::<NonTransferable>().is_ok());

    let associated_account =
        create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;
    let aux_account = create_auxiliary_account(&config, payer, token_pubkey).await;
    mint_tokens(&config, payer, token_pubkey, 100.0, associated_account)
        .await
        .unwrap();

    // transfer not allowed
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            "--from",
            &associated_account.to_string(),
            &token_pubkey.to_string(),
            "1",
            &aux_account.to_string(),
        ],
    )
    .await
    .unwrap_err();
}

async fn default_account_state(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-freeze",
            "--default-account-state",
            "frozen",
        ],
    )
    .await
    .unwrap();

    let mint_account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint = StateWithExtensionsOwned::<Mint>::unpack(mint_account.data).unwrap();
    let extension = mint.get_extension::<DefaultAccountState>().unwrap();
    assert_eq!(extension.state, u8::from(AccountState::Frozen));

    let frozen_account =
        create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;
    let token_account = config
        .rpc_client
        .get_account(&frozen_account)
        .await
        .unwrap();
    let account = StateWithExtensionsOwned::<Account>::unpack(token_account.data).unwrap();
    assert_eq!(account.base.state, AccountState::Frozen);

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateDefaultAccountState.into(),
            &token_pubkey.to_string(),
            "initialized",
        ],
    )
    .await
    .unwrap();
    let unfrozen_account = create_auxiliary_account(&config, payer, token_pubkey).await;
    let token_account = config
        .rpc_client
        .get_account(&unfrozen_account)
        .await
        .unwrap();
    let account = StateWithExtensionsOwned::<Account>::unpack(token_account.data).unwrap();
    assert_eq!(account.base.state, AccountState::Initialized);
}

async fn transfer_fee(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let transfer_fee_basis_points = 100;
    let maximum_fee = 10_000_000_000;

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--transfer-fee",
            &transfer_fee_basis_points.to_string(),
            &maximum_fee.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<TransferFeeConfig>().unwrap();
    assert_eq!(
        u16::from(extension.older_transfer_fee.transfer_fee_basis_points),
        transfer_fee_basis_points
    );
    assert_eq!(
        u64::from(extension.older_transfer_fee.maximum_fee),
        maximum_fee
    );
    assert_eq!(
        u16::from(extension.newer_transfer_fee.transfer_fee_basis_points),
        transfer_fee_basis_points
    );
    assert_eq!(
        u64::from(extension.newer_transfer_fee.maximum_fee),
        maximum_fee
    );

    let total_amount = 1000.0;
    let transfer_amount = 100.0;
    let token_account =
        create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;
    let source_account = create_auxiliary_account(&config, payer, token_pubkey).await;
    mint_tokens(&config, payer, token_pubkey, total_amount, source_account)
        .await
        .unwrap();

    // withdraw from account directly
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            "--from",
            &source_account.to_string(),
            &token_pubkey.to_string(),
            &transfer_amount.to_string(),
            &token_account.to_string(),
            "--expected-fee",
            "1",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state.get_extension::<TransferFeeAmount>().unwrap();
    let withheld_amount =
        spl_token_2022::amount_to_ui_amount(u64::from(extension.withheld_amount), TEST_DECIMALS);
    assert_eq!(withheld_amount, 1.0);

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawWithheldTokens.into(),
            &token_account.to_string(),
            &token_account.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state.get_extension::<TransferFeeAmount>().unwrap();
    assert_eq!(u64::from(extension.withheld_amount), 0);

    // withdraw from mint after account closure
    // gather fees
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            "--from",
            &source_account.to_string(),
            &token_pubkey.to_string(),
            &(total_amount - transfer_amount).to_string(),
            &token_account.to_string(),
            "--expected-fee",
            "9",
        ],
    )
    .await
    .unwrap();

    // burn tokens
    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let burn_amount = spl_token_2022::amount_to_ui_amount(account_state.base.amount, TEST_DECIMALS);
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &token_account.to_string(),
            &burn_amount.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state.get_extension::<TransferFeeAmount>().unwrap();
    let withheld_amount =
        spl_token_2022::amount_to_ui_amount(u64::from(extension.withheld_amount), TEST_DECIMALS);
    assert_eq!(withheld_amount, 9.0);

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Close.into(),
            "--address",
            &token_account.to_string(),
            "--recipient",
            &payer.pubkey().to_string(),
        ],
    )
    .await
    .unwrap();

    let mint = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint.data).unwrap();
    let extension = mint_state.get_extension::<TransferFeeConfig>().unwrap();
    let withheld_amount =
        spl_token_2022::amount_to_ui_amount(u64::from(extension.withheld_amount), TEST_DECIMALS);
    assert_eq!(withheld_amount, 9.0);

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawWithheldTokens.into(),
            &source_account.to_string(),
            "--include-mint",
        ],
    )
    .await
    .unwrap();

    let mint = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint.data).unwrap();
    let extension = mint_state.get_extension::<TransferFeeConfig>().unwrap();
    assert_eq!(u64::from(extension.withheld_amount), 0);

    // set the transfer fee
    let new_transfer_fee_basis_points = 800;
    let new_maximum_fee = 5_000_000.0;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::SetTransferFee.into(),
            &token_pubkey.to_string(),
            &new_transfer_fee_basis_points.to_string(),
            &new_maximum_fee.to_string(),
        ],
    )
    .await
    .unwrap();

    let mint = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint.data).unwrap();
    let extension = mint_state.get_extension::<TransferFeeConfig>().unwrap();
    assert_eq!(
        u16::from(extension.newer_transfer_fee.transfer_fee_basis_points),
        new_transfer_fee_basis_points
    );
    let new_maximum_fee = spl_token_2022::ui_amount_to_amount(new_maximum_fee, TEST_DECIMALS);
    assert_eq!(
        u64::from(extension.newer_transfer_fee.maximum_fee),
        new_maximum_fee
    );

    // disable transfer fee authority
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            "--disable",
            &token_pubkey.to_string(),
            "transfer-fee-config",
        ],
    )
    .await
    .unwrap();

    let mint = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint.data).unwrap();
    let extension = mint_state.get_extension::<TransferFeeConfig>().unwrap();

    assert_eq!(
        Option::<Pubkey>::from(extension.transfer_fee_config_authority),
        None,
    );

    // disable withdraw withheld authority
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            "--disable",
            &token_pubkey.to_string(),
            "withheld-withdraw",
        ],
    )
    .await
    .unwrap();

    let mint = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint.data).unwrap();
    let extension = mint_state.get_extension::<TransferFeeConfig>().unwrap();

    assert_eq!(
        Option::<Pubkey>::from(extension.withdraw_withheld_authority),
        None,
    );
}

async fn transfer_fee_basis_point(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let transfer_fee_basis_points = 100;
    let maximum_fee = 1.2;
    let decimal = 9;

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--transfer-fee-basis-points",
            &transfer_fee_basis_points.to_string(),
            "--transfer-fee-maximum-fee",
            &maximum_fee.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<TransferFeeConfig>().unwrap();
    assert_eq!(
        u16::from(extension.older_transfer_fee.transfer_fee_basis_points),
        transfer_fee_basis_points
    );
    assert_eq!(
        u64::from(extension.older_transfer_fee.maximum_fee),
        (maximum_fee * i32::pow(10, decimal) as f64) as u64
    );
    assert_eq!(
        u16::from(extension.newer_transfer_fee.transfer_fee_basis_points),
        transfer_fee_basis_points
    );
    assert_eq!(
        u64::from(extension.newer_transfer_fee.maximum_fee),
        (maximum_fee * i32::pow(10, decimal) as f64) as u64
    );
}

async fn configure_confidential_transfer_with_registry(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let mut config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let mint = Keypair::new();
    let mint_file = NamedTempFile::new().unwrap();
    write_keypair_file(&mint, &mint_file).unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            mint_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
        ],
    )
    .await
    .unwrap();

    // Match the registry client's test wallet to keep the PDA bump search reproducible.
    let owner = Keypair::new_from_array([42; 32]);
    let (elgamal_keypair, aes_key) = derive_confidential_keys(&owner).unwrap();
    let registry = spl_elgamal_registry_interface::get_elgamal_registry_address(
        &owner.pubkey(),
        &spl_elgamal_registry_interface::id(),
    );
    let proof = build_pubkey_validity_proof_data(&elgamal_keypair).unwrap();
    let rent = config
        .rpc_client
        .get_minimum_balance_for_rent_exemption(
            spl_elgamal_registry_interface::state::ELGAMAL_REGISTRY_ACCOUNT_LEN,
        )
        .await
        .unwrap();
    let mut instructions = vec![system_instruction::transfer(
        &payer.pubkey(),
        &registry,
        rent,
    )];
    instructions.extend(
        spl_elgamal_registry_interface::instruction::create_registry(
            &owner.pubkey(),
            ProofLocation::InstructionOffset(1.try_into().unwrap(), &proof),
        )
        .unwrap(),
    );
    let tx = Transaction::new_signed_with_payer(
        &instructions,
        Some(&payer.pubkey()),
        &[payer, &owner],
        config.rpc_client.get_latest_blockhash().await.unwrap(),
    );
    config
        .rpc_client
        .send_and_confirm_transaction(&tx)
        .await
        .unwrap();

    let account = create_associated_account(&config, payer, &mint.pubkey(), &owner.pubkey()).await;
    let before = config.rpc_client.get_account(&account).await.unwrap();
    let wrong_owner_account = create_auxiliary_account(&config, payer, mint.pubkey()).await;
    let token = Token::new(
        config.program_client.clone(),
        &config.program_id,
        &mint.pubkey(),
        None,
        config.fee_payer().unwrap(),
    );
    let preallocated = Keypair::new();
    token
        .create_auxiliary_token_account_with_extension_space(
            &preallocated,
            &owner.pubkey(),
            vec![ExtensionType::ConfidentialTransferAccount],
        )
        .await
        .unwrap();
    let preallocated_len = config
        .rpc_client
        .get_account(&preallocated.pubkey())
        .await
        .unwrap()
        .data
        .len();

    // Only the fee payer is available when configuring through the registry.
    config.default_signer = None;
    for (account, registry) in [
        (account, Pubkey::new_unique()),
        (account, payer.pubkey()),
        (wrong_owner_account, registry),
    ] {
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::ConfigureConfidentialTransferAccount.into(),
                "--address",
                &account.to_string(),
                "--elgamal-registry",
                &registry.to_string(),
            ],
        )
        .await
        .unwrap_err();
    }
    assert_eq!(
        config.rpc_client.get_account(&account).await.unwrap().data,
        before.data
    );

    let payer_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &payer_file).unwrap();
    let output = exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &mint.pubkey().to_string(),
            "--owner",
            &owner.pubkey().to_string(),
            "--elgamal-registry",
            &registry.to_string(),
            "--fee-payer",
            payer_file.path().to_str().unwrap(),
            "--program-2022",
            "--output",
            "json-compact",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert!(value["signature"].as_str().is_some());

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            "--address",
            &preallocated.pubkey().to_string(),
            "--elgamal-registry",
            &registry.to_string(),
        ],
    )
    .await
    .unwrap();

    for address in [account, preallocated.pubkey()] {
        let configured = config.rpc_client.get_account(&address).await.unwrap();
        if address == account {
            assert!(configured.data.len() > before.data.len());
            assert!(configured.lamports > before.lamports);
        } else {
            assert_eq!(configured.data.len(), preallocated_len);
        }
        let state = StateWithExtensionsOwned::<Account>::unpack(configured.data).unwrap();
        let extension = state
            .get_extension::<ConfidentialTransferAccount>()
            .unwrap();
        assert_eq!(extension.elgamal_pubkey, (*elgamal_keypair.pubkey()).into());
        assert!(extension.approved.is_approved());
        assert!(bool::from(extension.allow_confidential_credits));
        assert_eq!(
            u64::from(extension.maximum_pending_balance_credit_counter),
            65536
        );
        assert_eq!(extension.available_balance, PodElGamalCiphertext::default());
        assert_eq!(
            extension.decryptable_available_balance,
            PodAeCiphertext::default()
        );
    }

    config.default_signer = Some(Arc::new(clone_keypair(payer)));
    mint_tokens(&config, payer, mint.pubkey(), 2.0, account)
        .await
        .unwrap();
    config.default_signer = Some(Arc::new(clone_keypair(&owner)));

    // Apply once from the registry's initial state, then with an existing balance.
    for expected_balance in [1.0, 2.0] {
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::DepositConfidentialTokens.into(),
                &mint.pubkey().to_string(),
                "1",
            ],
        )
        .await
        .unwrap();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::ApplyPendingBalance.into(),
                &mint.pubkey().to_string(),
            ],
        )
        .await
        .unwrap();

        let updated = config.rpc_client.get_account(&account).await.unwrap();
        let state = StateWithExtensionsOwned::<Account>::unpack(updated.data).unwrap();
        let extension = state
            .get_extension::<ConfidentialTransferAccount>()
            .unwrap();
        let expected_amount = spl_token_2022::ui_amount_to_amount(expected_balance, TEST_DECIMALS);
        assert_eq!(
            aes_key.decrypt(&extension.decryptable_available_balance.try_into().unwrap()),
            Some(expected_amount)
        );
        assert_eq!(
            elgamal_keypair
                .secret()
                .decrypt_u32(&extension.available_balance.try_into().unwrap()),
            Some(expected_amount)
        );
        assert_eq!(u64::from(extension.pending_balance_credit_counter), 0);
    }

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawConfidentialTokens.into(),
            &mint.pubkey().to_string(),
            "2",
        ],
    )
    .await
    .unwrap();
    let withdrawn = config.rpc_client.get_account(&account).await.unwrap();
    let state = StateWithExtensionsOwned::<Account>::unpack(withdrawn.data).unwrap();
    assert_eq!(
        state.base.amount,
        spl_token_2022::ui_amount_to_amount(2.0, TEST_DECIMALS)
    );
    let extension = state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert_eq!(
        aes_key.decrypt(&extension.decryptable_available_balance.try_into().unwrap()),
        Some(0)
    );
    assert_eq!(
        elgamal_keypair
            .secret()
            .decrypt_u32(&extension.available_balance.try_into().unwrap()),
        Some(0)
    );
}

async fn approve_confidential_transfer_account(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "manual",
        ],
    )
    .await
    .unwrap();

    // The account owner and confidential transfer mint authority are distinct.
    let owner = Keypair::new();
    let token_account =
        create_associated_account(&config, payer, &token_pubkey, &owner.pubkey()).await;
    let mut owner_config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    owner_config.default_signer = Some(Arc::new(clone_keypair(&owner)));
    process_test_command(
        &owner_config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(!extension.approved.is_approved());

    // The account owner's signature cannot approve the account.
    process_test_command(
        &owner_config,
        payer,
        &[
            "spl-token",
            CommandName::ApproveConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap_err();

    // Select the owner's associated account without requiring the owner to sign.
    let authority_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &authority_keypair_file).unwrap();
    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::ApproveConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
            "--owner",
            &owner.pubkey().to_string(),
            "--confidential-transfer-authority",
            authority_keypair_file.path().to_str().unwrap(),
            "--fee-payer",
            authority_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(extension.approved.is_approved());

    // Explicit account selection also supports the default authority signer.
    let auxiliary_account = create_auxiliary_account(&config, payer, token_pubkey).await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApproveConfidentialTransferAccount.into(),
            "--address",
            &auxiliary_account.to_string(),
        ],
    )
    .await
    .unwrap_err(); // confidential transfers must be configured first

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            "--address",
            &auxiliary_account.to_string(),
        ],
    )
    .await
    .unwrap();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApproveConfidentialTransferAccount.into(),
            "--address",
            &auxiliary_account.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config
        .rpc_client
        .get_account(&auxiliary_account)
        .await
        .unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(extension.approved.is_approved());
}

async fn configure_confidential_transfer_partial_failure(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let mut config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    // The subprocess reads at confirmed commitment. Wait for fixture transactions
    // at the same commitment before invoking it.
    let rpc_client = Arc::new(RpcClient::new_with_commitment(
        test_validator.rpc_url(),
        CommitmentConfig::confirmed(),
    ));
    config.rpc_client = rpc_client.clone();
    config.program_client = Arc::new(ProgramRpcClient::new(
        rpc_client,
        ProgramRpcClientSendTransaction,
    ));
    let payer_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &payer_file).unwrap();
    let cli_config_file = processed_cli_config_file();
    // Reallocation succeeds, but configuration fails because this mint does not
    // support confidential transfers.
    let mint = create_token(&config, payer).await;
    for format in [Some("json"), Some("json-compact"), None] {
        let account = create_auxiliary_account(&config, payer, mint).await;
        let original_len = config
            .rpc_client
            .get_account(&account)
            .await
            .unwrap()
            .data
            .len();
        let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin!("spl-token"));
        command.args([
            "--url",
            &test_validator.rpc_url(),
            "--config",
            cli_config_file.path().to_str().unwrap(),
            "--program-2022",
            "--fee-payer",
            payer_file.path().to_str().unwrap(),
            "configure-confidential-transfer-account",
            "--address",
            &account.to_string(),
            "--owner",
            payer_file.path().to_str().unwrap(),
        ]);
        if let Some(format) = format {
            command.args(["--output", format]);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        if format.is_none() {
            let stdout = String::from_utf8(output.stdout).unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stdout.contains("Confirmed:"));
            assert!(!stdout.lines().any(|line| line.starts_with("Error:")));
            assert_eq!(
                stderr
                    .lines()
                    .filter(|line| line.starts_with("Error:"))
                    .count(),
                1,
                "{stderr}",
            );
            continue;
        }
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {output:?}"));
        assert!(!value["error"].as_str().unwrap().is_empty());
        let transactions = value["transactions"].as_array().unwrap();
        assert_eq!(transactions.len(), 2);
        assert_eq!(transactions[0]["status"], "confirmed");
        assert_eq!(transactions[1]["status"], "unknown");
        assert!(transactions[1]["error"].as_str().is_some());
        let signature = transactions[0]["signature"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let mut status = None;
        for _ in 0..50 {
            status = config
                .rpc_client
                .get_signature_status(&signature)
                .await
                .unwrap();
            if status.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(status, Some(Ok(())));
        assert!(
            config
                .rpc_client
                .get_account(&account)
                .await
                .unwrap()
                .data
                .len()
                > original_len
        );
    }
}

async fn empty_confidential_transfer_account(test_validator: &TestValidator, payer: &Keypair) {
    use solana_zk_sdk_pod::encryption::elgamal::PodElGamalCiphertext;

    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let owner_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &owner_keypair_file).unwrap();

    for use_associated_account in [true, false] {
        let token = Keypair::new();
        let token_keypair_file = NamedTempFile::new().unwrap();
        write_keypair_file(&token, &token_keypair_file).unwrap();
        let token_pubkey = token.pubkey();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::CreateToken.into(),
                token_keypair_file.path().to_str().unwrap(),
                "--enable-confidential-transfers",
                "auto",
            ],
        )
        .await
        .unwrap();

        let token_account = if use_associated_account {
            create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await
        } else {
            create_auxiliary_account(&config, payer, token_pubkey).await
        };
        let token_address = token_pubkey.to_string();
        let account_address = token_account.to_string();
        let empty_args = if use_associated_account {
            vec![
                "spl-token",
                CommandName::EmptyConfidentialTransferAccount.into(),
                &token_address,
            ]
        } else {
            vec![
                "spl-token",
                CommandName::EmptyConfidentialTransferAccount.into(),
                "--address",
                &account_address,
            ]
        };

        process_test_command(&config, payer, &empty_args)
            .await
            .unwrap_err(); // confidential transfers must be configured first

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::ConfigureConfidentialTransferAccount.into(),
                "--address",
                &account_address,
            ],
        )
        .await
        .unwrap();

        mint_tokens(&config, payer, token_pubkey, 100.0, token_account)
            .await
            .unwrap();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::DepositConfidentialTokens.into(),
                &token_address,
                "100",
                "--address",
                &account_address,
            ],
        )
        .await
        .unwrap();

        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::ApplyPendingBalance.into(),
                "--address",
                &account_address,
            ],
        )
        .await
        .unwrap();

        // EmptyAccount cannot clear a nonzero available balance.
        process_test_command(&config, payer, &empty_args)
            .await
            .unwrap_err();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::WithdrawConfidentialTokens.into(),
                &token_address,
                "100",
                "--address",
                &account_address,
            ],
        )
        .await
        .unwrap();

        // A new pending deposit prevents emptying even with a valid zero proof
        // for the available balance.
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::DepositConfidentialTokens.into(),
                &token_address,
                "1",
                "--address",
                &account_address,
            ],
        )
        .await
        .unwrap();
        process_test_command(&config, payer, &empty_args)
            .await
            .unwrap_err();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::ApplyPendingBalance.into(),
                "--address",
                &account_address,
            ],
        )
        .await
        .unwrap();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::WithdrawConfidentialTokens.into(),
                &token_address,
                "1",
                "--address",
                &account_address,
            ],
        )
        .await
        .unwrap();

        // Remove the withdrawn public balance before attempting to close.
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Burn.into(),
                &account_address,
                "ALL",
            ],
        )
        .await
        .unwrap();

        let account = config.rpc_client.get_account(&token_account).await.unwrap();
        let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        assert_eq!(account_state.base.amount, 0);
        let extension = account_state
            .get_extension::<ConfidentialTransferAccount>()
            .unwrap();
        // A withdrawn balance encrypts zero but is not the all-zero ciphertext.
        assert_ne!(extension.available_balance, PodElGamalCiphertext::default());
        assert!(extension.closable().is_err());

        let close_authority = Keypair::new();
        let close_authority_keypair_file = NamedTempFile::new().unwrap();
        write_keypair_file(&close_authority, &close_authority_keypair_file).unwrap();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Authorize.into(),
                &account_address,
                "close",
                &close_authority.pubkey().to_string(),
                "--force",
            ],
        )
        .await
        .unwrap();

        let close_args = [
            "spl-token",
            CommandName::Close.into(),
            "--address",
            &account_address,
            "--close-authority",
            close_authority_keypair_file.path().to_str().unwrap(),
        ];
        process_test_command(&config, payer, &close_args)
            .await
            .unwrap_err();

        // The close authority cannot generate the account owner's empty proof.
        exec_test_cmd(
            &config,
            &[
                "spl-token",
                CommandName::EmptyConfidentialTransferAccount.into(),
                "--address",
                &account_address,
                "--owner",
                close_authority_keypair_file.path().to_str().unwrap(),
                "--fee-payer",
                owner_keypair_file.path().to_str().unwrap(),
            ],
        )
        .await
        .unwrap_err();

        let mut owner_empty_args = empty_args.clone();
        owner_empty_args
            .extend_from_slice(&["--owner", owner_keypair_file.path().to_str().unwrap()]);
        exec_test_cmd(&config, &owner_empty_args).await.unwrap();

        let account = config.rpc_client.get_account(&token_account).await.unwrap();
        let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        let extension = account_state
            .get_extension::<ConfidentialTransferAccount>()
            .unwrap();
        assert_eq!(extension.available_balance, PodElGamalCiphertext::default());
        extension.closable().unwrap();

        // Closing remains a separate operation authorized by the close authority.
        process_test_command(&config, payer, &close_args)
            .await
            .unwrap();
        config
            .rpc_client
            .get_account(&token_account)
            .await
            .unwrap_err();
    }
}

async fn confidential_transfer(test_validator: &TestValidator, payer: &Keypair) {
    use {
        solana_message::Message,
        solana_zk_elgamal_proof_interface::{
            proof_data::{
                BatchedGroupedCiphertext3HandlesValidityProofContext, BatchedRangeProofContext,
                BatchedRangeProofU128Data, CiphertextCommitmentEqualityProofContext,
            },
            state::ProofContextState,
        },
        solana_zk_sdk::encryption::elgamal::ElGamalKeypair,
        spl_record::state::RecordData,
    };

    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let payer_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &payer_file).unwrap();
    let cli_config_file = processed_cli_config_file();

    // create token with confidential transfers enabled
    let auto_approve = false;
    let confidential_transfer_mint_authority = payer.pubkey();

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "manual",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint
        .get_extension::<ConfidentialTransferMint>()
        .unwrap();

    assert_eq!(
        Option::<Pubkey>::from(extension.authority),
        Some(confidential_transfer_mint_authority),
    );
    assert_eq!(
        bool::from(extension.auto_approve_new_accounts),
        auto_approve,
    );
    assert_eq!(
        Option::<PodElGamalPubkey>::from(extension.auditor_elgamal_pubkey),
        None,
    );

    // update confidential transfer mint settings
    let auditor_keypair = ElGamalKeypair::new_rand();
    let auditor_pubkey: PodElGamalPubkey = (*auditor_keypair.pubkey()).into();
    let new_auto_approve = true;

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateConfidentialTransferSettings.into(),
            &token_pubkey.to_string(),
            "--auditor-pubkey",
            &auditor_pubkey.to_string(),
            "--approve-policy",
            "auto",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint
        .get_extension::<ConfidentialTransferMint>()
        .unwrap();

    assert_eq!(
        bool::from(extension.auto_approve_new_accounts),
        new_auto_approve,
    );
    assert_eq!(
        Option::<PodElGamalPubkey>::from(extension.auditor_elgamal_pubkey),
        Some(auditor_pubkey),
    );

    // create a confidential transfer account
    let token_account =
        create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;

    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(
        &output,
        &[
            "reallocate account",
            "configure confidential transfer account",
        ],
    );

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(extension.approved.is_approved());
    assert!(bool::from(extension.allow_confidential_credits));
    assert!(bool::from(extension.allow_non_confidential_credits));

    // disable and enable confidential transfers for an account
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DisableConfidentialCredits.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(!bool::from(extension.allow_confidential_credits));

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EnableConfidentialCredits.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(bool::from(extension.allow_confidential_credits));

    // disable and enable non-confidential transfers for an account
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DisableNonConfidentialCredits.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(!bool::from(extension.allow_non_confidential_credits));

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EnableNonConfidentialCredits.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let account_state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = account_state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert!(bool::from(extension.allow_non_confidential_credits));

    // deposit confidential tokens
    let deposit_amount = 100.0;
    mint_tokens(&config, payer, token_pubkey, deposit_amount, token_account)
        .await
        .unwrap();

    // The public amount and confidential fields in this result are parsed from
    // the same account data snapshot.
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &token_account.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(value["uiAmount"], deposit_amount);
    assert_eq!(
        value["decryptedConfidentialBalances"]["pendingBalance"]["uiAmount"],
        0.0
    );

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DepositConfidentialTokens.into(),
            &token_pubkey.to_string(),
            &deposit_amount.to_string(),
        ],
    )
    .await
    .unwrap();

    // A balance query still returns the public amount without `--decrypt`.
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &token_account.to_string(),
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(value["uiAmount"], 0.0);
    assert!(value.get("decryptedConfidentialBalances").is_none());

    // Simulate a public-balance RPC response from before the deposit while
    // returning the account state after the deposit. The decrypted query must
    // use the public amount from the latter account snapshot.
    let token_account_snapshot = config.rpc_client.get_account(&token_account).await.unwrap();
    let mint_snapshot = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mut snapshot_config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    snapshot_config.rpc_client = Arc::new(RpcClient::new_mock_with_mocks_map(
        "succeeds",
        vec![
            (
                RpcRequest::GetTokenAccountBalance,
                serde_json::json!({
                    "context": { "slot": 1 },
                    "value": {
                        "amount": "100000000000",
                        "decimals": 9,
                        "uiAmount": 100.0,
                        "uiAmountString": "100"
                    }
                }),
            ),
            (
                RpcRequest::GetAccountInfo,
                mock_account_info_response(&token_account, &token_account_snapshot),
            ),
            (
                RpcRequest::GetAccountInfo,
                mock_account_info_response(&token_pubkey, &mint_snapshot),
            ),
        ]
        .into_iter()
        .collect(),
    ));
    snapshot_config.program_client = Arc::new(ProgramRpcClient::new(
        snapshot_config.rpc_client.clone(),
        ProgramRpcClientSendTransaction,
    ));

    // With `--decrypt`, the public amount and pending confidential balance
    // come from the same account snapshot.
    let result = process_test_command(
        &snapshot_config,
        payer,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &token_account.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(value["uiAmount"], 0.0);
    assert_eq!(
        value["decryptedConfidentialBalances"]["pendingBalance"]["uiAmount"],
        deposit_amount
    );

    // decrypted balances: deposit is pending until applied
    assert_eq!(
        decrypted_confidential_balances(&config, payer, &token_account).await,
        (deposit_amount, 0.0)
    );

    // apply pending balance
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    assert_eq!(
        decrypted_confidential_balances(&config, payer, &token_account).await,
        (0.0, deposit_amount)
    );

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &token_account.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        deposit_amount
    );

    // decrypting with a keypair that did not configure the account fails
    let wrong_owner = Keypair::new();
    let wrong_owner_config = test_config_with_default_signer(
        test_validator,
        &wrong_owner,
        &spl_token_2022_interface::id(),
    );
    let result = process_test_command(
        &wrong_owner_config,
        &wrong_owner,
        &[
            "spl-token",
            CommandName::Display.into(),
            &token_account.to_string(),
            "--decrypt",
        ],
    )
    .await;
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("does not match the encryption key"));

    let result = process_test_command(
        &wrong_owner_config,
        &wrong_owner,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &token_account.to_string(),
            "--decrypt",
        ],
    )
    .await;
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("does not match the encryption key"));

    // An explicit owner overrides the default signer for decryption.
    let owner_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &owner_file).unwrap();
    let result = exec_test_cmd(
        &wrong_owner_config,
        &[
            "spl-token",
            CommandName::Display.into(),
            &token_account.to_string(),
            "--decrypt",
            "--owner",
            owner_file.path().to_str().unwrap(),
            "--output",
            "json-compact",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        deposit_amount,
    );

    let result = exec_test_cmd(
        &wrong_owner_config,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &token_account.to_string(),
            "--decrypt",
            "--owner",
            owner_file.path().to_str().unwrap(),
            "--output",
            "json-compact",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        deposit_amount,
    );

    // Explicit encryption key files can decrypt without the matching signer.
    let (elgamal_keypair, aes_key) = derive_confidential_keys(payer).unwrap();
    let elgamal_keypair_file = NamedTempFile::new().unwrap();
    elgamal_keypair
        .write_json_file(elgamal_keypair_file.path())
        .unwrap();
    let aes_key_file = NamedTempFile::new().unwrap();
    aes_key.write_to_file(aes_key_file.path()).unwrap();
    let result = exec_test_cmd(
        &wrong_owner_config,
        &[
            "spl-token",
            CommandName::Balance.into(),
            &token_pubkey.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            aes_key_file.path().to_str().unwrap(),
            "--owner",
            &payer.pubkey().to_string(),
            "--output",
            "json-compact",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        deposit_amount,
    );

    let result = exec_test_cmd(
        &wrong_owner_config,
        &[
            "spl-token",
            CommandName::Display.into(),
            &token_account.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            aes_key_file.path().to_str().unwrap(),
            "--output",
            "json-compact",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        deposit_amount,
    );

    // display without `--decrypt` does not include decrypted balances
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Display.into(),
            &token_account.to_string(),
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert!(value.get("decryptedConfidentialBalances").is_none());

    // confidential transfer
    let destination_account = create_auxiliary_account(&config, payer, token_pubkey).await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            "--address",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap(); // configure destination account for confidential transfers first

    let transfer_amount = 50.0;
    // Reject the transfer after its proof accounts have been created.
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DisableConfidentialCredits.into(),
            "--address",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();
    let output = std::process::Command::new(assert_cmd::cargo::cargo_bin!("spl-token"))
        .args([
            "--url",
            &test_validator.rpc_url(),
            "--config",
            cli_config_file.path().to_str().unwrap(),
            "--program-2022",
            "--output",
            "json",
            "--fee-payer",
            payer_file.path().to_str().unwrap(),
            "transfer",
            &token_pubkey.to_string(),
            &transfer_amount.to_string(),
            &destination_account.to_string(),
            "--confidential",
            "--owner",
            payer_file.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    let transactions = report["transactions"].as_array().unwrap();
    // Five confirmed setup transactions precede the rejected transfer request.
    assert_eq!(transactions.len(), 6);
    assert_eq!(transactions[5]["status"], "unknown");
    assert!(transactions[5]["error"].as_str().is_some());
    for transaction in &transactions[..5] {
        assert_eq!(transaction["status"], "confirmed");
        let signature = transaction["signature"].as_str().unwrap().parse().unwrap();
        assert_eq!(
            config
                .rpc_client
                .get_signature_status(&signature)
                .await
                .unwrap(),
            Some(Ok(()))
        );
    }
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EnableConfidentialCredits.into(),
            "--address",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();

    // Fund setup and transfer, but leave no SOL to pay for proof-account cleanup.
    // A fixed priority fee keeps the payer rent-exempt until the transfer drains it.
    let cleanup_fee_payer = Keypair::new();
    let cleanup_fee_payer_file = NamedTempFile::new().unwrap();
    write_keypair_file(&cleanup_fee_payer, &cleanup_fee_payer_file).unwrap();
    let blockhash = config.rpc_client.get_latest_blockhash().await.unwrap();
    let signature_fee = config
        .rpc_client
        .get_fee_for_message(&Message::new_with_blockhash(
            &[],
            Some(&cleanup_fee_payer.pubkey()),
            &blockhash,
        ))
        .await
        .unwrap();
    // Four account creations (two signers each), one record write (one signer),
    // and the transfer (fee payer and token owner): six transactions, 11 signatures.
    let mut funding = 11 * signature_fee + 6 * 1_400_000;
    for space in [
        size_of::<ProofContextState<CiphertextCommitmentEqualityProofContext>>(),
        size_of::<ProofContextState<BatchedGroupedCiphertext3HandlesValidityProofContext>>(),
        size_of::<ProofContextState<BatchedRangeProofContext>>(),
        size_of::<BatchedRangeProofU128Data>() + RecordData::WRITABLE_START_INDEX,
    ] {
        funding += config
            .rpc_client
            .get_minimum_balance_for_rent_exemption(space)
            .await
            .unwrap();
    }
    let funding_transaction = Transaction::new_signed_with_payer(
        &[system_instruction::transfer(
            &payer.pubkey(),
            &cleanup_fee_payer.pubkey(),
            funding,
        )],
        Some(&payer.pubkey()),
        &[payer],
        blockhash,
    );
    config
        .rpc_client
        .send_and_confirm_transaction(&funding_transaction)
        .await
        .unwrap();
    let output = std::process::Command::new(assert_cmd::cargo::cargo_bin!("spl-token"))
        .args([
            "--url",
            &test_validator.rpc_url(),
            "--config",
            cli_config_file.path().to_str().unwrap(),
            "--program-2022",
            "--output",
            "json-compact",
            "--fee-payer",
            cleanup_fee_payer_file.path().to_str().unwrap(),
            "--with-compute-unit-limit",
            "1400000",
            "--with-compute-unit-price",
            "1000000",
            "transfer",
            &token_pubkey.to_string(),
            &transfer_amount.to_string(),
            &destination_account.to_string(),
            "--confidential",
            "--owner",
            payer_file.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    assert!(!report["error"].as_str().unwrap().is_empty());
    let transactions = report["transactions"].as_array().unwrap();
    assert!(transactions.len() > 6, "{report}");
    for transaction in &transactions[..6] {
        assert_eq!(transaction["status"], "confirmed");
    }
    let transfer_signature = transactions[5]["signature"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        config
            .rpc_client
            .get_signature_status(&transfer_signature)
            .await
            .unwrap(),
        Some(Ok(())),
    );
    assert!(transactions[6..].iter().any(|transaction| {
        transaction["status"] == "unknown" && transaction["error"].as_str().is_some()
    }));
    assert_eq!(
        config
            .rpc_client
            .get_balance(&cleanup_fee_payer.pubkey())
            .await
            .unwrap(),
        0
    );
    let account = config
        .rpc_client
        .get_account(&destination_account)
        .await
        .unwrap();
    let state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    assert_eq!(u64::from(extension.pending_balance_credit_counter), 1);
    let account = config.rpc_client.get_account(&token_account).await.unwrap();
    let state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    let (_, aes_key) = derive_confidential_keys(payer).unwrap();
    assert_eq!(
        aes_key.decrypt(&extension.decryptable_available_balance.try_into().unwrap()),
        Some(spl_token_2022::ui_amount_to_amount(
            transfer_amount,
            test_mint.base.decimals,
        )),
    );

    // Proof setup must leave the memo for the transfer to this recipient.
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EnableRequiredTransferMemos.into(),
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();

    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &token_pubkey.to_string(),
            &transfer_amount.to_string(),
            &destination_account.to_string(),
            "--confidential",
            "--with-memo",
            "invoice-123",
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(
        &output,
        &[
            "create equality proof context",
            "create ciphertext validity proof context",
            "create range proof record",
            "create range proof context",
            "confidential transfer",
            "close equality proof context",
            "close ciphertext validity proof context",
            "close range proof context",
            "close range proof record",
        ],
    );

    // withdraw confidential tokens
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap(); // apply pending balance first

    let withdraw_amount = 100.0;

    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawConfidentialTokens.into(),
            &token_pubkey.to_string(),
            &withdraw_amount.to_string(),
            "--address",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(&output, CONFIDENTIAL_WITHDRAW_TRANSACTIONS);

    // disable confidential transfers for mint
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &token_pubkey.to_string(),
            "confidential-transfer-mint",
            "--disable",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint
        .get_extension::<ConfidentialTransferMint>()
        .unwrap();
    assert_eq!(Option::<Pubkey>::from(extension.authority), None,);
}

async fn confidential_query_ui_conversions(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    // A scaled confidential mint exercises the same UI multiplier for both
    // decrypted account balances and mint supply.
    let scaled_token = Keypair::new();
    let scaled_token_file = NamedTempFile::new().unwrap();
    write_keypair_file(&scaled_token, &scaled_token_file).unwrap();
    let scaled_token_pubkey = scaled_token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            scaled_token_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
            "--enable-confidential-mint-burn",
            "--ui-amount-multiplier",
            "5",
        ],
    )
    .await
    .unwrap();
    let scaled_account =
        create_associated_account(&config, payer, &scaled_token_pubkey, &payer.pubkey()).await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &scaled_token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let scaled_amount = 100.0;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &scaled_token_pubkey.to_string(),
            &scaled_amount.to_string(),
            &scaled_account.to_string(),
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &scaled_token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &scaled_account.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(value["amount"], "0");
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        scaled_amount * 5.0
    );
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmountString"],
        "500"
    );

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &scaled_token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(value["amount"], "0");
    assert!(value.get("decryptedConfidentialSupply").is_none());

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &scaled_token_pubkey.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialSupply"]["uiAmount"],
        scaled_amount * 5.0
    );
    assert_eq!(
        value["decryptedConfidentialSupply"]["uiAmountString"],
        "500"
    );

    // An interest-bearing mint exercises time-adjusted conversion for both
    // the confidential account balance and confidential supply.
    let interest_token = Keypair::new();
    let interest_token_file = NamedTempFile::new().unwrap();
    write_keypair_file(&interest_token, &interest_token_file).unwrap();
    let interest_token_pubkey = interest_token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            interest_token_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
            "--enable-confidential-mint-burn",
            "--interest-rate",
            "10000",
        ],
    )
    .await
    .unwrap();
    let interest_account =
        create_associated_account(&config, payer, &interest_token_pubkey, &payer.pubkey()).await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &interest_token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let interest_amount = 1_000.0;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &interest_token_pubkey.to_string(),
            &interest_amount.to_string(),
            &interest_account.to_string(),
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &interest_token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Balance.into(),
            "--address",
            &interest_account.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"]
            .as_f64()
            .unwrap()
            > interest_amount
    );

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &interest_token_pubkey.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert!(
        value["decryptedConfidentialSupply"]["uiAmount"]
            .as_f64()
            .unwrap()
            > interest_amount
    );
}

async fn confidential_transfer_all(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let token = Keypair::new();
    let token_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_file).unwrap();
    let mint = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
        ],
    )
    .await
    .unwrap();

    let source = create_associated_account(&config, payer, &mint, &payer.pubkey()).await;
    let destination = create_auxiliary_account(&config, payer, mint).await;
    for account in [&source, &destination] {
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::ConfigureConfidentialTransferAccount.into(),
                "--address",
                &account.to_string(),
            ],
        )
        .await
        .unwrap();
    }

    // Keep part of the tokens in the public balance.
    mint_tokens(&config, payer, mint, 50.0, source)
        .await
        .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DepositConfidentialTokens.into(),
            &mint.to_string(),
            "30",
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &mint.to_string(),
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &mint.to_string(),
            "ALL",
            &destination.to_string(),
            "--confidential",
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &destination.to_string(),
        ],
    )
    .await
    .unwrap();

    let (_, aes_key) = derive_confidential_keys(payer).unwrap();
    for (address, public_balance, confidential_balance) in
        [(source, 20.0, 0.0), (destination, 0.0, 30.0)]
    {
        let account = config.rpc_client.get_account(&address).await.unwrap();
        let state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        assert_eq!(
            state.base.amount,
            spl_token_2022::ui_amount_to_amount(public_balance, TEST_DECIMALS)
        );
        let extension = state
            .get_extension::<ConfidentialTransferAccount>()
            .unwrap();
        assert_eq!(
            aes_key.decrypt(&extension.decryptable_available_balance.try_into().unwrap()),
            Some(spl_token_2022::ui_amount_to_amount(
                confidential_balance,
                TEST_DECIMALS
            ))
        );
    }
}

async fn confidential_transfer_with_fee(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    // create token with confidential transfers enabled
    let auto_approve = true;
    let confidential_transfer_mint_authority = payer.pubkey();

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
            "--transfer-fee",
            "100",
            "1000000000",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint
        .get_extension::<ConfidentialTransferMint>()
        .unwrap();

    assert_eq!(
        Option::<Pubkey>::from(extension.authority),
        Some(confidential_transfer_mint_authority),
    );
    assert_eq!(
        bool::from(extension.auto_approve_new_accounts),
        auto_approve,
    );
    assert_eq!(
        Option::<PodElGamalPubkey>::from(extension.auditor_elgamal_pubkey),
        None,
    );

    let extension = test_mint
        .get_extension::<ConfidentialTransferFeeConfig>()
        .unwrap();
    assert_eq!(
        Option::<Pubkey>::from(extension.authority),
        Some(confidential_transfer_mint_authority),
    );

    // Create and configure source and destination accounts
    let source_account =
        create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let destination_account = create_auxiliary_account(&config, payer, token_pubkey).await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            "--address",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();

    // Mint tokens to source
    let deposit_amount = 100.0;
    mint_tokens(&config, payer, token_pubkey, deposit_amount, source_account)
        .await
        .unwrap();

    // Deposit into confidential balance
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DepositConfidentialTokens.into(),
            &token_pubkey.to_string(),
            &deposit_amount.to_string(),
        ],
    )
    .await
    .unwrap();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EnableRequiredTransferMemos.into(),
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();

    // Transfer confidentially with a memo and expected fee.
    let transfer_amount = 100.0;
    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &token_pubkey.to_string(),
            &transfer_amount.to_string(),
            &destination_account.to_string(),
            "--confidential",
            "--expected-fee",
            "1", // 1% of 100 is 1
            "--with-memo",
            "invoice-123",
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(
        &output,
        &[
            "create equality proof context",
            "create ciphertext validity proof context",
            "create percentage with cap proof context",
            "create fee ciphertext validity proof context",
            "create range proof record",
            "create range proof context",
            "confidential transfer with fee",
            "close equality proof context",
            "close ciphertext validity proof context",
            "close percentage with cap proof context",
            "close fee ciphertext validity proof context",
            "close range proof context",
            "close range proof record",
        ],
    );

    // Apply pending balance on destination to finalize the transfer
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &destination_account.to_string(),
        ],
    )
    .await
    .unwrap();
}

async fn create_confidential_auxiliary_account(
    config: &Config<'_>,
    payer: &Keypair,
    mint: Pubkey,
) -> Pubkey {
    let account = create_auxiliary_account(config, payer, mint).await;
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            "--address",
            &account.to_string(),
        ],
    )
    .await
    .unwrap();
    account
}

async fn setup_confidential_transfer_fees(
    config: &Config<'_>,
    payer: &Keypair,
    maximum_fee: u64,
    decimals: u8,
) -> (Pubkey, Pubkey) {
    let mint = Keypair::new();
    let mint_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&mint, &mint_keypair_file).unwrap();
    let mint_pubkey = mint.pubkey();
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            mint_keypair_file.path().to_str().unwrap(),
            "--decimals",
            &decimals.to_string(),
            "--enable-confidential-transfers",
            "auto",
            "--transfer-fee-basis-points",
            "1000",
            "--transfer-fee-maximum-fee",
            &spl_token_2022::amount_to_ui_amount_string_trimmed(maximum_fee, decimals),
        ],
    )
    .await
    .unwrap();
    let source = create_associated_account(config, payer, &mint_pubkey, &payer.pubkey()).await;
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &mint_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    mint_tokens(config, payer, mint_pubkey, 1000.0, source)
        .await
        .unwrap();
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::DepositConfidentialTokens.into(),
            &mint_pubkey.to_string(),
            "1000",
        ],
    )
    .await
    .unwrap();
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &mint_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    (mint_pubkey, source)
}

async fn check_confidential_available_balance(
    config: &Config<'_>,
    account: Pubkey,
    owner: &Keypair,
    expected_balance: u64,
) {
    use solana_zk_sdk::encryption::elgamal::ElGamalCiphertext;

    let account = config.rpc_client.get_account(&account).await.unwrap();
    let state = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
    let extension = state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    let (elgamal_keypair, aes_key) = derive_confidential_keys(owner).unwrap();
    let available_balance: ElGamalCiphertext = extension.available_balance.try_into().unwrap();
    assert_eq!(
        available_balance.decrypt(elgamal_keypair.secret()).target,
        elgamal_keypair
            .pubkey()
            .encrypt(expected_balance)
            .decrypt(elgamal_keypair.secret())
            .target,
    );
    assert_eq!(
        aes_key.decrypt(&extension.decryptable_available_balance.try_into().unwrap()),
        Some(expected_balance),
    );
}

async fn withdraw_withheld_confidential_tokens_custom_keys(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let (mint, source) = setup_confidential_transfer_fees(&config, payer, 1, 0).await;
    let fee_account = create_confidential_auxiliary_account(&config, payer, mint).await;
    // The recipient's owner never signs, only its AES key is supplied.
    let recipient_owner = Keypair::new();
    let mut recipient_config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    recipient_config.default_signer = Some(Arc::new(clone_keypair(&recipient_owner)));
    let destination = create_confidential_auxiliary_account(&recipient_config, payer, mint).await;

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &mint.to_string(),
            "10",
            &fee_account.to_string(),
            "--from",
            &source.to_string(),
            "--confidential",
            "--expected-fee",
            "1",
        ],
    )
    .await
    .unwrap();

    let (elgamal_keypair, _) = derive_confidential_keys(payer).unwrap();
    let (_, aes_key) = derive_confidential_keys(&recipient_owner).unwrap();
    let (elgamal_file, aes_file) = write_confidential_key_files(&elgamal_keypair, &aes_key);
    let (wrong_elgamal_file, wrong_aes_file) =
        write_confidential_key_files(&ElGamalKeypair::new_rand(), &AeKey::new_rand());

    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawWithheldTokens.into(),
            &destination.to_string(),
            &fee_account.to_string(),
            "--confidential",
            "--withdraw-withheld-authority-elgamal-keypair",
            wrong_elgamal_file.path().to_str().unwrap(),
            "--destination-aes-key",
            aes_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("withdraw withheld authority's ElGamal key does not match the mint"));

    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawWithheldTokens.into(),
            &destination.to_string(),
            &fee_account.to_string(),
            "--confidential",
            "--withdraw-withheld-authority-elgamal-keypair",
            elgamal_file.path().to_str().unwrap(),
            "--destination-aes-key",
            wrong_aes_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("Could not decrypt the recipient's available balance"));

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawWithheldTokens.into(),
            &destination.to_string(),
            &fee_account.to_string(),
            "--confidential",
            "--withdraw-withheld-authority-elgamal-keypair",
            elgamal_file.path().to_str().unwrap(),
            "--destination-aes-key",
            aes_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    check_confidential_available_balance(&config, destination, &recipient_owner, 1).await;
}

async fn withdraw_withheld_confidential_tokens(test_validator: &TestValidator, payer: &Keypair) {
    use solana_zk_sdk_pod::encryption::elgamal::PodElGamalCiphertext;

    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let large_fee = u64::from(u32::MAX).checked_add(1).unwrap();
    let (mint, _) = setup_confidential_transfer_fees(&config, payer, large_fee, 0).await;

    // The fee recipient's owner is distinct from the withdrawal authority.
    let recipient_owner = Keypair::new();
    let owner_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&recipient_owner, &owner_keypair_file).unwrap();
    let authority_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &authority_keypair_file).unwrap();
    let mut recipient_config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    recipient_config.default_signer = Some(Arc::new(clone_keypair(&recipient_owner)));
    let recipient = create_confidential_auxiliary_account(&recipient_config, payer, mint).await;
    let recipient_address = recipient.to_string();

    // Fund a separate fee payer to exercise the transaction size with two signers.
    let transaction = Transaction::new_signed_with_payer(
        &[system_instruction::transfer(
            &payer.pubkey(),
            &recipient_owner.pubkey(),
            1_000_000_000,
        )],
        Some(&payer.pubkey()),
        &[payer],
        config.rpc_client.get_latest_blockhash().await.unwrap(),
    );
    config
        .rpc_client
        .send_and_confirm_transaction(&transaction)
        .await
        .unwrap();

    // Start with a nonzero recipient balance that withdrawals must preserve.
    mint_tokens(&config, payer, mint, 7.0, recipient)
        .await
        .unwrap();
    process_test_command(
        &recipient_config,
        payer,
        &[
            "spl-token",
            CommandName::DepositConfidentialTokens.into(),
            &mint.to_string(),
            "7",
            "--address",
            &recipient_address,
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &recipient_config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &recipient_address,
        ],
    )
    .await
    .unwrap();

    // Include the recipient itself and enough sources to require multiple batches.
    let mut sources = vec![recipient];
    for _ in 0..11 {
        sources.push(create_confidential_auxiliary_account(&config, payer, mint).await);
    }
    for source in &sources {
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Transfer.into(),
                &mint.to_string(),
                "10",
                &source.to_string(),
                "--confidential",
                "--expected-fee",
                "1",
            ],
        )
        .await
        .unwrap();
    }

    // Neither the wrong withdrawal authority nor the wrong recipient owner can withdraw.
    let invalid_args = [
        "spl-token",
        CommandName::WithdrawWithheldTokens.into(),
        &recipient_address,
        &sources[1].to_string(),
        "--confidential",
    ];
    let error = process_test_command(&recipient_config, payer, &invalid_args)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("withdraw withheld authority"));
    let error = process_test_command(&config, payer, &invalid_args)
        .await
        .unwrap_err();
    let owner_error = format!(
        "Destination token account {} is owned by {}, but provided owner is {}",
        recipient,
        recipient_owner.pubkey(),
        payer.pubkey(),
    );
    assert_eq!(error.to_string(), owner_error);

    let withdraw_args = vec![
        "spl-token",
        CommandName::WithdrawWithheldTokens.into(),
        &recipient_address,
        "--confidential",
        "--owner",
        owner_keypair_file.path().to_str().unwrap(),
        "--withdraw-withheld-authority",
        authority_keypair_file.path().to_str().unwrap(),
        "--with-compute-unit-price",
        "1",
        "--output",
        "json-compact",
    ];

    let mut account_args = withdraw_args.clone();
    let first_source = sources.pop().unwrap().to_string();
    account_args.push(&first_source);
    for incorrect_amount in ["0", "2"] {
        let mut args = account_args.clone();
        args.extend(["--amount", incorrect_amount]);
        let error = exec_test_cmd(&config, &args).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("The supplied --amount does not match the withheld confidential fees"));
        check_confidential_available_balance(&config, recipient, &recipient_owner, 7).await;
    }
    account_args.extend(["--amount", "1"]);
    exec_test_cmd(&config, &account_args).await.unwrap();
    check_confidential_available_balance(&config, recipient, &recipient_owner, 8).await;

    let token = Token::new(
        config.program_client.clone(),
        &config.program_id,
        &mint,
        Some(0),
        config.fee_payer().unwrap(),
    );
    token
        .confidential_transfer_harvest_withheld_tokens_to_mint(&[&sources.pop().unwrap()])
        .await
        .unwrap();

    // A positional mint must be rejected before any mint or account fees move.
    let mint_address = mint.to_string();
    let source_address = sources[0].to_string();
    let mut mint_source_args = withdraw_args.clone();
    mint_source_args.push(&mint_address);
    let mint_source_error = format!(
        "Mint {} cannot be a source token account. Use --include-mint instead.",
        mint,
    );
    let withheld_amount = token
        .get_mint_info()
        .await
        .unwrap()
        .get_extension::<ConfidentialTransferFeeConfig>()
        .unwrap()
        .withheld_amount;
    let source_addresses = sources.iter().map(ToString::to_string).collect::<Vec<_>>();
    for (extra_args, expected_error) in [
        (
            vec!["--include-mint", source_addresses[0].as_str()],
            "A known amount requires either --include-mint or source accounts, not both",
        ),
        (
            source_addresses
                .iter()
                .take(9)
                .map(String::as_str)
                .collect(),
            "A known amount can be supplied for at most 8 source accounts",
        ),
    ] {
        let mut args = withdraw_args.clone();
        args.extend(["--amount", "1"]);
        args.extend(extra_args);
        let error = exec_test_cmd(&config, &args).await.unwrap_err();
        assert_eq!(error.to_string(), expected_error);
        check_confidential_available_balance(&config, recipient, &recipient_owner, 8).await;
        assert_eq!(
            token
                .get_mint_info()
                .await
                .unwrap()
                .get_extension::<ConfidentialTransferFeeConfig>()
                .unwrap()
                .withheld_amount,
            withheld_amount,
        );
        for source in &sources {
            let state = token.get_account_info(source).await.unwrap();
            let withheld: solana_zk_sdk::encryption::elgamal::ElGamalCiphertext = state
                .get_extension::<ConfidentialTransferFeeAmount>()
                .unwrap()
                .withheld_amount
                .try_into()
                .unwrap();
            let (keypair, _) = derive_confidential_keys(payer).unwrap();
            assert_eq!(withheld.decrypt_u32(keypair.secret()), Some(1));
        }
    }
    for extra_args in [
        vec![],
        vec!["--include-mint"],
        vec![source_address.as_str()],
        vec![source_address.as_str(), "--include-mint"],
    ] {
        let mut args = mint_source_args.clone();
        args.extend(extra_args);
        let error = exec_test_cmd(&config, &args).await.unwrap_err();
        assert_eq!(error.to_string(), mint_source_error);
        check_confidential_available_balance(&config, recipient, &recipient_owner, 8).await;
        assert_eq!(
            token
                .get_mint_info()
                .await
                .unwrap()
                .get_extension::<ConfidentialTransferFeeConfig>()
                .unwrap()
                .withheld_amount,
            withheld_amount,
        );
    }

    let mut mint_args = withdraw_args.clone();
    mint_args.push("--include-mint");
    for incorrect_amount in ["0", "2"] {
        let mut args = mint_args.clone();
        args.extend(["--amount", incorrect_amount]);
        let error = exec_test_cmd(&config, &args).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("The supplied --amount does not match the withheld confidential fees"));
        check_confidential_available_balance(&config, recipient, &recipient_owner, 8).await;
        assert_eq!(
            token
                .get_mint_info()
                .await
                .unwrap()
                .get_extension::<ConfidentialTransferFeeConfig>()
                .unwrap()
                .withheld_amount,
            withheld_amount,
        );
    }
    let mut known_mint_args = mint_args.clone();
    known_mint_args.extend(["--amount", "1"]);
    exec_test_cmd(&config, &known_mint_args).await.unwrap();
    check_confidential_available_balance(&config, recipient, &recipient_owner, 9).await;

    token
        .confidential_transfer_harvest_withheld_tokens_to_mint(&[&sources.pop().unwrap()])
        .await
        .unwrap();
    let source_addresses = sources.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut combined_args = mint_args;
    combined_args.extend(source_addresses.iter().map(String::as_str));
    combined_args.push(&source_addresses[0]); // repeated sources must only count once
    let output = exec_test_cmd(&config, &combined_args).await.unwrap();
    let signatures = serde_json::Deserializer::from_str(&output)
        .into_iter::<serde_json::Value>()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(signatures.len(), 3); // mint and two account batches
    check_confidential_available_balance(&config, recipient, &recipient_owner, 19).await;

    for source in &sources {
        let state = token.get_account_info(source).await.unwrap();
        assert_eq!(
            state
                .get_extension::<ConfidentialTransferFeeAmount>()
                .unwrap()
                .withheld_amount,
            PodElGamalCiphertext::default(),
        );
    }
    let mint_state = token.get_mint_info().await.unwrap();
    assert_eq!(
        mint_state
            .get_extension::<ConfidentialTransferFeeConfig>()
            .unwrap()
            .withheld_amount,
        PodElGamalCiphertext::default(),
    );
    // Empty fee ciphertexts do not require a proof or another transaction.
    assert!(exec_test_cmd(&config, &combined_args)
        .await
        .unwrap()
        .is_empty());
    let error = exec_test_cmd(&config, &known_mint_args).await.unwrap_err();
    assert!(error
        .to_string()
        .contains("The supplied --amount does not match the withheld confidential fees"));

    let error = exec_test_cmd(&config, &account_args).await.unwrap_err();
    assert!(error
        .to_string()
        .contains("The supplied --amount does not match the withheld confidential fees"));
    let mut zero_mint_args = withdraw_args.clone();
    zero_mint_args.extend(["--include-mint", "--amount", "0"]);
    assert!(exec_test_cmd(&config, &zero_mint_args)
        .await
        .unwrap()
        .is_empty());
    let mut zero_account_args = withdraw_args.clone();
    zero_account_args.extend([first_source.as_str(), "--amount", "0"]);
    assert!(exec_test_cmd(&config, &zero_account_args)
        .await
        .unwrap()
        .is_empty());
    check_confidential_available_balance(&config, recipient, &recipient_owner, 19).await;

    // A positional mint is also invalid when no fees remain.
    let error = exec_test_cmd(&config, &mint_source_args).await.unwrap_err();
    assert_eq!(error.to_string(), mint_source_error);

    // The recipient owner is checked even when there are no fees to withdraw.
    let error = process_test_command(&config, payer, &invalid_args)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), owner_error);

    // The recipient's pending transfer balance was not consumed by fee withdrawals.
    process_test_command(
        &recipient_config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &recipient_address,
        ],
    )
    .await
    .unwrap();
    check_confidential_available_balance(&config, recipient, &recipient_owner, 28).await;

    // Decimal token amounts scale to fees above u32::MAX for both withdrawal paths.
    let decimals = 2;
    let (mint, sender) =
        setup_confidential_transfer_fees(&config, payer, large_fee, decimals).await;
    let mint_address = mint.to_string();
    let recipient = create_confidential_auxiliary_account(&recipient_config, payer, mint).await;
    let recipient_address = recipient.to_string();
    let source = create_confidential_auxiliary_account(&config, payer, mint).await;
    let token = Token::new(
        config.program_client.clone(),
        &config.program_id,
        &mint,
        Some(decimals),
        config.fee_payer().unwrap(),
    );
    let transfer_amount = large_fee.checked_mul(10).unwrap();
    let total_amount = transfer_amount.checked_mul(2).unwrap();
    token
        .mint_to(&sender, &payer.pubkey(), total_amount, &[payer])
        .await
        .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DepositConfidentialTokens.into(),
            &mint_address,
            &spl_token_2022::amount_to_ui_amount_string_trimmed(total_amount, decimals),
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &mint_address,
        ],
    )
    .await
    .unwrap();
    let fee_source = source;
    let fee_source_address = fee_source.to_string();
    let large_fee_amount = spl_token_2022::amount_to_ui_amount_string_trimmed(large_fee, decimals);
    let mut expected_balance = 0_u64;
    for from_mint in [false, true] {
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Transfer.into(),
                &mint_address,
                &spl_token_2022::amount_to_ui_amount_string_trimmed(transfer_amount, decimals),
                &fee_source_address,
                "--confidential",
                "--expected-fee",
                &large_fee_amount,
            ],
        )
        .await
        .unwrap();
        if from_mint {
            token
                .confidential_transfer_harvest_withheld_tokens_to_mint(&[&fee_source])
                .await
                .unwrap();
        }
        let mut args = vec![
            "spl-token",
            CommandName::WithdrawWithheldTokens.into(),
            &recipient_address,
            "--confidential",
            "--owner",
            owner_keypair_file.path().to_str().unwrap(),
            "--withdraw-withheld-authority",
            authority_keypair_file.path().to_str().unwrap(),
        ];
        args.extend(["--amount", &large_fee_amount]);
        args.push(if from_mint {
            "--include-mint"
        } else {
            &fee_source_address
        });
        exec_test_cmd(&config, &args).await.unwrap();
        expected_balance = expected_balance.checked_add(large_fee).unwrap();
        check_confidential_available_balance(
            &config,
            recipient,
            &recipient_owner,
            expected_balance,
        )
        .await;
        assert_eq!(
            token
                .get_account_info(&fee_source)
                .await
                .unwrap()
                .get_extension::<ConfidentialTransferFeeAmount>()
                .unwrap()
                .withheld_amount,
            PodElGamalCiphertext::default(),
        );
        assert_eq!(
            token
                .get_mint_info()
                .await
                .unwrap()
                .get_extension::<ConfidentialTransferFeeConfig>()
                .unwrap()
                .withheld_amount,
            PodElGamalCiphertext::default(),
        );
    }
}

async fn confidential_fee_harvesting(test_validator: &TestValidator, payer: &Keypair) {
    use {
        solana_zk_sdk::encryption::elgamal::ElGamalCiphertext,
        solana_zk_sdk_pod::encryption::elgamal::PodElGamalCiphertext,
    };

    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let (mint, sender) = setup_confidential_transfer_fees(&config, payer, 100, 0).await;
    let mint_address = mint.to_string();
    let token = Token::new(
        config.program_client.clone(),
        &config.program_id,
        &mint,
        Some(0),
        config.fee_payer().unwrap(),
    );
    let mut sources = vec![];
    for _ in 0..26 {
        sources.push(create_confidential_auxiliary_account(&config, payer, mint).await);
    }
    for source in &sources[..3] {
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Transfer.into(),
                &mint_address,
                "10",
                &source.to_string(),
                "--confidential",
                "--expected-fee",
                "1",
            ],
        )
        .await
        .unwrap();
    }

    // Both settings commands support the default confidential fee authority.
    for (command, enabled) in [
        (CommandName::DisableConfidentialFeeHarvesting, false),
        (CommandName::EnableConfidentialFeeHarvesting, true),
    ] {
        process_test_command(
            &config,
            payer,
            &["spl-token", command.into(), &mint_address],
        )
        .await
        .unwrap();
        let state = token.get_mint_info().await.unwrap();
        assert_eq!(
            bool::from(
                state
                    .get_extension::<ConfidentialTransferFeeConfig>()
                    .unwrap()
                    .harvest_to_mint_enabled
            ),
            enabled,
        );
    }

    // The confidential fee authority can differ from the withdrawal authority.
    let fee_authority = Keypair::new();
    let authority_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&fee_authority, &authority_keypair_file).unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &mint_address,
            "confidential-transfer-fee",
            &fee_authority.pubkey().to_string(),
        ],
    )
    .await
    .unwrap();

    // Harvesting only requires a fee payer, with no mint or account authority.
    let harvester = Keypair::new();
    let harvester_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&harvester, &harvester_keypair_file).unwrap();
    let transaction = Transaction::new_signed_with_payer(
        &[system_instruction::transfer(
            &payer.pubkey(),
            &harvester.pubkey(),
            1_000_000_000,
        )],
        Some(&payer.pubkey()),
        &[payer],
        config.rpc_client.get_latest_blockhash().await.unwrap(),
    );
    config
        .rpc_client
        .send_and_confirm_transaction(&transaction)
        .await
        .unwrap();
    let source_addresses = sources.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut harvest_args = vec![
        "spl-token",
        CommandName::HarvestWithheldConfidentialTokens.into(),
        &mint_address,
        "--fee-payer",
        harvester_keypair_file.path().to_str().unwrap(),
        "--output",
        "json-compact",
    ];
    harvest_args.extend(source_addresses.iter().map(String::as_str));

    for (command, enabled) in [
        (CommandName::DisableConfidentialFeeHarvesting, false),
        (CommandName::EnableConfidentialFeeHarvesting, true),
    ] {
        // The withdrawal authority cannot change the harvesting setting.
        process_test_command(
            &config,
            payer,
            &["spl-token", command.into(), &mint_address],
        )
        .await
        .unwrap_err();
        process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                command.into(),
                &mint_address,
                "--owner",
                authority_keypair_file.path().to_str().unwrap(),
            ],
        )
        .await
        .unwrap();
        let state = token.get_mint_info().await.unwrap();
        assert_eq!(
            bool::from(
                state
                    .get_extension::<ConfidentialTransferFeeConfig>()
                    .unwrap()
                    .harvest_to_mint_enabled
            ),
            enabled,
        );
        if !enabled {
            exec_test_cmd(&config, &harvest_args).await.unwrap_err();
        }
    }

    // More than one transaction is needed for the source list.
    let output = exec_test_cmd(&config, &harvest_args).await.unwrap();
    let signatures = serde_json::Deserializer::from_str(&output)
        .into_iter::<serde_json::Value>()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(signatures.len(), 2);
    for source in &sources {
        let state = token.get_account_info(source).await.unwrap();
        assert_eq!(
            state
                .get_extension::<ConfidentialTransferFeeAmount>()
                .unwrap()
                .withheld_amount,
            PodElGamalCiphertext::default(),
        );
    }
    let state = token.get_mint_info().await.unwrap();
    let withheld_amount: ElGamalCiphertext = state
        .get_extension::<ConfidentialTransferFeeConfig>()
        .unwrap()
        .withheld_amount
        .try_into()
        .unwrap();
    let (elgamal_keypair, _) = derive_confidential_keys(payer).unwrap();
    assert_eq!(
        withheld_amount.decrypt_u32(elgamal_keypair.secret()),
        Some(3)
    );

    // The default withdrawal authority can recover the fees after harvesting.
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawWithheldTokens.into(),
            &sender.to_string(),
            "--confidential",
            "--include-mint",
        ],
    )
    .await
    .unwrap();
    check_confidential_available_balance(&config, sender, payer, 973).await;
}

async fn multisig_transfer(test_validator: &TestValidator, payer: &Keypair) {
    let m = 3;
    let n = 5u8;
    // need to add "payer" to make the config provide the right signer
    let (multisig_members, multisig_paths): (Vec<_>, Vec<_>) =
        std::iter::once(clone_keypair(payer))
            .chain(std::iter::repeat_with(Keypair::new).take((n - 2) as usize))
            .map(|s| {
                let keypair_file = NamedTempFile::new().unwrap();
                write_keypair_file(&s, &keypair_file).unwrap();
                (s.pubkey(), keypair_file)
            })
            .unzip();
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let config = test_config_with_default_signer(test_validator, payer, program_id);
        let token = create_token(&config, payer).await;
        let multisig = Arc::new(Keypair::new());
        let multisig_pubkey = multisig.pubkey();

        // add the multisig as a member to itself, make it self-owned
        let multisig_members = std::iter::once(multisig_pubkey)
            .chain(multisig_members.iter().cloned())
            .collect::<Vec<_>>();
        let multisig_path = NamedTempFile::new().unwrap();
        write_keypair_file(&multisig, &multisig_path).unwrap();
        let multisig_paths = std::iter::once(&multisig_path)
            .chain(multisig_paths.iter())
            .collect::<Vec<_>>();

        let multisig_strings = multisig_members
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>();
        process_test_command(
            &config,
            payer,
            [
                "spl-token",
                CommandName::CreateMultisig.into(),
                "--address-keypair",
                multisig_path.path().to_str().unwrap(),
                "--program-id",
                &program_id.to_string(),
                &m.to_string(),
            ]
            .into_iter()
            .chain(multisig_strings.iter().map(|p| p.as_str())),
        )
        .await
        .unwrap();

        let account = config
            .rpc_client
            .get_account(&multisig_pubkey)
            .await
            .unwrap();
        let multisig = Multisig::unpack(&account.data).unwrap();
        assert_eq!(multisig.m, m);
        assert_eq!(multisig.n, n);

        let error = process_test_command(
            &config,
            payer,
            &[
                "spl-token",
                CommandName::Display.into(),
                &multisig_pubkey.to_string(),
                "--decrypt",
            ],
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Multisig accounts do not have confidential balances to decrypt",
        );

        let source = create_associated_account(&config, payer, &token, &multisig_pubkey).await;
        let destination = create_auxiliary_account(&config, payer, token).await;
        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, source)
            .await
            .unwrap();

        exec_test_cmd(
            &config,
            &[
                "spl-token",
                CommandName::Transfer.into(),
                &token.to_string(),
                "10",
                &destination.to_string(),
                "--multisig-signer",
                multisig_paths[0].path().to_str().unwrap(),
                "--multisig-signer",
                multisig_paths[1].path().to_str().unwrap(),
                "--multisig-signer",
                multisig_paths[2].path().to_str().unwrap(),
                "--from",
                &source.to_string(),
                "--owner",
                &multisig_pubkey.to_string(),
                "--fee-payer",
                multisig_paths[1].path().to_str().unwrap(),
            ],
        )
        .await
        .unwrap();

        let account = config.rpc_client.get_account(&source).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        assert_eq!(
            token_account.base.amount,
            spl_token_2022::ui_amount_to_amount(90.0, TEST_DECIMALS)
        );
        let account = config.rpc_client.get_account(&destination).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        assert_eq!(
            token_account.base.amount,
            spl_token_2022::ui_amount_to_amount(10.0, TEST_DECIMALS)
        );
    }
}

async fn do_offline_multisig_transfer(
    test_validator: &TestValidator,
    payer: &Keypair,
    compute_unit_price: Option<u64>,
) {
    let m = 2;
    let n = 3u8;

    let fee_payer_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &fee_payer_keypair_file).unwrap();

    let (multisig_members, multisig_paths): (Vec<_>, Vec<_>) = std::iter::repeat_with(Keypair::new)
        .take(n as usize)
        .map(|s| {
            let keypair_file = NamedTempFile::new().unwrap();
            write_keypair_file(&s, &keypair_file).unwrap();
            (s.pubkey(), keypair_file)
        })
        .unzip();
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let mut config = test_config_with_default_signer(test_validator, payer, program_id);
        config.compute_unit_limit = ComputeUnitLimit::Default;
        let token = create_token(&config, payer).await;
        let nonce = create_nonce(&config, payer).await;

        let nonce_account = config.rpc_client.get_account(&nonce).await.unwrap();
        let start_hash_index = 4 + 4 + 32;
        let blockhash = Hash::new_from_array(
            nonce_account.data[start_hash_index..start_hash_index + 32]
                .try_into()
                .unwrap(),
        );

        let multisig = Arc::new(Keypair::new());
        let multisig_pubkey = multisig.pubkey();
        let multisig_path = NamedTempFile::new().unwrap();
        write_keypair_file(&multisig, &multisig_path).unwrap();

        let multisig_strings = multisig_members
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>();
        process_test_command(
            &config,
            payer,
            [
                "spl-token",
                CommandName::CreateMultisig.into(),
                "--address-keypair",
                multisig_path.path().to_str().unwrap(),
                "--program-id",
                &program_id.to_string(),
                &m.to_string(),
            ]
            .into_iter()
            .chain(multisig_strings.iter().map(|p| p.as_str())),
        )
        .await
        .unwrap();

        let source = create_associated_account(&config, payer, &token, &multisig_pubkey).await;
        let destination = create_auxiliary_account(&config, payer, token).await;
        let ui_amount = 100.0;
        mint_tokens(&config, payer, token, ui_amount, source)
            .await
            .unwrap();

        let offline_program_client: Arc<
            dyn ProgramClient<ProgramRpcClientSendTransaction> + Send + Sync,
        > = Arc::new(ProgramOfflineClient::new(
            blockhash,
            ProgramRpcClientSendTransaction,
        ));
        let mut args = vec![
            "spl-token".to_string(),
            CommandName::Transfer.as_ref().to_string(),
            token.to_string(),
            "100".to_string(),
            destination.to_string(),
            "--blockhash".to_string(),
            blockhash.to_string(),
            "--nonce".to_string(),
            nonce.to_string(),
            "--nonce-authority".to_string(),
            payer.pubkey().to_string(),
            "--sign-only".to_string(),
            "--mint-decimals".to_string(),
            format!("{}", TEST_DECIMALS),
            "--multisig-signer".to_string(),
            multisig_paths[1].path().to_str().unwrap().to_string(),
            "--multisig-signer".to_string(),
            multisig_members[2].to_string(),
            "--from".to_string(),
            source.to_string(),
            "--owner".to_string(),
            multisig_pubkey.to_string(),
            "--fee-payer".to_string(),
            payer.pubkey().to_string(),
            "--program-id".to_string(),
            program_id.to_string(),
        ];
        if let Some(compute_unit_price) = compute_unit_price {
            args.push("--with-compute-unit-price".to_string());
            args.push(compute_unit_price.to_string());
            args.push("--with-compute-unit-limit".to_string());
            args.push(10_000.to_string());
        }
        config.program_client = offline_program_client;
        let result = exec_test_cmd(&config, &args).await.unwrap();
        // the provided signer has a signature, denoted by the pubkey followed
        // by "=" and the signature
        let member_prefix = format!("{}=", multisig_members[1]);
        let signature_position = result.find(&member_prefix).unwrap();
        let end_position = result[signature_position..].find('\n').unwrap();
        let signer = result[signature_position..].get(..end_position).unwrap();

        // other three expected signers are absent
        let absent_signers_position = result.find("Absent Signers").unwrap();
        let absent_signers = result.get(absent_signers_position..).unwrap();
        assert!(absent_signers.contains(&multisig_members[2].to_string()));
        assert!(absent_signers.contains(&payer.pubkey().to_string()));

        // and nothing else is marked a signer
        assert!(!absent_signers.contains(&multisig_members[0].to_string()));
        assert!(!absent_signers.contains(&multisig_pubkey.to_string()));
        assert!(!absent_signers.contains(&nonce.to_string()));
        assert!(!absent_signers.contains(&source.to_string()));
        assert!(!absent_signers.contains(&destination.to_string()));
        assert!(!absent_signers.contains(&token.to_string()));

        // now send the transaction
        let rpc_program_client: Arc<
            dyn ProgramClient<ProgramRpcClientSendTransaction> + Send + Sync,
        > = Arc::new(ProgramRpcClient::new(
            config.rpc_client.clone(),
            ProgramRpcClientSendTransaction,
        ));
        config.program_client = rpc_program_client;
        let mut args = vec![
            "spl-token".to_string(),
            CommandName::Transfer.as_ref().to_string(),
            token.to_string(),
            "100".to_string(),
            destination.to_string(),
            "--blockhash".to_string(),
            blockhash.to_string(),
            "--nonce".to_string(),
            nonce.to_string(),
            "--nonce-authority".to_string(),
            fee_payer_keypair_file.path().to_str().unwrap().to_string(),
            "--mint-decimals".to_string(),
            format!("{}", TEST_DECIMALS),
            "--multisig-signer".to_string(),
            multisig_members[1].to_string(),
            "--multisig-signer".to_string(),
            multisig_paths[2].path().to_str().unwrap().to_string(),
            "--from".to_string(),
            source.to_string(),
            "--owner".to_string(),
            multisig_pubkey.to_string(),
            "--fee-payer".to_string(),
            fee_payer_keypair_file.path().to_str().unwrap().to_string(),
            "--program-id".to_string(),
            program_id.to_string(),
            "--signer".to_string(),
            signer.to_string(),
        ];
        if let Some(compute_unit_price) = compute_unit_price {
            args.push("--with-compute-unit-price".to_string());
            args.push(compute_unit_price.to_string());
            args.push("--with-compute-unit-limit".to_string());
            args.push(10_000.to_string());
        }
        exec_test_cmd(&config, &args).await.unwrap();

        let account = config.rpc_client.get_account(&source).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(0.0, TEST_DECIMALS);
        assert_eq!(token_account.base.amount, amount);
        let account = config.rpc_client.get_account(&destination).await.unwrap();
        let token_account = StateWithExtensionsOwned::<Account>::unpack(account.data).unwrap();
        let amount = spl_token_2022::ui_amount_to_amount(100.0, TEST_DECIMALS);
        assert_eq!(token_account.base.amount, amount);

        // get new nonce
        let nonce_account = config.rpc_client.get_account(&nonce).await.unwrap();
        let blockhash = Hash::new_from_array(
            nonce_account.data[start_hash_index..start_hash_index + 32]
                .try_into()
                .unwrap(),
        );
        let mut args = vec![
            "spl-token".to_string(),
            CommandName::Close.as_ref().to_string(),
            "--address".to_string(),
            source.to_string(),
            "--blockhash".to_string(),
            blockhash.to_string(),
            "--nonce".to_string(),
            nonce.to_string(),
            "--nonce-authority".to_string(),
            fee_payer_keypair_file.path().to_str().unwrap().to_string(),
            "--multisig-signer".to_string(),
            multisig_paths[1].path().to_str().unwrap().to_string(),
            "--multisig-signer".to_string(),
            multisig_paths[2].path().to_str().unwrap().to_string(),
            "--owner".to_string(),
            multisig_pubkey.to_string(),
            "--fee-payer".to_string(),
            fee_payer_keypair_file.path().to_str().unwrap().to_string(),
            "--program-id".to_string(),
            program_id.to_string(),
        ];
        if let Some(compute_unit_price) = compute_unit_price {
            args.push("--with-compute-unit-price".to_string());
            args.push(compute_unit_price.to_string());
            args.push("--with-compute-unit-limit".to_string());
            args.push(10_000.to_string());
        }
        exec_test_cmd(&config, &args).await.unwrap();
        let _ = config.rpc_client.get_account(&source).await.unwrap_err();
    }
}

async fn offline_multisig_transfer_with_nonce(test_validator: &TestValidator, payer: &Keypair) {
    do_offline_multisig_transfer(test_validator, payer, None).await;
    do_offline_multisig_transfer(test_validator, payer, Some(10)).await;
}

async fn withdraw_excess_lamports_from_multisig(test_validator: &TestValidator, payer: &Keypair) {
    let m = 3;
    let n = 5u8;
    // need to add "payer" to make the config provide the right signer
    let (multisig_members, multisig_paths): (Vec<_>, Vec<_>) =
        std::iter::once(clone_keypair(payer))
            .chain(std::iter::repeat_with(Keypair::new).take((n - 2) as usize))
            .map(|s| {
                let keypair_file = NamedTempFile::new().unwrap();
                write_keypair_file(&s, &keypair_file).unwrap();
                (s.pubkey(), keypair_file)
            })
            .unzip();

    let fee_payer_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &fee_payer_keypair_file).unwrap();

    let owner_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &owner_keypair_file).unwrap();

    let program_id = &spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, program_id);

    let multisig = Arc::new(Keypair::new());
    let multisig_pubkey = multisig.pubkey();

    // add the multisig as a member to itself, make it self-owned
    let multisig_members = std::iter::once(multisig_pubkey)
        .chain(multisig_members.iter().cloned())
        .collect::<Vec<_>>();
    let multisig_path = NamedTempFile::new().unwrap();
    write_keypair_file(&multisig, &multisig_path).unwrap();
    let multisig_paths = std::iter::once(&multisig_path)
        .chain(multisig_paths.iter())
        .collect::<Vec<_>>();

    let multisig_strings = multisig_members
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>();
    process_test_command(
        &config,
        payer,
        [
            "spl-token",
            CommandName::CreateMultisig.into(),
            "--address-keypair",
            multisig_path.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
            &m.to_string(),
        ]
        .into_iter()
        .chain(multisig_strings.iter().map(|p| p.as_str())),
    )
    .await
    .unwrap();

    let account = config
        .rpc_client
        .get_account(&multisig_pubkey)
        .await
        .unwrap();
    let multisig = Multisig::unpack(&account.data).unwrap();
    assert_eq!(multisig.m, m);
    assert_eq!(multisig.n, n);

    let receiver = Keypair::new();
    let excess_lamports = 4000 * 1_000_000_000;

    config
        .rpc_client
        .send_and_confirm_transaction(&Transaction::new_signed_with_payer(
            &[system_instruction::transfer(
                &payer.pubkey(),
                &multisig_pubkey,
                excess_lamports,
            )],
            Some(&payer.pubkey()),
            &[&payer],
            config.rpc_client.get_latest_blockhash().await.unwrap(),
        ))
        .await
        .unwrap();

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::WithdrawExcessLamports.into(),
            &multisig_pubkey.to_string(),
            &receiver.pubkey().to_string(),
            "--owner",
            &multisig_pubkey.to_string(),
            "--multisig-signer",
            multisig_paths[0].path().to_str().unwrap(),
            "--multisig-signer",
            multisig_paths[1].path().to_str().unwrap(),
            "--multisig-signer",
            multisig_paths[2].path().to_str().unwrap(),
            "--fee-payer",
            fee_payer_keypair_file.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
        ],
    )
    .await
    .unwrap();

    assert_eq!(
        excess_lamports,
        config
            .rpc_client
            .get_balance(&receiver.pubkey())
            .await
            .unwrap()
    );
}

async fn withdraw_excess_lamports_from_mint(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = &spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, program_id);
    let owner_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &owner_keypair_file).unwrap();

    let receiver = Keypair::new();

    let token_keypair = Keypair::new();
    let token_path = NamedTempFile::new().unwrap();
    write_keypair_file(&token_keypair, &token_path).unwrap();
    let token_pubkey = token_keypair.pubkey();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_path.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
        ],
    )
    .await
    .unwrap();

    let excess_lamports = 4000 * 1_000_000_000;
    config
        .rpc_client
        .send_and_confirm_transaction(&Transaction::new_signed_with_payer(
            &[system_instruction::transfer(
                &payer.pubkey(),
                &token_pubkey,
                excess_lamports,
            )],
            Some(&payer.pubkey()),
            &[&payer],
            config.rpc_client.get_latest_blockhash().await.unwrap(),
        ))
        .await
        .unwrap();

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::WithdrawExcessLamports.into(),
            &token_pubkey.to_string(),
            &receiver.pubkey().to_string(),
            "--owner",
            owner_keypair_file.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
        ],
    )
    .await
    .unwrap();

    assert_eq!(
        excess_lamports,
        config
            .rpc_client
            .get_balance(&receiver.pubkey())
            .await
            .unwrap()
    );
}

async fn withdraw_excess_lamports_from_account(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = &spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, program_id);
    let owner_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &owner_keypair_file).unwrap();

    let receiver = Keypair::new();

    let token_keypair = Keypair::new();
    let token_path = NamedTempFile::new().unwrap();
    write_keypair_file(&token_keypair, &token_path).unwrap();
    let token_pubkey = token_keypair.pubkey();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_path.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
        ],
    )
    .await
    .unwrap();

    let excess_lamports = 4000 * 1_000_000_000;
    let token_account =
        create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;

    config
        .rpc_client
        .send_and_confirm_transaction(&Transaction::new_signed_with_payer(
            &[system_instruction::transfer(
                &payer.pubkey(),
                &token_account,
                excess_lamports,
            )],
            Some(&payer.pubkey()),
            &[&payer],
            config.rpc_client.get_latest_blockhash().await.unwrap(),
        ))
        .await
        .unwrap();

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::WithdrawExcessLamports.into(),
            &token_account.to_string(),
            &receiver.pubkey().to_string(),
            "--owner",
            owner_keypair_file.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
        ],
    )
    .await
    .unwrap();

    assert_eq!(
        excess_lamports,
        config
            .rpc_client
            .get_balance(&receiver.pubkey())
            .await
            .unwrap()
    );
}

async fn metadata_pointer(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let metadata_keypair = Keypair::new();
    let metadata_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&metadata_keypair, &metadata_keypair_file).unwrap();
    let metadata_address = metadata_keypair.pubkey();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--metadata-address",
            metadata_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await;

    let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();

    let extension = mint_state.get_extension::<MetadataPointer>().unwrap();

    assert_eq!(
        extension.metadata_address,
        Some(metadata_address).try_into().unwrap()
    );

    let new_metadata_keypair = Keypair::new();
    let new_metadata_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&new_metadata_keypair, &new_metadata_keypair_file).unwrap();
    let new_metadata_address = new_metadata_keypair.pubkey();

    let _new_result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMetadataAddress.into(),
            &mint.to_string(),
            new_metadata_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await;

    let new_account = config.rpc_client.get_account(&mint).await.unwrap();
    let new_mint_state = StateWithExtensionsOwned::<Mint>::unpack(new_account.data).unwrap();

    let new_extension = new_mint_state.get_extension::<MetadataPointer>().unwrap();

    assert_eq!(
        new_extension.metadata_address,
        Some(new_metadata_address).try_into().unwrap()
    );

    let _result_with_disable = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMetadataAddress.into(),
            &mint.to_string(),
            "--disable",
        ],
    )
    .await;

    let new_account_disable = config.rpc_client.get_account(&mint).await.unwrap();
    let new_mint_state_disable =
        StateWithExtensionsOwned::<Mint>::unpack(new_account_disable.data).unwrap();

    let new_extension_disable = new_mint_state_disable
        .get_extension::<MetadataPointer>()
        .unwrap();

    assert_eq!(
        new_extension_disable.metadata_address,
        None.try_into().unwrap()
    );
}

async fn group_pointer(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let group_keypair = Keypair::new();
    let group_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&group_keypair, &group_keypair_file).unwrap();
    let group_address = group_keypair.pubkey();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--group-address",
            group_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();

    let extension = mint_state.get_extension::<GroupPointer>().unwrap();

    assert_eq!(
        extension.group_address,
        Some(group_address).try_into().unwrap()
    );

    let new_group_keypair = Keypair::new();
    let new_group_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&new_group_keypair, &new_group_keypair_file).unwrap();
    let new_group_address = new_group_keypair.pubkey();

    let _new_result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateGroupAddress.into(),
            &mint.to_string(),
            new_group_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await;

    let new_account = config.rpc_client.get_account(&mint).await.unwrap();
    let new_mint_state = StateWithExtensionsOwned::<Mint>::unpack(new_account.data).unwrap();

    let new_extension = new_mint_state.get_extension::<GroupPointer>().unwrap();

    assert_eq!(
        new_extension.group_address,
        Some(new_group_address).try_into().unwrap()
    );

    let _result_with_disable = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateGroupAddress.into(),
            &mint.to_string(),
            "--disable",
        ],
    )
    .await
    .unwrap();

    let new_account_disable = config.rpc_client.get_account(&mint).await.unwrap();
    let new_mint_state_disable =
        StateWithExtensionsOwned::<Mint>::unpack(new_account_disable.data).unwrap();

    let new_extension_disable = new_mint_state_disable
        .get_extension::<GroupPointer>()
        .unwrap();

    assert_eq!(
        new_extension_disable.group_address,
        None.try_into().unwrap()
    );
}

async fn group_member_pointer(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let member_keypair = Keypair::new();
    let member_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&member_keypair, &member_keypair_file).unwrap();
    let member_address = member_keypair.pubkey();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--member-address",
            member_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();

    let extension = mint_state.get_extension::<GroupMemberPointer>().unwrap();

    assert_eq!(
        extension.member_address,
        Some(member_address).try_into().unwrap()
    );

    let new_member_keypair = Keypair::new();
    let new_member_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&new_member_keypair, &new_member_keypair_file).unwrap();
    let new_member_address = new_member_keypair.pubkey();

    let _new_result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMemberAddress.into(),
            &mint.to_string(),
            new_member_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let new_account = config.rpc_client.get_account(&mint).await.unwrap();
    let new_mint_state = StateWithExtensionsOwned::<Mint>::unpack(new_account.data).unwrap();

    let new_extension = new_mint_state
        .get_extension::<GroupMemberPointer>()
        .unwrap();

    assert_eq!(
        new_extension.member_address,
        Some(new_member_address).try_into().unwrap()
    );

    let _result_with_disable = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMemberAddress.into(),
            &mint.to_string(),
            "--disable",
        ],
    )
    .await;

    let new_account_disable = config.rpc_client.get_account(&mint).await.unwrap();
    let new_mint_state_disable =
        StateWithExtensionsOwned::<Mint>::unpack(new_account_disable.data).unwrap();

    let new_extension_disable = new_mint_state_disable
        .get_extension::<GroupMemberPointer>()
        .unwrap();

    assert_eq!(
        new_extension_disable.member_address,
        None.try_into().unwrap()
    );
}

async fn transfer_hook(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let mut config = test_config_with_default_signer(test_validator, payer, &program_id);
    let transfer_hook_program_id = Pubkey::new_unique();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--transfer-hook",
            &transfer_hook_program_id.to_string(),
        ],
    )
    .await;

    let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_state.get_extension::<TransferHook>().unwrap();

    assert_eq!(
        extension.program_id,
        Some(transfer_hook_program_id).try_into().unwrap()
    );

    let new_transfer_hook_program_id = Pubkey::new_unique();

    let _new_result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::SetTransferHook.into(),
            &mint.to_string(),
            &new_transfer_hook_program_id.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_state.get_extension::<TransferHook>().unwrap();

    assert_eq!(
        extension.program_id,
        Some(new_transfer_hook_program_id).try_into().unwrap()
    );

    // Make sure that parsing transfer hook accounts works
    let real_program_client = config.program_client;
    let blockhash = Hash::default();
    let program_client: Arc<dyn ProgramClient<ProgramRpcClientSendTransaction> + Send + Sync> =
        Arc::new(ProgramOfflineClient::new(
            blockhash,
            ProgramRpcClientSendTransaction,
        ));
    config.program_client = program_client;
    let _result = exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &mint.to_string(),
            "10",
            &Pubkey::new_unique().to_string(),
            "--blockhash",
            &blockhash.to_string(),
            "--nonce",
            &Pubkey::new_unique().to_string(),
            "--nonce-authority",
            &Pubkey::new_unique().to_string(),
            "--sign-only",
            "--mint-decimals",
            &format!("{}", TEST_DECIMALS),
            "--from",
            &Pubkey::new_unique().to_string(),
            "--owner",
            &Pubkey::new_unique().to_string(),
            "--transfer-hook-account",
            &format!("{}:readonly", Pubkey::new_unique()),
            "--transfer-hook-account",
            &format!("{}:writable", Pubkey::new_unique()),
            "--transfer-hook-account",
            &format!("{}:readonly-signer", Pubkey::new_unique()),
            "--transfer-hook-account",
            &format!("{}:writable-signer", Pubkey::new_unique()),
        ],
    )
    .await
    .unwrap();

    config.program_client = real_program_client;
    let _result_with_disable = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::SetTransferHook.into(),
            &mint.to_string(),
            "--disable",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_state.get_extension::<TransferHook>().unwrap();

    assert_eq!(extension.program_id, None.try_into().unwrap());
}

async fn transfer_hook_with_transfer_fee(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let mut config = test_config_with_default_signer(test_validator, payer, &program_id);
    let transfer_hook_program_id = Pubkey::new_unique();

    let transfer_fee_basis_points = 100;
    let maximum_fee: u64 = 10_000_000_000;

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--transfer-hook",
            &transfer_hook_program_id.to_string(),
            "--transfer-fee",
            &transfer_fee_basis_points.to_string(),
            &maximum_fee.to_string(),
        ],
    )
    .await;

    // Check that the transfer-hook extension is correctly configured
    let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_state.get_extension::<TransferHook>().unwrap();
    assert_eq!(
        extension.program_id,
        Some(transfer_hook_program_id).try_into().unwrap()
    );

    // Check that the transfer-fee extension is correctly configured
    let extension = mint_state.get_extension::<TransferFeeConfig>().unwrap();
    assert_eq!(
        u16::from(extension.older_transfer_fee.transfer_fee_basis_points),
        transfer_fee_basis_points
    );
    assert_eq!(
        u64::from(extension.older_transfer_fee.maximum_fee),
        maximum_fee
    );
    assert_eq!(
        u16::from(extension.newer_transfer_fee.transfer_fee_basis_points),
        transfer_fee_basis_points
    );
    assert_eq!(
        u64::from(extension.newer_transfer_fee.maximum_fee),
        maximum_fee
    );

    // Make sure that parsing transfer hook accounts and expected-fee works
    let blockhash = Hash::default();
    let program_client: Arc<dyn ProgramClient<ProgramRpcClientSendTransaction> + Send + Sync> =
        Arc::new(ProgramOfflineClient::new(
            blockhash,
            ProgramRpcClientSendTransaction,
        ));
    config.program_client = program_client;

    let _result = exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &mint.to_string(),
            "100",
            &Pubkey::new_unique().to_string(),
            "--blockhash",
            &blockhash.to_string(),
            "--nonce",
            &Pubkey::new_unique().to_string(),
            "--nonce-authority",
            &Pubkey::new_unique().to_string(),
            "--sign-only",
            "--mint-decimals",
            &format!("{}", TEST_DECIMALS),
            "--from",
            &Pubkey::new_unique().to_string(),
            "--owner",
            &Pubkey::new_unique().to_string(),
            "--transfer-hook-account",
            &format!("{}:readonly", Pubkey::new_unique()),
            "--transfer-hook-account",
            &format!("{}:writable", Pubkey::new_unique()),
            "--transfer-hook-account",
            &format!("{}:readonly-signer", Pubkey::new_unique()),
            "--transfer-hook-account",
            &format!("{}:writable-signer", Pubkey::new_unique()),
            "--expected-fee",
            "1",
            "--program-id",
            &program_id.to_string(),
        ],
    )
    .await
    .unwrap();
}

async fn metadata(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let name = "this";
    let symbol = "is";
    let uri = "METADATA!";

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--enable-metadata",
        ],
    )
    .await;

    let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();

    let extension = mint_state.get_extension::<MetadataPointer>().unwrap();
    assert_eq!(extension.metadata_address, Some(mint).try_into().unwrap());

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::InitializeMetadata.into(),
            &mint.to_string(),
            name,
            symbol,
            uri,
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let fetched_metadata = mint_state
        .get_variable_len_extension::<TokenMetadata>()
        .unwrap();
    assert_eq!(fetched_metadata.name, name);
    assert_eq!(fetched_metadata.symbol, symbol);
    assert_eq!(fetched_metadata.uri, uri);
    assert_eq!(fetched_metadata.mint, mint);
    assert_eq!(
        fetched_metadata.update_authority,
        Some(payer.pubkey()).try_into().unwrap()
    );
    assert_eq!(fetched_metadata.additional_metadata, []);

    // update canonical field
    let new_value = "THIS!";
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMetadata.into(),
            &mint.to_string(),
            "NAME",
            new_value,
        ],
    )
    .await
    .unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let fetched_metadata = mint_state
        .get_variable_len_extension::<TokenMetadata>()
        .unwrap();
    assert_eq!(fetched_metadata.name, new_value);

    // add new field
    let field = "My field!";
    let value = "Try and stop me";
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMetadata.into(),
            &mint.to_string(),
            field,
            value,
        ],
    )
    .await
    .unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let fetched_metadata = mint_state
        .get_variable_len_extension::<TokenMetadata>()
        .unwrap();
    assert_eq!(
        fetched_metadata.additional_metadata,
        [(field.to_string(), value.to_string())]
    );

    // remove it
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMetadata.into(),
            &mint.to_string(),
            field,
            "--remove",
        ],
    )
    .await
    .unwrap();
    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let fetched_metadata = mint_state
        .get_variable_len_extension::<TokenMetadata>()
        .unwrap();
    assert_eq!(fetched_metadata.additional_metadata, []);

    // fail to remove name
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateMetadata.into(),
            &mint.to_string(),
            "name",
            "--remove",
        ],
    )
    .await
    .unwrap_err();

    // update authority
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &mint.to_string(),
            "metadata",
            &mint.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let fetched_metadata = mint_state
        .get_variable_len_extension::<TokenMetadata>()
        .unwrap();
    assert_eq!(
        fetched_metadata.update_authority,
        Some(mint).try_into().unwrap()
    );
}

async fn group(test_validator: &TestValidator, payer: &Keypair) {
    let program_id = spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, &program_id);
    let max_size = 10;

    // Create token
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--enable-group",
        ],
    )
    .await;

    let value: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
    let mint = Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();

    // Initialize the group
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::InitializeGroup.into(),
            &mint.to_string(),
            &max_size.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();

    let extension = mint_state.get_extension::<TokenGroup>().unwrap();
    assert_eq!(
        extension.update_authority,
        Some(payer.pubkey()).try_into().unwrap()
    );
    assert_eq!(extension.max_size, max_size.into());

    let extension_pointer = mint_state.get_extension::<GroupPointer>().unwrap();
    assert_eq!(
        extension_pointer.group_address,
        Some(mint).try_into().unwrap()
    );

    let new_max_size = 12;

    // Update token-group max-size
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateGroupMaxSize.into(),
            &mint.to_string(),
            &new_max_size.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();

    let updated_mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();

    let updated_extension = updated_mint_state.get_extension::<TokenGroup>().unwrap();
    assert_eq!(updated_extension.max_size, new_max_size.into());

    // Create member token
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--program-id",
            &program_id.to_string(),
            "--enable-member",
        ],
    )
    .await
    .unwrap();

    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    let member_mint =
        Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();

    // Initialize it as a member of the group
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::InitializeMember.into(),
            &member_mint.to_string(),
            &mint.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let group_mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = group_mint_state.get_extension::<TokenGroup>().unwrap();
    assert_eq!(u64::from(extension.size), 1);

    let account = config.rpc_client.get_account(&member_mint).await.unwrap();
    let member_mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = member_mint_state
        .get_extension::<TokenGroupMember>()
        .unwrap();
    assert_eq!(extension.group, mint);
    assert_eq!(extension.mint, member_mint);
    assert_eq!(u64::from(extension.member_number), 1);

    // update authority
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &mint.to_string(),
            "group",
            &mint.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&mint).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = mint_state.get_extension::<TokenGroup>().unwrap();
    assert_eq!(extension.update_authority, Some(mint).try_into().unwrap());
}

async fn compute_budget(test_validator: &TestValidator, payer: &Keypair) {
    for program_id in VALID_TOKEN_PROGRAM_IDS.iter() {
        let mut config = test_config_with_default_signer(test_validator, payer, program_id);
        config.compute_unit_price = Some(42);
        config.compute_unit_limit = ComputeUnitLimit::Static(40_000);
        run_transfer_test(&config, payer).await;
    }
}

async fn scaled_ui_amount(test_validator: &TestValidator, payer: &Keypair) {
    let mut config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    // create token with scaled ui amount extension
    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    let ui_multiplier = 1.0;

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--ui-amount-multiplier",
            &ui_multiplier.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<ScaledUiAmountConfig>().unwrap();
    assert_eq!(f64::from(extension.multiplier), ui_multiplier);

    config.output_format = OutputFormat::Display;
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Display.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    assert!(result.contains("Scaled UI amount:"));
    assert!(result.contains("Multiplier:"));
    config.output_format = OutputFormat::JsonCompact;

    // update multiplier
    let new_ui_multiplier = 5.0;
    let new_ui_multiplier_timestamp = 0;

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::UpdateUiAmountMultiplier.into(),
            &token_pubkey.to_string(),
            &new_ui_multiplier.to_string(),
            &new_ui_multiplier_timestamp.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<ScaledUiAmountConfig>().unwrap();
    assert_eq!(f64::from(extension.multiplier), new_ui_multiplier);
    assert_eq!(f64::from(extension.new_multiplier), new_ui_multiplier);
    assert_eq!(
        i64::from(extension.new_multiplier_effective_timestamp),
        new_ui_multiplier_timestamp
    );

    // disable authority
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &token_pubkey.to_string(),
            "scaled-ui-amount",
            "--disable",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<ScaledUiAmountConfig>().unwrap();
    assert_eq!(Option::<Pubkey>::from(extension.authority), None,);
}

async fn pause(test_validator: &TestValidator, payer: &Keypair) {
    let mut config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    // create token with pausable extension
    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-pause",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<PausableConfig>().unwrap();
    assert!(!bool::from(extension.paused));

    config.output_format = OutputFormat::Display;
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Display.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    assert!(result.contains("Pausable:"));
    assert!(result.contains("Active"));
    config.output_format = OutputFormat::JsonCompact;

    // pause the mint
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Pause.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<PausableConfig>().unwrap();
    assert!(bool::from(extension.paused));

    // resume the mint
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Resume.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<PausableConfig>().unwrap();
    assert!(!bool::from(extension.paused));

    // disable pause
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Authorize.into(),
            &token_pubkey.to_string(),
            "pause",
            "--disable",
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<PausableConfig>().unwrap();
    assert_eq!(Option::<Pubkey>::from(extension.authority), None,);
}

async fn multisig_pause(test_validator: &TestValidator, payer: &Keypair) {
    let m = 2;
    let n = 3u8;
    let (multisig_members, multisig_paths): (Vec<_>, Vec<_>) = std::iter::repeat_with(Keypair::new)
        .take(n as usize)
        .map(|s| {
            let keypair_file = NamedTempFile::new().unwrap();
            write_keypair_file(&s, &keypair_file).unwrap();
            (s.pubkey(), keypair_file)
        })
        .unzip();

    let fee_payer_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(payer, &fee_payer_keypair_file).unwrap();

    let program_id = &spl_token_2022_interface::id();
    let config = test_config_with_default_signer(test_validator, payer, program_id);

    let multisig = Arc::new(Keypair::new());
    let multisig_pubkey = multisig.pubkey();
    let multisig_path = NamedTempFile::new().unwrap();
    write_keypair_file(&multisig, &multisig_path).unwrap();

    let multisig_strings = multisig_members
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>();
    process_test_command(
        &config,
        payer,
        [
            "spl-token",
            CommandName::CreateMultisig.into(),
            "--address-keypair",
            multisig_path.path().to_str().unwrap(),
            "--program-id",
            &program_id.to_string(),
            &m.to_string(),
        ]
        .into_iter()
        .chain(multisig_strings.iter().map(|p| p.as_str())),
    )
    .await
    .unwrap();

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-pause",
            "--owner",
            &multisig_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Pause.into(),
            &token_pubkey.to_string(),
            "--pause-authority",
            &multisig_pubkey.to_string(),
            "--multisig-signer",
            multisig_paths[0].path().to_str().unwrap(),
            "--multisig-signer",
            multisig_paths[1].path().to_str().unwrap(),
            "--fee-payer",
            fee_payer_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<PausableConfig>().unwrap();
    assert!(bool::from(extension.paused));

    exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Resume.into(),
            &token_pubkey.to_string(),
            "--pause-authority",
            &multisig_pubkey.to_string(),
            "--multisig-signer",
            multisig_paths[0].path().to_str().unwrap(),
            "--multisig-signer",
            multisig_paths[1].path().to_str().unwrap(),
            "--fee-payer",
            fee_payer_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<PausableConfig>().unwrap();
    assert!(!bool::from(extension.paused));
}

async fn permissioned_burn(test_validator: &TestValidator, payer: &Keypair) {
    let mut config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token = token.pubkey();

    let burn_authority = Keypair::new();
    let burn_authority_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&burn_authority, &burn_authority_keypair_file).unwrap();
    let mint_authority = Keypair::new();
    let mint_authority_file = NamedTempFile::new().unwrap();
    write_keypair_file(&mint_authority, &mint_authority_file).unwrap();
    let mint_authority_path = mint_authority_file.path().to_str().unwrap();
    let mint_authority_address = mint_authority.pubkey().to_string();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--mint-authority",
            &mint_authority_address,
            "--permissioned-burn",
            burn_authority.pubkey().to_string().as_str(),
        ],
    )
    .await
    .unwrap();

    let account = config.rpc_client.get_account(&token).await.unwrap();
    let test_mint = StateWithExtensionsOwned::<Mint>::unpack(account.data).unwrap();
    let extension = test_mint.get_extension::<PermissionedBurnConfig>().unwrap();
    assert_eq!(
        Option::<Pubkey>::from(extension.authority),
        Some(burn_authority.pubkey())
    );

    let expected_authority = burn_authority.pubkey().to_string();
    config.output_format = OutputFormat::Display;
    let output = process_test_command(
        &config,
        payer,
        &["spl-token", CommandName::Display.into(), &token.to_string()],
    )
    .await
    .unwrap();
    assert!(output.contains("Permissioned burn authority:"));
    assert!(output.contains(&expected_authority));

    config.output_format = OutputFormat::JsonCompact;
    let output = process_test_command(
        &config,
        payer,
        &["spl-token", CommandName::Display.into(), &token.to_string()],
    )
    .await
    .unwrap();
    let output: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert!(
        output["extensions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|extension| {
                extension["extension"] == "permissionedBurnConfig"
                    && extension["state"]["authority"] == expected_authority
            }),
        "Unexpected Permissioned Burn JSON: {output}"
    );

    // do a burn
    let source = create_associated_account(&config, payer, &token, &payer.pubkey()).await;
    let ui_amount = 100.0;
    process_memo_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &token.to_string(),
            &ui_amount.to_string(),
            &source.to_string(),
            "--mint-authority",
            mint_authority_path,
        ],
    )
    .await;

    process_memo_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &source.to_string(),
            "10",
            "--permissioned-burn-authority",
            burn_authority_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await;

    // Confidential permissioned burns attach the memo after the proof setup.
    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            "--enable-confidential-transfers",
            "auto",
            "--enable-confidential-mint-burn",
            "--mint-authority",
            &mint_authority_address,
            "--permissioned-burn",
            &burn_authority.pubkey().to_string(),
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    let confidential_token =
        Pubkey::from_str(value["commandOutput"]["address"].as_str().unwrap()).unwrap();
    let confidential_source =
        create_confidential_auxiliary_account(&config, payer, confidential_token).await;
    process_memo_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &confidential_token.to_string(),
            &ui_amount.to_string(),
            &confidential_source.to_string(),
            "--mint-authority",
            mint_authority_path,
        ],
    )
    .await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &confidential_source.to_string(),
        ],
    )
    .await
    .unwrap();

    process_memo_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &confidential_source.to_string(),
            "10",
            "--permissioned-burn-authority",
            burn_authority_keypair_file.path().to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(
        decrypted_confidential_balances(&config, payer, &confidential_source).await,
        (0.0, 90.0)
    );
}

async fn confidential_mint_burn(test_validator: &TestValidator, payer: &Keypair) {
    use solana_zk_sdk::encryption::elgamal::ElGamalKeypair;

    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    // Create a token with both confidential transfers and confidential
    // mint/burn enabled
    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
            "--enable-confidential-mint-burn",
        ],
    )
    .await
    .unwrap();

    // Create and configure an associated token account
    let account = create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    // Mint confidentially
    let mint_amount = 100.0;
    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &token_pubkey.to_string(),
            &mint_amount.to_string(),
            &account.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(&output, CONFIDENTIAL_MINT_OR_BURN_TRANSACTIONS);
    assert_output_has_transactions(&output, &["confidential mint"]);

    // Apply the pending balance so we can burn it
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    let display_args = [
        "spl-token",
        CommandName::Display.into(),
        &token_pubkey.to_string(),
        "--decrypt",
    ];
    let result = process_test_command(&config, payer, display_args)
        .await
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialSupply"]["uiAmount"],
        mint_amount
    );

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert!(value.get("decryptedConfidentialSupply").is_none());

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &token_pubkey.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialSupply"]["uiAmount"],
        mint_amount
    );

    let (elgamal_keypair, aes_key) = derive_confidential_keys(payer).unwrap();
    let elgamal_keypair_file = NamedTempFile::new().unwrap();
    elgamal_keypair
        .write_json_file(elgamal_keypair_file.path())
        .unwrap();
    let aes_key_file = NamedTempFile::new().unwrap();
    aes_key.write_to_file(aes_key_file.path()).unwrap();
    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &token_pubkey.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            aes_key_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialSupply"]["uiAmount"],
        mint_amount
    );

    let wrong_elgamal_keypair_file = NamedTempFile::new().unwrap();
    ElGamalKeypair::new_rand()
        .write_json_file(wrong_elgamal_keypair_file.path())
        .unwrap();
    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &token_pubkey.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            wrong_elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            aes_key_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("ElGamal keypair does not match the encryption key"));

    let wrong_aes_key_file = NamedTempFile::new().unwrap();
    AeKey::new_rand()
        .write_to_file(wrong_aes_key_file.path())
        .unwrap();
    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &token_pubkey.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            wrong_aes_key_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("AES key matches the one used to encrypt the supply"));

    let wrong_owner = Keypair::new();
    let wrong_owner_config = test_config_with_default_signer(
        test_validator,
        &wrong_owner,
        &spl_token_2022_interface::id(),
    );
    let error = process_test_command(
        &wrong_owner_config,
        &wrong_owner,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &token_pubkey.to_string(),
            "--decrypt",
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("does not match the encryption key"));

    // Burn confidentially
    let burn_amount = 50.0;
    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &account.to_string(),
            &burn_amount.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(&output, CONFIDENTIAL_MINT_OR_BURN_TRANSACTIONS);
    assert_output_has_transactions(&output, &["confidential burn"]);

    // Apply pending burn to the mint's supply
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBurn.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    // The decryptable supply is not updated by burns, so once the applied
    // burns exceed 2^32 base units the current supply can no longer be
    // recovered from it, and decryption reports an error instead
    let error = process_test_command(&config, payer, display_args)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Failed to decrypt confidential supply"));
    assert!(error.contains("update-decryptable-supply"));
}

async fn confidential_custom_keys(test_validator: &TestValidator, payer: &Keypair) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
            "--enable-confidential-mint-burn",
        ],
    )
    .await
    .unwrap();

    let account = create_associated_account(&config, payer, &token_pubkey, &payer.pubkey()).await;
    let elgamal_keypair = ElGamalKeypair::new_rand();
    let aes_key = AeKey::new_rand();
    let (elgamal_file, aes_file) = write_confidential_key_files(&elgamal_keypair, &aes_key);
    let elgamal_path = elgamal_file.path().to_str().unwrap();
    let aes_path = aes_file.path().to_str().unwrap();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();

    let account_data = config.rpc_client.get_account(&account).await.unwrap();
    let state = StateWithExtensionsOwned::<Account>::unpack(account_data.data).unwrap();
    let extension = state
        .get_extension::<ConfidentialTransferAccount>()
        .unwrap();
    let (derived_elgamal, _) = derive_confidential_keys(payer).unwrap();
    assert_eq!(
        extension.elgamal_pubkey,
        PodElGamalPubkey::from(*elgamal_keypair.pubkey()),
    );
    assert_ne!(
        extension.elgamal_pubkey,
        PodElGamalPubkey::from(*derived_elgamal.pubkey()),
    );

    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &token_pubkey.to_string(),
            "100",
            &account.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(&output, CONFIDENTIAL_MINT_OR_BURN_TRANSACTIONS);
    assert_output_has_transactions(&output, &["confidential mint"]);

    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("does not match the encryption key"));

    let (wrong_elgamal_file, wrong_aes_file) =
        write_confidential_key_files(&ElGamalKeypair::new_rand(), &AeKey::new_rand());
    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &token_pubkey.to_string(),
            "--elgamal-keypair",
            wrong_elgamal_file.path().to_str().unwrap(),
            "--aes-key",
            wrong_aes_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("does not match the encryption key"));

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &token_pubkey.to_string(),
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();

    let result = exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Display.into(),
            &account.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
            "--output",
            "json-compact",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        100.0,
    );

    let recipient = create_auxiliary_account(&config, payer, token_pubkey).await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            "--address",
            &recipient.to_string(),
        ],
    )
    .await
    .unwrap();

    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &token_pubkey.to_string(),
            "20",
            &recipient.to_string(),
            "--confidential",
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("does not match the encryption key"));

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Transfer.into(),
            &token_pubkey.to_string(),
            "20",
            &recipient.to_string(),
            "--confidential",
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &recipient.to_string(),
        ],
    )
    .await
    .unwrap();

    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &account.to_string(),
            "30",
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(&output, CONFIDENTIAL_MINT_OR_BURN_TRANSACTIONS);
    assert_output_has_transactions(&output, &["confidential burn"]);

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBurn.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &account.to_string(),
            "ALL",
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();
    let result = exec_test_cmd(
        &config,
        &[
            "spl-token",
            CommandName::Display.into(),
            &account.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
            "--output",
            "json-compact",
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        value["decryptedConfidentialBalances"]["availableBalance"]["uiAmount"],
        0.0,
    );

    // Withdraw and empty are illegal on confidential mint-burn mints, so cover
    // those commands on a regular confidential-transfer mint.
    let transfer_token = Keypair::new();
    let transfer_token_file = NamedTempFile::new().unwrap();
    write_keypair_file(&transfer_token, &transfer_token_file).unwrap();
    let transfer_mint = transfer_token.pubkey();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            transfer_token_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
        ],
    )
    .await
    .unwrap();
    let transfer_account =
        create_associated_account(&config, payer, &transfer_mint, &payer.pubkey()).await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &transfer_mint.to_string(),
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();
    mint_tokens(&config, payer, transfer_mint, 50.0, transfer_account)
        .await
        .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::DepositConfidentialTokens.into(),
            &transfer_mint.to_string(),
            "50",
            "--address",
            &transfer_account.to_string(),
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            "--address",
            &transfer_account.to_string(),
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();

    let output = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::WithdrawConfidentialTokens.into(),
            &transfer_mint.to_string(),
            "50",
            "--address",
            &transfer_account.to_string(),
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();
    assert_output_has_transactions(&output, CONFIDENTIAL_WITHDRAW_TRANSACTIONS);

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::EmptyConfidentialTransferAccount.into(),
            "--address",
            &transfer_account.to_string(),
            "--elgamal-keypair",
            elgamal_path,
            "--aes-key",
            aes_path,
        ],
    )
    .await
    .unwrap();
}

async fn confidential_mint_burn_update_decryptable_supply_cli(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());

    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();
    let token_pubkey = token.pubkey();

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
            "--enable-confidential-mint-burn",
        ],
    )
    .await
    .unwrap();

    let mint_account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint_account.data).unwrap();
    let initial_decryptable_supply = mint_state
        .get_extension::<ConfidentialMintBurn>()
        .unwrap()
        .decryptable_supply;
    let (_, supply_aes_key) = derive_confidential_keys(payer).unwrap();
    let new_decryptable_supply = supply_aes_key.encrypt(42_u64).into();
    assert_ne!(initial_decryptable_supply, new_decryptable_supply);

    let cli_args = vec![
        "spl-token".to_string(),
        "update-decryptable-supply".to_string(),
        token_pubkey.to_string(),
        new_decryptable_supply.to_string(),
    ];
    let default_decimals = format!("{}", spl_token_2022_interface::native_mint::DECIMALS);
    let minimum_signers_help = minimum_signers_help_string();
    let multisig_member_help = multisig_member_help_string();
    let app_matches = app(
        &default_decimals,
        &minimum_signers_help,
        &multisig_member_help,
    )
    .try_get_matches_from(cli_args)
    .unwrap_or_else(|error| panic!("{error}"));
    let (sub_command, matches) = app_matches.subcommand().unwrap();
    let sub_command = CommandName::from_str(sub_command).unwrap();
    let bulk_signers: Vec<Arc<dyn Signer>> = vec![Arc::new(clone_keypair(payer))];
    process_command(&sub_command, matches, &config, None, bulk_signers)
        .await
        .unwrap();

    let mint_account = config.rpc_client.get_account(&token_pubkey).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint_account.data).unwrap();
    let updated_decryptable_supply = mint_state
        .get_extension::<ConfidentialMintBurn>()
        .unwrap()
        .decryptable_supply;
    assert_eq!(updated_decryptable_supply, new_decryptable_supply);
}

async fn create_confidential_mint_burn_token(config: &Config<'_>, payer: &Keypair) -> Pubkey {
    let token = Keypair::new();
    let token_keypair_file = NamedTempFile::new().unwrap();
    write_keypair_file(&token, &token_keypair_file).unwrap();

    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::CreateToken.into(),
            token_keypair_file.path().to_str().unwrap(),
            "--enable-confidential-transfers",
            "auto",
            "--enable-confidential-mint-burn",
        ],
    )
    .await
    .unwrap();

    token.pubkey()
}

async fn supply_elgamal_pubkey_of(config: &Config<'_>, token: &Pubkey) -> PodElGamalPubkey {
    let mint_account = config.rpc_client.get_account(token).await.unwrap();
    let mint_state = StateWithExtensionsOwned::<Mint>::unpack(mint_account.data).unwrap();
    mint_state
        .get_extension::<ConfidentialMintBurn>()
        .unwrap()
        .supply_elgamal_pubkey
}

async fn create_confidential_mint_burn_token_with_supply(
    config: &Config<'_>,
    payer: &Keypair,
    ui_amount: &str,
) -> (Pubkey, Pubkey) {
    let token_pubkey = create_confidential_mint_burn_token(config, payer).await;
    let account = create_associated_account(config, payer, &token_pubkey, &payer.pubkey()).await;
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::ConfigureConfidentialTransferAccount.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &token_pubkey.to_string(),
            ui_amount,
            &account.to_string(),
        ],
    )
    .await
    .unwrap();
    (token_pubkey, account)
}

fn write_elgamal_keypair_file(elgamal_keypair: &ElGamalKeypair) -> NamedTempFile {
    let file = NamedTempFile::new().unwrap();
    elgamal_keypair.write_json_file(file.path()).unwrap();
    file
}

async fn rotate_supply_elgamal_pubkey_cli(
    config: &Config<'_>,
    payer: &Keypair,
    token_pubkey: &Pubkey,
    new_elgamal_pubkey: &str,
) -> CommandResult {
    process_test_command(
        config,
        payer,
        &[
            "spl-token",
            CommandName::RotateSupplyElgamalPubkey.into(),
            &token_pubkey.to_string(),
            "--new-elgamal-pubkey",
            new_elgamal_pubkey,
        ],
    )
    .await
}

async fn confidential_mint_burn_rotate_supply_elgamal_pubkey(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let (token_pubkey, account) =
        create_confidential_mint_burn_token_with_supply(&config, payer, "100").await;

    // rotate to a new supply ElGamal keypair; the AES key is not rotated
    let (_, supply_aes_key) = derive_confidential_keys(payer).unwrap();
    let new_supply_elgamal_keypair = ElGamalKeypair::new_rand();
    let new_elgamal_keypair_file = write_elgamal_keypair_file(&new_supply_elgamal_keypair);
    let aes_key_file = NamedTempFile::new().unwrap();
    supply_aes_key.write_to_file(aes_key_file.path()).unwrap();

    rotate_supply_elgamal_pubkey_cli(
        &config,
        payer,
        &token_pubkey,
        new_elgamal_keypair_file.path().to_str().unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(
        supply_elgamal_pubkey_of(&config, &token_pubkey).await,
        PodElGamalPubkey::from(*new_supply_elgamal_keypair.pubkey())
    );

    // the derived supply keys no longer match the mint
    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &token_pubkey.to_string(),
            "50",
            &account.to_string(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("does not match"));

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Mint.into(),
            &token_pubkey.to_string(),
            "50",
            &account.to_string(),
            "--elgamal-keypair",
            new_elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            aes_key_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();

    let result = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Supply.into(),
            &token_pubkey.to_string(),
            "--decrypt",
            "--elgamal-keypair",
            new_elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            aes_key_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(value["decryptedConfidentialSupply"]["uiAmount"], 150.0);
}

async fn confidential_mint_burn_rotate_supply_elgamal_pubkey_wrong_key(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let (token_pubkey, _account) =
        create_confidential_mint_burn_token_with_supply(&config, payer, "100").await;
    let initial_supply_elgamal_pubkey = supply_elgamal_pubkey_of(&config, &token_pubkey).await;

    let wrong_elgamal_keypair_file = write_elgamal_keypair_file(&ElGamalKeypair::new_rand());
    let wrong_aes_key_file = NamedTempFile::new().unwrap();
    AeKey::new_rand()
        .write_to_file(wrong_aes_key_file.path())
        .unwrap();
    let new_supply_elgamal_keypair = ElGamalKeypair::new_rand();
    let new_elgamal_keypair_file = write_elgamal_keypair_file(&new_supply_elgamal_keypair);

    let error = process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::RotateSupplyElgamalPubkey.into(),
            &token_pubkey.to_string(),
            "--new-elgamal-pubkey",
            new_elgamal_keypair_file.path().to_str().unwrap(),
            "--elgamal-keypair",
            wrong_elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            wrong_aes_key_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("does not match the encryption key"));

    // rotating once works, rotating again with the derived key does not
    rotate_supply_elgamal_pubkey_cli(
        &config,
        payer,
        &token_pubkey,
        new_elgamal_keypair_file.path().to_str().unwrap(),
    )
    .await
    .unwrap();
    assert_ne!(
        supply_elgamal_pubkey_of(&config, &token_pubkey).await,
        initial_supply_elgamal_pubkey
    );

    // the new pubkey can also be given as base64
    let another_supply_elgamal_pubkey =
        PodElGamalPubkey::from(*ElGamalKeypair::new_rand().pubkey());
    let error = rotate_supply_elgamal_pubkey_cli(
        &config,
        payer,
        &token_pubkey,
        &another_supply_elgamal_pubkey.to_string(),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("does not match the encryption key"));
    assert!(error.contains("--elgamal-keypair"));

    let (_, supply_aes_key) = derive_confidential_keys(payer).unwrap();
    let aes_key_file = NamedTempFile::new().unwrap();
    supply_aes_key.write_to_file(aes_key_file.path()).unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::RotateSupplyElgamalPubkey.into(),
            &token_pubkey.to_string(),
            "--new-elgamal-pubkey",
            &another_supply_elgamal_pubkey.to_string(),
            "--elgamal-keypair",
            new_elgamal_keypair_file.path().to_str().unwrap(),
            "--aes-key",
            aes_key_file.path().to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        supply_elgamal_pubkey_of(&config, &token_pubkey).await,
        another_supply_elgamal_pubkey
    );
}

async fn confidential_mint_burn_rotate_supply_elgamal_pubkey_pending_burn(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let (token_pubkey, account) =
        create_confidential_mint_burn_token_with_supply(&config, payer, "100").await;
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBalance.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::Burn.into(),
            &account.to_string(),
            "0.001",
        ],
    )
    .await
    .unwrap();

    let new_elgamal_keypair_file = write_elgamal_keypair_file(&ElGamalKeypair::new_rand());
    let error = rotate_supply_elgamal_pubkey_cli(
        &config,
        payer,
        &token_pubkey,
        new_elgamal_keypair_file.path().to_str().unwrap(),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("pending burn"));

    process_test_command(
        &config,
        payer,
        &[
            "spl-token",
            CommandName::ApplyPendingBurn.into(),
            &token_pubkey.to_string(),
        ],
    )
    .await
    .unwrap();
    rotate_supply_elgamal_pubkey_cli(
        &config,
        payer,
        &token_pubkey,
        new_elgamal_keypair_file.path().to_str().unwrap(),
    )
    .await
    .unwrap();
}

async fn confidential_mint_burn_rotate_supply_elgamal_pubkey_never_minted(
    test_validator: &TestValidator,
    payer: &Keypair,
) {
    let config =
        test_config_with_default_signer(test_validator, payer, &spl_token_2022_interface::id());
    let token_pubkey = create_confidential_mint_burn_token(&config, payer).await;
    let initial_supply_elgamal_pubkey = supply_elgamal_pubkey_of(&config, &token_pubkey).await;

    let new_elgamal_keypair_file = write_elgamal_keypair_file(&ElGamalKeypair::new_rand());
    let error = rotate_supply_elgamal_pubkey_cli(
        &config,
        payer,
        &token_pubkey,
        new_elgamal_keypair_file.path().to_str().unwrap(),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("no confidential supply ciphertext"));
    assert_eq!(
        supply_elgamal_pubkey_of(&config, &token_pubkey).await,
        initial_supply_elgamal_pubkey
    );
}
