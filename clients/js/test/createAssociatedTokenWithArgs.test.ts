import { SYSTEM_PROGRAM_ADDRESS } from '@solana-program/system';
import {
    Account,
    AccountRole,
    Address,
    SOLANA_ERROR__INSTRUCTION_ERROR__CUSTOM,
    SOLANA_ERROR__INSTRUCTION_ERROR__ILLEGAL_OWNER,
    SOLANA_ERROR__INSTRUCTION_ERROR__INVALID_ACCOUNT_DATA,
    SOLANA_ERROR__INSTRUCTION_ERROR__INVALID_SEEDS,
    SOLANA_ERROR__PROGRAM_CLIENTS__INSUFFICIENT_ACCOUNT_METAS,
    address,
    assertAccountExists,
    generateKeyPairSigner,
    none,
} from '@solana/kit';
import { expect, it } from 'vitest';

import {
    ASSOCIATED_TOKEN_ERROR__INVALID_OWNER,
    ASSOCIATED_TOKEN_PROGRAM_ADDRESS,
    AccountState,
    AssociatedTokenInstruction,
    AuthorityType,
    CreateMode,
    ExtensionArgs,
    TOKEN_2022_PROGRAM_ADDRESS,
    TOKEN_PROGRAM_ADDRESS,
    Token,
    extension,
    fetchToken,
    findAssociatedTokenPda,
    getCreateAssociatedTokenWithArgsInstruction,
    getCreateAssociatedTokenWithArgsInstructionAsync,
    getSetAuthorityInstruction,
    getTokenSize,
    identifyAssociatedTokenInstruction,
    parseAssociatedTokenInstruction,
    parseCreateAssociatedTokenWithArgsInstruction,
} from '../src';
import { LiteSvmClient, createTestClient, expectInstructionError, getTokenExtension } from './_setup';

const SYSVAR_RENT_ADDRESS = address('SysvarRent111111111111111111111111111111111');

const createMintAndOwner = async (
    client: LiteSvmClient,
    {
        tokenProgram = TOKEN_2022_PROGRAM_ADDRESS,
        extensions,
    }: { tokenProgram?: Address; extensions?: ExtensionArgs[] } = {},
) => {
    const [mint, owner] = await Promise.all([generateKeyPairSigner(), generateKeyPairSigner()]);
    await client.token2022.instructions
        .createMint({ newMint: mint, decimals: 0, mintAuthority: client.payer, extensions }, { tokenProgram })
        .sendTransaction();
    const ata = await findAssociatedTokenPda({
        mint: mint.address,
        owner: owner.address,
        tokenProgram,
    });
    return { mint, owner, ata };
};

it('creates a new associated token account with CreateMode.Always', async () => {
    // Given a Token-2022 mint account and a token owner.
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client);

    // When we create the associated token account with CreateMode.Always and no accountLen hint.
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
        })
        .sendTransaction();

    // Then the token account exists with the expected initial data and auto-discovered Token-2022 size (170 bytes).
    const rawAccount = client.svm.getAccount(ata[0]);
    assertAccountExists(rawAccount);
    expect(rawAccount.data.length).toBe(170);
    expect(await fetchToken(client.rpc, ata[0])).toMatchObject(<Account<Token>>{
        address: ata[0],
        data: {
            mint: mint.address,
            owner: owner.address,
            amount: 0n,
            delegate: none(),
            state: AccountState.Initialized,
            isNative: none(),
            delegatedAmount: 0n,
            closeAuthority: none(),
        },
    });
});

it('fails to recreate an existing associated token account with CreateMode.Always', async () => {
    // Given an existing associated token account.
    const client = await createTestClient();
    const { mint, owner } = await createMintAndOwner(client);
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
        })
        .sendTransaction();

    // When we advance the blockhash (so LiteSVM does not reject the duplicate transaction as
    // ALREADY_PROCESSED) and submit CreateMode.Always again.
    client.svm.expireBlockhash();
    const promise = client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
        })
        .sendTransaction();

    // Then the program rejects the recreation with IllegalOwner.
    await expectInstructionError(promise, SOLANA_ERROR__INSTRUCTION_ERROR__ILLEGAL_OWNER);
});

it('succeeds idempotently on an existing associated token account with CreateMode.Idempotent', async () => {
    // Given an existing associated token account holding 42 tokens.
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client);
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
        })
        .sendTransaction();
    await client.token2022.instructions
        .mintTo({ mint: mint.address, token: ata[0], mintAuthority: client.payer, amount: 42n })
        .sendTransaction();

    // When we call createAssociatedTokenWithArgs again with CreateMode.Idempotent.
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Idempotent,
        })
        .sendTransaction();

    // Then it succeeds and preserves the existing token balance.
    expect((await fetchToken(client.rpc, ata[0])).data.amount).toBe(42n);
});

