import CryptoKit
import Darwin
import Foundation
import WarfareCore

final class SSHAgentTests {
    private func request(key: Data, payload: Data = Data("ssh authentication".utf8), flags: UInt32 = 0) -> Data {
        Data([13]) + SSHWire.string(key) + SSHWire.string(payload) + SSHWire.uint32(flags)
    }

    func testIdentitiesExposeOnlyOpenSSHPublicKey() throws {
        let privateKey = P256.Signing.PrivateKey()
        let blob = try SSHWire.publicKeyBlob(x963: privateKey.publicKey.x963Representation)
        let agent = SSHAgentProtocol(publicKey: blob, comment: "local") { _ in
            XCTFail("Listing public keys must not ask for a signature")
            return Data()
        }
        var response = SSHReader(agent.reply(to: Data([11])))
        XCTAssertEqual(try response.byte(), 12)
        XCTAssertEqual(try response.uint32(), 1)
        XCTAssertEqual(try response.string(), blob)
        XCTAssertEqual(try response.string(), Data("local".utf8))
        XCTAssertTrue(response.isAtEnd)
        var publicKey = SSHReader(blob)
        XCTAssertEqual(try publicKey.string(), Data(SSHWire.algorithm.utf8))
        XCTAssertEqual(try publicKey.string(), Data("nistp256".utf8))
        XCTAssertEqual(try publicKey.string(), privateKey.publicKey.x963Representation)
        XCTAssertTrue(publicKey.isAtEnd)
    }

    func testECDSASignatureUsesPositiveCanonicalMPInts() throws {
        var raw = Data(repeating: 0, count: 64)
        raw[0] = 0x80
        raw[63] = 0x01
        var outer = SSHReader(try SSHWire.signatureBlob(raw: raw))
        XCTAssertEqual(try outer.string(), Data(SSHWire.algorithm.utf8))
        var components = SSHReader(try outer.string())
        XCTAssertEqual(try components.string(), Data([0]) + raw.prefix(32))
        XCTAssertEqual(try components.string(), Data([1]))
        XCTAssertTrue(outer.isAtEnd)
        XCTAssertTrue(components.isAtEnd)
    }

    func testRejectsUnknownKeyFlagsTrailingBytesAndUnsupportedOperationsBeforeSigning() throws {
        let key = Data("key".utf8)
        let agent = SSHAgentProtocol(publicKey: key, comment: "test") { _ in
            XCTFail("Rejected requests must never reach the signer")
            return Data(repeating: 1, count: 64)
        }
        let rejected = [
            request(key: Data("other".utf8)), request(key: key, flags: 2),
            request(key: key) + Data([0]), Data([11, 0]), Data([17]),
            Data([18]), Data([22]), Data([23]), Data([27]), Data([255]), Data(),
            Data([13, 255, 255, 255, 255]),
            Data(repeating: 11, count: SSHWire.maximumMessageBytes + 1),
        ]
        for message in rejected { XCTAssertEqual(agent.reply(to: message), Data([5])) }
    }

    func testAuthenticationFailureReturnsAgentFailureAndNextRequestCanSucceed() throws {
        enum Denied: Error { case userCancelled }
        var attempts = 0
        let key = Data("key".utf8)
        let agent = SSHAgentProtocol(publicKey: key, comment: "test") { _ in
            attempts += 1
            if attempts == 1 { throw Denied.userCancelled }
            return Data(repeating: 1, count: 64)
        }
        XCTAssertEqual(agent.reply(to: request(key: key)), Data([5]))
        XCTAssertEqual(agent.reply(to: request(key: key)).first, 14)
        XCTAssertEqual(attempts, 2, "Each allowed sign request must independently reach authentication")
    }

    func testFramingAndTruncatedInputAreBounded() throws {
        XCTAssertEqual(try SSHWire.frame(Data([11])), Data([0, 0, 0, 1, 11]))
        XCTAssertThrowsError(try SSHWire.frame(Data()))
        XCTAssertThrowsError(try SSHWire.frame(Data(repeating: 0, count: SSHWire.maximumMessageBytes + 1)))
        var truncated = SSHReader(Data([0, 0, 0, 2, 1]))
        XCTAssertThrowsError(try truncated.string())
        XCTAssertThrowsError(try SSHWire.publicKeyBlob(x963: Data(repeating: 0, count: 65)))
        XCTAssertThrowsError(try SSHWire.signatureBlob(raw: Data(repeating: 0, count: 63)))
    }

