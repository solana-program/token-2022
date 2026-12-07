import { Address, HasAddress, Instruction, isNone, isOption, TransactionSigner, wrapNullable } from '@solana/kit';
import type { InstructionAccountInput, InstructionSignerInput } from '@solana/kit/program-client-core';

import {
    ExtensionArgs,
    getDisableMemoTransfersInstruction,
    getEnableMemoTransfersInstruction,
    getEnableCpiGuardInstruction,
    getDisableCpiGuardInstruction,
    getInitializeConfidentialMintBurnInstruction,
    getInitializeConfidentialTransferMintInstruction,
    getInitializeDefaultAccountStateInstruction,
    getInitializeGroupMemberPointerInstruction,
    getInitializeGroupPointerInstruction,
    getInitializeInterestBearingMintInstruction,
    getInitializeMetadataPointerInstruction,
    getInitializeMintCloseAuthorityInstruction,
    getInitializeTokenGroupInstruction,
    getInitializeTokenMetadataInstruction,
    getInitializeTransferFeeConfigInstruction,
    getInitializeNonTransferableMintInstruction,
    getInitializeTransferHookInstruction,
    getInitializePermanentDelegateInstruction,
    getInitializeScaledUiAmountMintInstruction,
    getInitializeConfidentialTransferFeeInstruction,
    getInitializePausableConfigInstruction,
    getInitializePermissionedBurnInstruction,
} from './generated';

/**
 * Given a mint address and a list of mint extensions, returns a list of
 * instructions that MUST be run _before_ the `initializeMint` instruction
 * to properly initialize the given extensions on the mint account.
 */
export function getPreInitializeInstructionsForMintExtensions(
    mint: Address,
    extensions: ExtensionArgs[],
    config?: { programAddress?: Address | HasAddress },
): Instruction[] {
    return extensions.flatMap(extension => {
        switch (extension.__kind) {
            case 'ConfidentialTransferMint':
                return [
                    getInitializeConfidentialTransferMintInstruction({
                        mint,
                        ...extension,
                    }, config),
                ];
            case 'ConfidentialMintBurn':
                return [
                    getInitializeConfidentialMintBurnInstruction({
                        mint,
                        supplyElgamalPubkey: extension.supplyElgamalPubkey,
                        decryptableSupply: extension.decryptableSupply,
                    }, config),
                ];
            case 'DefaultAccountState':
                return [
                    getInitializeDefaultAccountStateInstruction({
                        mint,
                        state: extension.state,
                    }, config),
                ];
            case 'TransferFeeConfig':
                return [
                    getInitializeTransferFeeConfigInstruction({
                        mint,
                        transferFeeConfigAuthority: extension.transferFeeConfigAuthority,
                        withdrawWithheldAuthority: extension.withdrawWithheldAuthority,
                        transferFeeBasisPoints: extension.newerTransferFee.transferFeeBasisPoints,
                        maximumFee: extension.newerTransferFee.maximumFee,
                    }, config),
                ];
            case 'MetadataPointer':
                return [
                    getInitializeMetadataPointerInstruction({
                        mint,
                        authority: extension.authority,
                        metadataAddress: extension.metadataAddress,
                    }, config),
                ];
            case 'InterestBearingConfig':
                return [
                    getInitializeInterestBearingMintInstruction({
                        mint,
                        rateAuthority: extension.rateAuthority,
                        rate: extension.currentRate,
                    }, config),
                ];
            case 'ScaledUiAmountConfig':
                return [
                    getInitializeScaledUiAmountMintInstruction({
                        mint,
                        authority: extension.authority,
                        multiplier: extension.multiplier,
                    }, config),
                ];
            case 'PausableConfig':
                return [
                    getInitializePausableConfigInstruction({
                        mint,
                        authority: extension.authority,
                    }, config),
                ];
            case 'PermissionedBurn': {
                const authority = isOption(extension.authority)
                    ? extension.authority
                    : wrapNullable(extension.authority);
                if (isNone(authority)) {
                    throw new Error('PermissionedBurn extension requires a permissioned burn authority');
                }
                return [
                    getInitializePermissionedBurnInstruction({
                        mint,
                        authority: authority.value,
                    }, config),
                ];
            }
            case 'GroupPointer':
                return [
                    getInitializeGroupPointerInstruction({
                        mint,
                        authority: extension.authority,
                        groupAddress: extension.groupAddress,
                    }, config),
                ];
            case 'GroupMemberPointer':
                return [
                    getInitializeGroupMemberPointerInstruction({
                        mint,
                        authority: extension.authority,
                        memberAddress: extension.memberAddress,
                    }, config),
                ];
            case 'NonTransferable':
                return getInitializeNonTransferableMintInstruction({ mint }, config);
            case 'TransferHook':
                return [
                    getInitializeTransferHookInstruction({
                        mint,
                        authority: extension.authority,
                        programId: extension.programId,
                    }, config),
                ];
            case 'PermanentDelegate':
                return getInitializePermanentDelegateInstruction({
                    mint,
                    delegate: extension.delegate,
                }, config);
            case 'ConfidentialTransferFee':
                return [
                    getInitializeConfidentialTransferFeeInstruction({
                        mint,
                        authority: extension.authority,
                        withdrawWithheldAuthorityElGamalPubkey: extension.elgamalPubkey,
                    }, config),
                ];
            case 'MintCloseAuthority':
                return getInitializeMintCloseAuthorityInstruction({
                    closeAuthority: extension.closeAuthority,
                    mint,
                }, config);
            default:
                return [];
        }
    }, config);
}

