import path from 'node:path';

import { getCreateAccountInstruction, systemProgram } from '@solana-program/system';
import {
    Address,
    SolanaErrorCode,
    Transaction,
    TransactionPlanResult,
    TransactionSigner,
    assertIsSingleTransactionPlanResult,
    createClient,
    generateKeyPairSigner,
    getAddressDecoder,
    isSome,
    lamports,
    none,
    sequentialInstructionPlan,
    some,
} from '@solana/kit';
import { TransactionMetadata, litesvm } from '@solana/kit-plugin-litesvm';
import { solanaLocalRpc } from '@solana/kit-plugin-rpc';
import { airdropSigner, generatedSigner } from '@solana/kit-plugin-signer';
import { AeCiphertext, AeKey, ElGamalKeypair } from '@solana/zk-sdk/bundler';
import { expect } from 'vitest';

import {
    ASSOCIATED_TOKEN_PROGRAM_ADDRESS,
    Extension,
    ExtensionArgs,
    Mint,
    TOKEN_2022_PROGRAM_ADDRESS,
    Token,
    associatedTokenProgram,
    extension,
    fetchMint,
    fetchToken,
    findAssociatedTokenPda,
    getConfidentialDepositInstruction,
    getCreateTokenInstructionPlan,
    getInitializeMultisig2Instruction,
    getMintToInstruction,
    getMultisigSize,
    token2022Program,
} from '../src';
import {
    getApplyConfidentialPendingBalanceInstructionFromToken,
    getCreateConfidentialTransferAccountInstructionPlan,
} from '../src/confidential';

const TOKEN_2022_BINARY_PATH = path.resolve(__dirname, '..', '..', '..', 'target', 'deploy', 'spl_token_2022.so');

// Built from `solana-program/associated-token-account` @ 078749f8b93e via
// `make build-sbf-pinocchio-program` (`cargo-build-sbf 4.6.0`, `platform-tools v1.58`).
// TODO: Drop this fixture and use LiteSVM's builtin once p-ATA ships in LiteSVM.
const ASSOCIATED_TOKEN_BINARY_PATH = path.resolve(
    __dirname,
    'fixtures',
    'pinocchio_associated_token_account_program.so',
);

// The default test client runs against an in-process LiteSVM instance. The
// Token-2022 and Associated Token programs are loaded from their compiled `.so`
// files; the System, legacy Token, and ZK ElGamal Proof program accounts are
// LiteSVM builtins.
export const createTestClient = () => {
    return createClient()
        .use(generatedSigner())
        .use(litesvm())
        .use(airdropSigner(lamports(1_000_000_000n)))
        .use(client => {
            // Must run after the `litesvm()` plugin so `client.svm` is available.
            client.svm.addProgramFromFile(TOKEN_2022_PROGRAM_ADDRESS, TOKEN_2022_BINARY_PATH);
            client.svm.addProgramFromFile(ASSOCIATED_TOKEN_PROGRAM_ADDRESS, ASSOCIATED_TOKEN_BINARY_PATH);
            return client;
        })
        .use(systemProgram())
        .use(token2022Program())
        .use(associatedTokenProgram());
};

// A validator-backed client for the confidential-transfer tests that verify
// zero-knowledge proofs. LiteSVM's builtin ZK ElGamal Proof program does not
// execute proof verification, so those tests must run against a local
// `solana-test-validator` (started by `make test-js-clients-js`).
//
// `estimateResourceLimits` is passed straight through to `solanaLocalRpc`, so
// leaving it unset matches the plugin default (`true`): the planner reserves a
// provisory `SetComputeUnitLimit` instruction and the executor simulates each
// transaction to set the estimated limit before sending, mirroring what a
// typical consumer gets. The record-backed proof helpers are exercised under
// this default.
//
// Set it to `false` for tests that send an inline range proof (e.g. the transfer
// `BatchedRangeProofU128` or the withdraw `BatchedRangeProofU64`): those verify
// transactions carry the proof in their instruction data and sit within a few
// bytes of the transaction size limit, so they cannot also accommodate the
// provisory compute-unit-limit instruction. They verify within the default
// compute budget without it.
export const createValidatorClient = ({ estimateResourceLimits }: { estimateResourceLimits?: boolean } = {}) => {
    return createClient()
        .use(generatedSigner())
        .use(solanaLocalRpc({ transactionConfig: { estimateResourceLimits } }))
        .use(airdropSigner(lamports(1_000_000_000n)))
        .use(systemProgram())
        .use(token2022Program())
        .use(associatedTokenProgram());
};

