import type { Connection, Signer, Transaction } from '@solana/web3.js';
import { Keypair, PublicKey } from '@solana/web3.js';
import { expect } from 'chai';
import {
    ASSOCIATED_TOKEN_PROGRAM_ID,
    NATIVE_MINT,
    TOKEN_PROGRAM_ID,
    TokenOwnerOffCurveError,
    createAccount,
    createWrappedNativeAccount,
    getAssociatedTokenAddressSync,
    recoverNested,
} from '../../src/index.js';

const MOCK_SEND_SENTINEL = 'MOCK_SEND_REACHED';

function createCapturingConnection(): { connection: Connection; captured: Transaction[] } {
    const captured: Transaction[] = [];
    const connection = {
        sendTransaction: async (transaction: Transaction) => {
            captured.push(transaction);
            throw new Error(MOCK_SEND_SENTINEL);
        },
    } as unknown as Connection;
    return { connection, captured };
}

describe('allowOwnerOffCurve in action helpers', () => {
    const payer = Keypair.generate();
    const mint = Keypair.generate().publicKey;
    const nestedMint = Keypair.generate().publicKey;
    const [offCurveOwner] = PublicKey.findProgramAddressSync([Buffer.from('off-curve-owner')], TOKEN_PROGRAM_ID);
    const offCurveSigner: Signer = {
        publicKey: offCurveOwner,
        secretKey: new Uint8Array(64),
    };

    it('createAccount rejects off-curve owner by default and accepts allowOwnerOffCurve = true', async () => {
        const { connection, captured } = createCapturingConnection();
        const expectedAta = getAssociatedTokenAddressSync(mint, offCurveOwner, true);

        let errDefault: unknown;
        try {
            await createAccount(connection, payer, mint, offCurveOwner);
        } catch (err) {
            errDefault = err;
        }
        expect(errDefault).to.be.instanceOf(TokenOwnerOffCurveError);
        expect(captured).to.have.lengthOf(0);

        let errAllowed: unknown;
        try {
            await createAccount(connection, payer, mint, offCurveOwner, undefined, undefined, TOKEN_PROGRAM_ID, true);
        } catch (err) {
            errAllowed = err;
        }
        expect(errAllowed).to.be.instanceOf(Error);
        expect((errAllowed as Error).message).to.equal(MOCK_SEND_SENTINEL);
        expect(captured).to.have.lengthOf(1);
        expect(captured[0].instructions[0].keys[1].pubkey.equals(expectedAta)).to.equal(true);
    });

    it('createWrappedNativeAccount rejects off-curve owner by default and accepts allowOwnerOffCurve = true', async () => {
        const expectedAta = getAssociatedTokenAddressSync(NATIVE_MINT, offCurveOwner, true);

        for (const amount of [0, 1000]) {
            const { connection, captured } = createCapturingConnection();

            let errDefault: unknown;
            try {
                await createWrappedNativeAccount(connection, payer, offCurveOwner, amount);
            } catch (err) {
                errDefault = err;
            }
            expect(errDefault).to.be.instanceOf(TokenOwnerOffCurveError);
            expect(captured).to.have.lengthOf(0);

            let errAllowed: unknown;
            try {
                await createWrappedNativeAccount(
                    connection,
                    payer,
                    offCurveOwner,
                    amount,
                    undefined,
                    undefined,
                    TOKEN_PROGRAM_ID,
                    NATIVE_MINT,
                    true,
                );
            } catch (err) {
                errAllowed = err;
            }
            expect(errAllowed).to.be.instanceOf(Error);
            expect((errAllowed as Error).message).to.equal(MOCK_SEND_SENTINEL);
            expect(captured).to.have.lengthOf(1);
            expect(captured[0].instructions[0].keys[1].pubkey.equals(expectedAta)).to.equal(true);
        }
    });

    it('recoverNested rejects off-curve owner by default and accepts allowOwnerOffCurve = true', async () => {
        const { connection, captured } = createCapturingConnection();
        const expectedOwnerAta = getAssociatedTokenAddressSync(mint, offCurveOwner, true);
        const expectedDestAta = getAssociatedTokenAddressSync(nestedMint, offCurveOwner, true);
        const expectedNestedAta = getAssociatedTokenAddressSync(nestedMint, expectedOwnerAta, true);

        let errDefault: unknown;
        try {
            await recoverNested(connection, payer, offCurveSigner, mint, nestedMint);
        } catch (err) {
            errDefault = err;
        }
        expect(errDefault).to.be.instanceOf(TokenOwnerOffCurveError);
        expect(captured).to.have.lengthOf(0);

        let errAllowed: unknown;
        try {
            await recoverNested(
                connection,
                payer,
                offCurveSigner,
                mint,
                nestedMint,
                undefined,
                TOKEN_PROGRAM_ID,
                ASSOCIATED_TOKEN_PROGRAM_ID,
                true,
            );
        } catch (err) {
            errAllowed = err;
        }
        expect(errAllowed).to.be.instanceOf(Error);
        expect((errAllowed as Error).message).to.equal(MOCK_SEND_SENTINEL);
        expect(captured).to.have.lengthOf(1);
        const ixKeys = captured[0].instructions[0].keys;
        expect(ixKeys[0].pubkey.equals(expectedNestedAta)).to.equal(true);
        expect(ixKeys[2].pubkey.equals(expectedDestAta)).to.equal(true);
        expect(ixKeys[3].pubkey.equals(expectedOwnerAta)).to.equal(true);
    });
});
