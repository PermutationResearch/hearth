import CryptoKit
import Foundation
import LocalAuthentication
import Security
import WarfareCore

enum WarfareError: LocalizedError {
    case unavailable, noKey, invalidStateDirectory, accessControl, identityChanged, stopped, usage

    var errorDescription: String? {
        switch self {
        case .unavailable: return "A hardware Secure Enclave is required; Warfare has no software-key fallback."
        case .noKey: return "No Warfare key exists on this Mac. Run hearth warfare init first."
        case .invalidStateDirectory: return "HEARTH_WARFARE_STATE_DIR must be an absolute local directory path."
        case .accessControl: return "Unable to create Secure Enclave user-presence access control."
        case .identityChanged: return "The device key changed while the agent was running. Restart the Warfare agent."
        case .stopped: return "Warfare agent is shutting down."
        case .usage: return "Usage: hearth-warfare init | public-key | agent --socket PATH"
        }
    }
}

final class SecureEnclaveKeyStore {
    private let handles: LocalKeyHandleStore
    private let authenticationLock = NSLock()
    private var activeAuthentication: LAContext?
    private var shuttingDown = false

    init() throws {
        let directory: URL
        if let override = ProcessInfo.processInfo.environment["HEARTH_WARFARE_STATE_DIR"] {
            guard override.hasPrefix("/") else { throw WarfareError.invalidStateDirectory }
            directory = URL(fileURLWithPath: override, isDirectory: true)
        } else {
            directory = FileManager.default.homeDirectoryForCurrentUser
                .appendingPathComponent("Library/Application Support/Hearth/Warfare", isDirectory: true)
        }
        handles = LocalKeyHandleStore(directory: directory)
    }

    private func context() -> LAContext {
        let context = LAContext()
        context.localizedReason = "Approve this SSH signature with Hearth Warfare"
        context.touchIDAuthenticationAllowableReuseDuration = 0
        return context
    }

    private func representation() throws -> Data? {
        try handles.read()
    }

    private func key(from representation: Data, context: LAContext) throws -> SecureEnclave.P256.Signing.PrivateKey {
        guard SecureEnclave.isAvailable else { throw WarfareError.unavailable }
        return try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: representation, authenticationContext: context)
    }

    func publicKey(createIfAbsent: Bool) throws -> Data {
        guard SecureEnclave.isAvailable else { throw WarfareError.unavailable }
        let authentication = context()
        defer { authentication.invalidate() }
        if let stored = try representation() {
            return try key(from: stored, context: authentication).publicKey.x963Representation
        }
        guard createIfAbsent else { throw WarfareError.noKey }
        var error: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            [.privateKeyUsage, .userPresence], &error
        ) else { throw WarfareError.accessControl }
        let created = try SecureEnclave.P256.Signing.PrivateKey(
            compactRepresentable: false, accessControl: access, authenticationContext: authentication
        )
        // The data representation is wrapped by this Mac's Secure Enclave. It
        // cannot be imported as a usable private key on another Mac. The key's
        // generation-time access policy remains enforced when reconstructed.
        let persisted = try handles.saveIfAbsent(created.dataRepresentation)
        return try key(from: persisted, context: authentication).publicKey.x963Representation
    }

    func cancelAuthentication() {
        authenticationLock.lock()
        shuttingDown = true
        activeAuthentication?.invalidate()
        authenticationLock.unlock()
    }

    func sign(_ payload: Data, expectedPublicKey: Data) throws -> Data {
        guard let stored = try representation() else { throw WarfareError.noKey }
        // A fresh context is used and invalidated for every operation. No authenticated key/context is cached.
        let authentication = context()
        authenticationLock.lock()
        guard !shuttingDown else {
            authenticationLock.unlock()
            authentication.invalidate()
            throw WarfareError.stopped
        }
        activeAuthentication = authentication
        authenticationLock.unlock()
        defer {
            authentication.invalidate()
            authenticationLock.lock()
            activeAuthentication = nil
            authenticationLock.unlock()
        }
        let key = try key(from: stored, context: authentication)
        guard key.publicKey.x963Representation == expectedPublicKey else { throw WarfareError.identityChanged }
        return try key.signature(for: payload).rawRepresentation
    }
}
