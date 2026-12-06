import Foundation

public struct NotificationPreview: Equatable, Sendable {
    public let hostID: String?
    public let title: String
    public let body: String

    public static let safeFallback = Self(hostID: nil, title: "Peer", body: "打开 Peer 查看更新。")

    public static func highRisk(hostID: String) -> Self {
        Self(hostID: hostID, title: "高危审批", body: "打开 Peer 查看风险详情并完成生物识别。")
    }

    public static func summary(hostID: String, title: String, body: String) -> Self {
        Self(hostID: hostID, title: title, body: body)
    }
}

public enum PushDecryption {
    public static let maximumEncodedBytes = 2732

    public static func preview(hostID: String, encoded: String,
                               key: (String) throws -> Data?,
                               decrypt: (Data, Data) throws -> NotificationPreview) -> NotificationPreview {
        guard (1...128).contains(hostID.utf8.count), hostID.utf8.allSatisfy({
            (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || [45, 46, 95].contains($0)
        }), encoded.utf8.count <= maximumEncodedBytes,
        let bytes = Data(base64Encoded: encoded), (29..<2048).contains(bytes.count),
        let pushKey = try? key(hostID), pushKey.count == 32,
        let preview = try? decrypt(pushKey, bytes), preview.hostID == hostID else {
            return .safeFallback
        }
        return preview
    }
}
