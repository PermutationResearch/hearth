import Darwin
import Foundation

public enum LocalKeyHandleError: LocalizedError {
    case unsafeDirectory, unsafeHandle, invalidSize, filesystem(String, Int32)

    public var errorDescription: String? {
        switch self {
        case .unsafeDirectory: return "Warfare state must be a real directory owned by this user with mode 0700 and no extended ACL entries."
        case .unsafeHandle: return "Warfare handle must be a regular, single-link file owned by this user with mode 0600 and no extended ACL entries."
        case .invalidSize: return "Warfare encrypted handle must contain between 1 and 65536 bytes."
        case .filesystem(let operation, let code):
            return "Warfare handle storage \(operation) failed: \(String(cString: strerror(code)))"
        }
    }
}

/// Persists only CryptoKit's encrypted, device-bound representation. It never interprets private keys.
/// Publication uses macOS's exclusive atomic rename; existing handles are never replaced or repaired.
public final class LocalKeyHandleStore {
    private static let maximumBytes = 65_536
    private static let handleName = "device-key.handle"
    private let directory: URL

    public init(directory: URL) { self.directory = directory.standardizedFileURL }

    public func read() throws -> Data? {
        guard let descriptor = try openDirectory(createIfAbsent: false) else { return nil }
        defer { close(descriptor) }
        return try read(from: descriptor)
    }

    public func saveIfAbsent(_ data: Data) throws -> Data {
        guard !data.isEmpty, data.count <= Self.maximumBytes else { throw LocalKeyHandleError.invalidSize }
        guard let descriptor = try openDirectory(createIfAbsent: true) else {
            throw LocalKeyHandleError.unsafeDirectory
        }
        defer { close(descriptor) }
        if let existing = try read(from: descriptor) { return existing }

        let temporaryName = ".device-key-\(UUID().uuidString).tmp"
        let temporary = openat(descriptor, temporaryName, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
        guard temporary >= 0 else { throw Self.failure("create") }
        defer {
            close(temporary)
            unlinkat(descriptor, temporaryName, 0)
        }
        // Apply exact mode on our newly created file even when the process umask is unusually restrictive.
        guard fchmod(temporary, 0o600) == 0 else { throw Self.failure("permissions") }
        try requireNoExtendedACL(temporary, unsafe: .unsafeHandle)
        var offset = 0
        while offset < data.count {
            let written = data.withUnsafeBytes {
                Darwin.write(temporary, $0.baseAddress!.advanced(by: offset), data.count - offset)
            }
            if written < 0, errno == EINTR { continue }
            guard written > 0 else { throw Self.failure("write") }
            offset += written
        }
        guard fsync(temporary) == 0 else { throw Self.failure("sync") }
        try requireNoExtendedACL(temporary, unsafe: .unsafeHandle)

        // RENAME_EXCL never overwrites an existing path and does not create a transient hard link.
        let published = renameatx_np(descriptor, temporaryName, descriptor, Self.handleName, UInt32(RENAME_EXCL))
        if published != 0 {
            guard errno == EEXIST else { throw Self.failure("publish") }
        } else {
            guard fsync(descriptor) == 0 else { throw Self.failure("directory sync") }
        }
        guard let winner = try read(from: descriptor) else { throw LocalKeyHandleError.unsafeHandle }
        return winner
    }

    private static func failure(_ operation: String) -> LocalKeyHandleError {
        .filesystem(operation, errno)
    }

    private func openDirectory(createIfAbsent: Bool) throws -> Int32? {
        guard directory.isFileURL, !directory.path.utf8.contains(0) else { throw LocalKeyHandleError.unsafeDirectory }
        let flags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC
        var descriptor = open(directory.path, flags)
        if descriptor < 0, errno == ENOENT {
            guard createIfAbsent else { return nil }
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                   attributes: [.posixPermissions: 0o700])
            descriptor = open(directory.path, flags)
        }
        guard descriptor >= 0 else { throw Self.failure("open directory") }
        do {
            var info = stat()
            guard fstat(descriptor, &info) == 0 else { throw Self.failure("inspect directory") }
            guard info.st_uid == geteuid(), info.st_mode & S_IFMT == S_IFDIR,
                  info.st_mode & 0o7777 == 0o700 else { throw LocalKeyHandleError.unsafeDirectory }
            try requireNoExtendedACL(descriptor, unsafe: .unsafeDirectory)
            try verifyDirectoryPath(matches: info)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            var resourceURL = directory
            try resourceURL.setResourceValues(values)
            try verifyDirectoryPath(matches: info)
            try requireNoExtendedACL(descriptor, unsafe: .unsafeDirectory)
            return descriptor
        } catch {
            close(descriptor)
            throw error
        }
    }