    func testCertifiedIdentityMustEmbedTheLocalKeyAndBeStructurallyComplete() throws {
        let local = P256.Signing.PrivateKey().publicKey.x963Representation
        let other = P256.Signing.PrivateKey().publicKey.x963Representation
        let blob = try SSHWire.publicKeyBlob(x963: local)
        func certificate(_ point: Data) -> Data {
            var result = SSHWire.string(SSHWire.certificateAlgorithm) + SSHWire.string(Data())
            result += SSHWire.string("nistp256") + SSHWire.string(point)
            result += Data(repeating: 0, count: 8) + SSHWire.uint32(1)
            result += SSHWire.string("test") + SSHWire.string(SSHWire.string("user"))
            result += Data(repeating: 0, count: 8) + Data(repeating: 255, count: 8)
            for _ in 0..<3 { result += SSHWire.string(Data()) }
            result += SSHWire.string("ca-key-opaque-to-agent") + SSHWire.string("ca-signature-opaque-to-agent")
            return result
        }
        let validShape = certificate(local)
        XCTAssertTrue(SSHWire.certificateMatches(validShape, publicKey: blob))
        let agent = SSHAgentProtocol(publicKey: blob, comment: "test") { _ in
            XCTFail("Invalid certificates must not reach authentication")
            return Data(repeating: 1, count: 64)
        }
        for rejected in [certificate(other), validShape + Data([0]), Data(validShape.dropLast()), blob] {
            XCTAssertFalse(SSHWire.certificateMatches(rejected, publicKey: blob))
        }
        for rejected in [certificate(other), validShape + Data([0]), Data(validShape.dropLast())] {
            XCTAssertEqual(agent.reply(to: request(key: rejected)), Data([5]))
        }
    }

