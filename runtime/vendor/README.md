# Ed25519 browser fallback

Version-pinned MIT libraries: `@noble/curves@1.9.7` and `@noble/hashes@1.8.0`.
The checked-in browser bundle exports only strict Ed25519 verification
(`zip215: false`), with both upstream license notices embedded. It is
lazy-loaded only if Web Crypto Ed25519 is unavailable, such as LAN HTTP.
No application package, CDN, or network dependency is needed at runtime.

To reproduce: in an empty directory install the two exact versions
(`npm install --ignore-scripts --save-exact @noble/curves@1.9.7 @noble/hashes@1.8.0`),
create the following entry module, then use Bun to bundle it for browsers:

```js
import { ed25519 } from '@noble/curves/ed25519';
export function verify(signature, message, publicKey) {
  return ed25519.verify(signature, message, publicKey, {zip215: false});
}
```

```sh
bun build verify-entry.mjs --target browser --format esm --minify --outfile ed25519.mjs
```

Prepend both unmodified upstream MIT LICENSE texts as a comment.
