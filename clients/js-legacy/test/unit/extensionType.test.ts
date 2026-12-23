import { PublicKey } from '@solana/web3.js';
import { expect } from 'chai';
import { pack } from '@solana/spl-token-metadata';
import type { Mint } from '../../src';
import {
    ACCOUNT_SIZE,
    ACCOUNT_TYPE_SIZE,
    AccountType,
    ExtensionType,
    getAccountLen,
    getAccountLenForMint,
    getAccountTypeOfMintType,
    getExtensionTypes,
    getMintLen,
    getNewAccountLenForExtensionLen,
    MULTISIG_SIZE,
    TOKEN_2022_PROGRAM_ID,
    TYPE_SIZE,
} from '../../src';

describe('extension type parsing', () => {
    const metadata = Buffer.from(
        pack({
            updateAuthority: PublicKey.default,
            mint: PublicKey.default,
            name: 'Padded mint',
            symbol: 'PAD',
            uri: 'https://example.com/abc',
            additionalMetadata: [],
        }),
    );
    const metadataHeader = Buffer.alloc(4);
    metadataHeader.writeUInt16LE(ExtensionType.TokenMetadata, 0);
    metadataHeader.writeUInt16LE(metadata.length, TYPE_SIZE);
    const tlvData = Buffer.concat([
        Buffer.from([ExtensionType.MetadataPointer, 0, 64, 0]),
        Buffer.alloc(64),
        metadataHeader,
        metadata,
    ]);
    const expectedTypes = [ExtensionType.MetadataPointer, ExtensionType.TokenMetadata];

    it('reads initialized extensions without padding', () => {
        expect(getExtensionTypes(tlvData)).to.deep.equal(expectedTypes);
    });

    it('returns no extensions for empty data', () => {
        expect(getExtensionTypes(Buffer.alloc(0))).to.deep.equal([]);
    });

    it('reads initialized extensions with an empty value', () => {
        const nonTransferable = Buffer.from([ExtensionType.NonTransferable, 0, 0, 0]);
        expect(getExtensionTypes(Buffer.concat([nonTransferable, tlvData, Buffer.alloc(TYPE_SIZE)]))).to.deep.equal([
            ExtensionType.NonTransferable,
            ...expectedTypes,
        ]);
    });

    for (const paddingLength of [2, 3, 4, 8]) {
        it(`stops at uninitialized data with ${paddingLength} remaining bytes`, () => {
            expect(getExtensionTypes(Buffer.alloc(paddingLength))).to.deep.equal([]);
            expect(getExtensionTypes(Buffer.concat([tlvData, Buffer.alloc(paddingLength)]))).to.deep.equal(
                expectedTypes,
            );
        });
    }

    it('ignores bytes after an uninitialized extension', () => {
        expect(getExtensionTypes(Buffer.concat([tlvData, Buffer.alloc(TYPE_SIZE), tlvData]))).to.deep.equal(
            expectedTypes,
        );
    });

    it('ignores a final byte that cannot hold an extension type', () => {
        expect(getExtensionTypes(Buffer.from([1]))).to.deep.equal([]);
        expect(getExtensionTypes(Buffer.concat([tlvData, Buffer.from([1])]))).to.deep.equal(expectedTypes);
    });

    it('still rejects an initialized extension with a truncated length', () => {
        for (const header of [
            Buffer.from([ExtensionType.TokenMetadata, 0]),
            Buffer.from([ExtensionType.TokenMetadata, 0, 1]),
        ]) {
            expect(() => getExtensionTypes(Buffer.concat([tlvData, header]))).to.throw(RangeError);
        }
    });

    it('maps a non-transferable mint to both required account extensions', () => {
        expect(getAccountTypeOfMintType(ExtensionType.NonTransferable)).to.deep.equal([
            ExtensionType.NonTransferableAccount,
            ExtensionType.ImmutableOwner,
        ]);
    });

    it('maps other mint extensions to a single account extension', () => {
        expect(getAccountTypeOfMintType(ExtensionType.TransferFeeConfig)).to.deep.equal([
            ExtensionType.TransferFeeAmount,
        ]);
        expect(getAccountTypeOfMintType(ExtensionType.MetadataPointer)).to.deep.equal([ExtensionType.Uninitialized]);
    });

    it('calculates token account space for a mint padded to avoid the multisig size', () => {
        expect(
            getMintLen([ExtensionType.MetadataPointer], { [ExtensionType.TokenMetadata]: metadata.length }),
        ).to.equal(MULTISIG_SIZE + TYPE_SIZE);
        const mint: Mint = {
            address: PublicKey.default,
            mintAuthority: null,
            supply: 0n,
            decimals: 9,
            isInitialized: true,
            freezeAuthority: null,
            tlvData,
        };
        expect(getAccountLenForMint({ ...mint, tlvData: Buffer.concat([tlvData, Buffer.alloc(TYPE_SIZE)]) })).to.equal(
            getAccountLenForMint(mint),
        );
    });

    it('includes space for the immutable owner required by a non-transferable mint', () => {
        const mint: Mint = {
            address: PublicKey.default,
            mintAuthority: null,
            supply: 0n,
            decimals: 9,
            isInitialized: true,
            freezeAuthority: null,
            tlvData: Buffer.from([ExtensionType.NonTransferable, 0, 0, 0]),
        };
        expect(getAccountLenForMint(mint)).to.equal(
            getAccountLen([ExtensionType.NonTransferableAccount, ExtensionType.ImmutableOwner]),
        );
    });

    describe('mints with fees and confidential transfers', () => {
        // Extension numbers and lengths as the program writes them
        const extension = (type: number, length: number) =>
            Buffer.concat([Buffer.from([type, 0, length, 0]), Buffer.alloc(length)]);
        const tlvData = Buffer.concat([
            extension(1, 108), // TransferFeeConfig
            extension(4, 65), // ConfidentialTransferMint
            extension(16, 129), // ConfidentialTransferFeeConfig
        ]);
        const withMintBurn = Buffer.concat([tlvData, extension(24, 196)]); // ConfidentialMintBurn

        it('maps the mint extensions to account extensions', () => {
            expect(getExtensionTypes(withMintBurn).flatMap(getAccountTypeOfMintType)).to.deep.equal([
                ExtensionType.TransferFeeAmount,
                ExtensionType.ConfidentialTransferAccount,
                17, // ConfidentialTransferFeeAmount
                ExtensionType.Uninitialized,
            ]);
        });

        it('includes space for the withheld confidential fees in a token account', () => {
            const mint: Mint = {
                address: PublicKey.default,
                mintAuthority: null,
                supply: 0n,
                decimals: 9,
                isInitialized: true,
                freezeAuthority: null,
                tlvData,
            };
            const withoutConfidentialFees = getAccountLen([
                ExtensionType.TransferFeeAmount,
                ExtensionType.ConfidentialTransferAccount,
            ]);
            expect(getAccountLenForMint(mint)).to.equal(withoutConfidentialFees + 4 + 64);
        });

        it('calculates the mint size', () => {
            expect(getMintLen(getExtensionTypes(withMintBurn))).to.equal(
                ACCOUNT_SIZE + ACCOUNT_TYPE_SIZE + withMintBurn.length,
            );
        });
    });

    describe('resizing a mint', () => {
        const newMintLen = (tlvData: Buffer, extensionLen: number) => {
            const info = {
                data: Buffer.concat([Buffer.alloc(ACCOUNT_SIZE), Buffer.from([AccountType.Mint]), tlvData]),
                executable: false,
                lamports: 0,
                owner: TOKEN_2022_PROGRAM_ID,
            };
            return getNewAccountLenForExtensionLen(info, PublicKey.default, ExtensionType.TokenMetadata, extensionLen);
        };

        it('adds padding when the new size is the multisig size', () => {
            const withoutMetadata = tlvData.subarray(0, tlvData.length - metadataHeader.length - metadata.length);
            expect(newMintLen(withoutMetadata, metadata.length)).to.equal(MULTISIG_SIZE + TYPE_SIZE);
            expect(newMintLen(withoutMetadata, metadata.length + 1)).to.equal(MULTISIG_SIZE + 1);
        });

        it('does not count the padding that is already there', () => {
            const padded = Buffer.concat([tlvData, Buffer.alloc(TYPE_SIZE)]);
            expect(newMintLen(padded, metadata.length)).to.equal(MULTISIG_SIZE + TYPE_SIZE);
            expect(newMintLen(padded, metadata.length + 1)).to.equal(MULTISIG_SIZE + 1);
        });
    });
});
