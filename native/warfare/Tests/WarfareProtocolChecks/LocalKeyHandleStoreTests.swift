import Darwin
import Foundation
import WarfareCore

final class LocalKeyHandleStoreTests {
    private func temporaryDirectory() throws -> URL {
        let directory = URL(fileURLWithPath: "/private/tmp/wh-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                               attributes: [.posixPermissions: 0o700])
        return directory
    }

    private func handleURL(in directory: URL) throws -> URL {
        let files = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        guard let file = files.first, files.count == 1 else {
            throw AgentSocketError.system("Expected one persisted handle and no temporary leftovers")
        }
        return file
    }

    func testAbsentReadAndIdempotentCompletePersistence() throws {
        let parent = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: parent) }
        let directory = parent.appendingPathComponent("state", isDirectory: true)
        let store = LocalKeyHandleStore(directory: directory)
        XCTAssertEqual(try store.read(), nil)
        let first = Data("synthetic opaque handle".utf8)
        XCTAssertEqual(try store.saveIfAbsent(first), first)
        XCTAssertEqual(try LocalKeyHandleStore(directory: directory).read(), first)
        XCTAssertEqual(try store.saveIfAbsent(Data("second creator".utf8)), first)
        XCTAssertEqual(try store.read(), first)
        let handle = try handleURL(in: directory)
        var info = stat()
        XCTAssertEqual(lstat(handle.path, &info), 0)
        XCTAssertEqual(info.st_mode & 0o7777, 0o600)
        XCTAssertEqual(info.st_nlink, 1)
        XCTAssertEqual(lstat(directory.path, &info), 0)
        XCTAssertEqual(info.st_mode & 0o7777, 0o700)
        let resources = try directory.resourceValues(forKeys: [.isExcludedFromBackupKey])
        XCTAssertEqual(resources.isExcludedFromBackup, true)
    }

    func testRejectsUnsafeDirectoryAndSymlinkWithoutChangingTarget() throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        XCTAssertEqual(chmod(directory.path, 0o755), 0)
        let store = LocalKeyHandleStore(directory: directory)
        XCTAssertThrowsError(try store.saveIfAbsent(Data([1])))
        XCTAssertThrowsError(try store.read())
        XCTAssertEqual(chmod(directory.path, 0o700), 0)
        let alias = directory.appendingPathComponent("alias")
        let target = directory.appendingPathComponent("target", isDirectory: true)
        try FileManager.default.createDirectory(at: target, withIntermediateDirectories: false,
                                               attributes: [.posixPermissions: 0o700])
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: target)
        let aliased = LocalKeyHandleStore(directory: alias)
        XCTAssertThrowsError(try aliased.read())
        XCTAssertThrowsError(try aliased.saveIfAbsent(Data([1])))
        let targetContents = try FileManager.default.contentsOfDirectory(atPath: target.path)
        XCTAssertTrue(targetContents.isEmpty)
    }

    func testRejectsUnsafeHandlePermissionsLinksAndNonregularFiles() throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = LocalKeyHandleStore(directory: directory)
        let original = Data("synthetic handle".utf8)
        _ = try store.saveIfAbsent(original)
        let handle = try handleURL(in: directory)
        XCTAssertEqual(chmod(handle.path, 0o644), 0)
        XCTAssertThrowsError(try store.read())
        XCTAssertThrowsError(try store.saveIfAbsent(Data([2])))
        XCTAssertEqual(chmod(handle.path, 0o600), 0)
        let linked = directory.appendingPathComponent("hardlink")
        XCTAssertEqual(link(handle.path, linked.path), 0)
        XCTAssertThrowsError(try store.read())
        try FileManager.default.removeItem(at: linked)
        XCTAssertEqual(try store.read(), original)
        let external = directory.appendingPathComponent("external")
        try original.write(to: external)
        try FileManager.default.removeItem(at: handle)
        try FileManager.default.createSymbolicLink(at: handle, withDestinationURL: external)
        XCTAssertThrowsError(try store.read())
        XCTAssertThrowsError(try store.saveIfAbsent(Data([3])))
        XCTAssertEqual(try Data(contentsOf: external), original)
        try FileManager.default.removeItem(at: handle)
        try FileManager.default.createDirectory(at: handle, withIntermediateDirectories: false,
                                               attributes: [.posixPermissions: 0o700])
        XCTAssertThrowsError(try store.read())
        try FileManager.default.removeItem(at: handle)
        XCTAssertEqual(mkfifo(handle.path, 0o600), 0)
        XCTAssertThrowsError(try store.read())
    }

    func testBoundsRejectEmptyOversizedAndCorruptedPersistedHandles() throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = LocalKeyHandleStore(directory: directory)
        XCTAssertThrowsError(try store.saveIfAbsent(Data()))
        XCTAssertThrowsError(try store.saveIfAbsent(Data(repeating: 1, count: 65_537)))
        let maximum = Data(repeating: 1, count: 65_536)
        XCTAssertEqual(try store.saveIfAbsent(maximum), maximum)
        XCTAssertEqual(try store.read(), maximum)
        let handle = try handleURL(in: directory)
        for invalid in [Data(), Data(repeating: 2, count: 65_537)] {
            let writer = try FileHandle(forWritingTo: handle)
            try writer.truncate(atOffset: 0)
            try writer.write(contentsOf: invalid)
            try writer.close()
            XCTAssertThrowsError(try store.read())
            XCTAssertThrowsError(try store.saveIfAbsent(Data([3])))
        }
    }

    private func changeEveryoneReadACL(to target: URL, directory: Bool, add: Bool = true) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/chmod")
        let grant = directory
            ? "everyone allow list,search,file_inherit,directory_inherit"
            : "everyone allow read"
        process.arguments = [add ? "+a" : "-a", grant, target.path]
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else {
            throw AgentSocketError.system("Could not change extended ACL test fixture")
        }
    }

    func testRejectsExtendedACLGrantsDespitePrivatePOSIXModes() throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let synthetic = Data("synthetic ACL handle".utf8)
        let store = LocalKeyHandleStore(directory: directory)
        try changeEveryoneReadACL(to: directory, directory: true)
        var info = stat()
        XCTAssertEqual(lstat(directory.path, &info), 0)
        XCTAssertEqual(info.st_mode & 0o7777, 0o700, "The ACL grant is invisible in POSIX permission bits")
        XCTAssertThrowsError(try store.read())
        XCTAssertThrowsError(try store.saveIfAbsent(synthetic))
        // Removal succeeds only if the store preserved the entry rather than silently stripping it.
        try changeEveryoneReadACL(to: directory, directory: true, add: false)
        XCTAssertEqual(try store.read(), nil, "Rejecting the directory must not create a handle")

        let fileDirectory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: fileDirectory) }
        let fileStore = LocalKeyHandleStore(directory: fileDirectory)
        _ = try fileStore.saveIfAbsent(synthetic)
        let handle = try handleURL(in: fileDirectory)
        try changeEveryoneReadACL(to: handle, directory: false)
        XCTAssertEqual(lstat(handle.path, &info), 0)
        XCTAssertEqual(info.st_mode & 0o7777, 0o600, "The file remains mode0600 despite the extended grant")
        XCTAssertThrowsError(try fileStore.read())
        XCTAssertThrowsError(try fileStore.saveIfAbsent(Data([2])))
        XCTAssertEqual(try Data(contentsOf: handle), synthetic, "Rejecting an ACL must not rewrite the existing handle")
        try changeEveryoneReadACL(to: handle, directory: false, add: false)
        XCTAssertEqual(try fileStore.read(), synthetic)
    }

    func testConcurrentProcessesAgreeOnExactlyOneCompleteWinner() throws {
        let directory = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = LocalKeyHandleStore(directory: directory)
        var children: [(Process, Pipe, Pipe)] = []
        var deadlines: [DispatchWorkItem] = []
        defer {
            deadlines.forEach { $0.cancel() }
            for (child, input, _) in children {
                try? input.fileHandleForWriting.close()
                if child.isRunning { child.terminate() }
                child.waitUntilExit()
            }
        }
        let candidates = (0..<8).map { Data(repeating: UInt8($0 + 1), count: 65_536) }
        for data in candidates {
            let child = Process()
            child.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
            child.arguments = ["--local-handle-save", directory.path, data.base64EncodedString()]
            let input = Pipe()
            let output = Pipe()
            child.standardInput = input
            child.standardOutput = output
            child.standardError = FileHandle.standardError
            try child.run()
            children.append((child, input, output))
            let deadline = DispatchWorkItem { if child.isRunning { child.terminate() } }
            deadlines.append(deadline)
            DispatchQueue.global().asyncAfter(deadline: .now() + 15, execute: deadline)
        }
        for (_, input, _) in children {
            input.fileHandleForWriting.write(Data([1]))
            try input.fileHandleForWriting.close()
        }
        var winners: [Data] = []
        for (child, _, output) in children {
            let encoded = output.fileHandleForReading.readDataToEndOfFile()
            child.waitUntilExit()
            XCTAssertEqual(child.terminationStatus, 0, "Every concurrent creator must read the winning complete handle")
            if let decoded = Data(base64Encoded: encoded, options: .ignoreUnknownCharacters) { winners.append(decoded) }
        }
        let persisted = try store.read()
        XCTAssertTrue(persisted.map { candidates.contains($0) } ?? false)
        XCTAssertEqual(winners.count, candidates.count)
        for winner in winners { XCTAssertEqual(winner, persisted) }
        _ = try handleURL(in: directory)
    }
}
