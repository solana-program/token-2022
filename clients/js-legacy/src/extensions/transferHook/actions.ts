import type { ConfirmOptions, Connection, Signer, TransactionSignature } from '@solana/web3.js';
import {
    ComputeBudgetProgram,
    PublicKey,
    sendAndConfirmTransaction,
    Transaction,
    TransactionMessage,
    VersionedTransaction,
} from '@solana/web3.js';
import { getSigners } from '../../actions/internal.js';
import { TOKEN_2022_PROGRAM_ID, TOKEN_PROGRAM_ID } from '../../constants.js';
import {
    createInitializeTransferHookInstruction,
    createTransferCheckedWithFeeAndTransferHookInstruction,
    createTransferCheckedWithTransferHookInstruction,
    createUpdateTransferHookInstruction,
} from './instructions.js';

/**
 * Initialize a transfer hook on a mint
 *
 * @param connection            Connection to use
 * @param payer                 Payer of the transaction fees
 * @param mint                  Mint to initialize with extension
 * @param authority             Optional transfer hook authority account
 * @param transferHookProgramId Optional transfer hook program account
 * @param confirmOptions        Options for confirming the transaction
 * @param programId             SPL Token program account
 *
 * @return Signature of the confirmed transaction
 */
export async function initializeTransferHook(
    connection: Connection,
    payer: Signer,
    mint: PublicKey,
    authority: PublicKey | null,
    transferHookProgramId: PublicKey | null,
    confirmOptions?: ConfirmOptions,
    programId = TOKEN_2022_PROGRAM_ID,
): Promise<TransactionSignature> {
    const transaction = new Transaction().add(
        createInitializeTransferHookInstruction(mint, authority, transferHookProgramId, programId),
    );

    return await sendAndConfirmTransaction(connection, transaction, [payer], confirmOptions);
}

/**
 * Update the transfer hook program on a mint
 *
 * @param connection            Connection to use
 * @param payer                 Payer of the transaction fees
 * @param mint                  Mint to modify
 * @param transferHookProgramId New transfer hook program account, or null to disable the hook
 * @param authority             Transfer hook update authority
 * @param multiSigners          Signing accounts if `freezeAuthority` is a multisig
 * @param confirmOptions        Options for confirming the transaction
 * @param programId             SPL Token program account
 *
 * @return Signature of the confirmed transaction
 */
export async function updateTransferHook(
    connection: Connection,
    payer: Signer,
    mint: PublicKey,
    transferHookProgramId: PublicKey | null,
    authority: Signer | PublicKey,
    multiSigners: Signer[] = [],
    confirmOptions?: ConfirmOptions,
    programId = TOKEN_2022_PROGRAM_ID,
): Promise<TransactionSignature> {
    const [authorityPublicKey, signers] = getSigners(authority, multiSigners);

    const transaction = new Transaction().add(
        createUpdateTransferHookInstruction(mint, authorityPublicKey, transferHookProgramId, signers, programId),
    );

    return await sendAndConfirmTransaction(connection, transaction, [payer, ...signers], confirmOptions);
}

export type TransferHookConfirmOptions = ConfirmOptions & {
    /**
     * Simulate the resolved transfer and request 10% extra compute, capped at 1,400,000 units.
     * Pass 0n to estimate without paying a priority fee. Omit to skip simulation and budget instructions.
     */
    computeUnitPriceMicroLamports?: bigint;
};

async function addTransferHookBudget(
    connection: Connection,
    payerKey: PublicKey,
    transaction: Transaction,
    options: TransferHookConfirmOptions,
): Promise<void> {
    const microLamports = options.computeUnitPriceMicroLamports;
    if (microLamports === undefined) return;
    if (typeof microLamports !== 'bigint' || BigInt.asUintN(64, microLamports) !== microLamports) {
        throw new RangeError('Compute unit price must be an unsigned 64-bit integer');
    }

    const maxUnits = 1_400_000;
    const message = new TransactionMessage({
        payerKey,
        recentBlockhash: PublicKey.default.toBase58(), // Replaced by the RPC during simulation.
        instructions: [
            ComputeBudgetProgram.setComputeUnitLimit({ units: maxUnits }),
            // Avoid charging the simulated payer for the full probe limit.
            ComputeBudgetProgram.setComputeUnitPrice({ microLamports: 0 }),
            ...transaction.instructions,
        ],
    }).compileToLegacyMessage();
    const { value } = await connection.simulateTransaction(new VersionedTransaction(message), {
        replaceRecentBlockhash: true,
        sigVerify: false,
        commitment: options.preflightCommitment ?? options.commitment,
        minContextSlot: options.minContextSlot,
    });
    if (value.err) throw new Error(`Transfer hook simulation failed: ${JSON.stringify(value.err)}`);

    const consumed = value.unitsConsumed;
    if (consumed === undefined || !Number.isSafeInteger(consumed) || consumed <= 0 || consumed > maxUnits) {
        throw new Error('Transfer hook simulation returned invalid compute usage');
    }
    const units = Math.min(maxUnits, Math.ceil((consumed * 11) / 10));
    transaction.instructions.unshift(
        ComputeBudgetProgram.setComputeUnitLimit({ units }),
        ComputeBudgetProgram.setComputeUnitPrice({ microLamports }),
    );
}