    private func verifyDirectoryPath(matches descriptorInfo: stat) throws {
        var pathInfo = stat()
        guard lstat(directory.path, &pathInfo) == 0 else { throw Self.failure("inspect directory path") }
        guard pathInfo.st_mode & S_IFMT == S_IFDIR,
              pathInfo.st_dev == descriptorInfo.st_dev, pathInfo.st_ino == descriptorInfo.st_ino else {
            throw LocalKeyHandleError.unsafeDirectory
        }
    }

    private func validateHandle(_ info: stat) throws {
        guard info.st_uid == geteuid(), info.st_mode & S_IFMT == S_IFREG,
              info.st_mode & 0o7777 == 0o600, info.st_nlink == 1 else { throw LocalKeyHandleError.unsafeHandle }
        guard info.st_size > 0, info.st_size <= Self.maximumBytes else { throw LocalKeyHandleError.invalidSize }
    }

    private func requireNoExtendedACL(_ descriptor: Int32, unsafe: LocalKeyHandleError) throws {
        // POSIX mode bits do not account for macOS extended grants, including inherited entries.
        // Query the already-open object; never follow a pathname again or silently remove its ACL.
        guard let acl = acl_get_fd_np(descriptor, ACL_TYPE_EXTENDED) else {
            // Darwin reports an absent extended ACL as ENOENT even for a valid open descriptor.
            if errno == ENOENT { return }
            throw Self.failure("read extended ACL")
        }
        defer { acl_free(UnsafeMutableRawPointer(acl)) }
        guard acl_valid(acl) == 0 else { throw Self.failure("validate extended ACL") }
        var entry: acl_entry_t?
        errno = 0
        let status = acl_get_entry(acl, Int32(ACL_FIRST_ENTRY.rawValue), &entry)
        if status == 0 { throw unsafe }
        // Darwin returns -1/EINVAL when a valid, empty ACL has no first entry (unlike Linux's zero).
        guard status == -1, errno == EINVAL else { throw Self.failure("inspect extended ACL") }
    }

    private func read(from directoryDescriptor: Int32) throws -> Data? {
        // O_NONBLOCK avoids hanging on a FIFO before fstat can reject its type.
        let descriptor = openat(directoryDescriptor, Self.handleName, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        if descriptor < 0, errno == ENOENT { return nil }
        guard descriptor >= 0 else { throw Self.failure("open") }
        defer { close(descriptor) }
        var before = stat()
        guard fstat(descriptor, &before) == 0 else { throw Self.failure("inspect") }
        try validateHandle(before)
        try requireNoExtendedACL(descriptor, unsafe: .unsafeHandle)
        var result = Data(count: Int(before.st_size))
        var offset = 0
        while offset < result.count {
            let remaining = result.count - offset
            let received = result.withUnsafeMutableBytes {
                Darwin.read(descriptor, $0.baseAddress!.advanced(by: offset), remaining)
            }
            if received < 0, errno == EINTR { continue }
            guard received > 0 else { throw LocalKeyHandleError.unsafeHandle }
            offset += received
        }
        var extra: UInt8 = 0
        var count: Int
        repeat { count = Darwin.read(descriptor, &extra, 1) } while count < 0 && errno == EINTR
        guard count == 0 else { throw LocalKeyHandleError.unsafeHandle }
        var after = stat()
        guard fstat(descriptor, &after) == 0 else { throw Self.failure("inspect after read") }
        try validateHandle(after)
        try requireNoExtendedACL(descriptor, unsafe: .unsafeHandle)
        guard before.st_size == after.st_size,
              before.st_mtimespec.tv_sec == after.st_mtimespec.tv_sec,
              before.st_mtimespec.tv_nsec == after.st_mtimespec.tv_nsec,
              before.st_ctimespec.tv_sec == after.st_ctimespec.tv_sec,
              before.st_ctimespec.tv_nsec == after.st_ctimespec.tv_nsec else {
            throw LocalKeyHandleError.unsafeHandle
        }
        return result
    }
}