export type LiteSvmClient = Awaited<ReturnType<typeof createTestClient>>;
export type ValidatorClient = Awaited<ReturnType<typeof createValidatorClient>>;
export type Client = LiteSvmClient | ValidatorClient;

// Returns the innermost cause of an operation that must fail.
export async function getRootCauseOfRejection(promise: Promise<unknown>): Promise<unknown> {
    let error = await promise.then(
        () => {
            throw new Error('Expected the promise to reject.');
        },
        (reason: unknown) => reason,
    );
    while (error instanceof Error && error.cause) {
        error = error.cause;
    }
    return error;
}

export const generateKeyPairSignerWithSol = async (client: Client, putativeLamports: bigint = 1_000_000_000n) => {
    const signer = await generateKeyPairSigner();
    await client.airdrop(signer.address, lamports(putativeLamports));
    return signer;
};

type SingleSendResult = Awaited<ReturnType<LiteSvmClient['sendTransaction']>>;

// The context of a single, successful LiteSVM transaction: the executed
// transaction (with its compiled message bytes) and the LiteSVM
// `TransactionMetadata` (return data, logs, etc.).
type ExecutedTransactionContext = {
    transaction: Transaction;
    transactionMetadata: TransactionMetadata;
};

// Narrows the result of `client.sendTransaction` to the context of its single,
// successful transaction. Asserts the result is indeed a single transaction
// plan result before exposing the LiteSVM-specific context typing.
export const getSingleTransactionContext = (
    result: SingleSendResult | TransactionPlanResult,
): ExecutedTransactionContext => {
    assertIsSingleTransactionPlanResult(result);
    return result.context as unknown as ExecutedTransactionContext;
};

export const createToken = async (input: {
    client: Client;
    payer: TransactionSigner;
    mint: Address;
    owner: TransactionSigner;
    extensions?: ExtensionArgs[];
}): Promise<Address> => {
    const token = await generateKeyPairSigner();
    await input.client.token2022.instructions
        .createToken({
            payer: input.payer,
            newToken: token,
            mint: input.mint,
            owner: input.owner,
            extensions: input.extensions,
        })
        .sendTransaction();
    return token.address;
};

export const createTokenWithAmount = async (input: {
    client: Client;
    payer: TransactionSigner;
    mint: Address;
    owner: TransactionSigner;
    mintAuthority: TransactionSigner;
    amount: number | bigint;
    extensions?: ExtensionArgs[];
}): Promise<Address> => {
    const token = await generateKeyPairSigner();
    const createTokenPlan = await getCreateTokenInstructionPlan(input.client, {
        payer: input.payer,
        newToken: token,
        mint: input.mint,
        owner: input.owner,
        extensions: input.extensions,
    });
    await input.client.sendTransaction(
        sequentialInstructionPlan([
            createTokenPlan,
            getMintToInstruction({
                mint: input.mint,
                token: token.address,
                mintAuthority: input.mintAuthority,
                amount: input.amount,
            }),
        ]),
    );
    return token.address;
};

// Mints `amount` tokens to an owner's associated token account (created if
// needed) via the plugin's `mintToATA` helper, and returns the ATA address.
export const createTokenPdaWithAmount = async (input: {
    client: Client;
    mint: Address;
    mintAuthority: TransactionSigner;
    owner: Address;
    amount: bigint;
    decimals: number;
}): Promise<Address> => {
    await input.client.token2022.instructions
        .mintToATA({
            mint: input.mint,
            owner: input.owner,
            mintAuthority: input.mintAuthority,
            amount: input.amount,
            decimals: input.decimals,
        })
        .sendTransaction();
    const [token] = await findAssociatedTokenPda({
        owner: input.owner,
        tokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
        mint: input.mint,
    });
    return token;
};

export const getTokenExtension = <TKind extends Extension['__kind']>(
    token: Token,
    kind: TKind,
): Extract<Extension, { __kind: TKind }> => {
    if (!isSome(token.extensions)) {
        throw new Error('Token account has no extensions.');
    }
    const found = token.extensions.value.find(e => e.__kind === kind);
    if (!found) {
        throw new Error(`Token account is missing the ${kind} extension.`);
    }
    return found as Extract<Extension, { __kind: TKind }>;
};

export const fetchAssociatedToken = async (client: Client, owner: Address, mint: Address): Promise<Token> => {
    const [token] = await findAssociatedTokenPda({ owner, tokenProgram: TOKEN_2022_PROGRAM_ADDRESS, mint });
    const { data } = await fetchToken(client.rpc, token);
    return data;
};

