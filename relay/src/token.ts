// A token that this relay signs for Apple with a key of its owner's.

import { utf8ToBytes } from '@noble/hashes/utils.js';
import { encode } from '../../mobile/src/connect/bytes.ts';

/** The signing key in a `.p8` file. */
export async function importKey(pem: string): Promise<CryptoKey> {
  const base64 = pem.replace(/-----[A-Z ]+-----|\s/g, '');
  const bytes = Uint8Array.from(atob(base64), (letter) => letter.charCodeAt(0));
  const curve = { name: 'ECDSA', namedCurve: 'P-256' };
  return crypto.subtle.importKey('pkcs8', bytes, curve, false, ['sign']);
}

/** `pem` is the `.p8` file, `keyId` its number at Apple. */
export async function signToken(pem: string, keyId: string, claims: object): Promise<string> {
  const key = await importKey(pem);
  const part = (value: object) => encode(utf8ToBytes(JSON.stringify(value)));
  const signed = `${part({ alg: 'ES256', kid: keyId })}.${part(claims)}`;
  const algorithm = { name: 'ECDSA', hash: 'SHA-256' };
  const signature = await crypto.subtle.sign(algorithm, key, utf8ToBytes(signed));
  return `${signed}.${encode(new Uint8Array(signature))}`;
}
