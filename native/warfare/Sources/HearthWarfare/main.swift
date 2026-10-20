import Darwin
import Dispatch
import Foundation
import WarfareCore

do {
    let arguments = Array(CommandLine.arguments.dropFirst())
    let store = try SecureEnclaveKeyStore()
    let create: Bool
    switch arguments {
    case ["init"]: create = true
    case ["public-key"]: create = false
    case let values where values.count == 3 && values[0] == "agent" && values[1] == "--socket":
        create = false
    default: throw WarfareError.usage
    }
    let publicKey = try store.publicKey(createIfAbsent: create)
    let blob = try SSHWire.publicKeyBlob(x963: publicKey)
    let comment = "hearth-warfare"
    if arguments.first == "agent" {
        let agent = SSHAgentProtocol(publicKey: blob, comment: comment) {
            try store.sign($0, expectedPublicKey: publicKey)
        }
        let server = try UnixAgentServer(path: arguments[2], agent: agent)
        signal(SIGTERM, SIG_IGN)
        signal(SIGINT, SIG_IGN)
        let sources = [SIGTERM, SIGINT].map { number -> DispatchSourceSignal in
            let source = DispatchSource.makeSignalSource(signal: number, queue: .global())
            source.setEventHandler {
                server.stop()
                store.cancelAuthentication()
            }
            source.resume()
            return source
        }
        defer { sources.forEach { $0.cancel() } }
        try server.run()
    } else {
        let result = ["public_key": SSHWire.publicKeyLine(blob: blob, comment: comment)]
        let json = try JSONSerialization.data(withJSONObject: result, options: [.sortedKeys])
        FileHandle.standardOutput.write(json + Data([10]))
    }
} catch {
    FileHandle.standardError.write(Data("hearth-warfare: \(error.localizedDescription)\n".utf8))
    exit(1)
}