// Creates a mint configured for confidential transfers with auto-approval, so
// that newly configured accounts are immediately usable without a separate
// approval from the confidential transfer mint authority.
export const createConfidentialMint = async (input: {
    client: Client;
    payer: TransactionSigner;
    decimals?: number;
    auditorElgamalPubkey?: Address;
}): Promise<{ mint: Address; mintAuthority: TransactionSigner }> => {
    const [mintAuthority, mint] = await Promise.all([generateKeyPairSigner(), generateKeyPairSigner()]);
    await input.client.token2022.instructions
        .createMint({
            payer: input.payer,
            newMint: mint,
            decimals: input.decimals ?? 2,
            mintAuthority,
            extensions: [
                extension('ConfidentialTransferMint', {
                    authority: some(mintAuthority.address),
                    autoApproveNewAccounts: true,
                    auditorElgamalPubkey: input.auditorElgamalPubkey ? some(input.auditorElgamalPubkey) : none(),
                }),
            ],
        })
        .sendTransaction();
    return { mint: mint.address, mintAuthority };
};

// Creates a mint configured for confidential mint/burn: it carries both the
// `ConfidentialTransferMint` extension (auto-approve, required by mint/burn) and
// the `ConfidentialMintBurn` extension with a fresh supply ElGamal keypair and
// AES key and a zero-initialized encrypted/decryptable supply.
export const createConfidentialMintBurnMint = async (input: {
    client: Client;
    payer: TransactionSigner;
    decimals?: number;
    auditorElgamalPubkey?: Address;
    /**
     * When provided, the mint additionally carries the `PermissionedBurn`
     * extension with this authority — which forces confidential burns to use
     * the permissioned variant.
     */
    permissionedBurnAuthority?: TransactionSigner;
}): Promise<{
    mint: Address;
    mintAuthority: TransactionSigner;
    supplyElgamalKeypair: ElGamalKeypair;
    supplyAesKey: AeKey;
}> => {
    const [mintAuthority, mint] = await Promise.all([generateKeyPairSigner(), generateKeyPairSigner()]);
    const supplyElgamalKeypair = new ElGamalKeypair();
    const supplyAesKey = new AeKey();
    const supplyElgamalPubkey = getAddressDecoder().decode(new Uint8Array(supplyElgamalKeypair.pubkey().toBytes()));

    await input.client.token2022.instructions
        .createMint({
            payer: input.payer,
            newMint: mint,
            decimals: input.decimals ?? 2,
            mintAuthority,
            extensions: [
                extension('ConfidentialTransferMint', {
                    authority: some(mintAuthority.address),
                    autoApproveNewAccounts: true,
                    auditorElgamalPubkey: input.auditorElgamalPubkey ? some(input.auditorElgamalPubkey) : none(),
                }),
                extension('ConfidentialMintBurn', {
                    // The confidential supply and pending burn are zero-initialized;
                    // the decryptable supply is an AES encryption of zero.
                    confidentialSupply: new Uint8Array(64).fill(0),
                    decryptableSupply: supplyAesKey.encrypt(0n).toBytes(),
                    supplyElgamalPubkey,
                    pendingBurn: new Uint8Array(64).fill(0),
                }),
                ...(input.permissionedBurnAuthority
                    ? [extension('PermissionedBurn', { authority: some(input.permissionedBurnAuthority.address) })]
                    : []),
            ],
        })
        .sendTransaction();
    return { mint: mint.address, mintAuthority, supplyElgamalKeypair, supplyAesKey };
};

// Returns the `ConfidentialMintBurn` extension of a decoded mint, throwing if the
// mint does not carry it.
export const getConfidentialMintBurnExtension = (mint: Mint) => {
    if (!isSome(mint.extensions)) {
        throw new Error('Mint account is missing extensions.');
    }
    const extension = mint.extensions.value.find(candidate => candidate.__kind === 'ConfidentialMintBurn');
    if (!extension || extension.__kind !== 'ConfidentialMintBurn') {
        throw new Error('Mint account is missing the ConfidentialMintBurn extension.');
    }
    return extension;
};