it('rejects CreateMode.Idempotent when the existing associated token account has a reassigned owner', async () => {
    // Given an existing legacy SPL Token ATA whose owner was reassigned (Token-2022 ATAs enforce ImmutableOwner).
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client, { tokenProgram: TOKEN_PROGRAM_ADDRESS });
    const newOwner = await generateKeyPairSigner();
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            tokenProgram: TOKEN_PROGRAM_ADDRESS,
            mode: CreateMode.Always,
        })
        .sendTransaction();
    await client.sendTransaction([
        getSetAuthorityInstruction(
            {
                owned: ata[0],
                owner,
                authorityType: AuthorityType.AccountOwner,
                newAuthority: newOwner.address,
            },
            { programAddress: TOKEN_PROGRAM_ADDRESS },
        ),
    ]);

    // When we call createAssociatedTokenWithArgs with CreateMode.Idempotent for the original owner.
    const promise = client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            tokenProgram: TOKEN_PROGRAM_ADDRESS,
            mode: CreateMode.Idempotent,
        })
        .sendTransaction();

    // Then the program rejects it with AssociatedTokenError.InvalidOwner.
    await expectInstructionError(
        promise,
        SOLANA_ERROR__INSTRUCTION_ERROR__CUSTOM,
        ASSOCIATED_TOKEN_ERROR__INVALID_OWNER,
    );
});

it('creates an associated token account with explicit bump 0', async () => {
    // Given a mint account and a token owner.
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client);

    // When we create the associated token account with bump 0 (no bump hint).
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
            bump: 0,
        })
        .sendTransaction();

    // Then the program derives the bump on-chain and creates the account.
    expect((await fetchToken(client.rpc, ata[0])).data.owner).toBe(owner.address);
});

it('rejects a non-canonical bump hint', async () => {
    // Given a mint account, a token owner, and a wrong nonzero bump hint.
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client);
    const wrongBump = ata[1] === 255 ? 254 : ata[1] + 1;

    // When we create the associated token account with the non-canonical bump.
    const promise = client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
            bump: wrongBump,
        })
        .sendTransaction();

    // Then the program rejects it with InvalidSeeds and does not create the account.
    await expectInstructionError(promise, SOLANA_ERROR__INSTRUCTION_ERROR__INVALID_SEEDS);
    expect(client.svm.getAccount(ata[0]).exists).toBe(false);
});

it('creates an associated token account without the optional rent sysvar account', async () => {
    // Given a mint account and a token owner.
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client);

    // When we create the associated token account with omitRentSysvar enabled.
    const instruction = await client.associatedToken.instructions.createAssociatedTokenWithArgs({
        owner: owner.address,
        mint: mint.address,
        mode: CreateMode.Idempotent,
        omitRentSysvar: true,
    });
    expect(instruction.accounts).toHaveLength(6);
    await client.sendTransaction([instruction]);

    // Then the associated token account is created via the on-chain rent syscall.
    expect((await fetchToken(client.rpc, ata[0])).data.owner).toBe(owner.address);
});

it('allocates the requested Token-2022 accountLen hint', async () => {
    // Given a Token-2022 mint and a token owner.
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client);

    // When we create the associated token account with an explicit accountLen hint of 180.
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
            accountLen: 180,
        })
        .sendTransaction();

    // Then the created account has the hinted length.
    const account = client.svm.getAccount(ata[0]);
    assertAccountExists(account);
    expect(account.data.length).toBe(180);
});

it('allocates an extended Token-2022 associated token account with an accountLen hint', async () => {
    // Given a Token-2022 mint with TransferFeeConfig (requiring ImmutableOwner + TransferFeeAmount on ATAs).
    const client = await createTestClient();
    const transferFee = { epoch: 0n, maximumFee: 1_000_000n, transferFeeBasisPoints: 100 };
    const { mint, owner, ata } = await createMintAndOwner(client, {
        extensions: [
            extension('TransferFeeConfig', {
                transferFeeConfigAuthority: client.payer.address,
                withdrawWithheldAuthority: client.payer.address,
                withheldAmount: 0n,
                olderTransferFee: transferFee,
                newerTransferFee: transferFee,
            }),
        ],
    });
    const expectedLen = getTokenSize([
        extension('ImmutableOwner', {}),
        extension('TransferFeeAmount', { withheldAmount: 0n }),
    ]);

    // When we create the associated token account with the computed accountLen hint.
    await client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
            accountLen: expectedLen,
        })
        .sendTransaction();

    // Then the ATA has the exact extended size and the initialized TransferFeeAmount extension.
    const rawAccount = client.svm.getAccount(ata[0]);
    assertAccountExists(rawAccount);
    expect(rawAccount.data.length).toBe(expectedLen);
    const token = await fetchToken(client.rpc, ata[0]);
    expect(getTokenExtension(token.data, 'TransferFeeAmount').withheldAmount).toBe(0n);
});

