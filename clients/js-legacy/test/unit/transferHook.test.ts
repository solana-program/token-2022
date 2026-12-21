import type { ExtraAccountMeta, ExtraAccountMetaList, Mint } from '../../src';
import {
    ACCOUNT_SIZE,
    ACCOUNT_TYPE_SIZE,
    ExtensionType,
    ExtraAccountMetaAccountDataLayout,
    ExtraAccountMetaLayout,
    LENGTH_SIZE,
    MintLayout,
    TOKEN_2022_PROGRAM_ID,
    TRANSFER_HOOK_SIZE,
    TYPE_SIZE,
    TransferHookLayout,
    addExtraAccountMetasForExecute,
    createTransferCheckedWithTransferHookInstruction,
    createTransferCheckedWithFeeAndTransferHookInstruction,
    createTransferCheckedInstruction,
    createTransferCheckedWithFeeInstruction,
    getExtraAccountMetaAddress,
    getExtraAccountMetas,
    getTransferHook,
    resolveExtraAccountMeta,
    TokenInstruction,
    TransferHookInstruction,
    transferCheckedWithTransferHook,
    transferCheckedWithFeeAndTransferHook,
    createInitializeTransferHookInstruction,
    createUpdateTransferHookInstruction,
    initializeTransferHookInstructionData,
    updateTransferHookInstructionData,
} from '../../src';
import { expect, use } from 'chai';
import chaiAsPromised from 'chai-as-promised';
import type { Connection } from '@solana/web3.js';
import {
    ComputeBudgetProgram,
    Keypair,
    PublicKey,
    Transaction,
    TransactionInstruction,
    TransactionMessage,
    VersionedTransaction,
} from '@solana/web3.js';
import { getConnection } from '../common';
use(chaiAsPromised);

