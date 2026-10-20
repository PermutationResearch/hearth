import Darwin
import Foundation
import WarfareCore

if CommandLine.arguments.count == 4, CommandLine.arguments[1] == "--local-handle-save" {
    do {
        guard !FileHandle.standardInput.readDataToEndOfFile().isEmpty,
              let synthetic = Data(base64Encoded: CommandLine.arguments[3]) else { exit(2) }
        let store = LocalKeyHandleStore(directory: URL(fileURLWithPath: CommandLine.arguments[2]))
        let winner = try store.saveIfAbsent(synthetic)
        FileHandle.standardOutput.write(Data(winner.base64EncodedString().utf8))
        exit(0)
    } catch {
        FileHandle.standardError.write(Data("Synthetic local-handle child failed: \(error)\n".utf8))
        exit(1)
    }
}

// Dependency-free assertions let the native checks run with Apple's Command Line Tools alone.
private let failureLock = NSLock()
private var failures = 0

func XCTFail(_ message: String, file: StaticString = #filePath, line: UInt = #line) {
    failureLock.lock()
    failures += 1
    failureLock.unlock()
    FileHandle.standardError.write(Data("FAIL \(file):\(line): \(message)\n".utf8))
}

func XCTAssertEqual<T: Equatable>(_ actual: @autoclosure () throws -> T, _ expected: @autoclosure () throws -> T,
                                  _ message: String = "", file: StaticString = #filePath, line: UInt = #line) {
    do {
        let left = try actual()
        let right = try expected()
        if left != right { XCTFail("\(left) != \(right). \(message)", file: file, line: line) }
    } catch { XCTFail("Unexpected error: \(error). \(message)", file: file, line: line) }
}

func XCTAssertNotEqual<T: Equatable>(_ actual: @autoclosure () throws -> T, _ expected: @autoclosure () throws -> T,
                                     _ message: String = "", file: StaticString = #filePath, line: UInt = #line) {
    do {
        if try actual() == expected() { XCTFail("Values unexpectedly match. \(message)", file: file, line: line) }
    } catch { XCTFail("Unexpected error: \(error). \(message)", file: file, line: line) }
}

func XCTAssertTrue(_ value: @autoclosure () -> Bool, _ message: String = "",
                   file: StaticString = #filePath, line: UInt = #line) {
    if !value() { XCTFail("Expected true. \(message)", file: file, line: line) }
}

func XCTAssertFalse(_ value: @autoclosure () -> Bool, _ message: String = "",
                    file: StaticString = #filePath, line: UInt = #line) {
    if value() { XCTFail("Expected false. \(message)", file: file, line: line) }
}

func XCTAssertThrowsError<T>(_ expression: @autoclosure () throws -> T,
                             file: StaticString = #filePath, line: UInt = #line) {
    do {
        _ = try expression()
        XCTFail("Expected operation to fail", file: file, line: line)
    } catch { }
}

let tests = SSHAgentTests()
let handleTests = LocalKeyHandleStoreTests()
let checks: [(String, () throws -> Void)] = [
    ("local handle persistence and backup exclusion", handleTests.testAbsentReadAndIdempotentCompletePersistence),
    ("local handle directory safety", handleTests.testRejectsUnsafeDirectoryAndSymlinkWithoutChangingTarget),
    ("local handle file safety", handleTests.testRejectsUnsafeHandlePermissionsLinksAndNonregularFiles),
    ("local handle corruption and bounds", handleTests.testBoundsRejectEmptyOversizedAndCorruptedPersistedHandles),
    ("local handle extended ACL rejection", handleTests.testRejectsExtendedACLGrantsDespitePrivatePOSIXModes),
    ("local handle cross-process atomic winner", handleTests.testConcurrentProcessesAgreeOnExactlyOneCompleteWinner),
    ("public identities", tests.testIdentitiesExposeOnlyOpenSSHPublicKey),
    ("canonical ECDSA mpints", tests.testECDSASignatureUsesPositiveCanonicalMPInts),
    ("reject unauthorized and unsupported requests", tests.testRejectsUnknownKeyFlagsTrailingBytesAndUnsupportedOperationsBeforeSigning),
    ("per-request authentication and cancellation", tests.testAuthenticationFailureReturnsAgentFailureAndNextRequestCanSucceed),
    ("certified identity key matching", tests.testCertifiedIdentityMustEmbedTheLocalKeyAndBeStructurallyComplete),
    ("bounded framing", tests.testFramingAndTruncatedInputAreBounded),
    ("socket ownership and existing-path refusal", tests.testRefusesExistingPathAndUnsafeSocketDirectory),
    ("OpenSSH sign/verify and graceful socket cleanup", tests.testOpenSSHCanSignAndVerifyThroughUnixAgentAndSocketIsCleaned),
]
for (name, check) in checks {
    let before = failures
    do { try check() } catch { XCTFail("\(name): \(error)") }
    print("\(failures == before ? "PASS" : "FAIL") \(name)")
}
print("Executed \(checks.count) checks; \(failures) failures")
exit(failures == 0 ? 0 : 1)
