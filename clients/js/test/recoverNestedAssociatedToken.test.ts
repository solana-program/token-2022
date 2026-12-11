import {
    AccountRole,
    Address,
    SOLANA_ERROR__INSTRUCTION_ERROR__INVALID_SEEDS,
    SOLANA_ERROR__INSTRUCTION_ERROR__MISSING_REQUIRED_SIGNATURE,
    SOLANA_ERROR__PROGRAM_CLIENTS__INSUFFICIENT_ACCOUNT_METAS,
    TransactionSigner,
    generateKeyPairSigner,
} from '@solana/kit';
import { expect, it } from 'vitest';

import {
    ASSOCIATED_TOKEN_PROGRAM_ADDRESS,
    AssociatedTokenInstruction,
    TOKEN_2022_PROGRAM_ADDRESS,
    TOKEN_PROGRAM_ADDRESS,
    fetchToken,
    findAssociatedTokenPda,
    getInitializeMultisig2Instruction,
    getMintToInstruction,
    getMultisigSize,
    getRecoverNestedAssociatedTokenInstruction,
    getRecoverNestedAssociatedTokenInstructionAsync,
    parseAssociatedTokenInstruction,
    parseRecoverNestedAssociatedTokenInstruction,
} from '../src';
import { LiteSvmClient, createTestClient, expectInstructionError } from './_setup';

const setupNestedAtas = async (
    client: LiteSvmClient,
    {
        ownerProgram = TOKEN_2022_PROGRAM_ADDRESS,
        nestedProgram = TOKEN_2022_PROGRAM_ADDRESS,
        multisig = false,
    }: {
        ownerProgram?: Address;
        nestedProgram?: Address;
        multisig?: boolean;
    } = {},
) => {
    const [wallet, ownerMint, nestedMint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);

    let signers: TransactionSigner[] = [];
    if (multisig) {
        signers = await Promise.all([generateKeyPairSigner(), generateKeyPairSigner(), generateKeyPairSigner()]);
        const space = getMultisigSize();
        await client.sendTransaction([
            client.system.instructions.createAccount({
                newAccount: wallet,
                lamports: await client.getMinimumBalance(space),
                space,
                programAddress: ownerProgram,
            }),
            getInitializeMultisig2Instruction(
                {
                    multisig: wallet.address,
                    m: 2,
                    signers: signers.map(signer => signer.address),
                },
                { programAddress: ownerProgram },
            ),
        ]);
    }

    await client.token2022.instructions
        .createMint({ newMint: ownerMint, decimals: 0, mintAuthority: client.payer }, { tokenProgram: ownerProgram })
        .sendTransaction();
    await client.token2022.instructions
        .createMint({ newMint: nestedMint, decimals: 2, mintAuthority: client.payer }, { tokenProgram: nestedProgram })
        .sendTransaction();

    const [ownerAta] = await findAssociatedTokenPda({
        owner: wallet.address,
        mint: ownerMint.address,
        tokenProgram: ownerProgram,
    });
    const [[nestedAta], [destinationAta]] = await Promise.all([
        findAssociatedTokenPda({ owner: ownerAta, mint: nestedMint.address, tokenProgram: nestedProgram }),
        findAssociatedTokenPda({ owner: wallet.address, mint: nestedMint.address, tokenProgram: nestedProgram }),
    ]);

    await client.sendTransaction([
        await client.associatedToken.instructions.createAssociatedToken({
            owner: wallet.address,
            mint: ownerMint.address,
            tokenProgram: ownerProgram,
        }),
        await client.associatedToken.instructions.createAssociatedToken({
            owner: ownerAta,
            mint: nestedMint.address,
            tokenProgram: nestedProgram,
        }),
        await client.associatedToken.instructions.createAssociatedToken({
            owner: wallet.address,
            mint: nestedMint.address,
            tokenProgram: nestedProgram,
        }),
        getMintToInstruction(
            { mint: nestedMint.address, token: nestedAta, mintAuthority: client.payer, amount: 42n },
            { programAddress: nestedProgram },
        ),
    ]);

    return { wallet, ownerMint, nestedMint, ownerAta, nestedAta, destinationAta, signers };
};

