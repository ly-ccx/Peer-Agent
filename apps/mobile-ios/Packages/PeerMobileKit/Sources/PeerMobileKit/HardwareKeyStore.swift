import Foundation
import CryptoKit
import LocalAuthentication
import Security

public enum KeyPurpose: String, Sendable { case identity, biometric }

public protocol HardwareKeyStore: Sendable {
    func publicKey(for purpose: KeyPurpose) throws -> Data
    func signIdentity(_ challenge: Data) throws -> Data
    func signWithBiometrics(_ challenge: Data) async throws -> Data
}

public struct Keychain: Sendable {
    public let service: String
    public let accessGroup: String?

    public init(service: String, accessGroup: String? = nil) {
        self.service = service
        self.accessGroup = accessGroup
    }

    private var query: [String: Any] {
        var value: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service
        ]
        value[kSecAttrAccessGroup as String] = accessGroup
        return value
    }

    public func read(_ account: String) throws -> Data? {
        var lookup = query
        lookup[kSecAttrAccount as String] = account
        lookup[kSecReturnData as String] = true
        var result: CFTypeRef?
        switch SecItemCopyMatching(lookup as CFDictionary, &result) {
        case errSecSuccess:
            guard let data = result as? Data else { throw MobileFailure.storage }
            return data
        case errSecItemNotFound: return nil
        default: throw MobileFailure.storage
        }
    }

    public func accounts() throws -> [String] {
        var lookup = query
        lookup[kSecMatchLimit as String] = kSecMatchLimitAll
        lookup[kSecReturnAttributes as String] = true
        var result: CFTypeRef?
        switch SecItemCopyMatching(lookup as CFDictionary, &result) {
        case errSecSuccess:
            guard let items = result as? [[String: Any]] else { throw MobileFailure.storage }
            return items.compactMap { $0[kSecAttrAccount as String] as? String }.sorted()
        case errSecItemNotFound: return []
        default: throw MobileFailure.storage
        }
    }

    public func write(_ value: Data, account: String, protection: CFString = kSecAttrAccessibleWhenUnlockedThisDeviceOnly) throws {
        var lookup = query
        lookup[kSecAttrAccount as String] = account
        let status = SecItemUpdate(lookup as CFDictionary, [kSecValueData as String: value] as CFDictionary)
        if status == errSecSuccess { return }
        guard status == errSecItemNotFound else { throw MobileFailure.storage }
        lookup[kSecAttrAccessible as String] = protection
        lookup[kSecValueData as String] = value
        guard SecItemAdd(lookup as CFDictionary, nil) == errSecSuccess else { throw MobileFailure.storage }
    }

    public func remove(_ account: String) throws {
        var lookup = query
        lookup[kSecAttrAccount as String] = account
        let status = SecItemDelete(lookup as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw MobileFailure.storage }
    }

    public static var notificationKeys: Keychain? {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "PeerNotificationKeychainGroup") as? String,
              !group.isEmpty else { return nil }
        return Keychain(service: "com.peeragent.mobile.push", accessGroup: group)
    }
}

/// CryptoKit stores an enclave-sealed representation. Neither key can be
/// exported as raw material. Biometric enrollment invalidates the approval key.
public final class SecureEnclaveKeyStore: HardwareKeyStore, Sendable {
    private let keychain: Keychain
    private let serialization = NSLock()

    public init(keychain: Keychain) { self.keychain = keychain }

    public func publicKey(for purpose: KeyPurpose) throws -> Data {
        try key(purpose, context: nil, create: true).publicKey.x963Representation
    }

    public func signIdentity(_ challenge: Data) throws -> Data {
        try key(.identity, context: nil, create: false).signature(for: challenge).derRepresentation
    }

    @MainActor
    public func signWithBiometrics(_ challenge: Data) async throws -> Data {
        let session = BiometricSession()
        defer { session.invalidate() }
        do {
            try await withTaskCancellationHandler {
                try Task.checkCancellation()
                try await session.authorize()
            } onCancel: {
                Task { @MainActor in session.invalidate() }
            }
            try Task.checkCancellation()
            let signature = try key(.biometric, context: session.context, create: false)
                .signature(for: challenge).derRepresentation
            try Task.checkCancellation()
            return signature
        } catch let error as LAError where [.appCancel, .systemCancel, .userCancel].contains(error.code) {
            throw CancellationError()
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw MobileFailure.biometricUnavailable
        }
    }

    private func key(_ purpose: KeyPurpose, context: LAContext?, create: Bool) throws -> SecureEnclave.P256.Signing.PrivateKey {
        try serialization.withLock {
            guard SecureEnclave.isAvailable else { throw MobileFailure.biometricUnavailable }
            if let blob = try keychain.read(purpose.rawValue) {
                return try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: blob, authenticationContext: context)
            }
            guard create else { throw MobileFailure.biometricUnavailable }
            let flags: SecAccessControlCreateFlags = purpose == .identity
                ? [.privateKeyUsage] : [.privateKeyUsage, .biometryCurrentSet]
            guard let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
                                                               flags, nil) else {
                throw MobileFailure.biometricUnavailable
            }
            let key = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access, authenticationContext: context)
            try keychain.write(key.dataRepresentation, account: purpose.rawValue)
            return key
        }
    }
}

@MainActor
private final class BiometricSession {
    let context = LAContext()

    init() {
        context.localizedFallbackTitle = ""
        context.touchIDAuthenticationAllowableReuseDuration = 0
    }

    func authorize() async throws {
        guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil) else {
            throw MobileFailure.biometricUnavailable
        }
        // Transfer only the result of LAContext's private-queue callback.
        let allowed = try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Bool, Error>) in
            context.evaluatePolicy(.deviceOwnerAuthenticationWithBiometrics,
                                   localizedReason: "为本次高危审批进行硬件验签") { allowed, error in
                if let error { continuation.resume(throwing: error) }
                else { continuation.resume(returning: allowed) }
            }
        }
        guard allowed else { throw MobileFailure.biometricUnavailable }
    }

    func invalidate() { context.invalidate() }
}
