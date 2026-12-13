/** Which build `wasm` is: its length and two sums over every byte of it. The compiler's version
 *  names a release, not a build: a worker started after the wasm served has changed (a rebuild
 *  under the dev server, a server upgraded under an open page) is another compiler under the same
 *  version, and the page must not take what the one before it said for what this one says
 *  (compiler.ts, `answeredBy`). Told apart, not secured: nobody is defended against here. */
export function buildOf(wasm: Uint8Array): string {
  let a = 0x811c9dc5;
  let b = 0x01000193;
  for (let i = 0; i < wasm.length; i++) {
    a = Math.imul(a ^ wasm[i], 0x01000193);
    b = (Math.imul(b, 31) + wasm[i] + (a >>> 13)) | 0;
  }
  return `${wasm.length}-${(a >>> 0).toString(16)}-${(b >>> 0).toString(16)}`;
}
