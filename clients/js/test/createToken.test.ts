import { Account, generateKeyPairSigner, none, some } from '@solana/kit';
import { expect, it } from 'vitest';

import { AccountState, TOKEN_2022_PROGRAM_ADDRESS, Token, extension, fetchToken } from '../src';
import { createTestClient } from './_setup';

it('creates and initializes a new token account', async () => {
    // Given a mint account and a token owner.
    const client = await createTestClient();
    const [mintAuthority, owner, token, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    await client.token2022.instructions.createMint({ newMint: mint, mintAuthority }).sendTransaction();

    // When we create and initialize a token account at this address.
    await client.token2022.instructions.createToken({ newToken: token, mint: mint.address, owner }).sendTransaction();

    // Then we expect the token account to exist and have the following data.
    expect(await fetchToken(client.rpc, token.address)).toMatchObject(<Account<Token>>{
        address: token.address,
        data: {
            mint: mint.address,
            owner: owner.address,
            amount: 0n,
            delegate: none(),
            state: AccountState.Initialized,
        },
    });
});

it('creates a token account with extensions', async () => {
    // Given a mint account and a token owner.
    const client = await createTestClient();
    const [mintAuthority, owner, token, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    await client.token2022.instructions.createMint({ newMint: mint, mintAuthority }).sendTransaction();

    // And a CPI guard extension.
    const cpiGuardExtension = extension('CpiGuard', { lockCpi: true });

    // When we create and initialize a token account with this extension.
    await client.token2022.instructions
        .createToken({ newToken: token, mint: mint.address, owner, extensions: [cpiGuardExtension] })
        .sendTransaction();

    // Then we expect the token account to exist with the extension.
    expect(await fetchToken(client.rpc, token.address)).toMatchObject(<Account<Token>>{
        address: token.address,
        data: {
            mint: mint.address,
            owner: owner.address,
            extensions: some([cpiGuardExtension]),
        },
    });
});

it('creates a token account with an immutable owner extension', async () => {
    // Given a mint account and a token owner.
    const client = await createTestClient();
    const [mintAuthority, owner, token, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    await client.token2022.instructions.createMint({ newMint: mint, mintAuthority }).sendTransaction();

    // And an immutable owner extension combined with a post-initialize extension.
    const immutableOwnerExtension = extension('ImmutableOwner', {});
    const cpiGuardExtension = extension('CpiGuard', { lockCpi: true });

    // When we create and initialize a token account with these extensions.
    await client.token2022.instructions
        .createToken({
            newToken: token,
            mint: mint.address,
            owner,
            extensions: [immutableOwnerExtension, cpiGuardExtension],
        })
        .sendTransaction();

    // Then we expect both extensions to be initialized on the token account.
    expect(await fetchToken(client.rpc, token.address)).toMatchObject(<Account<Token>>{
        address: token.address,
        data: {
            mint: mint.address,
            owner: owner.address,
            extensions: some([immutableOwnerExtension, cpiGuardExtension]),
        },
    });
});

it('accepts an address wrapper for the mint', async () => {
    // Given a mint account and a token owner.
    const client = await createTestClient();
    const [mintAuthority, owner, token, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    await client.token2022.instructions.createMint({ newMint: mint, mintAuthority }).sendTransaction();

    // When we create a token account using a HasAddress wrapper for the mint.
    await client.token2022.instructions
        .createToken({ newToken: token, mint: { address: mint.address }, owner })
        .sendTransaction();

    // Then we expect the token account to be initialized for that mint.
    expect(await fetchToken(client.rpc, token.address)).toMatchObject(<Account<Token>>{
        address: token.address,
        data: { mint: mint.address, owner: owner.address },
    });
});

it('accepts address wrappers for the owner and the token program override', async () => {
    // Given a mint account and a token owner.
    const client = await createTestClient();
    const [mintAuthority, owner, token, mint] = await Promise.all([
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
        generateKeyPairSigner(),
    ]);
    await client.token2022.instructions.createMint({ newMint: mint, mintAuthority }).sendTransaction();

    // When we create a token account using HasAddress wrappers for the owner and the token program.
    await client.token2022.instructions
        .createToken(
            { newToken: token, mint: mint.address, owner: { address: owner.address } },
            { tokenProgram: { address: TOKEN_2022_PROGRAM_ADDRESS } },
        )
        .sendTransaction();

    // Then we expect the token account to be owned by the token program and initialized for that owner.
    const { value: accountInfo } = await client.rpc.getAccountInfo(token.address).send();
    expect(accountInfo?.owner).toBe(TOKEN_2022_PROGRAM_ADDRESS);
    expect(await fetchToken(client.rpc, token.address)).toMatchObject(<Account<Token>>{
        address: token.address,
        data: { mint: mint.address, owner: owner.address },
    });
});
