// iOS starts this for each alert, also while the phone is locked. It shows the
// text that a computer sealed. If it can't, it shows one of two sentences of its
// own, and never what the relay wrote.

import Foundation
import Security
import UserNotifications

final class NotificationService: UNNotificationServiceExtension {
  override func didReceive(
    _ request: UNNotificationRequest,
    withContentHandler show: @escaping (UNNotificationContent) -> Void
  ) {
    let content = UNMutableNotificationContent()
    content.sound = request.content.sound
    if #available(iOS 17.0, *), let sealed = request.content.userInfo["s"] as? String,
      let keys = readKeys(), let alert = openAlert(sealed, with: keys)
    {
      content.title = alert.title
      content.body = alert.text
      content.threadIdentifier = "\(alert.by)/\(alert.space)"
      var place: [String: Any] = ["by": alert.by, "space": alert.space]
      place["entry"] = alert.entry
      place["task"] = alert.task
      place["thread"] = alert.thread
      content.userInfo = ["globe": place]
      return replace(place as NSDictionary) { show(content) }
    }
    let update = "An agent has an update"
    content.title = "Globe"
    content.body = request.content.body == update ? update : "An agent needs you"
    show(content)
  }

  /// Takes away an earlier alert about the same thing. The computer sends one
  /// again if it can't tell whether the first arrived.
  private func replace(_ place: NSDictionary, then done: @escaping () -> Void) {
    let center = UNUserNotificationCenter.current()
    center.getDeliveredNotifications { shown in
      let same = shown.map(\.request).filter {
        ($0.content.userInfo["globe"] as? NSDictionary)?.isEqual(place) ?? false
      }
      center.removeDeliveredNotifications(withIdentifiers: same.map(\.identifier))
      done()
    }
  }

  /// The item that the app writes with `expo-secure-store`, which is why it is
  /// named like this.
  private func readKeys() -> AlertKeys? {
    guard let group = Bundle.main.object(forInfoDictionaryKey: "AlertsGroup") as? String else {
      return nil
    }
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: "alerts:no-auth",
      kSecAttrAccount as String: Data("globe.alerts".utf8),
      kSecAttrAccessGroup as String: group,
      kSecMatchLimit as String: kSecMatchLimitOne,
      kSecReturnData as String: true,
    ]
    var item: CFTypeRef?
    guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
      let data = item as? Data
    else { return nil }
    return try? JSONDecoder().decode(AlertKeys.self, from: data)
  }
}