it('rejects an undersized Token-2022 accountLen hint', async () => {
    // Given a Token-2022 mint and a token owner.
    const client = await createTestClient();
    const { mint, owner, ata } = await createMintAndOwner(client);

    // When we create the associated token account with an undersized accountLen hint of 165.
    const promise = client.associatedToken.instructions
        .createAssociatedTokenWithArgs({
            owner: owner.address,
            mint: mint.address,
            mode: CreateMode.Always,
            accountLen: 165,
        })
        .sendTransaction();

    // Then the program rejects it with InvalidAccountData and does not create the account.
    await expectInstructionError(promise, SOLANA_ERROR__INSTRUCTION_ERROR__INVALID_ACCOUNT_DATA);
    expect(client.svm.getAccount(ata[0]).exists).toBe(false);
});

it('auto-derives ata, canonical bump, default Token-2022 program, and default rent sysvar', async () => {
    const [payer, owner, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    const ata = await findAssociatedTokenPda({
        owner: owner.address,
        mint: mint.address,
        tokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
    });
    const input = { payer, owner: owner.address, mint: mint.address, mode: CreateMode.Always };

    const syncInstruction = getCreateAssociatedTokenWithArgsInstruction({ ...input, ata });
    const asyncInstruction = await getCreateAssociatedTokenWithArgsInstructionAsync(input);
    const expectedAccounts = {
        payer: { address: payer.address, role: AccountRole.WRITABLE_SIGNER, signer: payer },
        ata: { address: ata[0], role: AccountRole.WRITABLE },
        owner: { address: owner.address, role: AccountRole.READONLY },
        mint: { address: mint.address, role: AccountRole.READONLY },
        systemProgram: { address: SYSTEM_PROGRAM_ADDRESS, role: AccountRole.READONLY },
        tokenProgram: { address: TOKEN_2022_PROGRAM_ADDRESS, role: AccountRole.READONLY },
        rentSysvar: { address: SYSVAR_RENT_ADDRESS, role: AccountRole.READONLY },
    };

    expect(asyncInstruction).toEqual(syncInstruction);
    expect(asyncInstruction.programAddress).toBe(ASSOCIATED_TOKEN_PROGRAM_ADDRESS);
    expect(asyncInstruction.data).toEqual(Uint8Array.from([3, 0, ata[1], 0, 0, 0, 0]));
    expect(asyncInstruction.accounts).toEqual(Object.values(expectedAccounts));
    expect(identifyAssociatedTokenInstruction(asyncInstruction)).toBe(
        AssociatedTokenInstruction.CreateAssociatedTokenWithArgs,
    );

    const parsed = parseCreateAssociatedTokenWithArgsInstruction(asyncInstruction);
    expect(parsed).toEqual({
        programAddress: ASSOCIATED_TOKEN_PROGRAM_ADDRESS,
        accounts: expectedAccounts,
        data: { discriminator: 3, mode: CreateMode.Always, bump: ata[1], accountLen: 0 },
    });
    expect(parseAssociatedTokenInstruction(asyncInstruction)).toEqual({
        instructionType: AssociatedTokenInstruction.CreateAssociatedTokenWithArgs,
        ...parsed,
    });
});

it.each([
    {
        name: 'explicit bump 0 override',
        mode: CreateMode.Always,
        getBump: () => 0,
        accountLen: undefined,
        tokenProgram: undefined,
        expectedAccountLen: 0,
        accountLenBytes: [0, 0, 0, 0],
    },
    {
        name: 'custom non-canonical bump and accountLen with legacy SPL Token',
        mode: CreateMode.Idempotent,
        getBump: (canonicalBump: number) => (canonicalBump === 255 ? 254 : canonicalBump + 1),
        accountLen: 0x04030201,
        tokenProgram: TOKEN_PROGRAM_ADDRESS,
        expectedAccountLen: 0x04030201,
        accountLenBytes: [1, 2, 3, 4],
    },
])(
    'builds and parses hints with $name',
    async ({ mode, getBump, accountLen, tokenProgram, expectedAccountLen, accountLenBytes }) => {
        const [payer, owner, mint] = await Promise.all([
            generateKeyPairSigner(),
            generateKeyPairSigner(),
            generateKeyPairSigner(),
        ]);
        const ata = await findAssociatedTokenPda({
            owner: owner.address,
            mint: mint.address,
            tokenProgram: tokenProgram ?? TOKEN_2022_PROGRAM_ADDRESS,
        });
        const bump = getBump(ata[1]);
        const input = { payer, owner: owner.address, mint: mint.address, mode, bump, accountLen, tokenProgram };

        const syncInstruction = getCreateAssociatedTokenWithArgsInstruction({ ...input, ata });
        const asyncInstruction = await getCreateAssociatedTokenWithArgsInstructionAsync(input);
        expect(asyncInstruction).toEqual(syncInstruction);
        expect(asyncInstruction.data).toEqual(Uint8Array.from([3, mode, bump, ...accountLenBytes]));

        const parsed = parseCreateAssociatedTokenWithArgsInstruction(asyncInstruction);
        expect(parsed.data).toEqual({ discriminator: 3, mode, bump, accountLen: expectedAccountLen });
    },
);

it('falls back to bump 0 when ata is passed as a plain address', async () => {
    const [payer, owner, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    const [ataAddress] = await findAssociatedTokenPda({
        owner: owner.address,
        mint: mint.address,
        tokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
    });
    const input = {
        payer,
        ata: ataAddress,
        owner: owner.address,
        mint: mint.address,
        mode: CreateMode.Idempotent,
        accountLen: 170,
    };

    const syncInstruction = getCreateAssociatedTokenWithArgsInstruction(input);
    const asyncInstruction = await getCreateAssociatedTokenWithArgsInstructionAsync(input);
    expect(asyncInstruction).toEqual(syncInstruction);
    expect(asyncInstruction.data).toEqual(Uint8Array.from([3, 1, 0, 170, 0, 0, 0]));
});

it('builds and parses a 6-account instruction when omitRentSysvar is true', async () => {
    const [payer, owner, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    const ata = await findAssociatedTokenPda({
        owner: owner.address,
        mint: mint.address,
        tokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
    });
    const baseInput = {
        payer,
        owner: owner.address,
        mint: mint.address,
        mode: CreateMode.Idempotent,
    };

    const defaultInstruction = await getCreateAssociatedTokenWithArgsInstructionAsync(baseInput);
    const omitFalseInstruction = await getCreateAssociatedTokenWithArgsInstructionAsync({
        ...baseInput,
        omitRentSysvar: false,
    });
    expect(omitFalseInstruction).toEqual(defaultInstruction);

    const syncInstruction = getCreateAssociatedTokenWithArgsInstruction({ ...baseInput, ata, omitRentSysvar: true });
    const asyncInstruction = await getCreateAssociatedTokenWithArgsInstructionAsync({
        ...baseInput,
        omitRentSysvar: true,
    });
    expect(asyncInstruction).toEqual(syncInstruction);
    expect(asyncInstruction.accounts).toHaveLength(6);
    expect(asyncInstruction.data).toEqual(defaultInstruction.data);

    const parsed = parseCreateAssociatedTokenWithArgsInstruction(asyncInstruction);
    expect(parsed.accounts.rentSysvar).toBeUndefined();
    expect(parsed.data.mode).toBe(CreateMode.Idempotent);
});

it('keeps an explicit rentSysvar even when omitRentSysvar is true', async () => {
    const [payer, owner, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    const ata = await findAssociatedTokenPda({
        owner: owner.address,
        mint: mint.address,
        tokenProgram: TOKEN_2022_PROGRAM_ADDRESS,
    });
    const input = {
        payer,
        owner: owner.address,
        mint: mint.address,
        mode: CreateMode.Idempotent,
        omitRentSysvar: true,
        rentSysvar: SYSVAR_RENT_ADDRESS,
    };

    const syncInstruction = getCreateAssociatedTokenWithArgsInstruction({ ...input, ata });
    const asyncInstruction = await getCreateAssociatedTokenWithArgsInstructionAsync(input);
    expect(asyncInstruction).toEqual(syncInstruction);
    expect(asyncInstruction.accounts).toHaveLength(7);
    expect(asyncInstruction.accounts[6]).toEqual({
        address: SYSVAR_RENT_ADDRESS,
        role: AccountRole.READONLY,
    });
});

it('rejects parsing instructions with fewer than 6 accounts or an invalid mode byte', async () => {
    const [payer, owner, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    const instruction = await getCreateAssociatedTokenWithArgsInstructionAsync({
        payer,
        owner: owner.address,
        mint: mint.address,
        mode: CreateMode.Always,
    });

    expect(() =>
        parseCreateAssociatedTokenWithArgsInstruction({
            ...instruction,
            accounts: instruction.accounts.slice(0, 5),
        }),
    ).toThrow(
        expect.objectContaining({
            context: expect.objectContaining({
                __code: SOLANA_ERROR__PROGRAM_CLIENTS__INSUFFICIENT_ACCOUNT_METAS,
            }),
        }),
    );

    expect(() =>
        parseCreateAssociatedTokenWithArgsInstruction({
            ...instruction,
            data: Uint8Array.from([3, 2, 0, 0, 0, 0, 0]),
        }),
    ).toThrow();
});