describe('transferHook', () => {
    describe('transfer-hook optional instruction keys', () => {
        const mint = PublicKey.unique();
        const presentAuthority = PublicKey.unique();
        const presentProgram = PublicKey.unique();

        for (const authority of [null, presentAuthority, PublicKey.default]) {
            for (const program of [null, presentProgram, PublicKey.default]) {
                const authorityLabel =
                    authority === null ? 'absent' : authority.equals(PublicKey.default) ? 'zero' : 'present';
                const programLabel =
                    program === null ? 'absent' : program.equals(PublicKey.default) ? 'zero' : 'present';
                it('initializes with ' + authorityLabel + ' authority and ' + programLabel + ' program', () => {
                    const instruction = createInitializeTransferHookInstruction(
                        mint,
                        authority,
                        program,
                        TOKEN_2022_PROGRAM_ID,
                    );
                    const rawAuthority = authority ?? PublicKey.default;
                    const rawProgram = program ?? PublicKey.default;
                    expect(instruction.data.length).to.equal(66);
                    expect(instruction.data.subarray(2, 34)).to.eql(rawAuthority.toBuffer());
                    expect(instruction.data.subarray(34, 66)).to.eql(rawProgram.toBuffer());
                    expect(initializeTransferHookInstructionData.decode(instruction.data)).to.eql({
                        instruction: TokenInstruction.TransferHookExtension,
                        transferHookInstruction: TransferHookInstruction.Initialize,
                        authority: rawAuthority,
                        transferHookProgramId: rawProgram,
                    });
                    expect(instruction.keys).to.eql([{ pubkey: mint, isSigner: false, isWritable: true }]);
                    expect(instruction.programId).to.eql(TOKEN_2022_PROGRAM_ID);
                });
            }
        }

        for (const program of [null, presentProgram, PublicKey.default]) {
            for (const multiSigners of [[], [PublicKey.unique(), PublicKey.unique()]]) {
                const label = program === null ? 'absent' : program.equals(PublicKey.default) ? 'zero' : 'present';
                it(
                    'updates to ' +
                        label +
                        ' program with ' +
                        (multiSigners.length ? 'multisig' : 'single') +
                        ' authority',
                    () => {
                        const instruction = createUpdateTransferHookInstruction(
                            mint,
                            presentAuthority,
                            program,
                            multiSigners,
                            TOKEN_2022_PROGRAM_ID,
                        );
                        const rawProgram = program ?? PublicKey.default;
                        expect(instruction.data.length).to.equal(34);
                        expect(instruction.data.subarray(2)).to.eql(rawProgram.toBuffer());
                        expect(updateTransferHookInstructionData.decode(instruction.data)).to.eql({
                            instruction: TokenInstruction.TransferHookExtension,
                            transferHookInstruction: TransferHookInstruction.Update,
                            transferHookProgramId: rawProgram,
                        });
                        expect(instruction.keys).to.eql([
                            { pubkey: mint, isSigner: false, isWritable: true },
                            { pubkey: presentAuthority, isSigner: !multiSigners.length, isWritable: false },
                            ...multiSigners.map(pubkey => ({ pubkey, isSigner: true, isWritable: false })),
                        ]);
                        expect(instruction.programId).to.eql(TOKEN_2022_PROGRAM_ID);
                    },
                );
            }
        }
    });

    describe('validation data', () => {
        let connection: Connection;

        /** Plain account keys **/
        const testProgramId = new PublicKey('7N4HggYEJAtCLJdnHGCtFqfxcB5rhQCsQTze3ftYstVj');
        const plainAccount = new PublicKey('6c5q79ccBTWvZTEx3JkdHThtMa2eALba5bfvHGf8kA2c');
        /** **/

        /** Account data for getAccountInfo **/
        const accountData = {
            data: Buffer.from([0, 0, 2, 2, 2, 2, ...plainAccount.toBuffer()]),
            owner: PublicKey.default,
            executable: false,
            lamports: 0,
        };
        /** **/

        /** PDA keys and derivation **/
        const seeds = [
            Buffer.from('seed'),
            Buffer.from([4, 5, 6, 7]),
            plainAccount.toBuffer(),
            Buffer.from([2, 2, 2, 2]),
        ];
        const pdaPublicKey = PublicKey.findProgramAddressSync(seeds, testProgramId)[0];
        const pdaPublicKeyWithProgramId = PublicKey.findProgramAddressSync(seeds, plainAccount)[0];
        /** **/

        /** Instruction data **/
        const instructionData = Buffer.concat([Buffer.from(Array.from(Array(32).keys())), plainAccount.toBuffer()]);
        /** **/

        /** Seed derivations for extra account meta address config **/

        // literal seed config
        const plainSeed = Buffer.concat([
            Buffer.from([1]), // u8 discriminator
            Buffer.from([4]), // u8 length
            Buffer.from('seed'), // 4 bytes seed
        ]);

        // instruction data based seed config
        const instructionDataSeed = Buffer.concat([
            Buffer.from([2]), // u8 discriminator
            Buffer.from([4]), // u8 offset
            Buffer.from([4]), // u8 length
        ]);

        // account key based seed config
        const accountKeySeed = Buffer.concat([
            Buffer.from([3]), // u8 discriminator
            Buffer.from([0]), // u8 index
        ]);

        // account data based seed config
        const accountDataSeed = Buffer.concat([
            Buffer.from([4]), // u8 discriminator
            Buffer.from([0]), // u8 account index
            Buffer.from([2]), // u8 account data offset
            Buffer.from([4]), // u8 account data length
        ]);
        /** **/

        /**  Address configs **/
        // seed based address config
        const addressConfig = Buffer.concat([plainSeed, instructionDataSeed, accountKeySeed, accountDataSeed], 32);

        // instruction data based address config
        const addressConfigForKeyDataFromInstructionData = Buffer.concat(
            [
                Buffer.from([1]), // u8 from instruction data
                Buffer.from([32]), // u8 data offset
            ],
            32,
        );

        // account data based address config
        const addressConfigForKeyDataFromAccountInfo = Buffer.concat(
            [
                Buffer.from([2]), // u8 from account info
                Buffer.from([0]), // u8 account index
                Buffer.from([6]), // u8 data index
            ],
            32,
        );
        /** **/

        /** PDA account extra account meta **/
        // deserialized format
        const pdaExtraAccountMeta = {
            discriminator: 1,
            addressConfig,
            isSigner: true,
            isWritable: false,
        };

        // serialized format
        const pdaExtraAccount = Buffer.concat([
            Buffer.from([1]), // u8 discriminator
            addressConfig, // 32 bytes address config
            Buffer.from([1]), // bool isSigner
            Buffer.from([0]), // bool isWritable
        ]);
        /** **/

        /** Plain account extra account meta **/
        // deserialized format
        const plainExtraAccountMeta = {
            discriminator: 0,
            addressConfig: plainAccount.toBuffer(),
            isSigner: false,
            isWritable: false,
        };

        // serialized format
        const plainExtraAccount = Buffer.concat([
            Buffer.from([0]), // u8 discriminator
            plainAccount.toBuffer(), // 32 bytes address
            Buffer.from([0]), // bool isSigner
            Buffer.from([0]), // bool isWritable
        ]);
        /** **/

        /** PDA account with program id extra account meta**/
        // deserialized format
        const pdaExtraAccountMetaWithProgramId = {
            discriminator: 128,
            addressConfig,
            isSigner: false,
            isWritable: true,
        };

        // serialized format
        const pdaExtraAccountWithProgramId = Buffer.concat([
            Buffer.from([128]), // u8 discriminator
            addressConfig, // 32 bytes address config
            Buffer.from([0]), // bool isSigner
            Buffer.from([1]), // bool isWritable
        ]);
        /** **/

        /** Key data from instruction data extra account meta **/
        // deserialized format
        const keyDataExtraAccountMetaFromInstructionData = {
            discriminator: 2,
            addressConfig: addressConfigForKeyDataFromInstructionData,
            isSigner: false,
            isWritable: false,
        };

        // serialized format
        const keyDataExtraAccountFromInstructionData = Buffer.concat([
            Buffer.from([2]), // u8 discriminator
            addressConfigForKeyDataFromInstructionData, // 32 bytes address config
            Buffer.from([0]), // bool isSigner
            Buffer.from([0]), // bool isWritable
        ]);
        /** **/

        /** Key data from account info extra account meta **/
        // deserialized format
        const keyDataExtraAccountMetaFromAccountInfo = {
            discriminator: 2,
            addressConfig: addressConfigForKeyDataFromAccountInfo,
            isSigner: false,
            isWritable: false,
        };

        // serialized format
        const keyDataExtraAccountFromAccountInfo = Buffer.concat([
            Buffer.from([2]), // u8 discriminator
            addressConfigForKeyDataFromAccountInfo, // 32 bytes address config
            Buffer.from([0]), // bool isSigner
            Buffer.from([0]), // bool isWritable
        ]);
        /** **/

        /** Serialized extra account metas list **/
        const extraAccountList = Buffer.concat([
            Buffer.from([0, 0, 0, 0, 0, 0, 0, 0]), // u64 accountDiscriminator
            Buffer.from([0, 0, 0, 0]), // u32 length
            Buffer.from([5, 0, 0, 0]), // u32 count
            plainExtraAccount,
            pdaExtraAccount,
            pdaExtraAccountWithProgramId,
            keyDataExtraAccountFromAccountInfo,
            keyDataExtraAccountFromInstructionData,
        ]);
        /** **/

        before(async () => {
            connection = await getConnection();
            connection.getAccountInfo = async (
                _publicKey: PublicKey,
                _commitmentOrConfig?: Parameters<(typeof connection)['getAccountInfo']>[1],
            ): ReturnType<(typeof connection)['getAccountInfo']> => accountData;
        });

        it('can parse extra metas', () => {
            const accountInfo = {
                data: extraAccountList,
                owner: PublicKey.default,
                executable: false,
                lamports: 0,
            };
            const parsedExtraAccounts = getExtraAccountMetas(accountInfo);
            expect(parsedExtraAccounts).to.not.equal(null);
            if (parsedExtraAccounts == null) {
                return;
            }

            expect(parsedExtraAccounts).to.have.length(5);
            if (parsedExtraAccounts.length !== 5) {
                return;
            }

            expect(parsedExtraAccounts[0].discriminator).to.eql(0);
            expect(parsedExtraAccounts[0].addressConfig).to.eql(plainAccount.toBuffer());
            expect(parsedExtraAccounts[0].isSigner).to.equal(false);
            expect(parsedExtraAccounts[0].isWritable).to.equal(false);

            expect(parsedExtraAccounts[1].discriminator).to.eql(1);
            expect(parsedExtraAccounts[1].addressConfig).to.eql(addressConfig);
            expect(parsedExtraAccounts[1].isSigner).to.equal(true);
            expect(parsedExtraAccounts[1].isWritable).to.equal(false);

            expect(parsedExtraAccounts[2].discriminator).to.eql(128);
            expect(parsedExtraAccounts[2].addressConfig).to.eql(addressConfig);
            expect(parsedExtraAccounts[2].isSigner).to.equal(false);
            expect(parsedExtraAccounts[2].isWritable).to.equal(true);

            expect(parsedExtraAccounts[3].discriminator).to.eql(2);
            expect(parsedExtraAccounts[3].addressConfig).to.eql(addressConfigForKeyDataFromAccountInfo);
            expect(parsedExtraAccounts[3].isSigner).to.equal(false);
            expect(parsedExtraAccounts[3].isWritable).to.equal(false);

            expect(parsedExtraAccounts[4].discriminator).to.eql(2);
            expect(parsedExtraAccounts[4].addressConfig).to.eql(addressConfigForKeyDataFromInstructionData);
            expect(parsedExtraAccounts[4].isSigner).to.equal(false);
            expect(parsedExtraAccounts[4].isWritable).to.equal(false);
        });

        it('can resolve extra metas', async () => {
            const resolvedPlainAccount = await resolveExtraAccountMeta(
                connection,
                plainExtraAccountMeta,
                [],
                instructionData,
                testProgramId,
            );

            expect(resolvedPlainAccount.pubkey).to.eql(plainAccount);
            expect(resolvedPlainAccount.isSigner).to.equal(false);
            expect(resolvedPlainAccount.isWritable).to.equal(false);

            const resolvedPdaAccount = await resolveExtraAccountMeta(
                connection,
                pdaExtraAccountMeta,
                [resolvedPlainAccount],
                instructionData,
                testProgramId,
            );

            expect(resolvedPdaAccount.pubkey).to.eql(pdaPublicKey);
            expect(resolvedPdaAccount.isSigner).to.equal(true);
            expect(resolvedPdaAccount.isWritable).to.equal(false);

            const resolvedPdaAccountWithProgramId = await resolveExtraAccountMeta(
                connection,
                pdaExtraAccountMetaWithProgramId,
                [resolvedPlainAccount],
                instructionData,
                testProgramId,
            );

            expect(resolvedPdaAccountWithProgramId.pubkey).to.eql(pdaPublicKeyWithProgramId);
            expect(resolvedPdaAccountWithProgramId.isSigner).to.equal(false);
            expect(resolvedPdaAccountWithProgramId.isWritable).to.equal(true);

            const resolvedKeyDataFromInstructionData = await resolveExtraAccountMeta(
                connection,
                keyDataExtraAccountMetaFromInstructionData,
                [],
                instructionData,
                testProgramId,
            );

            expect(resolvedKeyDataFromInstructionData.pubkey).to.eql(plainAccount);
            expect(resolvedKeyDataFromInstructionData.isSigner).to.equal(false);
            expect(resolvedKeyDataFromInstructionData.isWritable).to.equal(false);

            const resolvedKeyDataFromAccountInfo = await resolveExtraAccountMeta(
                connection,
                keyDataExtraAccountMetaFromAccountInfo,
                [resolvedPlainAccount],
                instructionData,
                testProgramId,
            );

            expect(resolvedKeyDataFromAccountInfo.pubkey).to.eql(plainAccount);
            expect(resolvedKeyDataFromAccountInfo.isSigner).to.equal(false);
            expect(resolvedKeyDataFromAccountInfo.isWritable).to.equal(false);
        });
    });

    describe('adding extra metas to instructions', () => {
        let connection: Connection;

        let transferHookProgramId: PublicKey;

        let sourcePubkey: PublicKey;
        let mintPubkey: PublicKey;
        let destinationPubkey: PublicKey;
        let authorityPubkey: PublicKey;
        let validateStatePubkey: PublicKey;

        const amount = 100n;
        const amountInLeBytes = Buffer.alloc(8);
        amountInLeBytes.writeBigUInt64LE(amount);
        const decimals = 0;

        // Arbitrary program ID included to test external PDAs
        let arbitraryProgramId: PublicKey;

        beforeEach(async () => {
            connection = await getConnection();

            transferHookProgramId = Keypair.generate().publicKey;

            sourcePubkey = Keypair.generate().publicKey;
            mintPubkey = Keypair.generate().publicKey;
            destinationPubkey = Keypair.generate().publicKey;
            authorityPubkey = Keypair.generate().publicKey;
            validateStatePubkey = getExtraAccountMetaAddress(mintPubkey, transferHookProgramId);

            arbitraryProgramId = Keypair.generate().publicKey;
        });

        function createMockFetchAccountDataFn(extraAccounts: ExtraAccountMeta[]) {
            return async function mockFetchAccountDataFn(
                publicKey: PublicKey,
                _commitmentOrConfig?: Parameters<Connection['getAccountInfo']>[1],
            ): ReturnType<Connection['getAccountInfo']> {
                // Mocked mint state
                if (publicKey.equals(mintPubkey)) {
                    const data = Buffer.alloc(
                        ACCOUNT_SIZE + ACCOUNT_TYPE_SIZE + TYPE_SIZE + LENGTH_SIZE + TRANSFER_HOOK_SIZE,
                    );
                    MintLayout.encode(
                        {
                            mintAuthorityOption: 0,
                            mintAuthority: PublicKey.default,
                            supply: 10000n,
                            decimals,
                            isInitialized: true,
                            freezeAuthorityOption: 0,
                            freezeAuthority: PublicKey.default,
                        },
                        data,
                        0,
                    );
                    data.writeUint8(1, ACCOUNT_SIZE); // Account type (1): Mint = 1
                    data.writeUint16LE(ExtensionType.TransferHook, ACCOUNT_SIZE + ACCOUNT_TYPE_SIZE);
                    data.writeUint16LE(TRANSFER_HOOK_SIZE, ACCOUNT_SIZE + ACCOUNT_TYPE_SIZE + TYPE_SIZE);
                    TransferHookLayout.encode(
                        {
                            authority: Keypair.generate().publicKey,
                            programId: transferHookProgramId,
                        },
                        data,
                        ACCOUNT_SIZE + ACCOUNT_TYPE_SIZE + TYPE_SIZE + LENGTH_SIZE,
                    );
                    return {
                        data,
                        owner: TOKEN_2022_PROGRAM_ID,
                        executable: false,
                        lamports: 0,
                    };
                }

                // Mocked validate state
                if (publicKey.equals(validateStatePubkey)) {
                    const extraAccountsList: ExtraAccountMetaList = {
                        count: extraAccounts.length,
                        extraAccounts,
                    };
                    const instructionDiscriminator = Buffer.from([
                        105, 37, 101, 197, 75, 251, 102, 26,
                    ]).readBigUInt64LE();
                    const data = Buffer.alloc(8 + 4 + 4 + ExtraAccountMetaLayout.span * extraAccounts.length);
                    ExtraAccountMetaAccountDataLayout.encode(
                        {
                            instructionDiscriminator,
                            length: 4 + ExtraAccountMetaLayout.span * extraAccounts.length,
                            extraAccountsList,
                        },
                        data,
                    );
                    return {
                        data,
                        owner: transferHookProgramId,
                        executable: false,
                        lamports: 0,
                    };
                }

                return {
                    data: Buffer.from([]),
                    owner: PublicKey.default,
                    executable: false,
                    lamports: 0,
                };
            };
        }

        const addressConfig = (data: Uint8Array) => {
            const addressConfig = Buffer.alloc(32);
            addressConfig.set(data, 0);
            return addressConfig;
        };

        const fixedAddress = (address: PublicKey, isSigner: boolean, isWritable: boolean) => ({
            discriminator: 0,
            addressConfig: address.toBuffer(),
            isSigner,
            isWritable,
        });

        const pda = (seeds: number[], isSigner: boolean, isWritable: boolean) => ({
            discriminator: 1,
            addressConfig: addressConfig(new Uint8Array(seeds)),
            isSigner,
            isWritable,
        });

        const externalPda = (programKeyIndex: number, seeds: number[], isSigner: boolean, isWritable: boolean) => ({
            discriminator: (1 << 7) + programKeyIndex,
            addressConfig: addressConfig(new Uint8Array(seeds)),
            isSigner,
            isWritable,
        });

        describe('transfer hook compute budget', () => {
            const payer = Keypair.generate();
            const extra = PublicKey.unique();
            let sent: Transaction | undefined;
            let probe: VersionedTransaction | undefined;

            beforeEach(() => {
                sent = undefined;
                probe = undefined;
                connection.getAccountInfo = createMockFetchAccountDataFn([fixedAddress(extra, false, false)]);
                connection.sendTransaction = async transaction => {
                    if (!(transaction instanceof Transaction)) throw new Error('Expected legacy transfer');
                    sent = transaction;
                    return 'signature';
                };
                connection.confirmTransaction = async () => ({ context: { slot: 1 }, value: { err: null } });
            });

            function simulate(unitsConsumed?: number, err: string | null = null) {
                connection.simulateTransaction = async (tx, options) => {
                    if (!(tx instanceof VersionedTransaction)) throw new Error('Expected an unsigned probe');
                    probe = tx;
                    expect(options).to.include({ replaceRecentBlockhash: true, sigVerify: false });
                    return { context: { slot: 1 }, value: { err, logs: null, unitsConsumed } };
                };
            }

            function transfer(price?: bigint, withFee = false) {
                const args = [
                    connection,
                    payer,
                    sourcePubkey,
                    mintPubkey,
                    destinationPubkey,
                    payer,
                    amount,
                    decimals,
                ] as const;
                const options =
                    price === undefined
                        ? withFee
                            ? { commitment: 'confirmed' as const }
                            : undefined
                        : { computeUnitPriceMicroLamports: price };
                return withFee
                    ? transferCheckedWithFeeAndTransferHook(...args, 1n, [], options, TOKEN_2022_PROGRAM_ID)
                    : transferCheckedWithTransferHook(...args, [], options, TOKEN_2022_PROGRAM_ID);
            }

            it('simulates with the resolved hook accounts and rounds up the buffered limit', async () => {
                simulate(240_001);
                await transfer(2500n);
                const [limit, price, instruction] = sent!.instructions;
                expect(limit).to.eql(ComputeBudgetProgram.setComputeUnitLimit({ units: 264_002 }));
                expect(price).to.eql(ComputeBudgetProgram.setComputeUnitPrice({ microLamports: 2500n }));
                expect(instruction.keys.map(key => key.pubkey)).to.deep.include(extra);
                const message = TransactionMessage.decompile(probe!.message);
                expect(message.instructions[0]).to.eql(ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }));
                expect(message.instructions[1]).to.eql(ComputeBudgetProgram.setComputeUnitPrice({ microLamports: 0 }));
                const simulated = message.instructions[2];
                expect(simulated.programId).to.eql(instruction.programId);
                expect(simulated.data).to.eql(instruction.data);
                expect(simulated.keys.map(key => key.pubkey)).to.eql(instruction.keys.map(key => key.pubkey));
            });

            it('caps the limit for a fee transfer and accepts a zero priority price', async () => {
                simulate(1_390_000);
                await transfer(0n, true);
                expect(sent!.instructions[0]).to.eql(ComputeBudgetProgram.setComputeUnitLimit({ units: 1_400_000 }));
                expect(sent!.instructions[1]).to.eql(ComputeBudgetProgram.setComputeUnitPrice({ microLamports: 0 }));
            });

            it('skips simulation and budget instructions by default', async () => {
                simulate();
                await transfer();
                expect(sent!.instructions).to.have.length(1);
                await transfer(undefined, true);
                expect(probe).to.equal(undefined);
                expect(sent!.instructions).to.have.length(1);
            });

            it('does not send after a failed simulation or missing usage', async () => {
                simulate(100, 'AccountNotFound');
                await expect(transfer(1n)).to.be.rejectedWith('AccountNotFound');
                simulate();
                await expect(transfer(1n, true)).to.be.rejectedWith('invalid compute usage');
                expect(sent).to.equal(undefined);
            });

            it('rejects prices outside u64 before simulation', async () => {
                simulate(100);
                for (const price of [-1n, 2n ** 64n]) {
                    await expect(transfer(price)).to.be.rejectedWith(RangeError);
                }
                expect(probe).to.equal(undefined);
                expect(sent).to.equal(undefined);
            });
        });

        it('can add extra account metas for execute', async () => {
            const extraMeta1Pubkey = Keypair.generate().publicKey;
            const extraMeta2Pubkey = Keypair.generate().publicKey;
            const extraMeta3Pubkey = Keypair.generate().publicKey;

            // prettier-ignore
            connection.getAccountInfo = createMockFetchAccountDataFn([
                fixedAddress(extraMeta1Pubkey, false, false),
                fixedAddress(extraMeta2Pubkey, false, false),
                fixedAddress(extraMeta3Pubkey, false, false),
                pda([
                    3, 0, // First seed: Account key at index 0 (2)
                    3, 4, // Second seed: Account key at index 4 (2)
                ], false, false),
                pda([
                    3, 5, // First seed: Account key at index 5 (2)
                    3, 6, // Second seed: Account key at index 6 (2)
                ], false, false),
                pda([
                    1, 6, 112, 114, 101, 102, 105, 120, // First seed: Literal "prefix" (8)
                    2, 8, 8, // Second seed: Instruction data 8..16 (3)
                ], false, false),
            ]);

            const extraMeta4Pubkey = PublicKey.findProgramAddressSync(
                [sourcePubkey.toBuffer(), validateStatePubkey.toBuffer()],
                transferHookProgramId,
            )[0];
            const extraMeta5Pubkey = PublicKey.findProgramAddressSync(
                [extraMeta1Pubkey.toBuffer(), extraMeta2Pubkey.toBuffer()],
                transferHookProgramId,
            )[0];
            const extraMeta6Pubkey = PublicKey.findProgramAddressSync(
                [
                    Buffer.from('prefix'),
                    amountInLeBytes, // Instruction data 8..16
                ],
                transferHookProgramId,
            )[0];

            // Fail missing key
            const rawInstructionMissingKey = new TransactionInstruction({
                keys: [
                    // source missing
                    { pubkey: mintPubkey, isSigner: false, isWritable: false },
                    { pubkey: destinationPubkey, isSigner: false, isWritable: true },
                    { pubkey: authorityPubkey, isSigner: true, isWritable: false },
                ],
                programId: transferHookProgramId,
            });
            await expect(
                addExtraAccountMetasForExecute(
                    connection,
                    rawInstructionMissingKey,
                    transferHookProgramId,
                    sourcePubkey,
                    mintPubkey,
                    destinationPubkey,
                    authorityPubkey,
                    amount,
                ),
            ).to.be.rejectedWith('Missing required account in instruction');

            const instruction = new TransactionInstruction({
                keys: [
                    { pubkey: sourcePubkey, isSigner: false, isWritable: true },
                    { pubkey: mintPubkey, isSigner: false, isWritable: false },
                    { pubkey: destinationPubkey, isSigner: false, isWritable: true },
                    { pubkey: authorityPubkey, isSigner: true, isWritable: false },
                ],
                programId: transferHookProgramId,
            });

            await addExtraAccountMetasForExecute(
                connection,
                instruction,
                transferHookProgramId,
                sourcePubkey,
                mintPubkey,
                destinationPubkey,
                authorityPubkey,
                amount,
            );

            const checkMetas = [
                { pubkey: sourcePubkey, isSigner: false, isWritable: true },
                { pubkey: mintPubkey, isSigner: false, isWritable: false },
                { pubkey: destinationPubkey, isSigner: false, isWritable: true },
                { pubkey: authorityPubkey, isSigner: true, isWritable: false },
                { pubkey: extraMeta1Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta2Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta3Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta4Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta5Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta6Pubkey, isSigner: false, isWritable: false },
                { pubkey: transferHookProgramId, isSigner: false, isWritable: false },
                { pubkey: validateStatePubkey, isSigner: false, isWritable: false },
            ];

            expect(instruction.keys).to.eql(checkMetas);
        });

        for (const withFee of [false, true]) {
            for (const hookAbsent of [false, true]) {
                it(
                    'does not fetch extra metas for ' +
                        (hookAbsent ? 'an absent' : 'a disabled') +
                        ' transfer hook' +
                        (withFee ? ' with a fee' : ''),
                    async () => {
                        transferHookProgramId = PublicKey.default;
                        const fetchAccountData = createMockFetchAccountDataFn([]);
                        let accountLookups = 0;
                        connection.getAccountInfo = async publicKey => {
                            accountLookups++;
                            expect(publicKey).to.eql(mintPubkey);
                            const info = await fetchAccountData(publicKey);
                            return hookAbsent && info
                                ? { ...info, data: info.data.subarray(0, MintLayout.span) }
                                : info;
                        };
                        const args = [
                            sourcePubkey,
                            mintPubkey,
                            destinationPubkey,
                            authorityPubkey,
                            amount,
                            decimals,
                        ] as const;
                        const instruction = withFee
                            ? await createTransferCheckedWithFeeAndTransferHookInstruction(
                                  connection,
                                  ...args,
                                  0n,
                                  [],
                                  undefined,
                                  TOKEN_2022_PROGRAM_ID,
                              )
                            : await createTransferCheckedWithTransferHookInstruction(
                                  connection,
                                  ...args,
                                  [],
                                  undefined,
                                  TOKEN_2022_PROGRAM_ID,
                              );
                        const expected = withFee
                            ? createTransferCheckedWithFeeInstruction(...args, 0n, [], TOKEN_2022_PROGRAM_ID)
                            : createTransferCheckedInstruction(...args, [], TOKEN_2022_PROGRAM_ID);
                        expect(instruction).to.eql(expected);
                        expect(accountLookups).to.equal(1);
                    },
                );
            }
        }

        it('can create a transfer instruction with extra metas', async () => {
            // prettier-ignore
            connection.getAccountInfo = createMockFetchAccountDataFn([
                pda([
                    3, 0, // First seed: Account key at index 0 (2)
                    3, 1, // Second seed: Account key at index 1 (2)
                ], false, false),
                pda([
                    3, 4, // First seed: Account key at index 4 (2)
                ], false, false),
                pda([
                    1, 6, 112, 114, 101, 102, 105, 120, // First seed: Literal "prefix" (8)
                    2, 8, 8, // Second seed: Instruction data 8..16 (3)
                ], false, false),
                fixedAddress(arbitraryProgramId, false, false),
                externalPda(8, [
                    1, 6, 112, 114, 101, 102, 105, 120, // First seed: Literal "prefix" (8)
                    2, 8, 8, // Second seed: Instruction data 8..16 (3)
                    3, 6, // Third seed: Account key at index 6 (2)
                ], false, false),
                externalPda(8, [
                    1, 14, 97, 110, 111, 116, 104, 101, 114, 95, 112, 114, 101, 102, 105,
                    120, // First seed: Literal "another_prefix" (16)
                    2, 8, 8, // Second seed: Instruction data 8..16 (3)
                    3, 6, // Third seed: Account key at index 6 (2)
                    3, 9, // Fourth seed: Account key at index 9 (2)
                ], false, false),
            ]);

            const extraMeta1Pubkey = PublicKey.findProgramAddressSync(
                [
                    sourcePubkey.toBuffer(), // Account key at index 0
                    mintPubkey.toBuffer(), // Account key at index 1
                ],
                transferHookProgramId,
            )[0];
            const extraMeta2Pubkey = PublicKey.findProgramAddressSync(
                [
                    validateStatePubkey.toBuffer(), // Account key at index 4
                ],
                transferHookProgramId,
            )[0];
            const extraMeta3Pubkey = PublicKey.findProgramAddressSync(
                [
                    Buffer.from('prefix'),
                    amountInLeBytes, // Instruction data 8..16
                ],
                transferHookProgramId,
            )[0];
            const extraMeta4Pubkey = arbitraryProgramId;
            const extraMeta5Pubkey = PublicKey.findProgramAddressSync(
                [
                    Buffer.from('prefix'),
                    amountInLeBytes, // Instruction data 8..16
                    extraMeta2Pubkey.toBuffer(),
                ],
                extraMeta4Pubkey, // PDA off of the arbitrary program ID
            )[0];
            const extraMeta6Pubkey = PublicKey.findProgramAddressSync(
                [
                    Buffer.from('another_prefix'),
                    amountInLeBytes, // Instruction data 8..16
                    extraMeta2Pubkey.toBuffer(),
                    extraMeta5Pubkey.toBuffer(),
                ],
                extraMeta4Pubkey, // PDA off of the arbitrary program ID
            )[0];

            const instruction = await createTransferCheckedWithTransferHookInstruction(
                connection,
                sourcePubkey,
                mintPubkey,
                destinationPubkey,
                authorityPubkey,
                amount,
                decimals,
                [],
                undefined,
                TOKEN_2022_PROGRAM_ID,
            );

            const checkMetas = [
                { pubkey: sourcePubkey, isSigner: false, isWritable: true },
                { pubkey: mintPubkey, isSigner: false, isWritable: false },
                { pubkey: destinationPubkey, isSigner: false, isWritable: true },
                { pubkey: authorityPubkey, isSigner: true, isWritable: false },
                { pubkey: extraMeta1Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta2Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta3Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta4Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta5Pubkey, isSigner: false, isWritable: false },
                { pubkey: extraMeta6Pubkey, isSigner: false, isWritable: false },
                { pubkey: transferHookProgramId, isSigner: false, isWritable: false },
                { pubkey: validateStatePubkey, isSigner: false, isWritable: false },
            ];

            expect(instruction.keys).to.eql(checkMetas);
        });

        // Only the mint exists: the transfer hook has no validation account.
        function mockFetchMintOnly() {
            const fetchAccountData = createMockFetchAccountDataFn([]);
            return async function (
                publicKey: PublicKey,
                commitmentOrConfig?: Parameters<Connection['getAccountInfo']>[1],
            ): ReturnType<Connection['getAccountInfo']> {
                return publicKey.equals(mintPubkey) ? fetchAccountData(publicKey, commitmentOrConfig) : null;
            };
        }

        const baseTransferMetas = () => [
            { pubkey: sourcePubkey, isSigner: false, isWritable: true },
            { pubkey: mintPubkey, isSigner: false, isWritable: false },
            { pubkey: destinationPubkey, isSigner: false, isWritable: true },
            { pubkey: authorityPubkey, isSigner: true, isWritable: false },
        ];

        it('adds only the transfer hook program when there is no validation account', async () => {
            connection.getAccountInfo = mockFetchMintOnly();
            const instruction = new TransactionInstruction({
                keys: baseTransferMetas(),
                programId: TOKEN_2022_PROGRAM_ID,
            });

            await addExtraAccountMetasForExecute(
                connection,
                instruction,
                transferHookProgramId,
                sourcePubkey,
                mintPubkey,
                destinationPubkey,
                authorityPubkey,
                amount,
            );

            expect(instruction.keys).to.eql([
                ...baseTransferMetas(),
                { pubkey: transferHookProgramId, isSigner: false, isWritable: false },
            ]);
        });

        it('can create a transfer instruction without a validation account', async () => {
            connection.getAccountInfo = mockFetchMintOnly();

            const instruction = await createTransferCheckedWithTransferHookInstruction(
                connection,
                sourcePubkey,
                mintPubkey,
                destinationPubkey,
                authorityPubkey,
                amount,
                decimals,
                [],
                undefined,
                TOKEN_2022_PROGRAM_ID,
            );

            expect(instruction.keys).to.eql([
                ...baseTransferMetas(),
                { pubkey: transferHookProgramId, isSigner: false, isWritable: false },
            ]);
        });

        it('adds no accounts when the transfer hook has no program set', async () => {
            transferHookProgramId = PublicKey.default;
            connection.getAccountInfo = mockFetchMintOnly();

            const instruction = await createTransferCheckedWithTransferHookInstruction(
                connection,
                sourcePubkey,
                mintPubkey,
                destinationPubkey,
                authorityPubkey,
                amount,
                decimals,
                [],
                undefined,
                TOKEN_2022_PROGRAM_ID,
            );

            expect(instruction.keys).to.eql(baseTransferMetas());
        });
    });
});

describe('transfer hook state', () => {
    const presentAuthority = PublicKey.unique();
    const presentProgramId = PublicKey.unique();

    for (const authority of [presentAuthority, null]) {
        for (const programId of [presentProgramId, null]) {
            it(`decodes ${authority ? 'present' : 'absent'} authority and ${programId ? 'present' : 'absent'} program`, () => {
                const rawState = {
                    authority: authority ?? PublicKey.default,
                    programId: programId ?? PublicKey.default,
                };
                const tlvData = Buffer.alloc(4 + TransferHookLayout.span);
                tlvData.writeUInt16LE(ExtensionType.TransferHook, 0);
                tlvData.writeUInt16LE(TransferHookLayout.span, 2);
                TransferHookLayout.encode(rawState, tlvData, 4);

                expect(TransferHookLayout.decode(tlvData, 4)).to.eql(rawState);
                expect(getTransferHook({ tlvData } as Mint)).to.eql({ authority, programId });
            });
        }
    }

    it('returns null when the extension is absent', () => {
        expect(getTransferHook({ tlvData: Buffer.alloc(0) } as Mint)).to.equal(null);
    });
});
