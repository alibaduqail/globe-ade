// Opens what a computer sealed for this phone: "Alerts" in
// `docs/globe-connect.md`. It needs no iOS, so a test runs it on a Mac.

import CryptoKit
import Foundation

/// What `src/connect/alerts.ts` keeps for this extension.
struct AlertKeys: Decodable {
  /// The private key that only alerts use.
  let secret: String
  /// The id of this phone.
  let phone: String
  /// The ids of the computers and servers on its list.
  let computers: [String]
}

struct Alert: Decodable {
  let by: String
  let to: String
  let space: String
  let task: Int?
  /// The post that it is about, or the thread that waits.
  let entry: Int?
  let thread: String?
  let title: String
  let text: String
}

private struct Signed: Decodable {
  let body: String
  let sig: String
}

/// The bytes that `text` spells as base64url. Each value has one spelling.
func bytes(_ text: String) -> Data? {
  let plain = text.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
  let padded = plain + String(repeating: "=", count: (4 - plain.count % 4) % 4)
  guard let data = Data(base64Encoded: padded) else { return nil }
  let again = data.base64EncodedString()
    .replacingOccurrences(of: "+", with: "-")
    .replacingOccurrences(of: "/", with: "_")
    .replacingOccurrences(of: "=", with: "")
  return again == text ? data : nil
}

/// The alert, if it is for this phone and from one of its own computers.
@available(iOS 17.0, macOS 14.0, *)
func openAlert(_ sealed: String, with keys: AlertKeys) -> Alert? {
  guard let message = bytes(sealed), message.count > 32, let secret = bytes(keys.secret),
    let key = try? Curve25519.KeyAgreement.PrivateKey(rawRepresentation: secret),
    var recipient = try? HPKE.Recipient(
      privateKey: key,
      ciphersuite: .Curve25519_SHA256_ChachaPoly,
      info: Data("globe alert v1".utf8),
      encapsulatedKey: message.prefix(32)
    ),
    let opened = try? recipient.open(message.dropFirst(32)),
    let signed = try? JSONDecoder().decode(Signed.self, from: opened),
    let alert = try? JSONDecoder().decode(Alert.self, from: Data(signed.body.utf8)),
    alert.to == keys.phone, keys.computers.contains(alert.by),
    let by = bytes(alert.by), let sig = bytes(signed.sig),
    let signer = try? Curve25519.Signing.PublicKey(rawRepresentation: by),
    signer.isValidSignature(sig, for: Data("globe alert v1\n\(signed.body)".utf8))
  else { return nil }
  return alert
}