it.each([
    {
        name: 'single-owner Token-2022 -> Token-2022',
        ownerProgram: TOKEN_2022_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_2022_PROGRAM_ADDRESS,
        multisig: false,
    },
    {
        name: 'single-owner Token-2022 -> SPL',
        ownerProgram: TOKEN_2022_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_PROGRAM_ADDRESS,
        multisig: false,
    },
    {
        name: 'single-owner SPL -> Token-2022',
        ownerProgram: TOKEN_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_2022_PROGRAM_ADDRESS,
        multisig: false,
    },
    {
        name: 'single-owner SPL -> SPL',
        ownerProgram: TOKEN_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_PROGRAM_ADDRESS,
        multisig: false,
    },
    {
        name: 'multisig Token-2022 -> Token-2022 (default nestedTokenProgram)',
        ownerProgram: TOKEN_2022_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_2022_PROGRAM_ADDRESS,
        multisig: true,
    },
    {
        name: 'multisig Token-2022 -> SPL',
        ownerProgram: TOKEN_2022_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_PROGRAM_ADDRESS,
        multisig: true,
    },
    {
        name: 'multisig SPL -> Token-2022',
        ownerProgram: TOKEN_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_2022_PROGRAM_ADDRESS,
        multisig: true,
    },
    {
        name: 'multisig SPL -> SPL (default nestedTokenProgram)',
        ownerProgram: TOKEN_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_PROGRAM_ADDRESS,
        multisig: true,
    },
])('recovers a nested associated token account for $name', async ({ ownerProgram, nestedProgram, multisig }) => {
    // Given an owner ATA, a nested ATA holding 42 tokens, and a destination ATA.
    const client = await createTestClient();
    const { wallet, ownerMint, nestedMint, nestedAta, destinationAta, signers } = await setupNestedAtas(client, {
        ownerProgram,
        nestedProgram,
        multisig,
    });
    const walletBalance = client.svm.getBalance(wallet.address) ?? 0n;
    const nestedLamports = client.svm.getBalance(nestedAta) ?? 0n;

    // When we recover the nested associated token account.
    await client.associatedToken.instructions
        .recoverNestedAssociatedToken({
            walletAddress: multisig ? wallet.address : wallet,
            nestedTokenMintAddress: nestedMint.address,
            ownerTokenMintAddress: ownerMint.address,
            tokenProgram: ownerProgram,
            nestedTokenProgram: ownerProgram === nestedProgram ? undefined : nestedProgram,
            multiSigners: multisig ? signers.slice(0, 2) : undefined,
        })
        .sendTransaction();

    // Then the tokens move to the destination ATA, the nested ATA closes, and rent returns to wallet.
    expect((await fetchToken(client.rpc, destinationAta)).data.amount).toBe(42n);
    expect(client.svm.getAccount(nestedAta).exists).toBe(false);
    expect(client.svm.getBalance(wallet.address)).toBe(walletBalance + nestedLamports);
});

it('rejects single-owner recovery when the wallet does not sign', async () => {
    // Given a single-owner nested ATA holding 42 tokens.
    const client = await createTestClient();
    const { wallet, ownerMint, nestedMint, nestedAta } = await setupNestedAtas(client);

    // When we invoke recoverNestedAssociatedToken with a non-signer wallet address.
    const promise = client.associatedToken.instructions
        .recoverNestedAssociatedToken({
            walletAddress: wallet.address,
            nestedTokenMintAddress: nestedMint.address,
            ownerTokenMintAddress: ownerMint.address,
        })
        .sendTransaction();

    // Then the program rejects it with MissingRequiredSignature and leaves the nested ATA intact.
    await expectInstructionError(promise, SOLANA_ERROR__INSTRUCTION_ERROR__MISSING_REQUIRED_SIGNATURE);
    expect((await fetchToken(client.rpc, nestedAta)).data.amount).toBe(42n);
});

