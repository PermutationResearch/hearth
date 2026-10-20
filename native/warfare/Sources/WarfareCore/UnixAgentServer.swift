import Darwin
import Foundation

public enum AgentSocketError: LocalizedError {
    case unsafeDirectory, pathTooLong, alreadyExists, system(String)

    public var errorDescription: String? {
        switch self {
        case .unsafeDirectory: return "The agent socket directory must be owned by this user, be a real directory, and have mode 0700."
        case .pathTooLong: return "The Unix socket path is too long. Choose a shorter socket directory."
        case .alreadyExists:
            return "The agent socket path already exists. Stop the existing agent; remove a stale socket only after confirming no agent is running."
        case .system(let description): return "Agent socket: \(description)"
        }
    }
}

/// Client readers run concurrently; SSHAgentProtocol serializes signatures and authentication prompts.
public final class UnixAgentServer {
    private let path: String
    private let agent: SSHAgentProtocol
    private let listener: Int32
    private let socketDevice: dev_t
    private let socketInode: ino_t
    private let lock = NSLock()
    private var running = true
    private var activeClients: Set<Int32> = []
    private let workers = DispatchGroup()

    public init(path: String, agent: SSHAgentProtocol) throws {
        self.path = path
        self.agent = agent
        let directory = URL(fileURLWithPath: path).deletingLastPathComponent().path
        var directoryInfo = stat()
        if lstat(directory, &directoryInfo) != 0 {
            guard errno == ENOENT else { throw Self.systemError() }
            try FileManager.default.createDirectory(
                atPath: directory, withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700]
            )
            guard lstat(directory, &directoryInfo) == 0 else { throw Self.systemError() }
        }
        guard directoryInfo.st_uid == geteuid(), directoryInfo.st_mode & S_IFMT == S_IFDIR,
              directoryInfo.st_mode & 0o777 == 0o700 else { throw AgentSocketError.unsafeDirectory }
        var existing = stat()
        guard lstat(path, &existing) != 0 else { throw AgentSocketError.alreadyExists }
        guard errno == ENOENT else { throw Self.systemError() }

        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let pathBytes = Array(path.utf8CString)
        guard pathBytes.count <= MemoryLayout.size(ofValue: address.sun_path) else { throw AgentSocketError.pathTooLong }
        withUnsafeMutableBytes(of: &address.sun_path) { destination in
            destination.copyBytes(from: pathBytes.map { UInt8(bitPattern: $0) })
        }
        address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw Self.systemError() }
        var bound = false
        do {
            let result = withUnsafePointer(to: &address) { pointer in
                pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                    Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
                }
            }
            guard result == 0 else {
                if errno == EADDRINUSE { throw AgentSocketError.alreadyExists }
                throw Self.systemError()
            }
            bound = true
            guard chmod(path, 0o600) == 0, listen(fd, 8) == 0 else { throw Self.systemError() }
            var info = stat()
            guard lstat(path, &info) == 0 else { throw Self.systemError() }
            socketDevice = info.st_dev
            socketInode = info.st_ino
            listener = fd
        } catch {
            close(fd)
            // Only this successful bind may have created the socket.
            if bound { unlink(path) }
            throw error
        }
    }

    private static func systemError() -> AgentSocketError {
        .system(String(cString: strerror(errno)))
    }

    private var isRunning: Bool {
        lock.lock()
        defer { lock.unlock() }
        return running
    }

    public func stop() {
        lock.lock()
        running = false
        for client in activeClients { shutdown(client, SHUT_RDWR) }
        lock.unlock()
    }

    public func run() throws {
        defer {
            close(listener)
            stop()
            workers.wait()
            var info = stat()
            // Do not remove a replacement that another process has installed at this path.
            if lstat(path, &info) == 0, info.st_dev == socketDevice, info.st_ino == socketInode,
               info.st_mode & S_IFMT == S_IFSOCK { unlink(path) }
        }
        while isRunning {
            var descriptor = pollfd(fd: listener, events: Int16(POLLIN), revents: 0)
            let ready = poll(&descriptor, 1, 250)
            if ready < 0 {
                if errno == EINTR { continue }
                throw Self.systemError()
            }
            guard ready > 0, isRunning else { continue }
            let client = accept(listener, nil, nil)
            if client < 0 {
                if errno == EINTR { continue }
                throw Self.systemError()
            }
            lock.lock()
            let shouldServe = running && activeClients.count < 16
            if shouldServe {
                activeClients.insert(client)
                workers.enter()
            }
            lock.unlock()
            guard shouldServe else { close(client); continue }
            DispatchQueue.global().async { [self] in
                defer {
                    lock.lock()
                    activeClients.remove(client)
                    close(client)
                    lock.unlock()
                    workers.leave()
                }
                serve(client)
            }
        }
    }

    private func serve(_ client: Int32) {
        var uid: uid_t = 0
        var gid: gid_t = 0
        guard getpeereid(client, &uid, &gid) == 0, uid == geteuid() else { return }
        var timeout = timeval(tv_sec: 15, tv_usec: 0)
        var yes: Int32 = 1
        guard setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size)) == 0,
              setsockopt(client, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size)) == 0,
              setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &yes, socklen_t(MemoryLayout<Int32>.size)) == 0 else { return }
        while isRunning {
            guard let header = readExactly(4, from: client) else { return }
            var reader = SSHReader(header)
            guard let length = try? reader.uint32(), length > 0,
                  Int(length) <= SSHWire.maximumMessageBytes else { return }
            guard let message = readExactly(Int(length), from: client), isRunning,
                  let response = try? SSHWire.frame(agent.reply(to: message)),
                  writeAll(response, to: client) else { return }
        }
    }

    private func readExactly(_ count: Int, from fd: Int32) -> Data? {
        var bytes = [UInt8](repeating: 0, count: count)
        var position = 0
        while position < count, isRunning {
            let received = bytes.withUnsafeMutableBytes {
                recv(fd, $0.baseAddress!.advanced(by: position), count - position, 0)
            }
            if received < 0, errno == EINTR { continue }
            guard received > 0 else { return nil }
            position += received
        }
        return position == count ? Data(bytes) : nil
    }

    private func writeAll(_ bytes: Data, to fd: Int32) -> Bool {
        var position = 0
        while position < bytes.count, isRunning {
            let written = bytes.withUnsafeBytes {
                send(fd, $0.baseAddress!.advanced(by: position), bytes.count - position, 0)
            }
            if written < 0, errno == EINTR { continue }
            guard written > 0 else { return false }
            position += written
        }
        return position == bytes.count
    }
}