/**
 * Given a mint address and a list of mint extensions, returns a list of
 * instructions that MUST be run _after_ the `initializeMint` instruction
 * to properly initialize the given extensions on the mint account.
 */
export function getPostInitializeInstructionsForMintExtensions(
    mint: Address,
    authority: TransactionSigner,
    extensions: ExtensionArgs[],
    config?: { programAddress?: Address | HasAddress },
): Instruction[] {
    return extensions.flatMap((extension): Instruction[] => {
        switch (extension.__kind) {
            case 'TokenMetadata':
                // eslint-disable-next-line no-case-declarations
                const tokenMetadataUpdateAuthority = isOption(extension.updateAuthority)
                    ? extension.updateAuthority
                    : wrapNullable(extension.updateAuthority);
                if (isNone(tokenMetadataUpdateAuthority)) {
                    return [];
                }
                return [
                    getInitializeTokenMetadataInstruction({
                        metadata: mint,
                        updateAuthority: tokenMetadataUpdateAuthority.value,
                        mint,
                        mintAuthority: authority,
                        name: extension.name,
                        symbol: extension.symbol,
                        uri: extension.uri,
                    }, config),
                ];
            case 'TokenGroup':
                return [
                    getInitializeTokenGroupInstruction({
                        group: mint,
                        updateAuthority: isOption(extension.updateAuthority)
                            ? extension.updateAuthority
                            : wrapNullable(extension.updateAuthority),
                        mint,
                        mintAuthority: authority,
                        maxSize: extension.maxSize,
                    }, config),
                ];
            default:
                return [];
        }
    }, config);
}

/**
 * Given a token address, its owner and a list of token extensions, returns a list
 * of instructions that MUST be run _after_ the `initializeAccount` instruction
 * to properly initialize the given extensions on the token account.
 */
export function getPostInitializeInstructionsForTokenExtensions(
    token: Address,
    owner: InstructionAccountInput | InstructionSignerInput,
    extensions: ExtensionArgs[],
    multiSigners?: TransactionSigner[],
): Instruction[] {
    return extensions.flatMap(extension => {
        switch (extension.__kind) {
            case 'MemoTransfer':
                return [
                    extension.requireIncomingTransferMemos
                        ? getEnableMemoTransfersInstruction({ owner, token, multiSigners })
                        : getDisableMemoTransfersInstruction({
                              owner,
                              token,
                              multiSigners,
                          }),
                ];
            case 'CpiGuard':
                return [
                    extension.lockCpi
                        ? getEnableCpiGuardInstruction({ owner, token, multiSigners })
                        : getDisableCpiGuardInstruction({
                              owner,
                              token,
                              multiSigners,
                          }),
                ];
            default:
                return [];
        }
    });
}