it('rejects multisig recovery when fewer than M signers sign', async () => {
    // Given a 2-of-3 multisig nested ATA holding 42 tokens.
    const client = await createTestClient();
    const { wallet, ownerMint, nestedMint, nestedAta, signers } = await setupNestedAtas(client, { multisig: true });

    // When we invoke recoverNestedAssociatedToken with only 1 multisig signer.
    const promise = client.associatedToken.instructions
        .recoverNestedAssociatedToken({
            walletAddress: wallet.address,
            nestedTokenMintAddress: nestedMint.address,
            ownerTokenMintAddress: ownerMint.address,
            multiSigners: [signers[0]],
        })
        .sendTransaction();

    // Then the program rejects it with MissingRequiredSignature and leaves the nested ATA intact.
    await expectInstructionError(promise, SOLANA_ERROR__INSTRUCTION_ERROR__MISSING_REQUIRED_SIGNATURE);
    expect((await fetchToken(client.rpc, nestedAta)).data.amount).toBe(42n);
});

it('rejects mixed-program recovery with a mismatched nestedTokenProgram', async () => {
    // Given a single-owner Token-2022 owner ATA with a legacy SPL nested ATA holding 42 tokens.
    const client = await createTestClient();
    const { wallet, ownerMint, nestedMint, ownerAta, nestedAta, destinationAta } = await setupNestedAtas(client, {
        ownerProgram: TOKEN_2022_PROGRAM_ADDRESS,
        nestedProgram: TOKEN_PROGRAM_ADDRESS,
    });

    // When we pass the legacy SPL nested and destination ATAs with the wrong nestedTokenProgram.
    const promise = client.associatedToken.instructions
        .recoverNestedAssociatedToken({
            nestedAssociatedAccountAddress: nestedAta,
            nestedTokenMintAddress: nestedMint.address,
            destinationAssociatedAccountAddress: destinationAta,
            ownerAssociatedAccountAddress: ownerAta,
            ownerTokenMintAddress: ownerMint.address,
            walletAddress: wallet,
            tokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
            nestedTokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
        })
        .sendTransaction();

    // Then the program rejects the PDA mismatch with InvalidSeeds and leaves the nested ATA intact.
    await expectInstructionError(promise, SOLANA_ERROR__INSTRUCTION_ERROR__INVALID_SEEDS);
    expect((await fetchToken(client.rpc, nestedAta)).data.amount).toBe(42n);
});