    private func temporaryDirectory() throws -> String {
        let path = "/private/tmp/wf-\(UUID().uuidString)"
        try FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: false,
                                               attributes: [.posixPermissions: 0o700])
        return path
    }

    func testRefusesExistingPathAndUnsafeSocketDirectory() throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(atPath: directory) }
        let path = directory + "/agent.sock"
        let sentinel = Data("do not remove".utf8)
        try sentinel.write(to: URL(fileURLWithPath: path))
        let agent = SSHAgentProtocol(publicKey: Data(), comment: "test") { _ in Data() }
        XCTAssertThrowsError(try UnixAgentServer(path: path, agent: agent))
        XCTAssertEqual(try Data(contentsOf: URL(fileURLWithPath: path)), sentinel)
        try FileManager.default.removeItem(atPath: path)
        XCTAssertEqual(chmod(directory, 0o755), 0)
        XCTAssertThrowsError(try UnixAgentServer(path: path, agent: agent))
        XCTAssertFalse(FileManager.default.fileExists(atPath: path))
    }

    @discardableResult
    private func command(_ arguments: [String], environment: [String: String]? = nil,
                         input: Data? = nil) throws -> (Int32, String) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/ssh-keygen")
        process.arguments = arguments
        process.environment = environment ?? ProcessInfo.processInfo.environment
        let output = Pipe()
        process.standardOutput = output
        process.standardError = output
        let stdin = Pipe()
        process.standardInput = stdin
        try process.run()
        let deadline = DispatchWorkItem { process.terminate() }
        DispatchQueue.global().asyncAfter(deadline: .now() + 15, execute: deadline)
        defer { deadline.cancel() }
        if let input { stdin.fileHandleForWriting.write(input) }
        try stdin.fileHandleForWriting.close()
        let result = output.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return (process.terminationStatus, String(decoding: result, as: UTF8.self))
    }

    private func connectIdleClient(_ path: String) throws -> Int32 {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw AgentSocketError.system("Creating test client failed") }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        withUnsafeMutableBytes(of: &address.sun_path) {
            $0.copyBytes(from: path.utf8CString.map { UInt8(bitPattern: $0) })
        }
        let result = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard result == 0 else { close(fd); throw AgentSocketError.system("Connecting test client failed") }
        return fd
    }

    func testOpenSSHCanSignAndVerifyThroughUnixAgentAndSocketIsCleaned() throws {
        // Software keys are confined to the test process; production has only SecureEnclaveKeyStore.
        let privateKey = P256.Signing.PrivateKey()
        let blob = try SSHWire.publicKeyBlob(x963: privateKey.publicKey.x963Representation)
        let agent = SSHAgentProtocol(publicKey: blob, comment: "test") {
            try privateKey.signature(for: $0).rawRepresentation
        }
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(atPath: directory) }
        let socket = directory + "/agent.sock"
        let server = try UnixAgentServer(path: socket, agent: agent)
        let stopped = DispatchGroup()
        stopped.enter()
        DispatchQueue.global().async {
            defer { stopped.leave() }
            do { try server.run() } catch { XCTFail("Agent failed: \(error)") }
        }
        defer {
            server.stop()
            XCTAssertEqual(stopped.wait(timeout: .now() + 3), .success, "Agent server must join")
            XCTAssertFalse(FileManager.default.fileExists(atPath: socket))
        }
        var info = stat()
        XCTAssertEqual(lstat(socket, &info), 0)
        XCTAssertEqual(info.st_mode & 0o777, 0o600)
        // Keep one forwarded-style connection open throughout all OpenSSH operations.
        // It must not block another client's identity or signing requests.
        let idleClient = try connectIdleClient(socket)
        defer { close(idleClient) }
        let publicKeyPath = directory + "/identity.pub"
        let publicLine = SSHWire.publicKeyLine(blob: blob, comment: "test")
        try Data((publicLine + "\n").utf8).write(to: URL(fileURLWithPath: publicKeyPath))
        let payload = Data("Warfare OpenSSH interoperability proof\n".utf8)
        let payloadPath = directory + "/payload"
        try payload.write(to: URL(fileURLWithPath: payloadPath))
        var environment = ProcessInfo.processInfo.environment
        environment["SSH_AUTH_SOCK"] = socket
        let signed = try command(["-Y", "sign", "-U", "-f", publicKeyPath, "-n", "warfare", payloadPath],
                                 environment: environment)
        XCTAssertEqual(signed.0, 0, signed.1)
        guard signed.0 == 0 else { return }
        let allowed = directory + "/allowed_signers"
        try Data("warfare-test \(publicLine)\n".utf8).write(to: URL(fileURLWithPath: allowed))
        let verified = try command(["-Y", "verify", "-f", allowed, "-I", "warfare-test", "-n", "warfare",
                                    "-s", payloadPath + ".sig"], input: payload)
        XCTAssertEqual(verified.0, 0, verified.1)
        let altered = try command(["-Y", "verify", "-f", allowed, "-I", "warfare-test", "-n", "warfare",
                                   "-s", payloadPath + ".sig"], input: Data("tampered".utf8))
        XCTAssertNotEqual(altered.0, 0, "Signature must not authenticate a changed payload")

        // Hearth configures CertificateFile plus IdentityFile; OpenSSH must find the underlying agent key.
        let caPath = directory + "/ca"
        let ca = try command(["-q", "-t", "ed25519", "-N", "", "-f", caPath])
        XCTAssertEqual(ca.0, 0, ca.1)
        guard ca.0 == 0 else { return }
        let certificate = try command(["-q", "-s", caPath, "-I", "warfare-test", "-n", "warfare-test", publicKeyPath])
        XCTAssertEqual(certificate.0, 0, certificate.1)
        guard certificate.0 == 0 else { return }
        let certificatePayloadPath = directory + "/certificate-payload"
        try payload.write(to: URL(fileURLWithPath: certificatePayloadPath))
        let certificateSigned = try command(["-Y", "sign", "-U", "-f", directory + "/identity-cert.pub",
                                             "-n", "warfare", certificatePayloadPath], environment: environment)
        XCTAssertEqual(certificateSigned.0, 0, certificateSigned.1)
        guard certificateSigned.0 == 0 else { return }
        let caPublic = try String(contentsOfFile: caPath + ".pub", encoding: .utf8)
        try Data("warfare-test cert-authority \(caPublic)".utf8).write(to: URL(fileURLWithPath: allowed))
        let certificateVerified = try command(["-Y", "verify", "-f", allowed, "-I", "warfare-test", "-n", "warfare",
                                               "-s", certificatePayloadPath + ".sig"], input: payload)
        XCTAssertEqual(certificateVerified.0, 0, certificateVerified.1)
    }
}