/**
 * Transfer tokens from one account to another, asserting the token mint, and decimals
 *
 * @param connection     Connection to use
 * @param payer          Payer of the transaction fees
 * @param source         Source account
 * @param mint           Mint for the account
 * @param destination    Destination account
 * @param authority      Authority of the source account
 * @param amount         Number of tokens to transfer
 * @param decimals       Number of decimals in transfer amount
 * @param multiSigners   Signing accounts if `owner` is a multisig
 * @param confirmOptions Set computeUnitPriceMicroLamports to simulate and budget this transfer before sending.
 * @param programId      SPL Token program account
 *
 * @return Signature of the confirmed transaction
 */
export async function transferCheckedWithTransferHook(
    connection: Connection,
    payer: Signer,
    source: PublicKey,
    mint: PublicKey,
    destination: PublicKey,
    authority: Signer | PublicKey,
    amount: bigint,
    decimals: number,
    multiSigners: Signer[] = [],
    confirmOptions?: TransferHookConfirmOptions,
    programId = TOKEN_PROGRAM_ID,
): Promise<TransactionSignature> {
    const [authorityPublicKey, signers] = getSigners(authority, multiSigners);

    const transaction = new Transaction().add(
        await createTransferCheckedWithTransferHookInstruction(
            connection,
            source,
            mint,
            destination,
            authorityPublicKey,
            amount,
            decimals,
            signers,
            confirmOptions?.commitment,
            programId,
        ),
    );

    if (confirmOptions) await addTransferHookBudget(connection, payer.publicKey, transaction, confirmOptions);
    return await sendAndConfirmTransaction(connection, transaction, [payer, ...signers], confirmOptions);
}

/**
 * Transfer tokens from one account to another, asserting the transfer fee, token mint, and decimals
 *
 * @param connection     Connection to use
 * @param payer          Payer of the transaction fees
 * @param source         Source account
 * @param mint           Mint for the account
 * @param destination    Destination account
 * @param authority      Authority of the source account
 * @param amount         Number of tokens to transfer
 * @param decimals       Number of decimals in transfer amount
 * @param fee            The calculated fee for the transfer fee extension
 * @param multiSigners   Signing accounts if `owner` is a multisig
 * @param confirmOptions Set computeUnitPriceMicroLamports to simulate and budget this transfer before sending.
 * @param programId      SPL Token program account
 *
 * @return Signature of the confirmed transaction
 */
export async function transferCheckedWithFeeAndTransferHook(
    connection: Connection,
    payer: Signer,
    source: PublicKey,
    mint: PublicKey,
    destination: PublicKey,
    authority: Signer | PublicKey,
    amount: bigint,
    decimals: number,
    fee: bigint,
    multiSigners: Signer[] = [],
    confirmOptions?: TransferHookConfirmOptions,
    programId = TOKEN_PROGRAM_ID,
): Promise<TransactionSignature> {
    const [authorityPublicKey, signers] = getSigners(authority, multiSigners);

    const transaction = new Transaction().add(
        await createTransferCheckedWithFeeAndTransferHookInstruction(
            connection,
            source,
            mint,
            destination,
            authorityPublicKey,
            amount,
            decimals,
            fee,
            signers,
            confirmOptions?.commitment,
            programId,
        ),
    );

    if (confirmOptions) await addTransferHookBudget(connection, payer.publicKey, transaction, confirmOptions);
    return await sendAndConfirmTransaction(connection, transaction, [payer, ...signers], confirmOptions);
}