it.each([
    { name: 'single-owner accounts', signersMode: 'none' as const },
    { name: 'an empty signer list', signersMode: 'empty' as const },
    {
        name: 'mixed token programs (Token-2022 owner, SPL nested)',
        signersMode: 'none' as const,
        nestedTokenProgram: TOKEN_PROGRAM_ADDRESS,
    },
    {
        name: 'mixed token programs (SPL owner, Token-2022 nested)',
        signersMode: 'none' as const,
        tokenProgram: TOKEN_PROGRAM_ADDRESS,
        nestedTokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
    },
    {
        name: 'a multisig with an explicit nested program',
        signersMode: 'multisig' as const,
        nestedTokenProgram: TOKEN_PROGRAM_ADDRESS,
    },
    { name: 'a multisig with the default nested program', signersMode: 'multisig' as const },
    {
        name: 'a multisig with the owner program as the default nested program',
        signersMode: 'multisig' as const,
        tokenProgram: TOKEN_PROGRAM_ADDRESS,
    },
])('builds and parses accounts for $name', async ({ signersMode, nestedTokenProgram, tokenProgram }) => {
    const [wallet, ownerMint, nestedMint, firstSigner, secondSigner] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    const isMultisig = signersMode === 'multisig';
    const multiSigners =
        signersMode === 'multisig' ? [firstSigner, secondSigner] : signersMode === 'empty' ? [] : undefined;
    const ownerProgram = tokenProgram ?? TOKEN_2022_PROGRAM_ADDRESS;
    const nestedProgram = nestedTokenProgram ?? ownerProgram;
    const ownerAta = await findAssociatedTokenPda({
        owner: wallet.address,
        tokenProgram: ownerProgram,
        mint: ownerMint.address,
    });
    const [nestedAta, destinationAta] = await Promise.all([
        findAssociatedTokenPda({ owner: ownerAta[0], tokenProgram: nestedProgram, mint: nestedMint.address }),
        findAssociatedTokenPda({ owner: wallet.address, tokenProgram: nestedProgram, mint: nestedMint.address }),
    ]);
    const input = {
        walletAddress: isMultisig ? wallet.address : wallet,
        ownerTokenMintAddress: ownerMint.address,
        nestedTokenMintAddress: nestedMint.address,
        tokenProgram,
        nestedTokenProgram,
        multiSigners,
    };

    const instruction = await getRecoverNestedAssociatedTokenInstructionAsync(input);
    const syncInstruction = getRecoverNestedAssociatedTokenInstruction({
        ...input,
        ownerAssociatedAccountAddress: ownerAta,
        nestedAssociatedAccountAddress: nestedAta,
        destinationAssociatedAccountAddress: destinationAta,
    });
    expect(instruction).toEqual(syncInstruction);

    const baseAccounts = {
        nestedAssociatedAccountAddress: { address: nestedAta[0], role: AccountRole.WRITABLE },
        nestedTokenMintAddress: { address: nestedMint.address, role: AccountRole.READONLY },
        destinationAssociatedAccountAddress: { address: destinationAta[0], role: AccountRole.WRITABLE },
        ownerAssociatedAccountAddress: { address: ownerAta[0], role: AccountRole.READONLY },
        ownerTokenMintAddress: { address: ownerMint.address, role: AccountRole.READONLY },
        walletAddress: isMultisig
            ? { address: wallet.address, role: AccountRole.WRITABLE }
            : { address: wallet.address, role: AccountRole.WRITABLE_SIGNER, signer: wallet },
        tokenProgram: { address: ownerProgram, role: AccountRole.READONLY },
    };
    const nestedProgramMeta =
        isMultisig || nestedTokenProgram ? { address: nestedProgram, role: AccountRole.READONLY } : undefined;
    const signerMetas = (multiSigners ?? []).map(signer => ({
        address: signer.address,
        role: AccountRole.READONLY_SIGNER,
        signer,
    }));
    expect(instruction.programAddress).toBe(ASSOCIATED_TOKEN_PROGRAM_ADDRESS);
    expect(instruction.data).toEqual(Uint8Array.from([2]));
    expect(instruction.accounts).toEqual([
        ...Object.values(baseAccounts),
        ...(nestedProgramMeta ? [nestedProgramMeta] : []),
        ...signerMetas,
    ]);
    if (!isMultisig) {
        expect('signer' in instruction.accounts[5] ? instruction.accounts[5].signer : undefined).toBe(wallet);
    }

    // Trailing multisig signers (index >= 8) stay on the raw instruction accounts list and are
    // intentionally not included in the parsed named accounts object (matching transfer/closeAccount).
    const parsed = parseRecoverNestedAssociatedTokenInstruction(instruction);
    expect(parsed).toEqual({
        programAddress: ASSOCIATED_TOKEN_PROGRAM_ADDRESS,
        accounts: { ...baseAccounts, nestedTokenProgram: nestedProgramMeta },
        data: { discriminator: 2 },
    });
    expect(parseAssociatedTokenInstruction(instruction)).toEqual({
        instructionType: AssociatedTokenInstruction.RecoverNestedAssociatedToken,
        ...parsed,
    });
});

it('rejects parsing instructions with fewer than 7 accounts', async () => {
    const [wallet, ownerMint, nestedMint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    const instruction = await getRecoverNestedAssociatedTokenInstructionAsync({
        walletAddress: wallet,
        ownerTokenMintAddress: ownerMint.address,
        nestedTokenMintAddress: nestedMint.address,
    });

    expect(() =>
        parseRecoverNestedAssociatedTokenInstruction({
            ...instruction,
            accounts: instruction.accounts.slice(0, 6),
        }),
    ).toThrow(
        expect.objectContaining({
            context: expect.objectContaining({
                __code: SOLANA_ERROR__PROGRAM_CLIENTS__INSUFFICIENT_ACCOUNT_METAS,
            }),
        }),
    );
});