// Fetches a mint-burn mint and decrypts its AES `decryptableSupply` — the
// cheap-to-decrypt supply representation the mint authority re-asserts via
// `UpdateDecryptableSupply`.
export const fetchDecryptableSupply = async (input: {
    client: Client;
    mint: Address;
    supplyAesKey: AeKey;
}): Promise<bigint> => {
    const { data: mintAccount } = await fetchMint(input.client.rpc, input.mint);
    const mintBurnExtension = getConfidentialMintBurnExtension(mintAccount);
    const ciphertext = AeCiphertext.fromBytes(new Uint8Array(mintBurnExtension.decryptableSupply));
    if (!ciphertext) {
        throw new Error('Failed to decode the decryptable supply ciphertext.');
    }
    return input.supplyAesKey.decrypt(ciphertext);
};

// Creates an M-of-N Token-2022 multisig account owned by `signers`. Instructions
// authorized by the multisig pass its address as the authority and the signing
// members as `multiSigners`.
export const createMultisig = async (input: {
    client: Client;
    payer: TransactionSigner;
    signers: Array<TransactionSigner>;
    m?: number;
}): Promise<Address> => {
    const multisig = await generateKeyPairSigner();
    const space = getMultisigSize();
    const rent = await input.client.rpc.getMinimumBalanceForRentExemption(BigInt(space)).send();
    await input.client.sendTransaction([
        getCreateAccountInstruction({
            payer: input.payer,
            newAccount: multisig,
            lamports: rent,
            space,
            programAddress: TOKEN_2022_PROGRAM_ADDRESS,
        }),
        getInitializeMultisig2Instruction({
            multisig: multisig.address,
            m: input.m ?? input.signers.length,
            signers: input.signers.map(signer => signer.address),
        }),
    ]);
    return multisig.address;
};

export type ConfidentialTokenAccount = {
    token: Address;
    elgamalKeypair: ElGamalKeypair;
    aesKey: AeKey;
};

// Creates and configures an associated token account for confidential transfers.
// The owner may be a multisig address, in which case its signing members must be
// passed as `multiSigners`.
export const createConfidentialTokenAccount = async (input: {
    client: Client;
    payer: TransactionSigner;
    owner: Address | TransactionSigner;
    mint: Address;
    includeConfidentialTransferFeeAmount?: boolean;
    multiSigners?: Array<TransactionSigner>;
}): Promise<ConfidentialTokenAccount> => {
    const elgamalKeypair = new ElGamalKeypair();
    const aesKey = new AeKey();
    const [token] = await findAssociatedTokenPda({
        owner: typeof input.owner === 'string' ? input.owner : input.owner.address,
        tokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
        mint: input.mint,
    });
    await input.client.sendTransaction(
        await getCreateConfidentialTransferAccountInstructionPlan({
            payer: input.payer,
            owner: input.owner,
            mint: input.mint,
            rpc: input.client.rpc,
            elgamalKeypair,
            aesKey,
            includeConfidentialTransferFeeAmount: input.includeConfidentialTransferFeeAmount,
            multiSigners: input.multiSigners,
        }),
    );
    return { token, elgamalKeypair, aesKey };
};

// Creates a confidential token account with `amount` tokens deposited and
// applied to its available confidential balance (ready to withdraw or transfer).
export const createConfidentialTokenAccountWithBalance = async (input: {
    client: Client;
    payer: TransactionSigner;
    owner: TransactionSigner;
    mint: Address;
    mintAuthority: TransactionSigner;
    decimals: number;
    amount: bigint;
    includeConfidentialTransferFeeAmount?: boolean;
}): Promise<ConfidentialTokenAccount> => {
    const account = await createConfidentialTokenAccount(input);

    // Mint public tokens, then deposit them into the confidential pending balance.
    await input.client.sendTransaction([
        getMintToInstruction({
            mint: input.mint,
            token: account.token,
            mintAuthority: input.mintAuthority,
            amount: input.amount,
        }),
        getConfidentialDepositInstruction({
            token: account.token,
            mint: input.mint,
            authority: input.owner,
            amount: input.amount,
            decimals: input.decimals,
        }),
    ]);

    // Apply the pending balance so the deposited amount becomes available.
    const { data: tokenAccount } = await fetchToken(input.client.rpc, account.token);
    await input.client.sendTransaction([
        getApplyConfidentialPendingBalanceInstructionFromToken({
            token: account.token,
            tokenAccount,
            authority: input.owner,
            elgamalSecretKey: account.elgamalKeypair.secret(),
            aesKey: account.aesKey,
        }),
    ]);

    return account;
};

export const expectInstructionError = async (promise: Promise<unknown>, code: SolanaErrorCode, customCode?: number) => {
    await expect(promise).rejects.toMatchObject({
        cause: {
            context: customCode === undefined ? { __code: code } : { __code: code, code: customCode },
        },
    });
};
