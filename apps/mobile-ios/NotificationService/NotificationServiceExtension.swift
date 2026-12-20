import PeerMobileBindings
import Foundation
import PeerMobileKit
import UserNotifications

final class NotificationServiceExtension: UNNotificationServiceExtension {
    private let delivery = Delivery()

    override func didReceive(_ request: UNNotificationRequest,
                             withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void) {
        delivery.begin(contentHandler)
        let payload = request.content.userInfo
        let preview: NotificationPreview
        if let host = payload["hostId"] as? String, let envelope = payload["encryptedEnvelope"] as? String,
           let keychain = Keychain.notificationKeys {
            preview = PushDecryption.preview(hostID: host, encoded: envelope, key: keychain.read) { key, bytes in
                switch try decryptPushEnvelopeFfi(key: key, envelope: bytes) {
                case let .highRiskApproval(hostID, _):
                    return .highRisk(hostID: hostID)
                case let .approval(hostID, _, summary):
                    return .summary(hostID: hostID, title: "待审批", body: summary)
                case let .question(hostID, _, summary):
                    return .summary(hostID: hostID, title: "待回复", body: summary)
                case let .matter(hostID, _, summary):
                    return .summary(hostID: hostID, title: "任务更新", body: summary)
                case let .budget(hostID, summary):
                    return .summary(hostID: hostID, title: "用量提醒", body: summary)
                case let .hostFault(hostID, summary):
                    return .summary(hostID: hostID, title: "宿主机异常", body: summary)
                }
            }
        } else {
            preview = .safeFallback
        }
        delivery.finish(preview)
    }

    override func serviceExtensionTimeWillExpire() { delivery.finish(.safeFallback) }
}

private final class Delivery {
    private let lock = NSLock()
    private var handler: ((UNNotificationContent) -> Void)?

    func begin(_ handler: @escaping (UNNotificationContent) -> Void) {
        lock.withLock { self.handler = handler }
    }

    func finish(_ preview: NotificationPreview) {
        let deliver = lock.withLock {
            let pending = handler
            handler = nil
            return pending
        }
        guard let deliver else { return }
        // Never deliver the original server payload, even on timeout.
        let content = UNMutableNotificationContent()
        content.title = preview.title
        content.body = preview.body
        if let hostID = preview.hostID { content.userInfo = ["hostId": hostID] }
        deliver(content)
    }
}
