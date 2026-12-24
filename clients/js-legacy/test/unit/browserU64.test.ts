import { expect } from 'chai';
import { COptionU64Layout } from '../../src/serialization';

describe('u64 without a global Buffer', () => {
    it('encodes and decodes a token amount on a sliced view', () => {
        const bytes = new Uint8Array(13).fill(255);
        const view = bytes.subarray(1, 12);
        const amount = BigInt('0x0807060504030201');
        const saved = globalThis.Buffer;
        try {
            Reflect.deleteProperty(globalThis, 'Buffer');
            const layout = new COptionU64Layout();
            expect(layout.encode(amount, view, 1)).to.equal(9);
            expect([...bytes]).to.deep.equal([255, 255, 1, 1, 2, 3, 4, 5, 6, 7, 8, 255, 255]);
            expect(layout.decode(view, 1)).to.equal(amount);
        } finally {
            globalThis.Buffer = saved;
        }
    });
});
