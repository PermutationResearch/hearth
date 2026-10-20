import Foundation

public enum SSHWireError: Error { case malformed, oversized, invalidPoint, invalidSignature }

public struct SSHReader {
    private let bytes: [UInt8]
    private var position = 0

    public init(_ data: Data) { bytes = Array(data) }
    public var isAtEnd: Bool { position == bytes.count }

    public mutating func byte() throws -> UInt8 {
        guard position < bytes.count else { throw SSHWireError.malformed }
        defer { position += 1 }
        return bytes[position]
    }

    public mutating func uint32() throws -> UInt32 {
        var result: UInt32 = 0
        for _ in 0..<4 { result = (result << 8) | UInt32(try byte()) }
        return result
    }

    public mutating func string() throws -> Data {
        let length = Int(try uint32())
        guard length <= bytes.count - position else { throw SSHWireError.malformed }
        defer { position += length }
        return Data(bytes[position..<(position + length)])
    }
}

public enum SSHWire {
    public static let algorithm = "ecdsa-sha2-nistp256"
    public static let certificateAlgorithm = "ecdsa-sha2-nistp256-cert-v01@openssh.com"
    public static let maximumMessageBytes = 256 * 1024

    public static func uint32(_ value: UInt32) -> Data {
        Data([UInt8((value >> 24) & 255), UInt8((value >> 16) & 255),
              UInt8((value >> 8) & 255), UInt8(value & 255)])
    }

    public static func string(_ value: Data) -> Data {
        uint32(UInt32(value.count)) + value
    }

    public static func string(_ value: String) -> Data { string(Data(value.utf8)) }

    public static func publicKeyBlob(x963: Data) throws -> Data {
        guard x963.count == 65, x963.first == 4 else { throw SSHWireError.invalidPoint }
        return string(algorithm) + string("nistp256") + string(x963)
    }

    public static func publicKeyLine(blob: Data, comment: String) -> String {
        "\(algorithm) \(blob.base64EncodedString()) \(comment)"
    }

    /// OpenSSH can request a signature using the certified identity. Trust is checked by the SSH peer;
    /// the agent checks that the certificate embeds this Mac's exact public key before authenticating.
    public static func certificateMatches(_ certificate: Data, publicKey: Data) -> Bool {
        do {
            var reader = SSHReader(certificate)
            guard try reader.string() == Data(certificateAlgorithm.utf8) else { return false }
            _ = try reader.string() // nonce
            guard try reader.string() == Data("nistp256".utf8) else { return false }
            let point = try reader.string()
            guard try publicKeyBlob(x963: point) == publicKey else { return false }
            _ = try reader.uint32() // serial, high half
            _ = try reader.uint32() // serial, low half
            let type = try reader.uint32()
            guard type == 1 || type == 2 else { return false }
            _ = try reader.string() // key id
            var principals = SSHReader(try reader.string())
            while !principals.isAtEnd { _ = try principals.string() }
            for _ in 0..<4 { _ = try reader.uint32() } // two uint64 validity timestamps
            for _ in 0..<2 { // critical options, extensions: sequence of name/data pairs
                var options = SSHReader(try reader.string())
                while !options.isAtEnd {
                    _ = try options.string()
                    _ = try options.string()
                }
            }
            _ = try reader.string() // reserved
            guard !(try reader.string()).isEmpty, !(try reader.string()).isEmpty else { return false }
            return reader.isAtEnd
        } catch { return false }
    }

    // SSH mpint is signed; prepend zero when the unsigned ECDSA coordinate's top bit is set.
    private static func positiveMPInt(_ coordinate: Data) -> Data {
        var bytes = Array(coordinate.drop(while: { $0 == 0 }))
        if let first = bytes.first, first & 0x80 != 0 { bytes.insert(0, at: 0) }
        return string(Data(bytes))
    }

    public static func signatureBlob(raw: Data) throws -> Data {
        guard raw.count == 64 else { throw SSHWireError.invalidSignature }
        let components = positiveMPInt(raw.prefix(32)) + positiveMPInt(raw.suffix(32))
        return string(algorithm) + string(components)
    }

    public static func frame(_ message: Data) throws -> Data {
        guard !message.isEmpty, message.count <= maximumMessageBytes else {
            throw SSHWireError.oversized
        }
        return uint32(UInt32(message.count)) + message
    }
}

/// Minimal SSH agent surface: enumerate the local public key and authenticate each signature.
public struct SSHAgentProtocol {
    public let publicKey: Data
    public let comment: String
    private let sign: (Data) throws -> Data
    private let signingLock = NSLock()

    public init(publicKey: Data, comment: String, sign: @escaping (Data) throws -> Data) {
        self.publicKey = publicKey
        self.comment = comment
        self.sign = sign
    }

    public func reply(to message: Data) -> Data {
        guard !message.isEmpty, message.count <= SSHWire.maximumMessageBytes else { return Data([5]) }
        do {
            var reader = SSHReader(message)
            switch try reader.byte() {
            case 11: // SSH2_AGENTC_REQUEST_IDENTITIES
                guard reader.isAtEnd else { return Data([5]) }
                return Data([12]) + SSHWire.uint32(1) + SSHWire.string(publicKey) + SSHWire.string(comment)
            case 13: // SSH2_AGENTC_SIGN_REQUEST
                let requestedKey = try reader.string()
                let payload = try reader.string()
                let flags = try reader.uint32()
                guard reader.isAtEnd, flags == 0,
                      requestedKey == publicKey || SSHWire.certificateMatches(requestedKey, publicKey: publicKey)
                else { return Data([5]) }
                signingLock.lock()
                defer { signingLock.unlock() }
                let signature = try SSHWire.signatureBlob(raw: sign(payload))
                return Data([14]) + SSHWire.string(signature)
            default:
                // Includes add/remove identities, lock/unlock, extensions, and unknown messages.
                return Data([5])
            }
        } catch {
            // Authentication cancellation and malformed requests are ordinary agent failures.
            return Data([5])
        }
    }
}
