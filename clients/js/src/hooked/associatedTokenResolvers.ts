import { isProgramDerivedAddress } from '@solana/kit';
import type { ResolvedInstructionAccount } from '@solana/kit/program-client-core';

// Uses the derived ATA PDA bump hint when available, falling back to `0` (no hint) for plain addresses.
// Custom resolver instead of `accountBumpValueNode('ata')`, which throws on plain `Address` inputs and overwrites explicit `0`.
export function resolveAssociatedTokenBump({
    accounts,
    args,
}: {
    accounts: { ata: ResolvedInstructionAccount };
    args: { bump?: number };
}): number {
    if (args.bump === 0) return 0;
    return accounts.ata.value && isProgramDerivedAddress(accounts.ata.value) ? accounts.ata.value[1] : 0;
}

// Populates `nestedTokenProgram` at index 7 when multisig signers are present so signers always start at index 8.
// Custom resolver because Codama cannot reference `remainingAccounts` (`multiSigners`) as an IDL account dependency.
export function hasRecoverNestedMultiSigners({ args }: { args: { multiSigners?: readonly unknown[] } }): boolean {
    return (args.multiSigners?.length ?? 0) > 0;
}
