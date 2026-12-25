import Foundation
import SwiftData
import Testing
@testable import RemoteStarterKit

/// An update has to find what the last version left on the phone.
@MainActor
struct PersistenceTests {
    private let defaults = TemporaryDefaults()

    @Test func cacheFilesKeepTheirNames() {
        let service = RelayVehicleService(
            configuration: { .test }, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore()), counter: CommandCounter(suiteName: defaults.suiteName),
            transport: StubTransport { RelayRoutes.ok($0) }, openWebSocket: FakeSocketOpener().opener
        )
        let store = VehicleStore.test(service: service, caches: .cachesDirectory)
        // SHA-256 of the relay address, device id and token, one per line.
        let key = "460ce870355e63c2e0ff7ca903384c43f74d4c7e0750422eac5c2770987ad22a"
        #expect(store.fuel.url == URL.cachesDirectory.appending(path: "fuel-\(key).json"))
        #expect(store.distance.url == URL.cachesDirectory.appending(path: "distance-\(key).json"))
    }

    @Test func aDamagedActivityLogIsMovedAsideAndANewOneStarts() throws {
        let folder = try temporaryFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let file = folder.appending(path: "default.store")
        let damaged = Data(repeating: 0x5A, count: 8192)
        try damaged.write(to: file)

        let configuration = ModelConfiguration(url: file)
        let locked = ActivityEntry(date: Date(timeIntervalSince1970: 100), kind: .locked, symbolName: "lock.fill", title: "Locked")
        RemoteStarterPersistence.activityLog(configuration).append(locked)

        // The next launch finds the new log, and the old file is still there, whole.
        #expect(RemoteStarterPersistence.activityLog(configuration).entries() == [locked])
        #expect(!RemoteStarterPersistence.isDamaged(file))
        let names = try FileManager.default.contentsOfDirectory(atPath: folder.path(percentEncoded: false))
        let aside = try #require(names.first(where: { $0.hasPrefix("damaged-log-") }))
        #expect(try Data(contentsOf: folder.appending(path: aside).appending(path: "default.store")) == damaged)
    }

    /// iOS keeps files locked until the phone is first unlocked after a restart, and it can launch the app before that.
    @Test func anActivityLogThatCannotBeReadIsLeftAlone() throws {
        let folder = try temporaryFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let file = folder.appending(path: "default.store")
        let contents = Data(repeating: 0x5A, count: 8192)
        try contents.write(to: file)
        let path = file.path(percentEncoded: false)
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: path)

        let log = RemoteStarterPersistence.activityLog(ModelConfiguration(url: file))
        let locked = ActivityEntry(date: Date(timeIntervalSince1970: 100), kind: .locked, symbolName: "lock.fill", title: "Locked")
        log.append(locked)
        #expect(log.entries() == [locked])

        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: path)
        #expect(try Data(contentsOf: file) == contents)
    }

    private func temporaryFolder() throws -> URL {
        let folder = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder
    }
}
